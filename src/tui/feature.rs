use super::{
    theme::theme,
    widgets::{Hint, Notice},
};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};

/// Whether a feature can be closed right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitState {
    Ready,
    /// Work is running; ask with [`Feature::confirm_quit`] before closing.
    Confirm,
    /// Already stopping; the feature requests quitting again when it is done.
    Finishing,
}

/// One tab of the workspace. Every feature is ticked whether or not it is the
/// selected tab, so background work continues while browsing elsewhere.
pub trait Feature {
    fn title(&self) -> &'static str;
    /// Called each time the feature is selected, before it is drawn. Anything
    /// slow or that asks for permission should wait until the first call.
    fn activate(&mut self) {}
    fn tick(&mut self) -> Result<()>;
    fn key(&mut self, key: KeyEvent) -> Result<()>;
    fn click(&mut self, _position: Position) -> Result<()> {
        Ok(())
    }
    /// Insert pasted text into the focused field, if there is one.
    fn paste(&mut self, _text: &str) {}
    /// While a dialog is open it receives every key, including Tab.
    fn has_modal(&self) -> bool;

    /// Compact status for the header bar while this feature is selected.
    fn status(&self) -> Line<'static>;
    /// Header status that must stay visible while another tab is selected.
    fn activity(&self) -> Option<Line<'static>> {
        None
    }
    fn footer_notice(&self) -> Option<&Notice> {
        None
    }
    /// Contextual key hints, plus hints pinned to the end of the footer.
    fn hints(&self) -> (Vec<Hint>, Vec<Hint>);
    fn draw(&mut self, frame: &mut Frame, area: Rect);

    /// Whether the feature asked to close the workspace since the last call.
    fn take_quit_request(&mut self) -> bool;
    fn quit_state(&self) -> QuitState {
        QuitState::Ready
    }
    /// Ask before abandoning running work.
    fn confirm_quit(&mut self) {}
    /// Stop running work without asking, then request quitting.
    fn shutdown(&mut self) {}

    /// A feature that takes this one's place, such as after a successful retry.
    fn replacement(&mut self) -> Option<Box<dyn Feature>> {
        None
    }
}

type Open = fn() -> Result<Box<dyn Feature>>;

/// A feature that is opened when first selected. If it cannot be opened, the
/// tab explains why, so it does not block the rest of the workspace.
pub fn deferred(title: &'static str, open: Open) -> Box<dyn Feature> {
    Box::new(Unopened {
        title,
        open,
        problem: None,
        retry: false,
        quit: false,
    })
}

struct Unopened {
    title: &'static str,
    open: Open,
    /// Why the last attempt failed, if there was one.
    problem: Option<String>,
    retry: bool,
    quit: bool,
}

impl Feature for Unopened {
    fn title(&self) -> &'static str {
        self.title
    }
    fn activate(&mut self) {
        self.retry |= self.problem.is_none();
    }
    fn tick(&mut self) -> Result<()> {
        Ok(())
    }
    fn key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('r') => self.retry = true,
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            _ => {}
        }
        Ok(())
    }
    fn has_modal(&self) -> bool {
        false
    }
    fn status(&self) -> Line<'static> {
        match self.problem {
            Some(_) => Line::styled("✗ unavailable", theme().error().bold()),
            None => Line::default(),
        }
    }
    fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        (vec![("r", "try again")], vec![("q", "quit")])
    }
    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let Some(problem) = &self.problem else {
            return;
        };
        let theme = theme();
        frame.render_widget(
            Paragraph::new(vec![
                Line::styled(
                    format!("✗ {} cannot be opened", self.title),
                    theme.error().bold(),
                ),
                Line::default(),
                Line::raw(problem.as_str()),
                Line::default(),
                Line::styled("Press r to try again.", theme.muted()),
            ])
            .wrap(Wrap { trim: false }),
            area,
        );
    }
    fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit)
    }
    fn replacement(&mut self) -> Option<Box<dyn Feature>> {
        if !std::mem::take(&mut self.retry) {
            return None;
        }
        match (self.open)() {
            Ok(feature) => Some(feature),
            Err(error) => {
                self.problem = Some(format!("{error:#}"));
                None
            }
        }
    }
}
