//! Prompts for commands run outside the workspace, in the same style. They
//! draw on a temporary screen through stderr, because stdout may be piped and
//! must carry only a command's result.

use super::{
    theme::theme,
    widgets::{self, Hint, heading, printable, truncate},
};
use crate::secrets::Cancelled;
use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, List, ListState, Padding, Paragraph, Wrap},
};
use std::io;
use zeroize::Zeroizing;

/// Choose one of `options`, returning its index.
pub fn choose(title: &str, options: &[String]) -> Result<usize> {
    run(&mut Picker::new(title, options))
}

/// Ask for a line of text. An empty answer means `default`.
pub fn line(title: &str, default: &str) -> Result<String> {
    run(&mut LineInput {
        title: title.into(),
        default: default.into(),
        value: String::new(),
    })
}

/// Ask for text that is hidden unless the user chooses to show it.
pub fn secret(title: &str) -> Result<Zeroizing<String>> {
    run(&mut SecretInput {
        title: title.into(),
        value: Zeroizing::default(),
        shown: false,
        problem: None,
    })
}

trait Prompt {
    type Answer;
    fn key(&mut self, key: KeyEvent) -> Option<Self::Answer>;
    fn paste(&mut self, text: &str);
    fn draw(&mut self, frame: &mut Frame, area: Rect);
    fn hints(&self) -> Vec<Hint>;
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stderr(), DisableBracketedPaste);
        let _ = execute!(io::stderr(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

fn run<P: Prompt>(prompt: &mut P) -> Result<P::Answer> {
    let _screen = Screen;
    enable_raw_mode()?;
    execute!(io::stderr(), EnterAlternateScreen)?;
    let _ = execute!(io::stderr(), EnableBracketedPaste);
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
        _ => Ok(None),
    }
}

fn draw<P: Prompt>(frame: &mut Frame, prompt: &mut P) {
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
            Span::styled("Secrets", theme.title()),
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
    filter: String,
    /// Indexes of the options that match the filter.
    shown: Vec<usize>,
    selected: ListState,
}

impl<'a> Picker<'a> {
    fn new(title: &'a str, options: &'a [String]) -> Self {
        let mut picker = Self {
            title,
            options,
            filter: String::new(),
            shown: vec![],
            selected: ListState::default(),
        };
        picker.refresh();
        picker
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
    type Answer = usize;

    fn key(&mut self, key: KeyEvent) -> Option<usize> {
        match key.code {
            KeyCode::Enter => return self.selected.selected().map(|index| self.shown[index]),
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-10),
            KeyCode::PageDown => self.step(10),
            KeyCode::Home => self.step(isize::MIN),
            KeyCode::End => self.step(isize::MAX),
            _ => {
                let before = self.filter.clone();
                widgets::edit_text(&mut self.filter, key);
                if self.filter != before {
                    self.refresh();
                }
            }
        }
        None
    }

    fn paste(&mut self, text: &str) {
        widgets::paste_line(&mut self.filter, text);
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
            Paragraph::new(format!("{position} of {}", self.shown.len()))
                .style(theme.muted())
                .alignment(Alignment::Right),
            head,
        );
        if self.shown.is_empty() {
            frame.render_widget(
                Paragraph::new("Nothing matches the filter.").style(theme.muted()),
                list,
            );
            return;
        }
        let columns = usize::from(list.width.saturating_sub(2));
        let rows = self.shown.iter().enumerate().map(|(row, index)| {
            let active = Some(row) == self.selected.selected();
            let text = truncate(&printable(&self.options[*index]), columns);
            Line::from(vec![
                widgets::selection_bar(active),
                if active {
                    Span::styled(text, theme.selected())
                } else {
                    Span::raw(text)
                },
            ])
        });
        frame.render_stateful_widget(List::new(rows), list, &mut self.selected);
    }

    fn hints(&self) -> Vec<Hint> {
        vec![("⏎", "choose"), ("↑↓", "browse"), ("^U", "clear filter")]
    }
}

struct LineInput {
    title: String,
    default: String,
    value: String,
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
        widgets::edit_text(&mut self.value, key);
        None
    }

    fn paste(&mut self, text: &str) {
        widgets::paste_line(&mut self.value, text);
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
    value: Zeroizing<String>,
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
            return Some(std::mem::take(&mut self.value));
        }
        if key.code == KeyCode::Char('t') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.shown = !self.shown;
        } else {
            widgets::edit_multiline(&mut self.value, key);
        }
        None
    }

    fn paste(&mut self, text: &str) {
        self.problem = widgets::paste_multiline(&mut self.value, text).err();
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
            !self.shown,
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
    fn picker_filters_and_returns_the_original_position() {
        let options = ["Alpha env", "Beta env", "Gamma\u{1b}[31m key"].map(String::from);
        let mut picker = Picker::new("Choose an item", &options);
        press(&mut picker, KeyCode::Down, KeyModifiers::NONE).unwrap();
        let shown = screen(&mut picker, 60, 20);
        assert!(
            shown.contains("▌ Beta env") && shown.contains("2 of 3"),
            "{shown}"
        );
        assert_eq!(enter(&mut picker), Some(1));
        type_text(&mut picker, "KEY gam");
        assert!(screen(&mut picker, 60, 20).contains("1 of 1"));
        assert_eq!(enter(&mut picker), Some(2));
        type_text(&mut picker, "zzz");
        assert!(screen(&mut picker, 60, 20).contains("Nothing matches"));
        assert_eq!(enter(&mut picker), None);
        press(&mut picker, KeyCode::Char('u'), KeyModifiers::CONTROL).unwrap();
        press(&mut picker, KeyCode::End, KeyModifiers::NONE).unwrap();
        press(&mut picker, KeyCode::Down, KeyModifiers::NONE).unwrap();
        assert_eq!(enter(&mut picker), Some(2));
    }

    #[test]
    fn line_input_uses_the_default_when_empty() {
        let mut input = LineInput {
            title: "Save file to".into(),
            default: "./.env".into(),
            value: String::new(),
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
            value: Zeroizing::default(),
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
                    value: Zeroizing::new("项目".repeat(200)),
                    shown: true,
                    problem: Some("x"),
                },
                width,
                height,
            );
        }
    }
}
