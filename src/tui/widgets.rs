use super::theme::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    prelude::*,
    widgets::{
        Block, BorderType, Borders, Clear, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
        ScrollbarState, Wrap,
    },
};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

impl Tone {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Info => "•",
            Self::Success => "✓",
            Self::Warning => "!",
            Self::Error => "✗",
        }
    }
    pub fn style(self) -> Style {
        let theme = theme();
        match self {
            Self::Info => theme.accent(),
            Self::Success => theme.success(),
            Self::Warning => theme.warning(),
            Self::Error => theme.error(),
        }
    }
}

/// How long a success or info toast stays on screen.
pub const TOAST_TTL: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
pub struct Notice {
    pub tone: Tone,
    pub text: String,
    pub shown: Instant,
}

impl Notice {
    pub fn new(tone: Tone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: text.into(),
            shown: Instant::now(),
        }
    }

    /// Success and info notices are transient toasts; warnings and errors
    /// stay in the footer until the next action so they cannot be missed.
    pub fn is_toast(&self) -> bool {
        self.tone <= Tone::Success
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.is_toast() && now.saturating_duration_since(self.shown) >= TOAST_TTL
    }

    fn label(&self) -> Option<&'static str> {
        match self.tone {
            Tone::Error => Some(" ✗ ERROR "),
            Tone::Warning => Some(" ! WARNING "),
            _ => None,
        }
    }

    pub fn line(&self) -> Line<'static> {
        let mut spans = match self.label() {
            Some(label) => vec![Span::styled(label, theme().badge(self.tone))],
            None => vec![Span::styled(self.tone.symbol(), self.tone.style().bold())],
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            self.text.clone(),
            if self.tone == Tone::Error {
                self.tone.style()
            } else {
                Style::new()
            },
        ));
        Line::from(spans)
    }

    /// Rows the notice needs when wrapped to `columns`, capped so it never
    /// crowds out the content.
    pub fn height(&self, columns: u16) -> u16 {
        // Measure real wrapping: a long path moves to a row of its own.
        Paragraph::new(self.line())
            .wrap(Wrap { trim: false })
            .line_count(columns.max(1))
            .clamp(1, 3) as u16
    }
}

/// Draw a transient notice in the bottom-right corner of `area`.
pub fn toast(frame: &mut Frame, area: Rect, notice: &Notice) {
    let max = (area.width * 2 / 3).clamp(24, 64);
    let toast_width = (width(&notice.text) as u16 + 6)
        .clamp(20, max)
        .min(area.width);
    let inner_width = toast_width.saturating_sub(4);
    let height = (notice.height(inner_width) + 2).min(area.height);
    let rect = Rect::new(
        area.right().saturating_sub(toast_width),
        area.bottom().saturating_sub(height),
        toast_width,
        height,
    );
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(notice.line())
            .wrap(Wrap { trim: false })
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(notice.tone.style())
                    .padding(Padding::horizontal(1)),
            ),
        rect,
    );
}
/// A key binding hint: (key, description).
pub type Hint = (&'static str, &'static str);

pub fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Marks the selected row of a list.
pub fn selection_bar(active: bool) -> Span<'static> {
    if active {
        Span::styled("▌ ", theme().accent())
    } else {
        Span::raw("  ")
    }
}

/// Replace control characters, which could disturb the terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Truncate to `max` display cells on grapheme boundaries, ending with `…`.
pub fn truncate(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.into();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let cells = width(grapheme);
        if used + cells > max - 1 {
            break;
        }
        used += cells;
        out.push_str(grapheme);
    }
    out.push('…');
    out
}

/// Like [`truncate`], but keeps the end of the text (useful for paths).
pub fn truncate_start(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.into();
    }
    if max == 0 {
        return String::new();
    }
    format!("…{}", tail(text, max - 1))
}

/// The longest suffix of `text` that fits in `max` cells.
pub fn tail(text: &str, max: usize) -> String {
    let mut used = 0;
    let mut parts = vec![];
    for grapheme in text.graphemes(true).rev() {
        let cells = width(grapheme);
        if used + cells > max {
            break;
        }
        used += cells;
        parts.push(grapheme);
    }
    parts.into_iter().rev().collect()
}

pub fn pad(text: &str, cells: usize) -> String {
    let fitted = truncate(text, cells);
    let fill = cells.saturating_sub(width(&fitted));
    format!("{fitted}{}", " ".repeat(fill))
}

const HINT_GAP: &str = "   ";

