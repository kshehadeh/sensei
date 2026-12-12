//! Highlight source ranges rather than rendering Markdown, so all delimiters
//! and whitespace stay visible in the reader and editor.

use super::super::{theme::Theme, widgets::push_span};
use pulldown_cmark::{Event, Options, Parser, Tag};
use ratatui::prelude::*;
use std::{borrow::Cow, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

const OPTIONS: Options = Options::ENABLE_STRIKETHROUGH
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_MATH);

/// Notion v2 returns simple inline formatting as tags even when the note was
/// written with Markdown delimiters. Convert pairs that can be expressed
/// unambiguously; leave literal HTML, code, and other Notion tags intact.
pub(super) fn display_source(source: &str) -> Cow<'_, str> {
    let mut opening = None;
    let mut literal_until = None;
    let mut written = 0;
    let mut output = String::new();
    for (event, range) in Parser::new_ext(source, OPTIONS).into_offset_iter() {
        match event {
            Event::InlineHtml(tag) => {
                if let Some(closing) = literal_until {
                    if tag.as_ref() == closing {
                        literal_until = None;
                    }
                    continue;
                }
                if let Some((start, closing, marker)) = opening.take() {
                    if tag.as_ref() == closing && can_replace(source, &start, &range) {
                        output.push_str(&source[written..start.start]);
                        output.push_str(marker);
                        output.push_str(&source[start.end..range.start]);
                        output.push_str(marker);
                        written = range.end;
                    }
                }
                opening = match tag.as_ref() {
                    "<b>" => Some((range, "</b>", "**")),
                    "<i>" => Some((range, "</i>", "*")),
                    "<s>" => Some((range, "</s>", "~~")),
                    _ => None,
                };
                literal_until = match tag.as_ref() {
                    "<code>" => Some("</code>"),
                    tag if tag.starts_with("<mention ") && !tag.ends_with("/>") => {
                        Some("</mention>")
                    }
                    _ => None,
                };
            }
            Event::Text(_) => {}
            _ => opening = None,
        }
    }
    if written == 0 {
        Cow::Borrowed(source)
    } else {
        output.push_str(&source[written..]);
        Cow::Owned(output)
    }
}

fn can_replace(source: &str, open: &Range<usize>, close: &Range<usize>) -> bool {
    let content = &source[open.end..close.start];
    let edge = |inside: Option<char>, outside: Option<char>| {
        inside.is_some_and(|inside| {
            !inside.is_whitespace()
                && outside.is_none_or(|outside| {
                    !matches!(outside, '*' | '~' | '\\' | '<' | '>')
                        && (inside.is_alphanumeric()
                            || outside.is_whitespace()
                            || outside.is_ascii_punctuation())
                })
        })
    };
    !content.contains(['*', '~', '\\', '<', '>'])
        && edge(
            content.chars().next(),
            source[..open.start].chars().next_back(),
        )
        && edge(
            content.chars().next_back(),
            source[close.end..].chars().next(),
        )
}

#[derive(Clone)]
pub(super) struct Highlights(Vec<(Range<usize>, Style)>);

impl Highlights {
    pub(super) fn new(source: &str, theme: Theme) -> Self {
        let mut ranges = Vec::new();
        for (event, mut range) in Parser::new_ext(source, OPTIONS).into_offset_iter() {
            let style = match event {
                Event::Start(Tag::Heading { .. }) => theme.accent().bold(),
                Event::Start(Tag::Strong) => Style::new().bold(),
                Event::Start(Tag::Emphasis | Tag::BlockQuote(_)) => Style::new().italic(),
                Event::Start(Tag::Strikethrough) => {
                    Style::new().add_modifier(Modifier::CROSSED_OUT)
                }
                Event::Start(Tag::Link { .. } | Tag::Image { .. }) => theme.link(),
                Event::Start(Tag::CodeBlock(_)) | Event::Code(_) => theme.code(),
                Event::Start(Tag::Item) => {
                    // Only color the marker; the list text has its own inline styles.
                    let marker = source[range.clone()]
                        .split_ascii_whitespace()
                        .next()
                        .unwrap_or("");
                    range.end = range.start + marker.len();
                    theme.accent()
                }
                Event::Rule | Event::TaskListMarker(_) => theme.accent(),
                _ => continue,
            };
            if !range.is_empty() && style != Style::default() {
                ranges.push((range, style));
            }
        }
        ranges.sort_by_key(|(range, _)| range.start);
        Self(ranges)
    }

