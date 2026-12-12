//! Prompts for commands run outside the workspace, in the same style. They
//! draw on a temporary screen through stderr, because stdout may be piped and
//! must carry only a command's result.

use super::{
    editor::TextField,
    mouse::{ListHit, left_click},
    theme::theme,
    widgets::{self, Hint, heading, printable, truncate},
};
use crate::process::Cancelled;
use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    TerminalOptions, Viewport,
    backend::ClearType,
    prelude::*,
    widgets::{Block, Borders, List, ListItem, ListState, Padding, Paragraph, Wrap},
};
use std::io::{self, IsTerminal};
use zeroize::Zeroizing;

/// Choose one of `options`, returning its index.
pub fn choose(title: &str, options: &[String]) -> Result<usize> {
    Ok(run(&mut Picker::new(title, options))?[0])
}

pub(crate) fn choose_many(title: &str, options: &[String]) -> Result<Vec<usize>> {
    run(&mut Picker::multiple(title, options))
}

/// Ask for a line of text. An empty answer means `default`.
pub fn line(title: &str, default: &str) -> Result<String> {
    run(&mut LineInput {
        title: title.into(),
        default: default.into(),
        value: TextField::default(),
    })
}

/// Ask for text that is hidden unless the user chooses to show it.
pub fn secret(title: &str) -> Result<Zeroizing<String>> {
    run(&mut SecretInput {
        title: title.into(),
        value: TextField::default(),
        shown: false,
        problem: None,
    })
}

/// Ask for one token inline, leaving the rest of the terminal in place.
/// A line break in `title` separates the heading from a short explanation.
/// A second line break is a URL for how to create the token.
pub fn token(title: &str) -> Result<Zeroizing<String>> {
    let mut parts = title.splitn(3, '\n');
    let title = parts.next().unwrap_or(title);
    let detail = parts.next().unwrap_or("");
    let link = parts.next().unwrap_or("").trim();
    let mut prompt = TokenPrompt {
        title: title.to_string(),
        detail: detail.to_string(),
        link: link.to_string(),
        value: TextField::default(),
        shown: false,
        problem: None,
        settled: None,
        banner: false,
    };
    // An inline view asks the terminal for the cursor position by writing to
    // stdout, which would put the query into a redirected result.
    if !io::stdout().is_terminal() {
        return run(&mut FullScreen(&mut prompt));
    }
    let (columns, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    // A narrow or very short terminal would clip the URL, so print the whole
    // link above the prompt where it can be copied and opened.
    if link_needs_banner(columns, rows, &prompt.link) {
        use std::io::Write;
        write!(
            io::stderr(),
            "{}",
            link_banner(&prompt.link, theme().plain())
        )?;
        io::stderr().flush()?;
        prompt.banner = true;
    }
    let height = rows.clamp(3, 10);
    let _guard = InlineGuard;
    enable_raw_mode()?;
    execute!(io::stderr(), EnableBracketedPaste)?;
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(io::stderr()),
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )?;
    loop {
        terminal.draw(|frame| prompt.draw(frame, frame.area()))?;
        let event = event::read()?;
        if let Event::Resize(columns, rows) = event {
            reveal_link(&mut terminal, &mut prompt, columns, rows)?;
        }
        match handle(&mut prompt, event) {
            Ok(Some(answer)) => {
                prompt.finish(true);
                terminal.draw(|frame| prompt.draw(frame, frame.area()))?;
                // The viewport is several rows. Leave the cursor at the left of
                // the next line so the following message is not printed inside it.
                park_cursor(&mut terminal)?;
                return Ok(answer);
            }
            Ok(None) => {}
            Err(error) => {
                prompt.finish(false);
                terminal.draw(|frame| prompt.draw(frame, frame.area()))?;
                park_cursor(&mut terminal)?;
                return Err(error);
            }
        }
    }
}

/// After a resize that would cut off the link, print the whole link above the
/// inline prompt, once.
fn reveal_link<B: Backend>(
    terminal: &mut Terminal<B>,
    prompt: &mut TokenPrompt,
    columns: u16,
    rows: u16,
) -> io::Result<()> {
    if prompt.banner || !link_needs_banner(columns, rows, &prompt.link) {
        return Ok(());
    }
    prompt.banner = true;
    let mut lines = vec![Line::raw("How to create this token")];
    lines.extend(
        split_rows(&prompt.link, columns)
            .into_iter()
            .map(|row| Line::styled(row, theme().link())),
    );
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    terminal.insert_before(height, |buffer| {
        Paragraph::new(lines).render(buffer.area, buffer);
    })
}

