//! The text behind every input field: what was typed and where the cursor is.

use super::widgets::{push_span, width};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{style::Style, text::Line};
use std::ops::Deref;
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroizing;

/// Editable text with a cursor, wiped when dropped because it may be secret.
#[derive(Clone, Default)]
pub struct TextField {
    text: Zeroizing<String>,
    /// A byte position, always between two visible characters.
    cursor: usize,
}

impl<T: Into<String>> From<T> for TextField {
    fn from(text: T) -> Self {
        let text = Zeroizing::new(text.into());
        Self {
            cursor: text.len(),
            text,
        }
    }
}

impl Deref for TextField {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl TextField {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Remove and return the text.
    pub fn take(&mut self) -> Zeroizing<String> {
        std::mem::take(self).text
    }

    fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn remove(&mut self, start: usize, end: usize) {
        self.text.replace_range(start..end, "");
        self.cursor = start;
    }

    fn before(&self) -> &str {
        &self.text[..self.cursor]
    }

    fn after(&self) -> &str {
        &self.text[self.cursor..]
    }

    fn previous(&self) -> usize {
        let last = self.before().graphemes(true).next_back();
        self.cursor - last.map_or(0, str::len)
    }

    fn next(&self) -> usize {
        let first = self.after().graphemes(true).next();
        self.cursor + first.map_or(0, str::len)
    }

    /// The start of the word at or before the cursor.
    fn word_start(&self) -> usize {
        let word = self
            .before()
            .trim_end_matches(|ch: char| !ch.is_alphanumeric());
        word.trim_end_matches(char::is_alphanumeric).len()
    }

    /// The end of the word at or after the cursor.
    fn word_end(&self) -> usize {
        let word = self
            .after()
            .trim_start_matches(|ch: char| !ch.is_alphanumeric());
        self.text.len() - word.trim_start_matches(char::is_alphanumeric).len()
    }

    fn line_start(&self) -> usize {
        self.before().rfind('\n').map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        let rest = self.after().find('\n');
        rest.map_or(self.text.len(), |index| self.cursor + index)
    }

    /// Apply a key, returning whether the text changed.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let length = self.text.len();
        match key.code {
            KeyCode::Char('u') if control => self.clear(),
            KeyCode::Char('w') if control => self.remove(self.word_start(), self.cursor),
            KeyCode::Char('a') if control => self.cursor = self.line_start(),
            KeyCode::Char('e') if control => self.cursor = self.line_end(),
            // Terminals send these for Option+arrow on a Mac.
            KeyCode::Char('b') if alt => self.cursor = self.word_start(),
            KeyCode::Char('f') if alt => self.cursor = self.word_end(),
            KeyCode::Char(ch) if !control && !alt => {
                self.insert(ch.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace if control || alt => self.remove(self.word_start(), self.cursor),
            KeyCode::Backspace => self.remove(self.previous(), self.cursor),
            KeyCode::Delete => self.remove(self.cursor, self.next()),
            KeyCode::Left if control || alt => self.cursor = self.word_start(),
            KeyCode::Right if control || alt => self.cursor = self.word_end(),
            KeyCode::Left => self.cursor = self.previous(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            _ => {}
        }
        self.text.len() != length
    }

    /// Like [`Self::key`] for text with several lines. Plain Enter is left to
    /// the dialog, so a stray line break never ends up in the text.
    pub fn key_multiline(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('j') if control => self.insert("\n"),
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                self.insert("\n");
            }
            KeyCode::Up => {
                if let Some(end) = self.line_start().checked_sub(1) {
                    let start = self.text[..end].rfind('\n').map_or(0, |index| index + 1);
                    self.cursor = self.same_column(start, end);
                }
            }
            KeyCode::Down => {
                let end = self.line_end();
                if end < self.text.len() {
                    let start = end + 1;
                    let end = self.text[start..]
                        .find('\n')
                        .map_or(self.text.len(), |index| start + index);
                    self.cursor = self.same_column(start, end);
                }
            }
            _ => {
                self.key(key);
            }
        }
    }

    /// The position in the line from `start` to `end` below or above the cursor.
    fn same_column(&self, start: usize, end: usize) -> usize {
        let column = self.text[self.line_start()..self.cursor]
            .graphemes(true)
            .count();
        let line = self.text[start..end].graphemes(true).take(column);
        start + line.map(str::len).sum::<usize>()
    }

    /// Insert a paste into a single-line field. Line breaks at the ends are
    /// dropped so a copied line never submits or splits; other control
    /// characters become spaces.
    pub fn paste_line(&mut self, pasted: &str) {
        let line: Zeroizing<String> = Zeroizing::new(
            pasted
                .trim_matches(['\r', '\n'])
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect(),
        );
        self.insert(&line);
    }

