mod capture;
mod recording;
mod theme;
mod widgets;

use anyhow::{Context, Result, ensure};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Padding, Paragraph, Wrap},
};
use recording::RecordingTab;
use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use theme::theme;

const FEATURES: [&str; 1] = ["Recording"];
const MIN_WIDTH: u16 = 60;
const MIN_HEIGHT: u16 = 16;

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

pub fn run() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "The workspace requires an interactive terminal. Use `sensei --help` for CLI commands"
    );
    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = shutdown.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
        .context("Cannot install shutdown handler")?;
    let mut recording = RecordingTab::new()?;
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The capture worker catches panics and reports them inside the workspace.
        // Restoring the terminal here would break its still-running event loop.
        if std::thread::current().name() == Some(capture::WORKER_NAME) {
            return;
        }
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
        previous_hook(info);
    }));
    let _guard = TerminalGuard;
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut selected_tab = 0;
    loop {
        recording.tick()?;
        if shutdown.swap(false, Ordering::Relaxed) {
            recording.shutdown();
        }
        if recording.should_exit() {
            break;
        }
        terminal.draw(|frame| draw(frame, &mut recording, selected_tab))?;
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        recording.request_quit();
                    } else if !recording.has_modal()
                        && matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
                    {
                        selected_tab = match key.code {
                            KeyCode::BackTab => {
                                (selected_tab + FEATURES.len() - 1) % FEATURES.len()
                            }
                            _ => (selected_tab + 1) % FEATURES.len(),
                        };
                    } else {
                        recording.key(key)?;
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}

/// Lay out the whole workspace: header bar, active feature, and footer.
fn draw(frame: &mut Frame, recording: &mut RecordingTab, selected_tab: usize) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        draw_too_small(frame, area);
        return;
    }
    let content_width = area.width.saturating_sub(4);
    let notice_height = recording
        .notice()
        .filter(|notice| !notice.is_toast())
        .map_or(0, |notice| notice.height(content_width));
    let [header, _, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(2 + notice_height),
    ])
    .areas(area);
    draw_header(frame, header, recording, selected_tab);
    recording.draw(frame, body.inner(Margin::new(2, 0)));
    draw_footer(frame, footer, recording);
}

fn draw_header(frame: &mut Frame, area: Rect, recording: &RecordingTab, selected_tab: usize) {
    let theme = theme();
    let block = Block::new()
        .borders(Borders::BOTTOM)
        .border_style(theme.border())
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut spans = vec![Span::styled(" sensei ", theme.brand()), Span::raw("   ")];
    for (index, feature) in FEATURES.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ·  ", theme.muted()));
        }
        spans.push(if index == selected_tab {
            Span::styled(*feature, theme.title())
        } else {
            Span::styled(*feature, theme.muted())
        });
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
    frame.render_widget(
        Paragraph::new(recording.status()).alignment(Alignment::Right),
        inner,
    );
}

fn draw_footer(frame: &mut Frame, area: Rect, recording: &RecordingTab) {
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(theme().border())
        .padding(Padding::horizontal(2));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [notice_area, hints_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
    if let Some(notice) = recording.notice().filter(|notice| !notice.is_toast()) {
        frame.render_widget(
            Paragraph::new(notice.line()).wrap(Wrap { trim: false }),
            notice_area,
        );
    }
    let (hints, pinned) = recording.hints();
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
    use ratatui::backend::TestBackend;

    fn render(width: u16, height: u16) -> String {
        let dir = tempfile::tempdir().unwrap();
        let mut tab =
            RecordingTab::for_tests(Catalog::open(&dir.path().join("sensei.db")).unwrap());
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, &mut tab, 0)).unwrap();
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
        let dir = tempfile::tempdir().unwrap();
        let mut tab =
            RecordingTab::for_tests(Catalog::open(&dir.path().join("sensei.db")).unwrap());
        let screen = |tab: &mut RecordingTab| {
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal.draw(|frame| draw(frame, tab, 0)).unwrap();
            let buffer = terminal.backend().buffer();
            (0..30)
                .map(|y| {
                    (0..100)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        tab.notify_for_tests(widgets::Tone::Error, "Import failed");
        let rows = screen(&mut tab);
        assert!(
            rows[rows.len() - 2].contains("✗ ERROR  Import failed"),
            "{rows:#?}"
        );
        tab.notify_for_tests(widgets::Tone::Success, "Metadata saved");
        let rows = screen(&mut tab);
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
