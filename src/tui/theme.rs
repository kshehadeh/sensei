use ratatui::style::{Color, Modifier, Style};
use std::sync::OnceLock;

/// Semantic styles for the workspace. Colors only ever reinforce meaning that
/// is also carried by a symbol, weight, or position, so the monochrome variant
/// (NO_COLOR or TERM=dumb) stays fully usable.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    color: bool,
}

pub fn theme() -> Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    *THEME.get_or_init(|| {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        let dumb = std::env::var("TERM").is_ok_and(|term| term == "dumb");
        Theme::new(!no_color && !dumb)
    })
}

impl Theme {
    pub const fn new(color: bool) -> Self {
        Self { color }
    }

    fn fg(self, color: Color) -> Style {
        if self.color {
            Style::new().fg(color)
        } else {
            Style::new()
        }
    }

    pub fn muted(self) -> Style {
        if self.color {
            Style::new().fg(Color::DarkGray)
        } else {
            Style::new().add_modifier(Modifier::DIM)
        }
    }
    pub fn accent(self) -> Style {
        self.fg(Color::Cyan)
    }
    pub fn success(self) -> Style {
        self.fg(Color::Green)
    }
    pub fn warning(self) -> Style {
        self.fg(Color::Yellow)
    }
    pub fn error(self) -> Style {
        self.fg(Color::Red)
    }
    pub fn recording(self) -> Style {
        self.fg(Color::Red).add_modifier(Modifier::BOLD)
    }
    pub fn border(self) -> Style {
        self.muted()
    }
    pub fn title(self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
    pub fn heading(self) -> Style {
        self.muted().add_modifier(Modifier::BOLD)
    }
    pub fn key(self) -> Style {
        self.accent().add_modifier(Modifier::BOLD)
    }
    /// Underlined accent for a URL. Underline remains when color is off.
    pub fn link(self) -> Style {
        self.accent().add_modifier(Modifier::UNDERLINED)
    }
    pub fn code(self) -> Style {
        self.fg(Color::Green)
    }
    pub fn plain(self) -> bool {
        !self.color
    }
    pub fn selected(self) -> Style {
        if self.color {
            self.accent().add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        }
    }
    /// Solid label for warnings and errors so they stand out from the hints.
    pub fn badge(self, tone: super::widgets::Tone) -> Style {
        use super::widgets::Tone;
        let base = Style::new().add_modifier(Modifier::BOLD);
        if !self.color {
            return base.add_modifier(Modifier::REVERSED);
        }
        match tone {
            Tone::Error => base.fg(Color::White).bg(Color::Red),
            Tone::Warning => base.fg(Color::Black).bg(Color::Yellow),
            Tone::Success => base.fg(Color::Black).bg(Color::Green),
            Tone::Info => base.fg(Color::Black).bg(Color::Cyan),
        }
    }
    pub fn brand(self) -> Style {
        if self.color {
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_theme_uses_emphasis_instead_of_color() {
        let mono = Theme::new(false);
        for style in [
            mono.accent(),
            mono.error(),
            mono.recording(),
            mono.selected(),
        ] {
            assert_eq!(style.fg, None);
            assert_eq!(style.bg, None);
        }
        assert!(mono.selected().add_modifier.contains(Modifier::REVERSED));
        assert!(mono.muted().add_modifier.contains(Modifier::DIM));
        assert_eq!(Theme::new(true).accent().fg, Some(Color::Cyan));
    }
}
