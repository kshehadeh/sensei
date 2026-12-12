//! Chooses a file or folder by browsing.

use crate::tui::{
    editor::TextField,
    mouse::ListHit,
    theme::theme,
    widgets::{self, display_path, printable, truncate, truncate_start},
};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    prelude::*,
    widgets::{List, ListItem, ListState, Paragraph},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    folder: bool,
}

#[derive(Clone)]
pub struct FilePicker {
    /// Whether to choose a folder rather than a file.
    folders: bool,
    folder: PathBuf,
    entries: Vec<Entry>,
    filter: TextField,
    /// Positions of the entries that match the filter.
    shown: Vec<usize>,
    selected: ListState,
    list_hit: ListHit,
    problem: Option<String>,
}

impl FilePicker {
    pub fn new(folders: bool, folder: PathBuf) -> Self {
        let mut picker = Self {
            folders,
            folder: PathBuf::new(),
            entries: vec![],
            filter: TextField::default(),
            shown: vec![],
            selected: ListState::default(),
            list_hit: ListHit::default(),
            problem: None,
        };
        picker.open(&folder, None);
        picker
    }

    /// Show another folder, or explain why it cannot be shown.
    fn open(&mut self, folder: &Path, select: Option<&Path>) {
        match read(folder, self.folders) {
            Ok(entries) => {
                self.entries = entries;
                self.folder = folder.into();
                self.problem = None;
                self.filter.clear();
                self.narrow();
                let position = self
                    .entries
                    .iter()
                    .position(|entry| Some(entry.path.as_path()) == select);
                if position.is_some() {
                    self.selected.select(position);
                }
            }
            Err(error) => {
                self.problem = Some(format!("Cannot open {}: {error}", display_path(folder)));
            }
        }
    }

    fn open_parent(&mut self) {
        let folder = self.folder.clone();
        if let Some(parent) = folder.parent() {
            self.open(parent, Some(&folder));
        }
    }

    fn narrow(&mut self) {
        let filter = self.filter.to_lowercase();
        self.shown = (0..self.entries.len())
            .filter(|index| self.entries[*index].name.to_lowercase().contains(&filter))
            .collect();
        let first = (!self.shown.is_empty()).then_some(0);
        self.selected = ListState::default().with_selected(first);
    }

    fn current(&self) -> Option<&Entry> {
        self.entries
            .get(*self.shown.get(self.selected.selected()?)?)
    }

    fn step(&mut self, delta: isize) {
        if let (Some(index), Some(last)) =
            (self.selected.selected(), self.shown.len().checked_sub(1))
        {
            let next = index.saturating_add_signed(delta).min(last);
            self.selected.select(Some(next));
        }
    }

    /// Apply a key, returning the path once one is chosen.
    pub fn key(&mut self, key: KeyEvent) -> Option<PathBuf> {
        match key.code {
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-10),
            KeyCode::PageDown => self.step(10),
            KeyCode::Home => self.step(isize::MIN),
            KeyCode::End => self.step(isize::MAX),
            KeyCode::Left => self.open_parent(),
            KeyCode::Backspace if self.filter.is_empty() => self.open_parent(),
            KeyCode::Right => {
                if let Some(entry) = self.current().filter(|entry| entry.folder).cloned() {
                    if entry.path != self.folder {
                        self.open(&entry.path, None);
                    }
                }
            }
            KeyCode::Enter => {
                let entry = self.current()?.clone();
                if entry.folder && !self.folders {
                    self.open(&entry.path, None);
                } else {
                    return Some(entry.path);
                }
            }
            _ => {
                if self.filter.key(key) {
                    self.problem = None;
                    self.narrow();
                }
            }
        }
        None
    }

    /// Go straight to a pasted or dropped path; filter by anything else.
    pub fn paste(&mut self, text: &str) -> Option<PathBuf> {
        let text = text.trim();
        // Dropping a file on a terminal quotes it or escapes its spaces.
        let unquoted = text.trim_matches(['\'', '"']);
        let mut unescaped = String::new();
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {
            unescaped.extend(if ch == '\\' { chars.next() } else { Some(ch) });
        }
        if text.contains(['/', '\\']) {
            for candidate in [text, unquoted, &unescaped] {
                let Ok(path) = crate::secrets::absolute_path(Path::new(candidate)) else {
                    continue;
                };
                if path.is_dir() {
                    self.open(&path, None);
                    return None;
                }
                if path.is_file() && !self.folders {
                    return Some(path);
                }
            }
            self.problem = Some("There is nothing to choose at the pasted path".into());
            return None;
        }
        self.filter.paste_line(text);
        self.narrow();
        None
    }

    pub fn click(&mut self, position: Position) {
        if let Some(index) = self.list_hit.item_at(position) {
            self.selected.select(Some(index));
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let [folder, filter, _, list, problem] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(u16::from(self.problem.is_some())),
        ])
        .areas(area);
        let columns = usize::from(area.width);
        let path = truncate_start(&printable(&display_path(&self.folder)), columns);
        frame.render_widget(Paragraph::new(path).style(theme.title()), folder);
        let [sign, text] =
            Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(filter);
        frame.render_widget(Paragraph::new("/").style(theme.key()), sign);
        let hint = "type to filter, or paste a path";
        widgets::input_text(frame, text, &self.filter, hint, true);
        if self.shown.is_empty() {
            let text = if self.entries.is_empty() {
                "This folder is empty."
            } else {
                "Nothing matches the filter."
            };
            frame.render_widget(Paragraph::new(text).style(theme.muted()), list);
        }
        let rows = self.shown.iter().enumerate().map(|(row, index)| {
            let entry = &self.entries[*index];
            let active = Some(row) == self.selected.selected();
            let name = truncate(&printable(&entry.name), columns.saturating_sub(2));
            let style = if active {
                theme.selected()
            } else if entry.folder {
                theme.accent()
            } else {
                Style::new()
            };
            Line::from(vec![
                widgets::selection_bar(active),
                Span::styled(name, style),
            ])
        });
        let rows = rows.map(ListItem::new).collect();
        self.list_hit
            .render(frame, list, &mut self.selected, List::default(), rows);
        if let Some(text) = &self.problem {
            let text = truncate(&format!("! {}", printable(text)), columns);
            frame.render_widget(Paragraph::new(text).style(theme.warning()), problem);
        }
    }
}