/// `text` cut into rows at most `columns` wide.
fn split_rows(text: &str, columns: u16) -> Vec<String> {
    let columns = usize::from(columns.max(1));
    let mut rows = vec![String::new()];
    let mut used = 0;
    for ch in text.chars() {
        let size = widgets::width(ch.encode_utf8(&mut [0; 4]));
        if used + size > columns && used > 0 {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().expect("rows is never empty").push(ch);
        used += size;
    }
    rows
}

/// Drop the rest of the inline viewport and sit at column 0 on the next line.
fn park_cursor<B: Backend>(terminal: &mut Terminal<B>) -> io::Result<()> {
    let top = terminal.get_frame().area().y;
    let rows = terminal.size()?.height;
    let below = top.saturating_add(1);
    if below < rows {
        terminal.set_cursor_position(Position::new(0, below))?;
        terminal
            .backend_mut()
            .clear_region(ClearType::AfterCursor)?;
        terminal.set_cursor_position(Position::new(0, below))?;
    } else if rows > 0 {
        terminal.set_cursor_position(Position::new(0, top))?;
        terminal.backend_mut().append_lines(1)?;
        terminal.set_cursor_position(Position::new(0, rows.saturating_sub(1)))?;
    }
    Ok(())
}

struct InlineGuard;

impl Drop for InlineGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stderr(), DisableBracketedPaste, crossterm::cursor::Show);
    }
}

trait Prompt {
    type Answer;
    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer>;
    fn paste(&mut self, text: &str);
    fn draw(&mut self, frame: &mut Frame, area: Rect);
    fn hints(&self) -> Vec<Hint>;
    fn section(&self) -> &str {
        "Secrets"
    }
    fn captures_mouse(&self) -> bool {
        false
    }
    fn click(&mut self, _position: Position) {}
    /// Whether `run` draws the Sensei header and hint footer around it.
    fn framed(&self) -> bool {
        true
    }
}

/// The token prompt on the temporary full screen, without the workspace frame
/// `run` draws around other prompts. The prompt draws its own.
struct FullScreen<'a>(&'a mut TokenPrompt);

impl Prompt for FullScreen<'_> {
    type Answer = Zeroizing<String>;
    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer> {
        self.0.key(key)
    }
    fn paste(&mut self, text: &str) {
        self.0.paste(text);
    }
    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.0.draw(frame, area);
    }
    fn hints(&self) -> Vec<Hint> {
        self.0.hints()
    }
    fn framed(&self) -> bool {
        false
    }
}

struct Screen {
    mouse: bool,
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stderr(), DisableBracketedPaste);
        if self.mouse {
            let _ = execute!(io::stderr(), DisableMouseCapture);
        }
        let _ = execute!(io::stderr(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

fn run<P: Prompt>(prompt: &mut P) -> Result<P::Answer> {
    let screen = Screen {
        mouse: prompt.captures_mouse(),
    };
    enable_raw_mode()?;
    execute!(io::stderr(), EnterAlternateScreen)?;
    let _ = execute!(io::stderr(), EnableBracketedPaste);
    if screen.mouse {
        let _ = execute!(io::stderr(), EnableMouseCapture);
    }
    // Only the full screen is usable here: an inline view asks the terminal
    // for the cursor position by writing to stdout.
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stderr()))?;
    loop {
        terminal.draw(|frame| draw(frame, prompt))?;
        if let Some(answer) = handle(prompt, event::read()?)? {
            return Ok(answer);
        }
    }
}