    /// Insert a paste into a multi-line field, or explain why it would be
    /// altered. Terminals send line breaks in a paste as carriage returns, so
    /// these are always normalized to line feeds.
    pub fn paste_multiline(&mut self, pasted: &str) -> Result<(), &'static str> {
        let pasted = Zeroizing::new(pasted.replace("\r\n", "\n").replace('\r', "\n"));
        if pasted
            .chars()
            .any(|ch| ch == '\u{fffd}' || (ch.is_control() && ch != '\n' && ch != '\t'))
        {
            return Err("The paste is not plain text; add it as a file instead");
        }
        self.insert(&pasted);
        Ok(())
    }

    /// The part of a single line to show in `columns` cells, and the cursor's
    /// cell within it. Some text after the cursor stays visible if there is any.
    pub fn window(&self, columns: usize) -> (String, usize) {
        let room = columns.saturating_sub(1);
        let reserved = width(self.after()).min(columns / 3);
        let mut shown = super::widgets::tail(self.before(), room.saturating_sub(reserved));
        let cursor = width(&shown);
        let mut used = cursor;
        for grapheme in self.after().graphemes(true) {
            used += width(grapheme);
            if used > columns {
                break;
            }
            shown.push_str(grapheme);
        }
        (shown, cursor)
    }

    /// Bullets in place of the text, scrolled like [`Self::window`]. The length
    /// shows that a paste arrived. The text does not.
    pub fn masked_window(&self, columns: usize) -> (String, usize) {
        if columns == 0 {
            return (String::new(), 0);
        }
        let before = self.before().graphemes(true).count();
        let after = self.after().graphemes(true).count();
        let room = columns.saturating_sub(1);
        let reserved = after.min(columns / 3);
        let shown_before = before.min(room.saturating_sub(reserved));
        let shown_after = after.min(room.saturating_sub(shown_before));
        ("•".repeat(shown_before + shown_after), shown_before)
    }