/// Render as many hints as fit in `max` cells. `pinned` hints (help, quit,
/// cancel) are kept at the end and only dropped when nothing else fits.
pub fn hint_line(hints: &[Hint], pinned: &[Hint], max: usize) -> Line<'static> {
    let cost = |chosen: &[Hint]| {
        chosen
            .iter()
            .map(|(key, label)| width(key) + 1 + width(label))
            .sum::<usize>()
            + width(HINT_GAP) * chosen.len().saturating_sub(1)
    };
    let mut chosen: Vec<Hint> = vec![];
    for hint in hints {
        let mut trial = chosen.clone();
        trial.push(*hint);
        trial.extend_from_slice(pinned);
        if cost(&trial) > max {
            break;
        }
        chosen.push(*hint);
    }
    chosen.extend_from_slice(pinned);
    while cost(&chosen) > max {
        chosen.pop();
    }
    let theme = theme();
    let mut spans = vec![];
    for (index, (key, label)) in chosen.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(HINT_GAP));
        }
        spans.push(Span::styled(key, theme.key()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(label, theme.muted()));
    }
    Line::from(spans)
}

/// A muted, upper-case section heading with an optional trailing count.
pub fn heading(text: &str, count: Option<usize>) -> Line<'static> {
    let theme = theme();
    let mut spans = vec![Span::styled(text.to_uppercase(), theme.heading())];
    if let Some(count) = count {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(count.to_string(), theme.muted()));
    }
    Line::from(spans)
}

/// One row of an aligned label/value grid.
pub fn field(label: &str, label_width: usize, value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(pad(label, label_width), theme().muted())];
    spans.extend(value);
    Line::from(spans)
}

/// Draw the divider of a details pane beside or below a list, returning the
/// area for its content.
pub fn detail_pane(frame: &mut Frame, area: Rect, beside: bool) -> Rect {
    let (border, padding) = if beside {
        (Borders::LEFT, Padding::new(3, 1, 0, 0))
    } else {
        (Borders::TOP, Padding::new(0, 1, 1, 0))
    };
    let block = Block::new()
        .borders(border)
        .border_style(theme().border())
        .padding(padding);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

/// Draw wrapped lines in `inner`, limiting `scroll` to their end. A scroll bar
/// is drawn on the right edge of `area` when they do not fit.
pub fn scroll_lines(
    frame: &mut Frame,
    area: Rect,
    inner: Rect,
    lines: Vec<Line>,
    scroll: &mut u16,
) {
    let theme = theme();
    let text = Paragraph::new(lines).wrap(Wrap { trim: false });
    let overflow = text
        .line_count(inner.width)
        .saturating_sub(usize::from(inner.height));
    *scroll = (*scroll).min(u16::try_from(overflow).unwrap_or(u16::MAX));
    frame.render_widget(text.scroll((*scroll, 0)), inner);
    if overflow > 0 {
        let track = Rect {
            y: inner.y,
            height: inner.height,
            ..area
        };
        let mut state = ScrollbarState::new(overflow).position(usize::from(*scroll));
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_style(theme.border())
                .thumb_style(theme.muted()),
            track,
            &mut state,
        );
    }
}

/// A path for display, with the home folder shortened to `~`.
pub fn display_path(path: &Path) -> String {
    let Some(home) = dirs::home_dir() else {
        return path.display().to_string();
    };
    // Catalog paths are canonical, so also match a symlinked home directory.
    let canonical = std::fs::canonicalize(&home).ok();
    for home in std::iter::once(home).chain(canonical) {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    path.display().to_string()
}

pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// Draw a dialog frame and return its padded inner area.
pub fn dialog(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    size: (u16, u16),
    tone: Option<Tone>,
) -> Rect {
    let rect = centered(area, size.0, size.1);
    frame.render_widget(Clear, rect);
    let theme = theme();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(tone.map_or(theme.accent(), Tone::style))
        .title(Span::styled(format!(" {title} "), theme.title()))
        .padding(Padding::new(2, 2, 1, 0));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    inner
}

/// Apply a key to a text field edited at its end.
pub fn edit_text(text: &mut String, key: KeyEvent) {
    match key.code {
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            text.push(ch)
        }
        KeyCode::Backspace => {
            text.pop();
        }
        _ => {}
    }
}

/// Append a paste to a single-line field. Line breaks at the ends are dropped
/// so a copied line never submits or splits; other controls become spaces.
pub fn paste_line(text: &mut String, pasted: &str) {
    text.extend(
        pasted
            .trim_matches(['\r', '\n'])
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch }),
    );
}