fn handle<P: Prompt>(prompt: &mut P, event: Event) -> Result<Option<P::Answer>> {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            let interrupt =
                key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
            if interrupt || key.code == KeyCode::Esc {
                return Err(Cancelled.into());
            }
            Ok(prompt.key(key))
        }
        Event::Paste(text) => {
            prompt.paste(&text);
            Ok(None)
        }
        Event::Mouse(event) => {
            if let Some(position) = left_click(event) {
                prompt.click(position);
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn draw<P: Prompt>(frame: &mut Frame, prompt: &mut P) {
    if !prompt.framed() {
        prompt.draw(frame, frame.area());
        return;
    }
    let theme = theme();
    let [header, _, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .areas(frame.area());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" sensei ", theme.brand()),
            Span::raw("   "),
            Span::styled(prompt.section(), theme.title()),
        ]))
        .block(
            Block::new()
                .borders(Borders::BOTTOM)
                .border_style(theme.border())
                .padding(Padding::horizontal(1)),
        ),
        header,
    );
    prompt.draw(frame, body.inner(Margin::new(2, 0)));
    let columns = usize::from(footer.width.saturating_sub(4));
    frame.render_widget(
        Paragraph::new(widgets::hint_line(
            &prompt.hints(),
            &[("esc", "cancel")],
            columns,
        ))
        .block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(theme.border())
                .padding(Padding::horizontal(2)),
        ),
        footer,
    );
}

