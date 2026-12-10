use super::theme::theme;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap},
};
use std::time::{Duration, Instant};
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
        let columns = usize::from(columns.max(1));
        let prefix = self.label().map_or(2, |label| width(label) + 1);
        (width(&self.text) + prefix).div_ceil(columns).clamp(1, 3) as u16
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
    let [label_area, field_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(3)]).areas(area);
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
}
