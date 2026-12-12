//! The dialogs that change the vault, and the changes they ask for.

use super::picker::FilePicker;
use crate::{
    secrets::{
        Control, edit, human_size,
        keep::{self, Keep, Source, Target},
        labels,
        provider::{Detail, Item, Provider},
        tags, type_label,
    },
    tui::{
        editor::TextField,
        theme::theme,
        widgets::{self, Hint, Tone, display_path, printable, truncate},
    },
};
use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use std::path::PathBuf;
use zeroize::Zeroizing;

const KINDS: [(&str, &str, &str); 3] = [
    (tags::TYPE_FILE, "File", "Stored exactly as it is"),
    (
        tags::TYPE_FOLDER,
        "Folder",
        "Stored as a ZIP, with everything in it",
    ),
    (tags::TYPE_TEXT, "Text", "Typed or pasted, and hidden"),
];

/// An open dialog.
pub enum Edit {
    /// Choose what to add.
    Add(usize),
    /// Choose a path or enter text.
    Source(Draft),
    /// Name and describe a new item.
    Details(Draft),
    /// Confirm replacing an item's content.
    Replace(Draft),
    Rename {
        item: Item,
        name: TextField,
    },
    /// Edit a description and labels.
    Describe {
        detail: Detail,
        form: Form,
    },
    Delete(Item),
}

/// Content being added, or replacing an existing item's. Everything entered is
/// kept while moving between dialogs and after a failure.
pub struct Draft {
    kind: &'static str,
    picker: FilePicker,
    text: TextField,
    shown: bool,
    problem: Option<&'static str>,
    path: Option<PathBuf>,
    replacing: Option<Item>,
    form: Form,
}

impl Draft {
    fn new(kind: &'static str, replacing: Option<Item>) -> Self {
        let folder = std::env::current_dir().unwrap_or_else(|_| "/".into());
        Self {
            kind,
            picker: FilePicker::new(kind == tags::TYPE_FOLDER, folder),
            text: TextField::default(),
            shown: false,
            problem: None,
            path: None,
            replacing,
            form: Form::new([
                ("Name", String::new()),
                ("Description", String::new()),
                ("Tags", String::new()),
            ]),
        }
    }

    /// Continue with a chosen path, suggesting its name for the item.
    fn choose(mut self, path: PathBuf) -> Edit {
        let name = |path: &PathBuf| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let suggested = self.path.as_ref().map(name).unwrap_or_default();
        if *self.form.fields[0].1 == *suggested {
            self.form.fields[0].1 = name(&path).into();
        }
        self.path = Some(path);
        self.next()
    }

    fn next(self) -> Edit {
        if self.replacing.is_some() {
            Edit::Replace(self)
        } else {
            Edit::Details(self)
        }
    }

    fn describe(&self) -> String {
        match &self.path {
            Some(path) if self.kind != tags::TYPE_TEXT => {
                format!("{} · {}", self.kind, display_path(path))
            }
            _ => format!("{} · {}", self.kind, human_size(self.text.len() as u64)),
        }
    }

    fn change(&self) -> Change {
        let source = match &self.path {
            Some(path) if self.kind != tags::TYPE_TEXT => Source::Path(path.clone()),
            _ => Source::Text(Zeroizing::new(self.text.to_string())),
        };
        Change::Keep(match &self.replacing {
            Some(item) => Keep {
                name: item.title.clone(),
                source,
                tags: vec![],
                description: None,
                target: Target::Replace(item.id.clone()),
            },
            None => Keep {
                name: self.form.text(0),
                source,
                tags: split_labels(&self.form.fields[2].1),
                description: Some(self.form.text(1)).filter(|text| !text.is_empty()),
                target: Target::New,
            },
        })
    }
}

