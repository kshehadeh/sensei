mod capture;
mod editor;
mod feature;
mod job;
mod mouse;
mod notes;
pub(crate) mod prompt;
mod recording;
mod secrets;
mod settings;
#[cfg(feature = "screenshots")]
mod shots;
mod theme;
pub(crate) mod widgets;

use anyhow::{Context, Result, ensure};
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEventKind, KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use feature::{Feature, QuitState};
use notes::NotesTab;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Padding, Paragraph, Wrap},
};
use recording::RecordingTab;
use secrets::SecretsTab;
use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use theme::theme;

const MIN_WIDTH: u16 = 60;
const MIN_HEIGHT: u16 = 16;

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    // Separate from the rest because legacy Windows consoles reject it.
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
}

/// The open features and which one is selected. It alone decides when the
/// workspace may close, so a feature cannot abandon another's running work.
struct Workspace {
    features: Vec<Box<dyn Feature>>,
    selected: usize,
    exit: bool,
    tabs: mouse::ListHit,
    body: Rect,
}

impl Workspace {
    fn new(features: Vec<Box<dyn Feature>>) -> Self {
        Self {
            features,
            selected: 0,
            exit: false,
            tabs: mouse::ListHit::default(),
            body: Rect::ZERO,
        }
    }

    fn active(&self) -> &dyn Feature {
        self.features[self.selected].as_ref()
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.active_mut().activate();
    }

    fn active_mut(&mut self) -> &mut dyn Feature {
        self.features[self.selected].as_mut()
    }

    fn tick(&mut self) -> Result<()> {
        let mut quit = false;
        for feature in &mut self.features {
            feature.tick()?;
            if let Some(replacement) = feature.replacement() {
                *feature = replacement;
            }
            quit |= feature.take_quit_request();
        }
        if quit {
            self.request_quit();
        }
        Ok(())
    }

    /// Close now, or show the feature whose running work needs a decision.
    fn request_quit(&mut self) {
        let state = |wanted| {
            self.features
                .iter()
                .position(|feature| feature.quit_state() == wanted)
        };
        if let Some(index) = state(QuitState::Confirm) {
            self.select(index);
            self.active_mut().confirm_quit();
        } else if state(QuitState::Finishing).is_none() {
            self.exit = true;
        }
    }

    /// Handle a termination signal: stop running work without asking.
    fn shutdown(&mut self) {
        for feature in &mut self.features {
            if feature.quit_state() == QuitState::Confirm {
                feature.shutdown();
            }
        }
        self.request_quit();
    }

    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let count = self.features.len();
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.request_quit();
                } else if self.active().has_modal() {
                    self.active_mut().key(key)?;
                } else {
                    match key.code {
                        KeyCode::Tab => self.select((self.selected + 1) % count),
                        KeyCode::BackTab => self.select((self.selected + count - 1) % count),
                        _ => self.active_mut().key(key)?,
                    }
                }
            }
            Event::Paste(text) => self.active_mut().paste(&text),
            Event::Mouse(event) => {
                if let Some(position) = mouse::left_click(event) {
                    if let Some(index) = self.tabs.item_at(position) {
                        if !self.active().has_modal() && index != self.selected {
                            self.select(index);
                        }
                    } else if self.body.contains(position) {
                        self.active_mut().click(position)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Render help-site screenshots of the workspace into `dir`.
#[cfg(feature = "screenshots")]
pub fn render_help_screenshots(dir: &std::path::Path) -> Result<()> {
    shots::render(dir)
}

/// Open the workspace on the Recording tab.
pub fn run() -> Result<()> {
    run_on(0, None, None)
}

/// Open the workspace on the Secrets tab, with the given or default connection.
pub fn run_secrets(connection: Option<String>) -> Result<()> {
    run_on(1, connection, None)
}

/// Open the workspace on the Notes tab, with the given or default connection.
pub fn run_notes(connection: Option<String>) -> Result<()> {
    run_on(2, None, connection)
}

fn run_on(
    selected: usize,
    secrets: Option<String>,
    notes_connection: Option<String>,
) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "The workspace requires an interactive terminal. Use `sensei --help` for CLI commands"
    );
    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = shutdown.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
        .context("Cannot install shutdown handler")?;
    // Declared before the terminal guard so the screen is restored before
    // features wait for their workers.
    crate::catalog::knowledge::start();
    let mut workspace = Workspace::new(vec![
        feature::deferred("Recording", || Ok(Box::new(RecordingTab::new()?))),
        Box::new(SecretsTab::new(secrets)),
        Box::new(NotesTab::new(notes_connection)),
        feature::deferred("Settings", settings::open),
    ]);
    workspace.select(selected);
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Workers catch panics and report them inside the workspace. Restoring
        // the terminal here would break its still-running event loop.
        if matches!(
            std::thread::current().name(),
            Some(capture::WORKER_NAME | secrets::WORKER_NAME | notes::WORKER_NAME)
        ) {
            return;
        }
        restore_terminal();
        previous_hook(info);
    }));
    let _guard = TerminalGuard;
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    // Without this, every line break in a paste would act as Enter. Legacy
    // Windows consoles do not support it.
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        workspace.tick()?;
        if shutdown.swap(false, Ordering::Relaxed) {
            workspace.shutdown();
        }
        if workspace.exit {
            break;
        }
        terminal.draw(|frame| draw(frame, &mut workspace))?;
        if event::poll(Duration::from_millis(100))? {
            workspace.event(event::read()?)?;
        }
    }
    Ok(())
}