/// Like [`edit_text`] for multi-line fields. Plain Enter is left to the dialog
/// so a stray line break never ends up in the text.
pub fn edit_multiline(text: &mut String, key: KeyEvent) {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let modified_enter = key.code == KeyCode::Enter
        && key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
    if modified_enter || (control && key.code == KeyCode::Char('j')) {
        text.push('\n');
    } else {
        edit_text(text, key);
    }
}

/// Append a paste to a multi-line field, or explain why it would be altered.
/// Terminals send line breaks in a paste as carriage returns, so these are
/// always normalized to line feeds.
pub fn paste_multiline(text: &mut String, pasted: &str) -> Result<(), &'static str> {
    let pasted = pasted.replace("\r\n", "\n").replace('\r', "\n");
    if pasted
        .chars()
        .any(|ch| ch == '\u{fffd}' || (ch.is_control() && ch != '\n' && ch != '\t'))
    {
        return Err("The paste is not plain text; add it as a file instead");
    }
    text.push_str(&pasted);
    Ok(())
}

/// Split text into display rows of at most `columns` cells.
fn wrap_rows(text: &str, columns: usize) -> Vec<String> {
    let mut rows = vec![];
    for line in text.split('\n') {
        let mut row = String::new();
        let mut used = 0;
        for grapheme in line.replace('\t', "    ").graphemes(true) {
            let cells = width(grapheme);
            if used + cells > columns && used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push_str(grapheme);
            used += cells;
        }
        rows.push(row);
    }
    rows
}

/// A labelled multi-line field that fills `area` and keeps its end in view.
/// A masked field shows only that it has content, never its length.
pub fn text_area(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    value: &str,
    placeholder: &str,
    masked: bool,
    focused: bool,
) {
    let inner = field_frame(frame, area, label, focused);
    if value.is_empty() {
        frame.render_widget(
            Paragraph::new(placeholder.to_string()).style(theme().muted()),
            inner,
        );
    }
    let mut rows = if masked && !value.is_empty() {
        vec!["••••••••".to_string()]
    } else {
        // Leave a cell for the cursor after a full row.
        wrap_rows(value, usize::from(inner.width.saturating_sub(1)).max(1))
    };
    rows.drain(..rows.len().saturating_sub(usize::from(inner.height)));
    let cursor = Position::new(
        inner.x + (rows.last().map_or(0, |row| width(row)) as u16).min(inner.width.max(1) - 1),
        inner.y + (rows.len() as u16).saturating_sub(1),
    );
    if !value.is_empty() {
        frame.render_widget(
            Paragraph::new(rows.into_iter().map(Line::raw).collect::<Vec<_>>()),
            inner,
        );
    }
    if focused && inner.width > 0 && inner.height > 0 {
        frame.set_cursor_position(cursor);
    }
}

/// Draw a field's label and border, returning the area for its text.
fn field_frame(frame: &mut Frame, area: Rect, label: &str, focused: bool) -> Rect {
    let theme = theme();
    let [label_area, field_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    frame.render_widget(
        Paragraph::new(label.to_string()).style(if focused {
            theme.title()
        } else {
            theme.muted()
        }),
        label_area,
    );
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focused {
            theme.accent()
        } else {
            theme.border()
        })
        .padding(Padding::horizontal(1));
    let inner = block.inner(field_area);
    frame.render_widget(block, field_area);
    inner
}