/// Draw the question, returning the area below it.
fn question(frame: &mut Frame, area: Rect, title: &str) -> Rect {
    let text = Paragraph::new(printable(title))
        .style(theme().title())
        .wrap(Wrap { trim: true });
    let height = (text.line_count(area.width) as u16).clamp(1, 4);
    let [head, _, rest] = Layout::vertical([
        Constraint::Length(height),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    frame.render_widget(text, head);
    rest
}

struct Picker<'a> {
    title: &'a str,
    options: &'a [String],
    checked: Option<Vec<bool>>,
    filter: TextField,
    /// Indexes of the options that match the filter.
    shown: Vec<usize>,
    selected: ListState,
    list_hit: ListHit,
}

impl<'a> Picker<'a> {
    fn new(title: &'a str, options: &'a [String]) -> Self {
        let mut picker = Self {
            title,
            options,
            checked: None,
            filter: TextField::default(),
            shown: vec![],
            selected: ListState::default(),
            list_hit: ListHit::default(),
        };
        picker.refresh();
        picker
    }

    fn multiple(title: &'a str, options: &'a [String]) -> Self {
        Self {
            checked: Some(vec![false; options.len()]),
            ..Self::new(title, options)
        }
    }

    fn toggle(&mut self) {
        if let (Some(checked), Some(row)) = (&mut self.checked, self.selected.selected()) {
            let index = self.shown[row];
            checked[index] = !checked[index];
        }
    }

    /// Show options containing every word of the filter.
    fn refresh(&mut self) {
        let filter = self.filter.to_lowercase();
        self.shown = (0..self.options.len())
            .filter(|index| {
                let option = self.options[*index].to_lowercase();
                filter.split_whitespace().all(|word| option.contains(word))
            })
            .collect();
        self.selected.select((!self.shown.is_empty()).then_some(0));
    }

    fn step(&mut self, delta: isize) {
        if let (Some(index), Some(last)) =
            (self.selected.selected(), self.shown.len().checked_sub(1))
        {
            self.selected
                .select(Some(index.saturating_add_signed(delta).min(last)));
        }
    }
}

impl Prompt for Picker<'_> {
    type Answer = Vec<usize>;

    fn section(&self) -> &str {
        if self.checked.is_some() {
            "Memory"
        } else {
            "Secrets"
        }
    }

    fn captures_mouse(&self) -> bool {
        true
    }

    fn click(&mut self, position: Position) {
        if let Some(index) = self.list_hit.item_at(position) {
            self.selected.select(Some(index));
            self.toggle();
        }
    }

    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer> {
        match key.code {
            KeyCode::Enter => {
                if let Some(checked) = &self.checked {
                    let indices: Vec<_> = checked
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &on)| on.then_some(i))
                        .collect();
                    return (!indices.is_empty()).then_some(indices);
                }
                return self
                    .selected
                    .selected()
                    .map(|index| vec![self.shown[index]]);
            }
            KeyCode::Char(' ') if self.checked.is_some() => self.toggle(),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-10),
            KeyCode::PageDown => self.step(10),
            KeyCode::Home => self.step(isize::MIN),
            KeyCode::End => self.step(isize::MAX),
            _ => {
                if self.filter.key(key) {
                    self.refresh();
                }
            }
        }
        None
    }

    fn paste(&mut self, text: &str) {
        self.filter.paste_line(text);
        self.refresh();
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let rest = question(frame, area, self.title);
        let [filter, head, _, list] = Layout::vertical([
            Constraint::Length(4),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(rest);
        widgets::input(
            frame,
            filter,
            "Filter",
            &self.filter,
            "Type to narrow the list",
            true,
        );
        frame.render_widget(Paragraph::new(heading("Choices", None)), head);
        let position = self.selected.selected().map_or(0, |index| index + 1);
        frame.render_widget(
            Paragraph::new(match &self.checked {
                Some(checked) => format!("{} selected", checked.iter().filter(|&&on| on).count()),
                None => format!("{position} of {}", self.shown.len()),
            })
            .style(theme.muted())
            .alignment(Alignment::Right),
            head,
        );
        if self.shown.is_empty() {
            self.list_hit.clear();
            frame.render_widget(
                Paragraph::new("Nothing matches the filter.").style(theme.muted()),
                list,
            );
            return;
        }
        let columns = usize::from(list.width.saturating_sub(2));
        let rows = self.shown.iter().enumerate().map(|(row, index)| {
            let active = Some(row) == self.selected.selected();
            let mut label = printable(&self.options[*index]);
            if let Some(checked) = &self.checked {
                label.insert_str(0, if checked[*index] { "[x] " } else { "[ ] " });
            }
            let text = truncate(&label, columns);
            Line::from(vec![
                widgets::selection_bar(active),
                if active {
                    Span::styled(text, theme.selected())
                } else {
                    Span::raw(text)
                },
            ])
        });
        let rows = rows.map(ListItem::new).collect();
        self.list_hit
            .render(frame, list, &mut self.selected, List::default(), rows);
    }

    fn hints(&self) -> Vec<Hint> {
        if self.checked.is_some() {
            return vec![
                ("Space", "toggle"),
                ("⏎", "confirm"),
                ("↑↓", "browse"),
                ("^U", "clear filter"),
            ];
        }
        vec![("⏎", "choose"), ("↑↓", "browse"), ("^U", "clear filter")]
    }
}

struct LineInput {
    title: String,
    default: String,
    value: TextField,
}

impl Prompt for LineInput {
    type Answer = String;

    fn key(&mut self, key: KeyEvent) -> Option<String> {
        if key.code == KeyCode::Enter {
            let value = self.value.trim();
            return Some(if value.is_empty() {
                self.default.clone()
            } else {
                value.into()
            });
        }
        self.value.key(key);
        None
    }

    fn paste(&mut self, text: &str) {
        self.value.paste_line(text);
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let rest = question(frame, area, &self.title);
        let label = "Answer";
        widgets::input(
            frame,
            rest,
            label,
            &self.value,
            &printable(&self.default),
            true,
        );
    }

    fn hints(&self) -> Vec<Hint> {
        vec![("⏎", "continue"), ("^U", "clear")]
    }
}

struct SecretInput {
    title: String,
    value: TextField,
    shown: bool,
    problem: Option<&'static str>,
}

impl Prompt for SecretInput {
    type Answer = Zeroizing<String>;

    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer> {
        self.problem = None;
        if key.code == KeyCode::Enter && key.modifiers.is_empty() {
            if self.value.is_empty() {
                self.problem = Some("Enter some text first");
                return None;
            }
            return Some(self.value.take());
        }
        if key.code == KeyCode::Char('t') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.shown = !self.shown;
        } else {
            self.value.key_multiline(key);
        }
        None
    }

    fn paste(&mut self, text: &str) {
        self.problem = self.value.paste_multiline(text).err();
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let rest = question(frame, area, &self.title);
        let [field, problem] =
            Layout::vertical([Constraint::Max(12), Constraint::Length(1)]).areas(rest);
        widgets::text_area(
            frame,
            field,
            if self.shown { "Text" } else { "Text (hidden)" },
            &self.value,
            "Type or paste",
            widgets::TextAreaStyle::Plain {
                masked: !self.shown,
            },
            true,
        );
        if let Some(text) = self.problem {
            frame.render_widget(
                Paragraph::new(format!("! {text}")).style(theme().warning()),
                problem,
            );
        }
    }

    fn hints(&self) -> Vec<Hint> {
        vec![
            ("⏎", "continue"),
            ("^T", if self.shown { "hide" } else { "show" }),
            ("^J", "new line"),
            ("^U", "clear"),
        ]
    }
}