/// Lay out the whole workspace: header bar, active feature, and footer.
fn draw(frame: &mut Frame, workspace: &mut Workspace) {
    workspace.tabs.clear();
    workspace.body = Rect::ZERO;
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        draw_too_small(frame, area);
        return;
    }
    let content_width = area.width.saturating_sub(4);
    let notice_height = workspace
        .active()
        .footer_notice()
        .map_or(0, |notice| notice.height(content_width));
    let [header, _, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(2 + notice_height),
    ])
    .areas(area);
    draw_header(frame, header, workspace);
    workspace.body = body.inner(Margin::new(2, 0));
    let body = workspace.body;
    workspace.active_mut().draw(frame, body);
    draw_footer(frame, footer, workspace.active());
}

fn draw_header(frame: &mut Frame, area: Rect, workspace: &mut Workspace) {
    let theme = theme();
    let block = Block::new()
        .borders(Borders::BOTTOM)
        .border_style(theme.border())
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut spans = vec![Span::styled(" sensei ", theme.brand()), Span::raw("   ")];
    let mut column = inner.x + spans.iter().map(|span| span.width() as u16).sum::<u16>();
    for (index, feature) in workspace.features.iter().enumerate() {
        if index > 0 {
            let divider = Span::styled("  ·  ", theme.muted());
            column += divider.width() as u16;
            spans.push(divider);
        }
        let tab = if index == workspace.selected {
            Span::styled(feature.title(), theme.title())
        } else {
            Span::styled(feature.title(), theme.muted())
        };
        let width = tab.width() as u16;
        workspace.tabs.push(
            Rect::new(column, inner.y, width, 1).intersection(inner),
            index,
        );
        column += width;
        spans.push(tab);
    }
    let tabs = Line::from(spans);
    let used = (tabs.width() as u16).saturating_add(2).min(inner.width);
    frame.render_widget(Paragraph::new(tabs), inner);
    let status_area = Rect {
        x: inner.x + used,
        width: inner.width - used,
        ..inner
    };
    frame.render_widget(
        Paragraph::new(header_status(workspace, usize::from(status_area.width)))
            .alignment(Alignment::Right),
        status_area,
    );
}

