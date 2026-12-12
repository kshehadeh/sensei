//! Reviews the names an agent suggests for several items.

use crate::{
    secrets::rename::{Proposal, Suggestions},
    tui::{
        mouse::ListHit,
        theme::theme,
        widgets::{self, Hint, pad, printable, truncate, width},
    },
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    prelude::*,
    widgets::{List, ListItem, ListState, Paragraph},
};

pub struct Review {
    suggestions: Suggestions,
    selected: ListState,
    list_hit: ListHit,
    problem: bool,
}

pub enum Step {
    Stay(Review),
    Close,
    Apply(Vec<Proposal>),
}

impl Review {
    /// Review suggestions, if there are any.
    pub fn new(suggestions: Suggestions) -> Option<Self> {
        (!suggestions.proposals.is_empty()).then(|| Self {
            suggestions,
            selected: ListState::default().with_selected(Some(0)),
            list_hit: ListHit::default(),
            problem: false,
        })
    }

    fn chosen(&self) -> usize {
        let proposals = &self.suggestions.proposals;
        proposals
            .iter()
            .filter(|proposal| proposal.selected)
            .count()
    }

    pub fn key(mut self, key: KeyEvent) -> Step {
        let index = self.selected.selected().unwrap_or(0);
        let last = self.suggestions.proposals.len() - 1;
        self.problem = false;
        match key.code {
            KeyCode::Esc => return Step::Close,
            KeyCode::Enter if self.chosen() > 0 => return Step::Apply(self.suggestions.proposals),
            KeyCode::Enter => self.problem = true,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected.select(Some(index.saturating_sub(1)));
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected.select(Some((index + 1).min(last)));
            }
            KeyCode::Home | KeyCode::Char('g') => self.selected.select(Some(0)),
            KeyCode::End | KeyCode::Char('G') => self.selected.select(Some(last)),
            KeyCode::Char(' ') => {
                let proposal = &mut self.suggestions.proposals[index];
                proposal.selected = !proposal.selected;
            }
            KeyCode::Char('a') => {
                let all = self.chosen() <= last;
                for proposal in &mut self.suggestions.proposals {
                    proposal.selected = all;
                }
            }
            _ => {}
        }
        Step::Stay(self)
    }

    pub fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        (
            vec![
                ("⏎", "rename checked"),
                ("space", "check"),
                ("a", "all"),
                ("↑↓", "browse"),
            ],
            vec![("esc", "cancel")],
        )
    }

    pub fn click(&mut self, position: Position) {
        if let Some(index) = self.list_hit.item_at(position) {
            self.selected.select(Some(index));
            self.problem = false;
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let proposals = &self.suggestions.proposals;
        let title = format!("Rename {} of {}", self.chosen(), proposals.len());
        let height = (proposals.len() as u16).saturating_add(9).min(area.height);
        let inner = widgets::dialog(frame, area, &title, (96, height), None);
        let [about, _, list, _, detail] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(2),
        ])
        .areas(inner);
        let mut notes = vec!["Nothing changes until you press Enter.".to_string()];
        if self.suggestions.unchanged > 0 {
            notes.push(format!("{} kept their name.", self.suggestions.unchanged));
        }
        if self.suggestions.invalid > 0 {
            notes.push(format!("{} unusable.", self.suggestions.invalid));
        }
        frame.render_widget(Paragraph::new(notes.join(" ")).style(theme.muted()), about);
        let columns = usize::from(list.width).saturating_sub(6);
        let longest = proposals.iter().map(|proposal| width(&proposal.from)).max();
        let from_width = longest.unwrap_or(0).min(columns.saturating_sub(3) / 2);
        let rows = proposals.iter().enumerate().map(|(index, proposal)| {
            let active = Some(index) == self.selected.selected();
            let check = if proposal.selected { "[x] " } else { "[ ] " };
            let mut to = printable(&proposal.to);
            if proposal.warning.is_some() {
                to.insert_str(0, "! ");
            }
            let to = truncate(&to, columns.saturating_sub(from_width + 3));
            let style = if active {
                theme.selected()
            } else if proposal.warning.is_some() {
                theme.warning()
            } else {
                Style::new()
            };
            Line::from(vec![
                widgets::selection_bar(active),
                Span::styled(
                    check,
                    if proposal.selected {
                        theme.accent()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled(
                    pad(&printable(&proposal.from), from_width),
                    if active { style } else { theme.muted() },
                ),
                Span::styled(" → ", theme.muted()),
                Span::styled(to, style),
            ])
        });
        let rows = rows.map(ListItem::new).collect();
        let current = &proposals[self.selected.selected().unwrap_or(0)];
        let full = usize::from(detail.width);
        let lines = vec![
            Line::raw(truncate(&printable(&current.to), full)),
            if self.problem {
                Line::styled("! Check at least one name, or press Esc.", theme.warning())
            } else {
                let warning = current.warning.as_deref().unwrap_or_default();
                let text = if warning.is_empty() {
                    String::new()
                } else {
                    format!("! {}", printable(warning))
                };
                Line::styled(truncate(&text, full), theme.warning())
            },
        ];
        frame.render_widget(Paragraph::new(lines), detail);
        self.list_hit
            .render(frame, list, &mut self.selected, List::default(), rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::backend::TestBackend;

    fn review() -> Review {
        let proposal = |number: usize, warning: Option<&str>| Proposal {
            id: number.to_string(),
            from: format!("Old {number}"),
            to: format!("new-{number}"),
            selected: warning.is_none(),
            warning: warning.map(String::from),
        };
        Review::new(Suggestions {
            proposals: vec![proposal(1, None), proposal(2, Some("it clashes"))],
            unchanged: 3,
            invalid: 0,
        })
        .unwrap()
    }

    fn press(review: Review, code: KeyCode) -> Review {
        match review.key(KeyEvent::new(code, KeyModifiers::NONE)) {
            Step::Stay(review) => review,
            _ => panic!("the review ended"),
        }
    }

    fn screen(review: &mut Review, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| review.draw(frame, frame.area()))
            .unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn checks_names_before_applying_them() {
        let mut review = review();
        let shown = screen(&mut review, 100, 20);
        for text in [
            "Rename 1 of 2",
            "3 kept their name",
            "▌ [x] Old 1 → new-1",
            "[ ] Old 2 → ! new-2",
        ] {
            assert!(shown.contains(text), "missing {text}:\n{shown}");
        }
        review = press(review, KeyCode::Char(' '));
        review = press(review, KeyCode::Enter);
        assert!(screen(&mut review, 100, 20).contains("Check at least one"));
        review = press(review, KeyCode::Down);
        assert!(screen(&mut review, 100, 20).contains("! it clashes"));
        review = press(review, KeyCode::Char('a'));
        assert_eq!(review.chosen(), 2);
        review = press(review, KeyCode::Char('a'));
        assert_eq!(review.chosen(), 0);
        review = press(review, KeyCode::Char(' '));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let Step::Apply(proposals) = review.key(enter) else {
            panic!("nothing was applied")
        };
        assert_eq!(proposals.iter().filter(|p| p.selected).count(), 1);
        assert!(proposals[1].selected);
    }

    #[test]
    fn renders_safely_at_any_size() {
        assert!(Review::new(Suggestions::default()).is_none());
        for (width, height) in [(1, 1), (30, 6), (56, 11), (200, 50)] {
            screen(&mut review(), width, height);
        }
    }
}
