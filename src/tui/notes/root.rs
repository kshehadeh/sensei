use super::{notion::RootPage, theme, widgets};
use crate::tui::mouse::ListHit;
use crossterm::event::KeyCode;
use ratatui::{
    prelude::*,
    widgets::{List, ListItem, ListState, Paragraph, Wrap},
};

#[derive(Default)]
pub(super) struct RootPicker {
    pages: Vec<RootPage>,
    selected: ListState,
    list_hit: ListHit,
    pub(super) error: Option<String>,
}

impl RootPicker {
    pub(super) fn set_pages(&mut self, pages: Vec<RootPage>) {
        self.selected = ListState::default().with_selected((!pages.is_empty()).then_some(0));
        self.pages = pages;
    }

    pub(super) fn current(&self) -> Option<&RootPage> {
        self.pages.get(self.selected.selected()?)
    }

    pub(super) fn navigate(&mut self, code: KeyCode) {
        let Some(index) = self.selected.selected() else {
            return;
        };
        let last = self.pages.len() - 1;
        let next = match code {
            KeyCode::Up | KeyCode::Char('k') => index.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => (index + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => return,
        };
        self.selected.select(Some(next));
    }

    pub(super) fn click(&mut self, position: Position) {
        if let Some(index) = self.list_hit.item_at(position) {
            self.selected.select(Some(index));
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, working: Option<&str>) {
        self.list_hit.clear();
        let theme = theme();
        let inner = widgets::dialog(
            frame,
            area,
            "Choose a Notion root page",
            (70, area.height.saturating_sub(1).min(22)),
            None,
        );
        let mut lines = vec![
            Line::raw("Sensei will create its notes database under the selected page."),
            Line::default(),
        ];
        if let Some(label) = working {
            lines.push(Line::styled(format!("◌ {label}…"), theme.warning()));
        } else if let Some(error) = &self.error {
            lines.push(Line::styled(widgets::printable(error), theme.error()));
        } else if self.pages.is_empty() {
            lines.extend([
                Line::raw("No Notion pages are shared with this integration yet."),
                Line::styled(
                    "In Notion, add the integration to a page from its Connections menu.",
                    theme.muted(),
                ),
                Line::raw("Press r to reload."),
            ]);
        } else {
            lines.push(Line::styled(
                "Pages shared with your Notion integration",
                theme.muted(),
            ));
        }
        let header = Paragraph::new(lines).wrap(Wrap { trim: true });
        let has_list = working.is_none() && !self.pages.is_empty();
        let header_height = (header.line_count(inner.width) as u16)
            .min(inner.height.saturating_sub(u16::from(has_list)));
        let [header_area, list] =
            Layout::vertical([Constraint::Length(header_height), Constraint::Min(0)]).areas(inner);
        frame.render_widget(header, header_area);
        if has_list {
            let columns = usize::from(list.width.saturating_sub(2));
            let items = self.pages.iter().map(|page| {
                ListItem::new(widgets::truncate(&widgets::printable(&page.title), columns))
            });
            self.list_hit.render(
                frame,
                list,
                &mut self.selected,
                List::default()
                    .highlight_symbol("› ")
                    .highlight_style(theme.selected()),
                items.collect(),
            );
        }
    }
}