/// List a folder, with folders first. Dotfiles are included because they are
/// often what should be stored. Links are shown as what they lead to.
fn read(folder: &Path, folders_only: bool) -> io::Result<Vec<Entry>> {
    let mut entries = vec![];
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        let is_folder = metadata.is_dir();
        if is_folder || (metadata.is_file() && !folders_only) {
            let name = entry.file_name().to_string_lossy().into_owned();
            entries.push(Entry {
                name: if is_folder { name + "/" } else { name },
                path,
                folder: is_folder,
            });
        }
    }
    entries.sort_by_key(|entry| (!entry.folder, entry.name.to_lowercase()));
    if folders_only {
        let this = Entry {
            name: "./ (this folder)".into(),
            path: folder.into(),
            folder: true,
        };
        entries.insert(0, this);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::backend::TestBackend;

    fn press(picker: &mut FilePicker, code: KeyCode) -> Option<PathBuf> {
        picker.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn names(picker: &FilePicker) -> Vec<&str> {
        let name = |index: &usize| picker.entries[*index].name.as_str();
        picker.shown.iter().map(name).collect()
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("sub dir/inner")).unwrap();
        fs::write(root.join(".env"), "").unwrap();
        fs::write(root.join("Beta.txt"), "").unwrap();
        fs::write(root.join("sub dir/a file"), "").unwrap();
        (dir, root)
    }

    #[test]
    fn browses_filters_and_chooses_a_file() {
        let (_dir, root) = fixture();
        let mut picker = FilePicker::new(false, root.clone());
        assert_eq!(names(&picker), ["sub dir/", ".env", "Beta.txt"]);
        assert_eq!(press(&mut picker, KeyCode::Enter), None);
        assert_eq!(names(&picker), ["inner/", "a file"]);
        // Going back up selects the folder that was left.
        press(&mut picker, KeyCode::Backspace);
        assert_eq!(picker.current().unwrap().name, "sub dir/");
        for ch in "BETA".chars() {
            press(&mut picker, KeyCode::Char(ch));
        }
        assert_eq!(names(&picker), ["Beta.txt"]);
        assert_eq!(press(&mut picker, KeyCode::Right), None);
        let chosen = press(&mut picker, KeyCode::Enter);
        assert_eq!(chosen.unwrap(), root.join("Beta.txt"));
        press(&mut picker, KeyCode::Char('z'));
        assert_eq!(press(&mut picker, KeyCode::Enter), None);
    }

    #[test]
    fn chooses_folders_including_the_open_one() {
        let (_dir, root) = fixture();
        let mut picker = FilePicker::new(true, root.clone());
        assert_eq!(names(&picker), ["./ (this folder)", "sub dir/"]);
        press(&mut picker, KeyCode::Right);
        assert_eq!(picker.folder, root);
        assert_eq!(press(&mut picker, KeyCode::Enter).unwrap(), root);
        press(&mut picker, KeyCode::Down);
        let chosen = press(&mut picker, KeyCode::Enter).unwrap();
        assert_eq!(chosen, root.join("sub dir"));
        press(&mut picker, KeyCode::Right);
        assert_eq!(picker.folder, root.join("sub dir"));
    }

    #[test]
    fn accepts_pasted_and_dropped_paths() {
        let (_dir, root) = fixture();
        let file = root.join("sub dir/a file");
        let plain = file.to_str().unwrap().to_string();
        let mut forms = vec![format!("{plain}\n"), format!("'{plain}'")];
        if cfg!(unix) {
            forms.push(plain.replace(' ', "\\ "));
        }
        for pasted in forms {
            let mut picker = FilePicker::new(false, root.clone());
            assert_eq!(picker.paste(&pasted).as_ref(), Some(&file), "{pasted}");
        }
        let mut picker = FilePicker::new(true, root.clone());
        assert_eq!(picker.paste(&plain), None);
        assert!(picker.problem.is_some());
        assert_eq!(picker.paste(root.join("sub dir").to_str().unwrap()), None);
        assert_eq!(names(&picker), ["./ (this folder)", "inner/"]);
        picker.paste("inn");
        assert_eq!(names(&picker), ["inner/"]);
    }

    #[test]
    fn problems_keep_the_current_folder() {
        let (_dir, root) = fixture();
        let mut picker = FilePicker::new(false, root.clone());
        fs::remove_dir_all(root.join("sub dir")).unwrap();
        press(&mut picker, KeyCode::Enter);
        assert_eq!(picker.folder, root);
        for (width, height) in [(1, 1), (10, 3), (60, 12)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| picker.draw(frame, frame.area()))
                .unwrap();
            if width == 60 {
                assert!(terminal.backend().to_string().contains("! Cannot open"));
            }
        }
    }
}