/// Labelled fields filled in one after another.
pub struct Form {
    fields: Vec<(&'static str, TextField)>,
    focus: usize,
}

impl Form {
    fn new<const N: usize>(fields: [(&'static str, String); N]) -> Self {
        Self {
            fields: fields.map(|(label, text)| (label, text.into())).into(),
            focus: 0,
        }
    }

    fn text(&self, index: usize) -> String {
        self.fields[index].1.trim().into()
    }

    /// Apply a key, returning whether the form was submitted.
    fn key(&mut self, key: KeyEvent) -> bool {
        let count = self.fields.len();
        match key.code {
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::Enter if self.focus + 1 == count => return true,
            KeyCode::Enter | KeyCode::Tab | KeyCode::Down => self.focus = (self.focus + 1) % count,
            KeyCode::BackTab | KeyCode::Up => self.focus = (self.focus + count - 1) % count,
            _ => {
                self.fields[self.focus].1.key(key);
            }
        }
        false
    }

    /// Rows needed to show every field with its border.
    fn height(&self) -> u16 {
        self.fields.len() as u16 * 4
    }

    fn draw(&self, frame: &mut Frame, area: Rect) {
        let full = area.height >= self.height();
        let rows = Layout::vertical(vec![
            Constraint::Length(if full { 4 } else { 1 });
            self.fields.len()
        ])
        .split(area);
        for (index, (label, value)) in self.fields.iter().enumerate() {
            let placeholder = match *label {
                "Tags" => "project/api, team/web",
                "Description" => "Optional; do not include anything secret",
                _ => "",
            };
            let draw = if full {
                widgets::input
            } else {
                widgets::compact_input
            };
            let focused = index == self.focus;
            draw(frame, rows[index], label, value, placeholder, focused);
        }
    }
}

fn split_labels(text: &str) -> Vec<String> {
    text.split(',')
        .map(|label| label.trim().to_string())
        .filter(|label| !label.is_empty())
        .collect()
}

/// What a key did to a dialog.
pub enum Step {
    Stay(Edit),
    Close,
    /// Make a change. The dialog is shown again if it fails.
    Submit(Edit, Change),
}

impl Edit {
    pub fn add() -> Self {
        Self::Add(0)
    }

    /// Start replacing an item's content, if it may be replaced.
    pub fn replace(item: &Item) -> Option<Self> {
        let kind = keep::replaceable_kind(item)?;
        Some(Self::Source(Draft::new(kind, Some(item.clone()))))
    }

    pub fn rename(item: &Item) -> Self {
        Self::Rename {
            item: item.clone(),
            name: item.title.clone().into(),
        }
    }

    pub fn describe(detail: Detail) -> Self {
        let form = Form::new([
            ("Description", one_line(&detail.description)),
            ("Tags", own_labels(&detail.item).join(", ")),
        ]);
        Self::Describe { detail, form }
    }

    pub fn key(self, key: KeyEvent) -> Step {
        let back = key.code == KeyCode::Esc;
        match self {
            Self::Add(index) => match key.code {
                KeyCode::Esc => Step::Close,
                KeyCode::Enter => Step::Stay(Self::Source(Draft::new(KINDS[index].0, None))),
                KeyCode::Up | KeyCode::Char('k') => {
                    Step::Stay(Self::Add((index + KINDS.len() - 1) % KINDS.len()))
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    Step::Stay(Self::Add((index + 1) % KINDS.len()))
                }
                _ => Step::Stay(Self::Add(index)),
            },
            Self::Source(draft) if back => match draft.replacing {
                Some(_) => Step::Close,
                None => {
                    let index = KINDS.iter().position(|(kind, ..)| *kind == draft.kind);
                    Step::Stay(Self::Add(index.unwrap_or(0)))
                }
            },
            Self::Source(mut draft) if draft.kind == tags::TYPE_TEXT => {
                draft.problem = None;
                if key.code == KeyCode::Enter && key.modifiers.is_empty() {
                    if !draft.text.is_empty() {
                        return Step::Stay(draft.next());
                    }
                    draft.problem = Some("Enter some text first");
                } else if key.code == KeyCode::Char('t')
                    && key.modifiers.contains(KeyModifiers::CONTROL)
                {
                    draft.shown = !draft.shown;
                } else {
                    draft.text.key_multiline(key);
                }
                Step::Stay(Self::Source(draft))
            }
            Self::Source(mut draft) => Step::Stay(match draft.picker.key(key) {
                Some(path) => draft.choose(path),
                None => Self::Source(draft),
            }),
            Self::Details(draft) | Self::Replace(draft) if back => Step::Stay(Self::Source(draft)),
            Self::Details(mut draft) => {
                if draft.form.key(key) {
                    let change = draft.change();
                    Step::Submit(Self::Details(draft), change)
                } else {
                    Step::Stay(Self::Details(draft))
                }
            }
            Self::Replace(draft) => match key.code {
                KeyCode::Char('y') => {
                    let change = draft.change();
                    Step::Submit(Self::Replace(draft), change)
                }
                KeyCode::Char('n') => Step::Close,
                _ => Step::Stay(Self::Replace(draft)),
            },
            Self::Rename { .. } | Self::Describe { .. } | Self::Delete(_) if back => Step::Close,
            Self::Rename { item, mut name } => {
                if key.code == KeyCode::Enter {
                    let change = Change::Rename {
                        id: item.id.clone(),
                        name: name.trim().into(),
                    };
                    return Step::Submit(Self::Rename { item, name }, change);
                }
                name.key(key);
                Step::Stay(Self::Rename { item, name })
            }
            Self::Describe { detail, mut form } => {
                if !form.key(key) {
                    return Step::Stay(Self::Describe { detail, form });
                }
                // A description with several lines is shown as one, so leave
                // it alone unless it was edited.
                let text = form.text(0);
                let change = Change::Describe {
                    id: detail.item.id.clone(),
                    name: detail.item.title.clone(),
                    description: (text != one_line(&detail.description).trim()).then_some(text),
                    labels: split_labels(&form.fields[1].1),
                };
                Step::Submit(Self::Describe { detail, form }, change)
            }
            Self::Delete(item) => match key.code {
                KeyCode::Char('y') => {
                    let change = Change::Delete {
                        id: item.id.clone(),
                        name: item.title.clone(),
                    };
                    Step::Submit(Self::Delete(item), change)
                }
                KeyCode::Char('n') => Step::Close,
                _ => Step::Stay(Self::Delete(item)),
            },
        }
    }

    pub fn click(&mut self, position: Position, hit: Option<usize>) {
        match self {
            Self::Add(selected) => {
                if let Some(index) = hit {
                    *selected = index;
                }
            }
            Self::Source(draft) if draft.kind != tags::TYPE_TEXT => draft.picker.click(position),
            _ => {}
        }
    }

    pub fn paste(self, text: &str) -> Self {
        match self {
            Self::Source(mut draft) if draft.kind == tags::TYPE_TEXT => {
                draft.problem = draft.text.paste_multiline(text).err();
                Self::Source(draft)
            }
            Self::Source(mut draft) => match draft.picker.paste(text) {
                Some(path) => draft.choose(path),
                None => Self::Source(draft),
            },
            Self::Details(mut draft) => {
                let focus = draft.form.focus;
                draft.form.fields[focus].1.paste_line(text);
                Self::Details(draft)
            }
            Self::Describe { detail, mut form } => {
                form.fields[form.focus].1.paste_line(text);
                Self::Describe { detail, form }
            }
            Self::Rename { item, mut name } => {
                name.paste_line(text);
                Self::Rename { item, name }
            }
            other => other,
        }
    }

    pub fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        const CANCEL: Hint = ("esc", "cancel");
        const BACK: Hint = ("esc", "back");
        match self {
            Self::Add(_) => (vec![("↑↓", "choose"), ("⏎", "continue")], vec![CANCEL]),
            Self::Source(draft) => {
                let back = if draft.replacing.is_some() {
                    CANCEL
                } else {
                    BACK
                };
                let hints = if draft.kind == tags::TYPE_TEXT {
                    let reveal = if draft.shown { "hide" } else { "show" };
                    vec![
                        ("⏎", "continue"),
                        ("^T", reveal),
                        ("^J", "new line"),
                        ("^U", "clear"),
                    ]
                } else if draft.kind == tags::TYPE_FOLDER {
                    vec![
                        ("⏎", "choose"),
                        ("→", "open"),
                        ("←", "up"),
                        ("↑↓", "browse"),
                    ]
                } else {
                    vec![("⏎", "open or choose"), ("←", "up"), ("↑↓", "browse")]
                };
                (hints, vec![back])
            }
            Self::Details(_) => (
                vec![
                    ("⏎", "next or save"),
                    ("tab", "switch field"),
                    ("^S", "save"),
                ],
                vec![BACK],
            ),
            Self::Describe { .. } => (
                vec![
                    ("⏎", "next or save"),
                    ("tab", "switch field"),
                    ("^S", "save"),
                ],
                vec![CANCEL],
            ),
            Self::Replace(_) => (vec![("y", "replace"), ("n", "cancel")], vec![BACK]),
            Self::Rename { .. } => (vec![("⏎", "rename"), ("^U", "clear")], vec![CANCEL]),
            Self::Delete(_) => (vec![("y", "delete"), ("n", "cancel")], vec![CANCEL]),
        }
    }

    /// Draw the dialog. `deletion` explains what deleting means in this vault.
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        deletion: &str,
        list_hit: &mut crate::tui::mouse::ListHit,
    ) {
        let theme = theme();
        let confirm = |frame: &mut Frame, title: &str, item: &Item, lines: Vec<String>| {
            let mut text = vec![
                Line::styled(truncate(&printable(&item.title), 60), theme.title()),
                Line::styled(type_label(item), theme.muted()),
                Line::default(),
            ];
            text.extend(lines.iter().map(|line| Line::raw(printable(line))));
            let text = Paragraph::new(text).wrap(Wrap { trim: false });
            let columns = area.width.min(68);
            let height = text.line_count(columns.saturating_sub(6).max(1)) as u16 + 4;
            let size = (columns, height);
            let inner = widgets::dialog(frame, area, title, size, Some(Tone::Warning));
            frame.render_widget(text, inner);
        };
        match self {
            Self::Add(selected) => {
                let inner = widgets::dialog(frame, area, "Add to the vault", (60, 10), None);
                let mut lines = vec![];
                for (index, (_, name, about)) in KINDS.iter().enumerate() {
                    list_hit.push(
                        Rect::new(inner.x, inner.y + lines.len() as u16, inner.width, 2)
                            .intersection(inner),
                        index,
                    );
                    let active = index == *selected;
                    lines.push(Line::from(vec![
                        Span::styled(
                            if active { "● " } else { "○ " },
                            if active {
                                theme.accent()
                            } else {
                                theme.muted()
                            },
                        ),
                        Span::styled(
                            *name,
                            if active {
                                theme.selected()
                            } else {
                                Style::new()
                            },
                        ),
                    ]));
                    lines.push(Line::styled(format!("  {about}"), theme.muted()));
                }
                frame.render_widget(Paragraph::new(lines), inner);
            }
            Self::Source(draft) if draft.kind == tags::TYPE_TEXT => {
                let title = match &draft.replacing {
                    Some(item) => format!("New text for {}", printable(&item.title)),
                    None => "Text to add".into(),
                };
                let height = area.height.min(18);
                let inner = widgets::dialog(frame, area, &truncate(&title, 60), (76, height), None);
                let [field, problem] =
                    Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
                widgets::text_area(
                    frame,
                    field,
                    if draft.shown { "Text" } else { "Text (hidden)" },
                    &draft.text,
                    "Type or paste",
                    widgets::TextAreaStyle::Plain {
                        masked: !draft.shown,
                    },
                    true,
                );
                if let Some(text) = draft.problem {
                    frame.render_widget(
                        Paragraph::new(format!("! {text}")).style(theme.warning()),
                        problem,
                    );
                }
            }
            Self::Source(draft) => {
                let title = match &draft.replacing {
                    Some(item) => format!("New {} for {}", draft.kind, printable(&item.title)),
                    None => format!("Choose a {}", draft.kind),
                };
                let size = (76, area.height.min(24));
                let inner = widgets::dialog(frame, area, &truncate(&title, 60), size, None);
                draft.picker.draw(frame, inner);
            }
            Self::Details(draft) => {
                let height = draft.form.height() + 5;
                let inner = widgets::dialog(frame, area, "Add to the vault", (76, height), None);
                let [about, _, form] = Layout::vertical([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(0),
                ])
                .areas(inner);
                let text = truncate(&printable(&draft.describe()), usize::from(about.width));
                frame.render_widget(Paragraph::new(text).style(theme.muted()), about);
                draft.form.draw(frame, form);
            }
            Self::Describe { detail, form } => {
                let height = form.height() + 5;
                let inner = widgets::dialog(frame, area, "Edit details", (76, height), None);
                let [about, _, fields] = Layout::vertical([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(0),
                ])
                .areas(inner);
                let text = truncate(&printable(&detail.item.title), usize::from(about.width));
                frame.render_widget(Paragraph::new(text).style(theme.muted()), about);
                form.draw(frame, fields);
            }
            Self::Rename { name, .. } => {
                let inner = widgets::dialog(frame, area, "Rename item", (68, 8), None);
                widgets::input(frame, inner, "Name", name, "", true);
            }
            Self::Replace(draft) => {
                if let Some(item) = &draft.replacing {
                    let lines = vec![
                        format!("Its content will be replaced with {}.", draft.describe()),
                        "Its name, description, and tags are kept.".into(),
                        String::new(),
                        "y  Replace       n  Cancel       Esc  Back".into(),
                    ];
                    confirm(frame, "Replace content?", item, lines);
                }
            }
            Self::Delete(item) => {
                let lines = vec![
                    deletion.into(),
                    String::new(),
                    "y  Delete       n / Esc  Cancel".into(),
                ];
                confirm(frame, "Delete from the vault?", item, lines);
            }
        }
    }
}

fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// Labels that can be edited. A bare `store` tag cannot be written as one.
fn own_labels(item: &Item) -> Vec<&str> {
    let mut labels = labels(item);
    labels.retain(|label| *label != tags::ROOT);
    labels
}

/// A change to make in the vault.
pub enum Change {
    Keep(Keep),
    Rename {
        id: String,
        name: String,
    },
    Describe {
        id: String,
        name: String,
        description: Option<String>,
        labels: Vec<String>,
    },
    Delete {
        id: String,
        name: String,
    },
}

/// A change that was made.
pub struct Changed {
    pub message: String,
    /// Why it was made only in part.
    pub warning: Option<String>,
    /// The item to select afterwards.
    pub select: Option<String>,
}

impl Change {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Delete { .. } => "deleting the item",
            _ => "saving the item",
        }
    }

    pub fn apply(self, vault: &dyn Provider, control: &Control) -> Result<Changed> {
        let done = |message: String, select: Option<String>| Changed {
            message,
            warning: None,
            select,
        };
        Ok(match self {
            Self::Keep(request) => {
                let kept = keep::keep(vault, request, control)?;
                let verb = if kept.created { "Added" } else { "Replaced" };
                let size = human_size(kept.size);
                Changed {
                    message: format!("{verb} {} ({}, {size})", kept.name, kept.kind),
                    warning: kept.incomplete,
                    select: kept.id,
                }
            }
            Self::Rename { id, name } => {
                edit::rename(vault, &id, &name).context("Not renamed")?;
                done(format!("Renamed to {name}"), Some(id))
            }
            Self::Describe {
                id,
                name,
                description,
                labels,
            } => {
                edit::update(vault, &id, description.as_deref(), &labels).context("Not saved")?;
                done(format!("Saved details of {name}"), Some(id))
            }
            Self::Delete { id, name } => {
                edit::delete(vault, &id).context("Not deleted")?;
                done(format!("Deleted {name}"), None)
            }
        })
    }
}
