//! Highlight source ranges rather than rendering Markdown, so all delimiters
//! and whitespace stay visible in the reader and editor.

use super::super::{theme::Theme, widgets::push_span};
use pulldown_cmark::{Event, Options, Parser, Tag};
use ratatui::prelude::*;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone)]
pub(super) struct Highlights(Vec<(Range<usize>, Style)>);

impl Highlights {
    pub(super) fn new(source: &str, theme: Theme) -> Self {
        let mut ranges = Vec::new();
        let options =
            Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
        for (event, mut range) in Parser::new_ext(source, options).into_offset_iter() {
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
