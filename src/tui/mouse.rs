use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{List, ListItem, ListState},
};

pub(super) fn left_click(event: MouseEvent) -> Option<Position> {
    (event.kind == MouseEventKind::Down(MouseButton::Left) && event.modifiers.is_empty())
        .then(|| Position::new(event.column, event.row))
}

/// The item rectangles from the last draw, in terminal coordinates.
#[derive(Clone, Default)]
pub(super) struct ListHit(Vec<(Rect, usize)>);

impl ListHit {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn push(&mut self, area: Rect, index: usize) {
        if !area.is_empty() {
            self.0.push((area, index));
        }
    }

    pub fn item_at(&self, position: Position) -> Option<usize> {
        self.0
            .iter()
            .find_map(|(area, index)| area.contains(position).then_some(*index))
    }

    pub fn single_lines(&mut self, area: Rect, count: usize) {
        self.clear();
        for row in 0..usize::from(area.height).min(count) {
            self.push(Rect::new(area.x, area.y + row as u16, area.width, 1), row);
        }
    }

    /// Draw an unbordered, top-to-bottom list and use Ratatui's resulting
    /// scroll offset to record the rows that fit, including multiline items.
    pub fn render<'a>(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        state: &mut ListState,
        list: List<'a>,
        items: Vec<ListItem<'a>>,
    ) {
        let heights: Vec<_> = items.iter().map(ListItem::height).collect();
        let initial_offset = state.offset().min(heights.len().saturating_sub(1));
        let mut initial_end = initial_offset;
        let mut remaining = usize::from(area.height);
        for &height in &heights[initial_offset..] {
            if height > remaining {
                break;
            }
            remaining -= height;
            initial_end += 1;
        }
        frame.render_stateful_widget(list.items(items), area, state);
        self.clear();
        let offset = state.offset();
        // When scrolling down, Ratatui extends the original visible range
        // only as far as the selected item, even if there is now room below it.
        let end = initial_end.max(state.selected().unwrap_or(initial_offset).saturating_add(1));
        let mut y = area.y;
        for (index, height) in heights.into_iter().take(end).enumerate().skip(offset) {
            if height > usize::from(area.bottom() - y) {
                break;
            }
            let height = height as u16;
            self.push(Rect::new(area.x, y, area.width, height), index);
            y += height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn hit_testing_follows_the_rendered_multiline_window() {
        let area = Rect::new(2, 1, 12, 4);
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        let mut hit = ListHit::default();
        let mut state = ListState::default().with_selected(Some(1));
        let items = || {
            ["first\nfirst\nfirst", "second\nsecond", "third\nthird"]
                .into_iter()
                .map(ListItem::new)
                .collect()
        };
        terminal
            .draw(|frame| hit.render(frame, area, &mut state, List::default(), items()))
            .unwrap();
        assert_eq!(state.offset(), 1);
        assert_eq!(hit.item_at(Position::new(2, 1)), Some(1));
        assert_eq!(hit.item_at(Position::new(2, 2)), Some(1));
        assert_eq!(hit.item_at(Position::new(2, 3)), None);
        assert_eq!(hit.item_at(Position::new(14, 1)), None);
        assert_eq!(terminal.backend().buffer()[(2, 3)].symbol(), " ");

        terminal
            .draw(|frame| hit.render(frame, area, &mut state, List::default(), items()))
            .unwrap();
        assert_eq!(terminal.backend().buffer()[(2, 3)].symbol(), "t");
        assert_eq!(hit.item_at(Position::new(2, 3)), Some(2));
    }
}