/// The selected feature's status, preceded by activity on other tabs. Activity
/// wins when both do not fit, so a running recording is never hidden.
fn header_status(workspace: &Workspace, columns: usize) -> Line<'static> {
    let mut status = workspace.active().status();
    let activity: Vec<Span> = workspace
        .features
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != workspace.selected)
        .filter_map(|(_, feature)| feature.activity())
        .flat_map(|line| {
            let style = line.style;
            line.spans
                .into_iter()
                .map(move |span| Span::styled(span.content, style.patch(span.style)))
                .chain([Span::raw("   ")])
        })
        .collect();
    if activity.is_empty() {
        return status;
    }
    let mut line = Line::from(activity);
    if line.width() + status.width() <= columns {
        let style = status.style;
        line.spans.extend(status.spans.drain(..).map(|span| {
            let style = style.patch(span.style);
            Span::styled(span.content, style)
        }));
    } else {
        line.spans.pop();
    }
    line
}

fn draw_footer(frame: &mut Frame, area: Rect, feature: &dyn Feature) {
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(theme().border())
        .padding(Padding::horizontal(2));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [notice_area, hints_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
    if let Some(notice) = feature.footer_notice() {
        frame.render_widget(
            Paragraph::new(notice.line()).wrap(Wrap { trim: false }),
            notice_area,
        );
    }
    let (hints, pinned) = feature.hints();
    frame.render_widget(
        Paragraph::new(widgets::hint_line(
            &hints,
            &pinned,
            usize::from(hints_area.width),
        )),
        hints_area,
    );
}

fn draw_too_small(frame: &mut Frame, area: Rect) {
    let theme = theme();
    let lines = vec![
        Line::styled("Terminal too small", theme.title()),
        Line::styled(
            format!(
                "{}×{} · Sensei needs at least {MIN_WIDTH}×{MIN_HEIGHT}",
                area.width, area.height
            ),
            theme.muted(),
        ),
        Line::styled("Resize the window, or press Ctrl+C to quit", theme.muted()),
    ];
    let rect = widgets::centered(area, area.width, lines.len() as u16);
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        rect,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::backend::TestBackend;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Instant,
    };

    fn screen(workspace: &mut Workspace, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, workspace)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn recording() -> (tempfile::TempDir, RecordingTab) {
        let dir = tempfile::tempdir().unwrap();
        let tab = RecordingTab::for_tests(
            Catalog::open_for_tests(&dir.path().join("sensei.db")).unwrap(),
        );
        (dir, tab)
    }

    fn render(width: u16, height: u16) -> String {
        let (_dir, tab) = recording();
        screen(&mut Workspace::new(vec![Box::new(tab)]), width, height)
    }

    fn press(workspace: &mut Workspace, code: KeyCode) {
        workspace
            .event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .unwrap();
        workspace.tick().unwrap();
    }

    /// A second tab that records what the workspace sends it.
    #[derive(Default)]
    struct Stub {
        seen: Rc<RefCell<String>>,
        quit: bool,
    }
    impl Feature for Stub {
        fn title(&self) -> &'static str {
            "Stub"
        }
        fn tick(&mut self) -> Result<()> {
            Ok(())
        }
        fn key(&mut self, key: KeyEvent) -> Result<()> {
            match key.code {
                KeyCode::Char('q') => self.quit = true,
                KeyCode::Char(ch) => self.seen.borrow_mut().push(ch),
                _ => {}
            }
            Ok(())
        }
        fn paste(&mut self, text: &str) {
            self.seen.borrow_mut().push_str(text);
        }
        fn has_modal(&self) -> bool {
            false
        }
        fn status(&self) -> Line<'static> {
            Line::raw("stub status")
        }
        fn hints(&self) -> (Vec<widgets::Hint>, Vec<widgets::Hint>) {
            (vec![("z", "stub")], vec![])
        }
        fn draw(&mut self, _: &mut Frame, _: Rect) {}
        fn take_quit_request(&mut self) -> bool {
            std::mem::take(&mut self.quit)
        }
    }

    fn until(workspace: &mut Workspace, done: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done(workspace) {
            assert!(Instant::now() < deadline, "workspace did not settle");
            workspace.tick().unwrap();
            std::thread::yield_now();
        }
    }

    #[test]
    fn tabs_route_input_and_quit_when_idle() {
        let (_dir, tab) = recording();
        let seen = Rc::new(RefCell::new(String::new()));
        let stub = Stub {
            seen: seen.clone(),
            quit: false,
        };
        let mut workspace = Workspace::new(vec![Box::new(tab), Box::new(stub)]);
        press(&mut workspace, KeyCode::Char('i'));
        // An open dialog keeps Tab, and pastes go to its field.
        press(&mut workspace, KeyCode::Tab);
        workspace
            .event(Event::Paste("/tmp/pasted.wav\n".into()))
            .unwrap();
        let import = screen(&mut workspace, 100, 30);
        assert!(import.contains("/tmp/pasted.wav"), "{import}");
        press(&mut workspace, KeyCode::Esc);
        press(&mut workspace, KeyCode::Tab);
        press(&mut workspace, KeyCode::Char('n'));
        workspace.event(Event::Paste("!".into())).unwrap();
        assert_eq!(*seen.borrow(), "n!");
        let stub = screen(&mut workspace, 100, 30);
        assert!(stub.contains("Recording  ·  Stub"), "{stub}");
        assert!(stub.contains("stub status") && stub.contains("z stub"));
        press(&mut workspace, KeyCode::BackTab);
        assert_eq!(workspace.selected, 0);
        press(&mut workspace, KeyCode::BackTab);
        press(&mut workspace, KeyCode::Char('q'));
        assert!(workspace.exit);
    }

    #[test]
    fn clicking_a_tab_respects_dialogs_and_hidden_layouts() {
        let (_dir, tab) = recording();
        let mut workspace = Workspace::new(vec![Box::new(tab), Box::<Stub>::default()]);
        let click_stub = |workspace: &mut Workspace, kind| {
            workspace
                .event(Event::Mouse(MouseEvent {
                    kind,
                    column: 27,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                }))
                .unwrap();
        };
        let left = MouseEventKind::Down(MouseButton::Left);

        press(&mut workspace, KeyCode::Char('i'));
        screen(&mut workspace, 100, 30);
        click_stub(&mut workspace, left);
        assert_eq!(workspace.selected, 0);
        assert!(workspace.active().has_modal());

        press(&mut workspace, KeyCode::Esc);
        screen(&mut workspace, 100, 30);
        click_stub(&mut workspace, MouseEventKind::Down(MouseButton::Right));
        assert_eq!(workspace.selected, 0);

        screen(&mut workspace, MIN_WIDTH - 1, MIN_HEIGHT);
        click_stub(&mut workspace, left);
        assert_eq!(workspace.selected, 0);

        screen(&mut workspace, 100, 30);
        click_stub(&mut workspace, left);
        assert_eq!(workspace.selected, 1);
    }

    #[test]
    fn recording_stays_visible_and_blocks_quitting_from_other_tabs() {
        let (_dir, mut tab) = recording();
        tab.record_for_tests();
        let mut workspace = Workspace::new(vec![Box::new(tab), Box::<Stub>::default()]);
        press(&mut workspace, KeyCode::Tab);
        until(&mut workspace, |workspace| {
            header_status(workspace, 80).to_string().contains("● REC")
        });
        for (width, both) in [(100, true), (MIN_WIDTH, false)] {
            let screen = screen(&mut workspace, width, 30);
            let header = screen.lines().next().unwrap();
            assert!(header.contains("● REC"), "{header}");
            assert_eq!(header.contains("stub status"), both, "{header}");
        }
        press(&mut workspace, KeyCode::Char('q'));
        assert!(!workspace.exit);
        assert_eq!(workspace.selected, 0);
        assert!(workspace.active().has_modal());
        press(&mut workspace, KeyCode::Char('n'));
        assert!(!workspace.active().has_modal());
        assert_eq!(workspace.active().quit_state(), QuitState::Confirm);
        press(&mut workspace, KeyCode::Char('q'));
        press(&mut workspace, KeyCode::Char('y'));
        until(&mut workspace, |workspace| workspace.exit);
        assert_eq!(workspace.active().quit_state(), QuitState::Ready);
    }

    #[test]
    fn termination_signal_saves_without_asking() {
        let (_dir, mut tab) = recording();
        tab.record_for_tests();
        let mut workspace = Workspace::new(vec![Box::new(tab), Box::<Stub>::default()]);
        workspace.selected = 1;
        workspace.shutdown();
        assert!(!workspace.exit);
        assert_eq!(workspace.selected, 1);
        until(&mut workspace, |workspace| workspace.exit);
        assert_eq!(workspace.selected, 1);
    }

    #[test]
    fn a_feature_that_cannot_open_does_not_block_the_others() {
        thread_local!(static FAIL: Cell<bool> = const { Cell::new(true) });
        let broken = feature::deferred("Broken", || {
            anyhow::ensure!(!FAIL.get(), "catalog key is missing");
            Ok(Box::<Stub>::default())
        });
        let mut workspace = Workspace::new(vec![broken, Box::<Stub>::default()]);
        workspace.select(0);
        workspace.tick().unwrap();
        let failed = screen(&mut workspace, 80, 24);
        assert!(failed.contains("✗ Broken cannot be opened"), "{failed}");
        assert!(failed.contains("catalog key is missing"), "{failed}");
        press(&mut workspace, KeyCode::Tab);
        assert_eq!(workspace.active().title(), "Stub");
        press(&mut workspace, KeyCode::Tab);
        press(&mut workspace, KeyCode::Char('r'));
        assert_eq!(workspace.active().title(), "Broken");
        FAIL.set(false);
        press(&mut workspace, KeyCode::Char('r'));
        assert_eq!(workspace.active().title(), "Stub");
    }

    #[test]
    fn workspace_frame_has_header_body_and_footer() {
        let screen = render(100, 30);
        let rows: Vec<&str> = screen.lines().collect();
        assert!(rows[0].contains(" sensei ") && rows[0].contains("Recording"));
        assert!(rows[0].trim_end().ends_with("0 recordings"));
        assert!(screen.contains("No recordings yet"));
        let last = rows.last().unwrap();
        assert!(
            last.contains("n new recording") && last.contains("? help"),
            "{last}"
        );
        assert!(last.contains("q quit"));
    }

    #[test]
    fn errors_use_the_footer_and_successes_use_a_toast() {
        let rows = |tone, text| {
            let (_dir, mut tab) = recording();
            tab.notify_for_tests(tone, text);
            let mut workspace = Workspace::new(vec![Box::new(tab)]);
            screen(&mut workspace, 100, 30)
                .lines()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let failed = rows(widgets::Tone::Error, "Import failed");
        assert!(
            failed[failed.len() - 2].contains("✗ ERROR  Import failed"),
            "{failed:#?}"
        );
        let rows = rows(widgets::Tone::Success, "Metadata saved");
        assert!(!rows[rows.len() - 2].contains("Metadata saved"));
        let toast = rows
            .iter()
            .position(|row| row.contains("✓ Metadata saved"))
            .unwrap();
        assert!(toast < rows.len() - 3, "toast should sit above the footer");
    }

    #[test]
    fn small_terminals_get_a_resize_message() {
        for (width, height) in [(1, 1), (59, 30), (100, 15), (59, 15)] {
            let screen = render(width, height);
            if width >= 20 {
                assert!(screen.contains("Terminal too small"), "{screen}");
            }
        }
        assert!(!render(MIN_WIDTH, MIN_HEIGHT).contains("Terminal too small"));
    }
}