/// A labelled single-line text field, four rows tall. The terminal cursor is
/// placed at the insertion point while focused.
pub fn input(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    value: &str,
    placeholder: &str,
    focused: bool,
) {
    let theme = theme();
    let area = Rect {
        height: area.height.min(4),
        ..area
    };
    let inner = field_frame(frame, area, label, focused);
    if value.is_empty() {
        frame.render_widget(
            Paragraph::new(placeholder.to_string()).style(theme.muted()),
            inner,
        );
    }
    let visible = tail(value, usize::from(inner.width.saturating_sub(1)));
    let cells = width(&visible) as u16;
    frame.render_widget(Paragraph::new(visible), inner);
    if focused && inner.width > 0 && inner.height > 0 {
        frame.set_cursor_position(Position::new(inner.x + cells.min(inner.width - 1), inner.y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn truncation_respects_display_width_and_graphemes() {
        assert_eq!(truncate("recording.wav", 20), "recording.wav");
        assert_eq!(truncate("recording.wav", 6), "recor…");
        assert_eq!(truncate("项目项目", 5), "项目…");
        assert_eq!(width(&truncate("项目项目", 5)), 5);
        assert_eq!(truncate("e\u{301}e\u{301}e\u{301}", 2), "e\u{301}…");
        assert_eq!(truncate("👩‍💻👩‍💻", 3), "👩‍💻…");
        assert_eq!(truncate("abc", 0), "");
        assert_eq!(truncate_start("/a/b/file.wav", 9), "…file.wav");
        assert_eq!(tail("ab项目", 3), "目");
        assert_eq!(width(&pad("项", 4)), 4);
    }

    #[test]
    fn hints_drop_from_the_middle_and_keep_pinned() {
        let hints = [("n", "new"), ("i", "import"), ("r", "rescan")];
        let pinned = [("?", "help"), ("q", "quit")];
        assert_eq!(
            text(&hint_line(&hints, &pinned, 80)),
            "n new   i import   r rescan   ? help   q quit"
        );
        let narrow = text(&hint_line(&hints, &pinned, 24));
        assert_eq!(narrow, "n new   ? help   q quit");
        assert!(width(&text(&hint_line(&hints, &pinned, 5))) <= 5);
    }

    #[test]
    fn notices_wrap_to_at_most_three_rows() {
        let notice = Notice::new(Tone::Error, "x".repeat(500));
        assert_eq!(notice.height(80), 3);
        assert_eq!(Notice::new(Tone::Info, "ok").height(80), 1);
        let path = format!("Exists at {} now", "/long".repeat(16));
        assert_eq!(Notice::new(Tone::Error, path).height(80), 3);
        assert!(Tone::Error > Tone::Warning && Tone::Warning > Tone::Success);
    }

    #[test]
    fn only_success_and_info_are_transient() {
        for (tone, toast) in [
            (Tone::Info, true),
            (Tone::Success, true),
            (Tone::Warning, false),
            (Tone::Error, false),
        ] {
            let notice = Notice::new(tone, "x");
            assert_eq!(notice.is_toast(), toast);
            assert!(!notice.expired(notice.shown));
            assert_eq!(notice.expired(notice.shown + TOAST_TTL), toast);
        }
        let error = text(&Notice::new(Tone::Error, "boom").line());
        assert_eq!(error, " ✗ ERROR  boom");
    }

    #[test]
    fn single_line_paste_never_adds_line_breaks() {
        let mut text = String::from("a");
        paste_line(&mut text, "b c\r\n");
        assert_eq!(text, "ab c");
        paste_line(&mut text, "\rd\re\tf\u{1b}");
        assert_eq!(text, "ab cd e f ");
    }

    #[test]
    fn multiline_editing_keeps_pasted_text() {
        let mut text = String::new();
        paste_multiline(&mut text, "one\r\ntwo\r\tthree\n").unwrap();
        assert_eq!(text, "one\ntwo\n\tthree\n");
        assert!(paste_multiline(&mut text, "\u{1b}[31m").is_err());
        assert_eq!(text, "one\ntwo\n\tthree\n");
        text.clear();
        for (code, modifiers) in [
            (KeyCode::Char('a'), KeyModifiers::NONE),
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Enter, KeyModifiers::ALT),
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
            (KeyCode::Char('b'), KeyModifiers::NONE),
        ] {
            edit_multiline(&mut text, KeyEvent::new(code, modifiers));
        }
        assert_eq!(text, "a\n\nb");
    }

    #[test]
    fn text_area_masks_content_and_follows_its_end() {
        use ratatui::backend::TestBackend;
        let render = |value: &str, masked: bool| {
            let mut terminal = Terminal::new(TestBackend::new(20, 6)).unwrap();
            terminal
                .draw(|frame| text_area(frame, frame.area(), "Text", value, "Empty", masked, true))
                .unwrap();
            terminal.backend().to_string()
        };
        assert!(render("", true).contains("Empty"));
        // The mask reveals neither the text nor its length.
        assert_eq!(render("hunter2", true), render(&"x\n".repeat(40), true));
        assert!(!render("hunter2", true).contains("hunter2"));
        let shown = render("1st\n2nd\n3rd\n4th\n5th", false);
        assert!(shown.contains("5th") && !shown.contains("1st"), "{shown}");
        for (width, height) in [(1, 1), (3, 3), (4, 6)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| text_area(frame, frame.area(), "T", "项目\tx", "", false, true))
                .unwrap();
        }
        assert_eq!(wrap_rows("项目ab", 4), ["项目", "ab"]);
    }
}