    /// The text as rows of at most `columns` cells, and the cursor's row and
    /// cell.
    pub fn rows(
        &self,
        columns: usize,
        mut style_at: impl FnMut(usize) -> Style,
    ) -> (Vec<Line<'static>>, (usize, usize)) {
        let mut rows = vec![Line::default()];
        let mut used = 0;
        let mut cursor = (0, 0);
        for (index, grapheme) in self.text.grapheme_indices(true) {
            let shown = match grapheme {
                "\t" => "    ",
                "\n" => "",
                other => other,
            };
            if used + width(shown) > columns && used > 0 {
                rows.push(Line::default());
                used = 0;
            }
            if index == self.cursor {
                cursor = (rows.len() - 1, used);
            }
            if grapheme == "\n" {
                rows.push(Line::default());
                used = 0;
            } else if let Some(row) = rows.last_mut() {
                push_span(row, shown, style_at(index));
                used += width(shown);
            }
        }
        if self.cursor == self.text.len() {
            cursor = (rows.len() - 1, used);
        }
        (rows, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const CONTROL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;

    fn press(field: &mut TextField, keys: &[(KeyCode, KeyModifiers)]) {
        for (code, modifiers) in keys {
            field.key_multiline(KeyEvent::new(*code, *modifiers));
        }
    }

    /// The text with `|` at the cursor.
    fn show(field: &TextField) -> String {
        format!("{}|{}", field.before(), field.after())
    }

    #[test]
    fn edits_at_the_cursor_by_visible_character() {
        let mut field = TextField::from("ae\u{301}👩‍💻z");
        press(&mut field, &[(KeyCode::Left, NONE), (KeyCode::Left, NONE)]);
        assert_eq!(show(&field), "ae\u{301}|👩‍💻z");
        press(&mut field, &[(KeyCode::Delete, NONE)]);
        press(&mut field, &[(KeyCode::Backspace, NONE)]);
        press(&mut field, &[(KeyCode::Char('b'), NONE)]);
        assert_eq!(show(&field), "ab|z");
        // Nothing happens past either end.
        press(&mut field, &[(KeyCode::Home, NONE), (KeyCode::Left, NONE)]);
        press(&mut field, &[(KeyCode::Backspace, NONE)]);
        assert_eq!(show(&field), "|abz");
        press(&mut field, &[(KeyCode::End, NONE), (KeyCode::Right, NONE)]);
        press(&mut field, &[(KeyCode::Delete, NONE)]);
        assert_eq!(show(&field), "abz|");
        assert!(!field.key(KeyEvent::new(KeyCode::Left, NONE)));
        assert!(field.key(KeyEvent::new(KeyCode::Char('u'), CONTROL)));
        assert_eq!(show(&field), "|");
    }

    #[test]
    fn moves_and_deletes_by_word() {
        let mut field = TextField::from("~/dev/my project");
        press(&mut field, &[(KeyCode::Left, ALT)]);
        assert_eq!(show(&field), "~/dev/my |project");
        press(&mut field, &[(KeyCode::Char('w'), CONTROL)]);
        assert_eq!(show(&field), "~/dev/|project");
        press(
            &mut field,
            &[(KeyCode::Char('b'), ALT), (KeyCode::Right, CONTROL)],
        );
        assert_eq!(show(&field), "~/dev|/project");
        press(&mut field, &[(KeyCode::Char('f'), ALT)]);
        assert_eq!(show(&field), "~/dev/project|");
    }

    #[test]
    fn moves_between_lines_keeping_the_column() {
        let mut field = TextField::from("first\nab\nthird");
        press(&mut field, &[(KeyCode::Up, NONE)]);
        assert_eq!(show(&field), "first\nab|\nthird");
        press(&mut field, &[(KeyCode::Up, NONE), (KeyCode::Up, NONE)]);
        assert_eq!(show(&field), "fi|rst\nab\nthird");
        press(&mut field, &[(KeyCode::Down, NONE), (KeyCode::Down, NONE)]);
        press(&mut field, &[(KeyCode::Down, NONE)]);
        assert_eq!(show(&field), "first\nab\nth|ird");
        press(&mut field, &[(KeyCode::Char('e'), CONTROL)]);
        press(&mut field, &[(KeyCode::Enter, NONE), (KeyCode::Enter, ALT)]);
        press(&mut field, &[(KeyCode::Char('j'), CONTROL)]);
        assert_eq!(show(&field), "first\nab\nthird\n\n|");
    }

    #[test]
    fn pastes_at_the_cursor() {
        let mut field = TextField::from("[]");
        press(&mut field, &[(KeyCode::Left, NONE)]);
        field.paste_line("\ra\tb\r\n");
        assert_eq!(show(&field), "[a b|]");
        field.paste_multiline("\r\none\r\ttwo\n").unwrap();
        assert_eq!(show(&field), "[a b\none\n\ttwo\n|]");
        assert!(field.paste_multiline("\u{1b}[31m").is_err());
        assert_eq!(*field.take(), "[a b\none\n\ttwo\n]");
        assert!(field.is_empty());
    }

    #[test]
    fn windows_keep_the_cursor_and_its_surroundings_visible() {
        let mut field = TextField::from("0123456789");
        assert_eq!(field.window(20), ("0123456789".into(), 10));
        assert_eq!(field.window(6), ("56789".into(), 5));
        press(&mut field, &[(KeyCode::Left, NONE); 4]);
        let (shown, cursor) = field.window(6);
        assert_eq!((&*shown, cursor), ("345678", 3));
        press(&mut field, &[(KeyCode::Home, NONE)]);
        assert_eq!(field.window(6), ("012345".into(), 0));
        assert_eq!(TextField::from("项目").window(4), ("目".into(), 2));
        let mut secret = TextField::from("0123456789");
        assert_eq!(secret.masked_window(6), ("•••••".into(), 5));
        press(&mut secret, &[(KeyCode::Left, NONE); 4]);
        assert_eq!(secret.masked_window(6), ("•••••".into(), 3));
        assert!(!secret.masked_window(20).0.contains('0'));
        assert_eq!(secret.masked_window(0), (String::new(), 0));
        for columns in 0..3 {
            assert!(width(&field.window(columns).0) <= columns);
        }
    }

    #[test]
    fn rows_wrap_and_locate_the_cursor() {
        let mut field = TextField::from("项目ab\n\tx");
        let plain = |_| Style::default();
        let (rows, cursor) = field.rows(5, plain);
        assert_eq!(rows, ["项目a", "b", "    x"].map(Line::raw));
        assert_eq!(cursor, (2, 5));
        press(&mut field, &[(KeyCode::Up, NONE), (KeyCode::Right, NONE)]);
        press(&mut field, &[(KeyCode::Left, NONE)]);
        assert_eq!(field.rows(5, plain).1, (0, 4));
        assert_eq!(
            TextField::default().rows(5, plain),
            (vec![Line::default()], (0, 0))
        );
        assert_eq!(TextField::from("a\n").rows(5, plain).1, (1, 0));
    }
}