    /// Style lookup for increasing byte offsets. Inner syntax adds to the
    /// styles of its containers (for example, inline code in a heading).
    pub(super) fn styles(&self) -> impl FnMut(usize) -> Style + '_ {
        let mut pending = self.0.iter().peekable();
        let mut active = Vec::new();
        move |offset| {
            active.retain(|&(end, _)| end > offset);
            while let Some((range, style)) = pending.next_if(|(range, _)| range.start <= offset) {
                if range.end > offset {
                    active.push((range.end, *style));
                }
            }
            active
                .iter()
                .fold(Style::default(), |combined, &(_, style)| {
                    combined.patch(style)
                })
        }
    }

    pub(super) fn lines(&self, source: &str, theme: Theme) -> Vec<Line<'static>> {
        if source.is_empty() {
            return vec![Line::styled("This note is empty.", theme.muted())];
        }

        let mut style_at = self.styles();
        let mut offset = 0;
        source
            .split('\n')
            .map(|text| {
                let mut line = Line::default();
                for (index, grapheme) in text.grapheme_indices(true) {
                    let style = style_at(offset + index);
                    match grapheme {
                        "\t" => push_span(&mut line, "    ", style),
                        value if value.chars().any(char::is_control) => {
                            push_span(&mut line, " ", style);
                        }
                        value => push_span(&mut line, value, style),
                    }
                }
                offset += text.len() + 1;
                line
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_simple_notion_formatting_as_markdown_without_touching_literals() {
        let source = "<b>Bold!</b> and <i>italic</i> and <s>old</s>.";
        assert_eq!(
            display_source(source),
            "**Bold!** and *italic* and ~~old~~."
        );

        let literals = concat!(
            "`<b>backticks</b>` and <code>literal <b>code</b></code>\n\n",
            "```html\n<b>fenced</b>\n```\n\n",
            "\\<b>escaped\\</b> and $<b>math</b>$\n\n",
            "<mention url=\"https://example.com\">Literal <b>label</b></mention>\n\n",
            "<b> edge whitespace </b> or <b>unclosed\n\n",
            "<u>underline</u>",
        );
        assert!(matches!(display_source(literals), Cow::Borrowed(_)));
    }

    #[test]
    fn highlights_raw_markdown_without_treating_code_as_markup() {
        let source =
            "# **标题** with `code`\n\n- [x] ~~done~~\n\n\\*literal*\n\n```md\n# code\n```\n";
        for theme in [Theme::new(true), Theme::new(false)] {
            let highlights = Highlights::new(source, theme);
            let lines = highlights.lines(source, theme);
            assert_eq!(
                lines.iter().map(Line::to_string).collect::<Vec<_>>(),
                source.split('\n').collect::<Vec<_>>()
            );
            let mut style_at = highlights.styles();
            let mut style_of = |text| style_at(source.find(text).unwrap());
            assert_eq!(style_of("标题"), theme.accent().bold());
            assert_eq!(style_of("`code`"), theme.code().bold());
            assert_eq!(style_of("- [x]"), theme.accent());
            assert_eq!(style_of("[x]"), theme.accent());
            assert_eq!(style_of("done"), Style::new().crossed_out());
            assert_eq!(style_of("literal"), Style::default());
            assert_eq!(style_of("# code"), theme.code());
        }
    }
}