struct TokenPrompt {
    title: String,
    detail: String,
    /// Instructions for creating the token. Empty when there is nothing to open.
    link: String,
    value: TextField,
    shown: bool,
    problem: Option<&'static str>,
    /// `None` while asking. `Some(true)` after the token is accepted.
    settled: Option<bool>,
    /// The whole link is printed above the prompt, so a cut-off link is left out.
    /// Otherwise a link too wide for one row is wrapped when there is room.
    banner: bool,
}

/// The URL needs its own line above the prompt when the prompt cannot show all of it.
fn link_needs_banner(columns: u16, rows: u16, url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    let height = rows.clamp(3, 10);
    height < 4 || usize::from(columns) < widgets::width(url)
}

/// A short label and the URL. With styling, the URL is an OSC 8 hyperlink.
fn link_banner(url: &str, plain: bool) -> String {
    if plain {
        format!("How to create this token\n{url}\n")
    } else {
        format!(
            "How to create this token\n\u{1b}[4m\u{1b}]8;;{url}\u{7}{url}\u{1b}]8;;\u{7}\u{1b}[24m\n"
        )
    }
}

impl TokenPrompt {
    fn finish(&mut self, accepted: bool) {
        self.value.clear();
        self.shown = false;
        self.problem = None;
        self.settled = Some(accepted);
    }

    fn render(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        if let Some(accepted) = self.settled {
            let (mark, text, style) = if accepted {
                ("✓", "Token entered", theme.success())
            } else {
                ("–", "Canceled", theme.muted())
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!(" {mark} "), style),
                    Span::raw(text),
                ])),
                area,
            );
            return;
        }
        if area.height < 10 || area.width < 36 {
            self.render_compact(frame, area);
            return;
        }
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" sensei ", theme.brand()),
                Span::raw("  "),
                Span::styled("Notes", theme.title()),
            ]))
            .block(
                Block::new()
                    .borders(Borders::BOTTOM)
                    .border_style(theme.border()),
            ),
            header,
        );
        let link_rows = self.link_rows(body.width, body.height.saturating_sub(6));
        let [title, detail, link, field, _] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(link_rows.len().max(1) as u16),
            Constraint::Length(4),
            Constraint::Min(0),
        ])
        .areas(body);
        let inset = Margin::new(1, 0);
        frame.render_widget(
            Paragraph::new(printable(&self.title)).style(theme.title()),
            title.inner(inset),
        );
        let explanation = if let Some(problem) = self.problem {
            Line::styled(format!("! {problem}"), theme.warning())
        } else {
            Line::styled(printable(&self.detail), theme.muted())
        };
        frame.render_widget(Paragraph::new(explanation), detail.inner(inset));
        frame.render_widget(Paragraph::new(self.link_lines(link_rows)), link);
        widgets::masked_input(
            frame,
            field.inner(inset),
            "Token",
            &self.value,
            "Paste the token",
            !self.shown,
            true,
        );
        let columns = usize::from(footer.width.saturating_sub(2));
        frame.render_widget(
            Paragraph::new(widgets::hint_line(
                &self.hints(),
                &[("esc", "cancel")],
                columns,
            ))
            .block(Block::new().padding(Padding::horizontal(1))),
            footer,
        );
    }

    /// The URL in rows of `columns`, or nothing when it cannot be shown whole in
    /// `rows`. A URL wider than a row is left out when the banner printed it.
    fn link_rows(&self, columns: u16, rows: u16) -> Vec<String> {
        if self.link.is_empty() || columns == 0 {
            return vec![];
        }
        let split = split_rows(&self.link, columns);
        if split.len() > usize::from(rows) || (split.len() > 1 && self.banner) {
            return vec![];
        }
        split
    }

    fn link_lines(&self, rows: Vec<String>) -> Vec<Line<'static>> {
        let style = theme().link();
        rows.into_iter()
            .map(|row| Line::styled(row, style))
            .collect()
    }

    fn render_compact(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        // Keep a row for the title, the field, and the hints.
        let link_rows = self.link_rows(area.width, area.height.saturating_sub(3));
        let [title, link, field, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(link_rows.len() as u16),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(area);
        let heading = if let Some(problem) = self.problem {
            Line::styled(format!("! {problem}"), theme.warning())
        } else {
            Line::styled(printable(&self.title), theme.title())
        };
        frame.render_widget(Paragraph::new(heading), title);
        frame.render_widget(Paragraph::new(self.link_lines(link_rows)), link);
        let [label, value] =
            Layout::horizontal([Constraint::Length(8), Constraint::Min(0)]).areas(field);
        frame.render_widget(Paragraph::new("Token").style(theme.key()), label);
        let columns = usize::from(value.width);
        let (text, cursor) = if self.value.is_empty() {
            (None, 0)
        } else if self.shown {
            let (text, cursor) = self.value.window(columns);
            (Some(text), cursor)
        } else {
            let (text, cursor) = self.value.masked_window(columns);
            (Some(text), cursor)
        };
        match text {
            None => frame.render_widget(
                Paragraph::new("Paste the token").style(theme.muted()),
                value,
            ),
            Some(text) => {
                frame.render_widget(Paragraph::new(text), value);
                if value.width > 0 && value.height > 0 {
                    let column = (cursor as u16).min(value.width - 1);
                    frame.set_cursor_position(ratatui::layout::Position::new(
                        value.x + column,
                        value.y,
                    ));
                }
            }
        }
        if footer.height > 0 {
            let columns = usize::from(footer.width);
            frame.render_widget(
                Paragraph::new(widgets::hint_line(
                    &self.hints(),
                    &[("esc", "cancel")],
                    columns,
                )),
                footer,
            );
        }
    }
}

impl Prompt for TokenPrompt {
    type Answer = Zeroizing<String>;

    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => {
                let text = self.value.trim();
                if text.is_empty() {
                    self.problem = Some("A token is required");
                    None
                } else {
                    Some(Zeroizing::new(text.to_string()))
                }
            }
            KeyCode::Char('t') if control => {
                self.shown = !self.shown;
                None
            }
            _ => {
                self.value.key(key);
                if !self.value.trim().is_empty() {
                    self.problem = None;
                }
                None
            }
        }
    }

    fn paste(&mut self, text: &str) {
        self.value.paste_line(text);
        if !self.value.trim().is_empty() {
            self.problem = None;
        }
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.render(frame, area);
    }

    fn hints(&self) -> Vec<Hint> {
        vec![
            ("⏎", "submit"),
            ("^T", if self.shown { "hide" } else { "show" }),
            ("^U", "clear"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn press<P: Prompt>(
        prompt: &mut P,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> Result<Option<P::Answer>> {
        handle(prompt, Event::Key(KeyEvent::new(code, modifiers)))
    }

    fn type_text<P: Prompt>(prompt: &mut P, text: &str) {
        for ch in text.chars() {
            assert!(
                press(prompt, KeyCode::Char(ch), KeyModifiers::NONE)
                    .unwrap()
                    .is_none()
            );
        }
    }

    fn enter<P: Prompt>(prompt: &mut P) -> Option<P::Answer> {
        press(prompt, KeyCode::Enter, KeyModifiers::NONE).unwrap()
    }

    fn screen<P: Prompt>(prompt: &mut P, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, prompt)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn multiple_picker_keeps_checks_across_filters() {
        let options = ["Alpha", "Beta", "Gamma"].map(String::from);
        let mut picker = Picker::multiple("Agents", &options);
        assert_eq!(enter(&mut picker), None);
        type_text(&mut picker, " ");
        assert!(screen(&mut picker, 60, 20).contains("[x] Alpha"));
        type_text(&mut picker, "gam ");
        assert_eq!(enter(&mut picker), Some(vec![0, 2]));
        type_text(&mut picker, " ");
        assert_eq!(enter(&mut picker), Some(vec![0]));
    }

    #[test]
    fn picker_filters_and_returns_the_original_position() {
        let options = ["Alpha env", "Beta env", "Gamma\u{1b}[31m key"].map(String::from);
        let mut picker = Picker::new("Choose an item", &options);
        press(&mut picker, KeyCode::Down, KeyModifiers::NONE).unwrap();
        let shown = screen(&mut picker, 60, 20);
        assert!(
            shown.contains("▌ Beta env") && shown.contains("2 of 3"),
            "{shown}"
        );
        assert_eq!(enter(&mut picker), Some(vec![1]));
        type_text(&mut picker, "KEY gam");
        assert!(screen(&mut picker, 60, 20).contains("1 of 1"));
        assert_eq!(enter(&mut picker), Some(vec![2]));
        type_text(&mut picker, "zzz");
        assert!(screen(&mut picker, 60, 20).contains("Nothing matches"));
        assert_eq!(enter(&mut picker), None);
        press(&mut picker, KeyCode::Char('u'), KeyModifiers::CONTROL).unwrap();
        press(&mut picker, KeyCode::End, KeyModifiers::NONE).unwrap();
        press(&mut picker, KeyCode::Down, KeyModifiers::NONE).unwrap();
        assert_eq!(enter(&mut picker), Some(vec![2]));
    }

    #[test]
    fn line_input_uses_the_default_when_empty() {
        let mut input = LineInput {
            title: "Save file to".into(),
            default: "./.env".into(),
            value: TextField::default(),
        };
        assert!(screen(&mut input, 60, 20).contains("./.env"));
        assert_eq!(enter(&mut input).unwrap(), "./.env");
        handle(&mut input, Event::Paste("/tmp/x\n".into())).unwrap();
        assert_eq!(enter(&mut input).unwrap(), "/tmp/x");
    }

    #[test]
    fn secret_input_stays_hidden_until_asked() {
        let mut input = SecretInput {
            title: "Text to store".into(),
            value: TextField::default(),
            shown: false,
            problem: None,
        };
        assert!(enter(&mut input).is_none());
        assert!(screen(&mut input, 60, 20).contains("Enter some text"));
        type_text(&mut input, "hunter2");
        press(&mut input, KeyCode::Char('j'), KeyModifiers::CONTROL).unwrap();
        handle(&mut input, Event::Paste("line two\r".into())).unwrap();
        assert!(!screen(&mut input, 60, 20).contains("hunter2"));
        press(&mut input, KeyCode::Char('t'), KeyModifiers::CONTROL).unwrap();
        assert!(screen(&mut input, 60, 20).contains("hunter2"));
        assert_eq!(*enter(&mut input).unwrap(), "hunter2\nline two\n");
    }

    #[test]
    fn prompts_cancel_and_survive_small_screens() {
        let options = ["a".to_string()];
        for (code, modifiers) in [
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let result = press(&mut Picker::new("?", &options), code, modifiers);
            assert!(result.err().unwrap().is::<Cancelled>());
        }
        for (width, height) in [(1, 1), (10, 4), (20, 8), (200, 60)] {
            screen(
                &mut Picker::new(&"long ".repeat(50), &options),
                width,
                height,
            );
            screen(
                &mut SecretInput {
                    title: "t".into(),
                    value: "项目".repeat(200).into(),
                    shown: true,
                    problem: Some("x"),
                },
                width,
                height,
            );
            token_screen(&mut token_prompt(), width, height);
        }
    }

    fn token_prompt() -> TokenPrompt {
        TokenPrompt {
            title: "Notion integration token".into(),
            detail: "Create one, then paste it here. It is saved in the encrypted catalog.".into(),
            link:
                "https://developers.notion.com/guides/connections-and-tokens/internal-connections"
                    .into(),
            value: TextField::default(),
            shown: false,
            problem: None,
            settled: None,
            banner: false,
        }
    }

    fn token_screen(prompt: &mut TokenPrompt, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| prompt.draw(frame, frame.area()))
            .unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn token_prompt_stays_hidden_until_asked_and_submits_one_line() {
        let mut prompt = token_prompt();
        assert!(enter(&mut prompt).is_none());
        assert!(token_screen(&mut prompt, 80, 12).contains("A token is required"));
        type_text(&mut prompt, "ntn_secret");
        let hidden = token_screen(&mut prompt, 80, 12);
        assert!(hidden.contains("Notes"), "{hidden}");
        assert!(
            hidden.contains(
                "https://developers.notion.com/guides/connections-and-tokens/internal-connections"
            ),
            "{hidden}"
        );
        assert!(hidden.contains("encrypted catalog"), "{hidden}");
        assert!(hidden.contains('•'), "{hidden}");
        assert!(!hidden.contains("ntn_secret"), "{hidden}");
        press(&mut prompt, KeyCode::Char('t'), KeyModifiers::CONTROL).unwrap();
        assert!(token_screen(&mut prompt, 80, 12).contains("ntn_secret"));
        press(&mut prompt, KeyCode::Char('t'), KeyModifiers::CONTROL).unwrap();
        handle(&mut prompt, Event::Paste("  extra\n".into())).unwrap();
        let narrow = token_screen(&mut prompt, 40, 4);
        assert!(!narrow.contains("ntn_secret"), "{narrow}");
        assert_eq!(*enter(&mut prompt).unwrap(), "ntn_secret  extra");
        prompt.finish(true);
        assert!(token_screen(&mut prompt, 80, 12).contains("Token entered"));
        assert!(!token_screen(&mut prompt, 80, 12).contains("ntn_secret"));
    }

    #[test]
    fn leaving_the_token_prompt_puts_the_cursor_under_the_status_line() {
        let mut terminal = Terminal::with_options(
            TestBackend::new(80, 24),
            TerminalOptions {
                viewport: Viewport::Inline(10),
            },
        )
        .unwrap();
        let mut prompt = token_prompt();
        prompt.value = "ntn_secret".into();
        prompt.shown = true;
        terminal
            .draw(|frame| {
                let area = frame.area();
                // A revealed token leaves the cursor mid-line, which is where
                // the next message was being printed.
                prompt.draw(frame, area);
                frame.set_cursor_position(Position::new(20, area.y + 6));
            })
            .unwrap();
        prompt.finish(true);
        terminal
            .draw(|frame| prompt.draw(frame, frame.area()))
            .unwrap();
        let top = terminal.get_frame().area().y;
        park_cursor(&mut terminal).unwrap();
        let pos = terminal.get_cursor_position().unwrap();
        assert_eq!((pos.x, pos.y), (0, top + 1));
        let screen = terminal.backend().to_string();
        assert!(screen.contains("Token entered"), "{screen}");
        assert!(!screen.contains("ntn_secret"), "{screen}");
    }

    #[test]
    fn token_link_is_shown_whole_or_printed_in_full_when_it_would_be_cut() {
        let url =
            "https://developers.notion.com/guides/connections-and-tokens/internal-connections";
        assert!(!link_needs_banner(80, 24, url));
        assert!(link_needs_banner(79, 24, url));
        assert!(link_needs_banner(120, 3, url));
        assert!(!link_needs_banner(40, 12, ""));
        let linked = link_banner(url, false);
        assert!(linked.contains(url), "{linked}");
        assert!(linked.contains("\u{1b}]8;;"), "{linked}");
        let plain = link_banner(url, true);
        assert!(plain.contains(url), "{plain}");
        assert!(!plain.contains('\u{1b}'), "{plain}");
        // Printed above, so a cut-off copy is left out.
        let mut printed = token_prompt();
        printed.banner = true;
        let narrow = token_screen(&mut printed, 40, 12);
        assert!(!narrow.contains("developers.notion.com"), "{narrow}");
        // Not printed, so the whole link is wrapped where there is room.
        for (width, height) in [(40, 12), (30, 6)] {
            let narrow = token_screen(&mut token_prompt(), width, height);
            for row in split_rows(url, width) {
                assert!(
                    narrow.contains(&row),
                    "{row:?} missing at {width}x{height}\n{narrow}"
                );
            }
        }
    }

    #[test]
    fn narrowing_the_terminal_prints_the_link_above_the_inline_prompt_once() {
        let url =
            "https://developers.notion.com/guides/connections-and-tokens/internal-connections";
        let mut terminal = Terminal::with_options(
            TestBackend::new(40, 24),
            TerminalOptions {
                viewport: Viewport::Inline(10),
            },
        )
        .unwrap();
        let mut prompt = token_prompt();
        reveal_link(&mut terminal, &mut prompt, 120, 24).unwrap();
        assert!(!prompt.banner);
        reveal_link(&mut terminal, &mut prompt, 40, 24).unwrap();
        assert!(prompt.banner);
        let screen = terminal.backend().to_string();
        assert!(screen.contains("How to create this token"), "{screen}");
        for row in split_rows(url, 40) {
            assert!(screen.contains(&row), "{row:?}\n{screen}");
        }
        reveal_link(&mut terminal, &mut prompt, 30, 24).unwrap();
        let again = terminal.backend().to_string();
        assert_eq!(again.matches("How to create").count(), 1, "{again}");
    }
}
