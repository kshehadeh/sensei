//! The Notes tab: read and write markdown that stays in a note-taking app.

use super::{
    editor::TextField,
    feature::{Feature, QuitState},
    job::Job,
    theme::theme,
    widgets::{self, Hint, Notice, Tone, field, heading, printable, truncate, width},
};
use crate::{
    notes::{self, Summary, config, describe, local_time, notion, provider::Provider, sort},
    process::{Cancelled, Control},
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    prelude::*,
    widgets::{
        Block, BorderType, HighlightSpacing, List, ListItem, ListState, Padding, Paragraph, Wrap,
    },
};
use std::{borrow::Cow, sync::Arc, time::Instant};

mod markdown;
mod root;
use markdown::{Highlights, display_source};
use root::RootPicker;

#[cfg(feature = "screenshots")]
pub(super) mod fixtures;

pub(super) const WORKER_NAME: &str = "sensei-notes";
const SPLIT_MIN_WIDTH: u16 = 84;
const LABEL_WIDTH: usize = 10;

type OpenNotes = Arc<dyn Fn(Control) -> Result<Box<dyn Provider>> + Send + Sync>;

/// The notes the tab shows. They are opened again for each operation.
#[derive(Clone)]
struct Book {
    provider: &'static str,
    deletion: &'static str,
    location: String,
    open: OpenNotes,
}

enum Connection {
    Book(Book),
    NeedsRoot(String),
}

type Connect = fn(Option<&str>) -> Result<Option<Connection>>;

fn connect(id: Option<&str>) -> Result<Option<Connection>> {
    let (connection_id, connection) = {
        let loaded = config::Config::open()?;
        if loaded.connections.is_empty() {
            return Ok(None);
        }
        let (connection_id, connection) = loaded.select(id)?;
        (connection_id.to_string(), connection.clone())
    };
    let connection = notes::adopt_keychain_token(&connection_id, connection)?;
    let definition = notes::definition(&connection)?;
    if definition.name == notion::DEFINITION.name && notion::needs_root(&connection.settings) {
        return Ok(Some(Connection::NeedsRoot(connection_id)));
    }
    let settings = connection.settings.clone();
    let open_with = definition.open;
    let open: OpenNotes = Arc::new(move |control| open_with(&settings, control));
    Ok(Some(Connection::Book(Book {
        provider: definition.display_name,
        deletion: definition.deletion,
        location: describe(&connection),
        open,
    })))
}

enum State {
    Idle,
    NotSetUp,
    NeedsRoot(String),
    Failed(String),
    Ready,
}

#[derive(Clone)]
struct Existing {
    id: String,
    updated: Option<DateTime<Utc>>,
    original_title: String,
    original_body: String,
    /// The provider's original spelling, if it differs from the draft.
    raw_body: Option<Arc<str>>,
}

#[derive(Clone)]
struct Draft {
    title: TextField,
    body: TextField,
    highlights: Option<Highlights>,
    /// 0 is the title, 1 is the markdown.
    focus: usize,
    existing: Option<Existing>,
}

impl Draft {
    fn create() -> Self {
        Self {
            title: TextField::default(),
            body: TextField::default(),
            highlights: None,
            focus: 0,
            existing: None,
        }
    }

    fn edit(note: &Summary, markdown: &str) -> Self {
        let (body, raw_body) = match display_source(markdown) {
            Cow::Borrowed(source) => (source.to_owned(), None),
            Cow::Owned(source) => (source, Some(Arc::from(markdown))),
        };
        Self {
            title: TextField::from(note.title.clone()),
            body: TextField::from(body.clone()),
            highlights: None,
            focus: 1,
            existing: Some(Existing {
                id: note.id.clone(),
                updated: note.updated,
                original_title: note.title.clone(),
                original_body: body,
                raw_body,
            }),
        }
    }
}

enum Modal {
    Help,
    Quit(Option<Box<Modal>>),
    Draft(Draft),
    Delete(Summary),
    Root(RootPicker),
    View {
        note: Summary,
        markdown: String,
        shown_markdown: Option<String>,
        highlights: Highlights,
        scroll: u16,
    },
}

enum Done {
    Notes(Vec<Summary>),
    Read {
        note: Summary,
        markdown: String,
        /// Open the editor instead of the viewer.
        edit: bool,
    },
    Saved {
        message: String,
        notes: Result<Vec<Summary>>,
        select: String,
    },
    Opened,
    RootPages(Vec<notion::RootPage>),
    RootSet,
}

struct Running {
    label: &'static str,
    job: Job<Done>,
    kind: Work,
}

enum Work {
    Read,
    /// A change. The editor is shown again when a save fails.
    Change(Option<Draft>),
    RootPages,
    SetRoot,
}

pub struct NotesTab {
    connection: Option<String>,
    connect: Connect,
    book: Option<Book>,
    state: State,
    notes: Vec<Summary>,
    /// Indexes into `notes` that the filter shows, in list order.
    rows: Vec<usize>,
    filter: TextField,
    filtering: bool,
    selected: ListState,
    list_hit: super::mouse::ListHit,
    scroll: u16,
    modal: Option<Modal>,
    running: Option<Running>,
    notice: Option<Notice>,
    quit: bool,
    quitting: bool,
    announce: bool,
    clipboard: Option<arboard::Clipboard>,
}

impl NotesTab {
    pub fn new(connection: Option<String>) -> Self {
        Self {
            connection,
            connect,
            book: None,
            state: State::Idle,
            notes: vec![],
            rows: vec![],
            filter: TextField::default(),
            filtering: false,
            selected: ListState::default(),
            list_hit: Default::default(),
            scroll: 0,
            modal: None,
            running: None,
            notice: None,
            quit: false,
            quitting: false,
            announce: false,
            clipboard: None,
        }
    }

    fn notify(&mut self, tone: Tone, text: impl Into<String>) {
        self.notice = Some(Notice::new(tone, text));
    }

    fn current(&self) -> Option<&Summary> {
        let index = *self.rows.get(self.selected.selected()?)?;
        self.notes.get(index)
    }

    fn load(&mut self) {
        // The running operation belongs to the current connection, so keep it
        // until that operation is done.
        if self.is_busy() {
            return;
        }
        match (self.connect)(self.connection.as_deref()) {
            Ok(Some(Connection::Book(book))) => {
                self.book = Some(book);
                if !matches!(self.state, State::Ready) {
                    self.state = State::Idle;
                }
                self.run("loading notes", |notes, _| notes.list().map(Done::Notes));
            }
            Ok(Some(Connection::NeedsRoot(id))) => {
                self.book = None;
                self.notes.clear();
                self.arrange(None);
                self.filter.clear();
                self.state = State::NeedsRoot(id);
            }
            Ok(None) => self.state = State::NotSetUp,
            Err(error) => self.fail(&error),
        }
    }

    fn open_root_picker(&mut self) {
        if self.is_busy() {
            return;
        }
        let State::NeedsRoot(id) = &self.state else {
            return;
        };
        let id = id.clone();
        self.modal = Some(Modal::Root(RootPicker::default()));
        self.running = Some(Running {
            label: "loading Notion pages",
            job: Job::start(WORKER_NAME, move |control, _| {
                notion::root_pages(&id, control.clone()).map(Done::RootPages)
            }),
            kind: Work::RootPages,
        });
    }

    fn root_key(&mut self, mut picker: RootPicker, key: KeyEvent) {
        if let Some(running) = &self.running {
            if key.code == KeyCode::Esc && matches!(running.kind, Work::RootPages) {
                running.job.cancel();
                return;
            }
        } else {
            match key.code {
                KeyCode::Esc => return,
                KeyCode::Char('r') => return self.open_root_picker(),
                KeyCode::Enter => {
                    if let (State::NeedsRoot(id), Some(parent)) = (&self.state, picker.current()) {
                        let (id, parent) = (id.clone(), parent.id.clone());
                        picker.error = None;
                        self.running = Some(Running {
                            label: "setting up the notes database",
                            job: Job::start(WORKER_NAME, move |control, _| {
                                notion::set_root(&id, &parent, control.clone())?;
                                Ok(Done::RootSet)
                            }),
                            kind: Work::SetRoot,
                        });
                    }
                }
                code => picker.navigate(code),
            }
        }
        self.modal = Some(Modal::Root(picker));
    }

    fn fail(&mut self, error: &anyhow::Error) {
        if matches!(self.state, State::Ready) {
            self.notify(Tone::Error, format!("{error:#}"));
        } else {
            self.state = State::Failed(format!("{error:#}"));
        }
    }

    fn run(
        &mut self,
        label: &'static str,
        work: impl FnOnce(&dyn Provider, &Control) -> Result<Done> + Send + 'static,
    ) {
        self.start(Work::Read, label, work);
    }

    fn start(
        &mut self,
        kind: Work,
        label: &'static str,
        work: impl FnOnce(&dyn Provider, &Control) -> Result<Done> + Send + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        let Some(book) = &self.book else {
            return;
        };
        let open = book.open.clone();
        let job = Job::start(WORKER_NAME, move |control, _| {
            work(open(control.clone())?.as_ref(), control)
        });
        self.running = Some(Running { label, job, kind });
    }

    fn is_busy(&mut self) -> bool {
        if let Some(running) = &self.running {
            self.notify(
                Tone::Info,
                format!("Still {} · esc to cancel", running.label),
            );
        }
        self.running.is_some()
    }

    fn arrange(&mut self, keep: Option<&str>) {
        let query = self.filter.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.rows = self
            .notes
            .iter()
            .enumerate()
            .filter(|(_, note)| {
                let title = note.title.to_lowercase();
                words.iter().all(|word| title.contains(word))
            })
            .map(|(index, _)| index)
            .collect();
        let selected = keep
            .and_then(|id| {
                self.rows
                    .iter()
                    .position(|index| self.notes[*index].id == id)
            })
            .or(self.selected.selected())
            .filter(|index| *index < self.rows.len())
            .or_else(|| (!self.rows.is_empty()).then_some(0));
        self.selected.select(selected);
    }

    fn step(&mut self, delta: isize) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let current = self.selected.selected().unwrap_or(0);
        let next = match delta {
            isize::MIN => 0,
            isize::MAX => count - 1,
            value if value < 0 => current.saturating_sub(value.unsigned_abs()),
            value => current.saturating_add(value as usize).min(count - 1),
        };
        self.select_row(next);
    }

    fn select_row(&mut self, index: usize) {
        self.selected.select(Some(index));
        self.scroll = 0;
    }

    fn finish(&mut self, result: Result<Done>) {
        match result {
            Ok(Done::Notes(mut notes)) => {
                let first = !matches!(self.state, State::Ready);
                self.state = State::Ready;
                sort(&mut notes);
                let keep = self.current().map(|note| note.id.clone());
                self.notes = notes;
                self.arrange(keep.as_deref());
                if !first && std::mem::take(&mut self.announce) {
                    self.notify(Tone::Success, "Notes refreshed");
                }
            }
            Ok(Done::Read {
                note,
                markdown,
                edit,
            }) => {
                self.filtering = false;
                self.modal = Some(if edit {
                    Modal::Draft(Draft::edit(&note, &markdown))
                } else {
                    let shown_markdown = match display_source(&markdown) {
                        Cow::Borrowed(_) => None,
                        Cow::Owned(source) => Some(source),
                    };
                    Modal::View {
                        note,
                        highlights: Highlights::new(
                            shown_markdown.as_deref().unwrap_or(&markdown),
                            theme(),
                        ),
                        markdown,
                        shown_markdown,
                        scroll: 0,
                    }
                });
            }
            Ok(Done::Saved {
                message,
                notes,
                select,
            }) => self.saved(message, notes, select),
            Ok(Done::Opened) => self.notify(Tone::Success, "Opened the note"),
            Ok(Done::RootPages(pages)) => {
                if let Some(Modal::Root(picker)) = &mut self.modal {
                    picker.set_pages(pages);
                }
            }
            Ok(Done::RootSet) => {
                self.modal = None;
                if !self.quitting {
                    self.load();
                    self.notify(Tone::Success, "Notes root page set");
                }
            }
            Err(error) if error.is::<Cancelled>() => {
                if matches!(self.state, State::Ready) {
                    self.notify(Tone::Info, "Canceled");
                } else {
                    self.state = State::Failed("Canceled before the notes were loaded.".into());
                }
            }
            Err(error) => self.fail(&error),
        }
    }

    fn saved(&mut self, message: String, notes: Result<Vec<Summary>>, select: String) {
        match notes {
            Ok(mut notes) => {
                self.state = State::Ready;
                sort(&mut notes);
                if let Some(note) = notes.iter().find(|note| note.id == select) {
                    let query = self.filter.to_lowercase();
                    let title = note.title.to_lowercase();
                    if !query.is_empty()
                        && query.split_whitespace().any(|word| !title.contains(word))
                    {
                        self.filter.clear();
                    }
                }
                self.notes = notes;
                self.arrange((!select.is_empty()).then_some(select.as_str()));
                self.notify(Tone::Success, message);
            }
            Err(error) => self.notify(
                Tone::Warning,
                format!("{message} · The list is out of date: {error:#}"),
            ),
        }
    }

    fn change_failed(&mut self, draft: Draft, error: &anyhow::Error) {
        if error.is::<Cancelled>() {
            // The edits are kept: the cancel may have come before anything was written.
            self.notify(
                Tone::Warning,
                "Canceled. Check the list before saving again: the note may already have been saved",
            );
            self.modal = Some(Modal::Draft(draft));
            if !self.quitting {
                self.load();
            }
        } else {
            self.notify(Tone::Error, format!("{error:#}"));
            self.modal = Some(Modal::Draft(draft));
        }
    }

    fn read_current(&mut self, edit: bool) {
        let Some(note) = self.current() else {
            return;
        };
        let id = note.id.clone();
        if self.is_busy() {
            return;
        }
        self.run("reading the note", move |notes, _| {
            let note = notes.read(&id)?;
            Ok(Done::Read {
                note: note.summary,
                markdown: note.markdown,
                edit,
            })
        });
    }

    fn submit(&mut self, draft: Draft) {
        if self.is_busy() {
            self.modal = Some(Modal::Draft(draft));
            return;
        }
        let title = draft.title.trim().to_string();
        let body = draft.body.to_string();
        if let Some(existing) = &draft.existing {
            if existing.original_title == title && existing.original_body == body {
                self.notify(Tone::Info, "No changes");
                return;
            }
        }
        let editing = draft.existing.clone();
        let restore = draft.clone();
        let label = if editing.is_some() {
            "saving the note"
        } else {
            "creating the note"
        };
        self.start(Work::Change(Some(restore)), label, move |notes, _| {
            let summary = match &editing {
                Some(existing) => {
                    let body_to_save = if existing.original_body == body {
                        existing.raw_body.as_deref().unwrap_or(&body)
                    } else {
                        &body
                    };
                    notes.update(&existing.id, existing.updated, &title, body_to_save)?;
                    Summary {
                        id: existing.id.clone(),
                        title,
                        created: None,
                        updated: existing.updated,
                    }
                }
                None => notes.create(&title, &body)?,
            };
            let message = if editing.is_some() {
                format!("Updated {:?}", summary.title)
            } else {
                format!("Created {:?}", summary.title)
            };
            let id = summary.id;
            Ok(Done::Saved {
                message,
                notes: notes.list(),
                select: id,
            })
        });
    }

    fn remove(&mut self, note: Summary) {
        if self.is_busy() {
            self.modal = Some(Modal::Delete(note));
            return;
        }
        let id = note.id.clone();
        let title = note.title.clone();
        self.start(Work::Change(None), "deleting the note", move |notes, _| {
            notes.delete(&id)?;
            Ok(Done::Saved {
                message: format!("Deleted {title:?}"),
                notes: notes.list(),
                select: String::new(),
            })
        });
    }

    fn open_current(&mut self) {
        let Some(id) = self.current().map(|note| note.id.clone()) else {
            return;
        };
        if self.is_busy() {
            return;
        }
        self.run("opening the note", move |notes, _| {
            notes.show(&id)?;
            Ok(Done::Opened)
        });
    }

    fn filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.filtering = false;
                self.filter.clear();
                let keep = self.current().map(|note| note.id.clone());
                self.arrange(keep.as_deref());
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab => self.filtering = false,
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            _ => {
                self.filter.key(key);
                let keep = self.current().map(|note| note.id.clone());
                self.arrange(keep.as_deref());
            }
        }
    }

    fn draft_key(&mut self, mut draft: Draft, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let body_len = draft.body.len();
        match key.code {
            KeyCode::Esc => return,
            KeyCode::Tab | KeyCode::BackTab => {
                draft.focus = if draft.focus == 0 { 1 } else { 0 };
            }
            KeyCode::Enter if draft.focus == 0 => draft.focus = 1,
            KeyCode::Char('s') if control => return self.submit(draft),
            KeyCode::Enter => {
                draft
                    .body
                    .key_multiline(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
            }
            _ if draft.focus == 0 => {
                draft.title.key(key);
            }
            _ => draft.body.key_multiline(key),
        }
        if draft.body.len() != body_len {
            draft.highlights = None;
        }
        self.modal = Some(Modal::Draft(draft));
    }

    fn copy(&mut self, text: &str) {
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            None => match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard.insert(clipboard),
                Err(error) => {
                    return self.notify(Tone::Error, format!("Cannot copy: {error}"));
                }
            },
        };
        match clipboard.set_text(text) {
            Ok(()) => self.notify(Tone::Success, "Copied to clipboard"),
            Err(error) => self.notify(Tone::Error, format!("Cannot copy: {error}")),
        }
    }
}

impl Feature for NotesTab {
    fn title(&self) -> &'static str {
        "Notes"
    }

    fn activate(&mut self) {
        if matches!(self.state, State::Idle) && self.running.is_none() {
            self.load();
        }
    }

    fn tick(&mut self) -> Result<()> {
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.expired(Instant::now()))
        {
            self.notice = None;
        }
        if let Some(result) = self.running.as_ref().and_then(|run| run.job.result()) {
            let kind = self.running.take().map(|running| running.kind);
            self.modal = match self.modal.take() {
                Some(Modal::Quit(previous)) => previous.map(|modal| *modal),
                modal => modal,
            };
            match (kind, result) {
                (Some(Work::Change(Some(draft))), Err(error)) => self.change_failed(draft, &error),
                (Some(Work::Change(None)), Err(error)) => {
                    if error.is::<Cancelled>() {
                        self.notify(
                            Tone::Warning,
                            "Canceled. Check the list: the note may already have been deleted",
                        );
                        if !self.quitting {
                            self.load();
                        }
                    } else {
                        self.fail(&error);
                    }
                }
                (Some(Work::RootPages | Work::SetRoot), Err(error)) => {
                    if let Some(Modal::Root(picker)) = &mut self.modal {
                        picker.error = Some(format!("{error:#}"));
                    } else if !error.is::<Cancelled>() && !self.quitting {
                        self.notify(Tone::Error, format!("{error:#}"));
                    }
                }
                (_, result) => self.finish(result),
            }
            // A confirmed quit waits only for the running operation, however it ended.
            self.quit |= std::mem::take(&mut self.quitting);
        }
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> Result<()> {
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| !notice.is_toast())
        {
            self.notice = None;
        }
        if let Some(modal) = self.modal.take() {
            self.modal_key(modal, key);
            return Ok(());
        }
        if self.filtering {
            self.filter_key(key);
            return Ok(());
        }
        match key.code {
            KeyCode::Esc => {
                if let Some(running) = &self.running {
                    running.job.cancel();
                } else if !self.filter.is_empty() {
                    self.filter.clear();
                    let keep = self.current().map(|note| note.id.clone());
                    self.arrange(keep.as_deref());
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('r') if !self.is_busy() => {
                self.announce = true;
                self.load();
            }
            KeyCode::Char('n') if matches!(self.state, State::Ready) && !self.is_busy() => {
                self.modal = Some(Modal::Draft(Draft::create()));
            }
            KeyCode::Char('/') if !self.notes.is_empty() => self.filtering = true,
            KeyCode::Enter if matches!(self.state, State::NeedsRoot(_)) => self.open_root_picker(),
            KeyCode::Enter => self.read_current(false),
            KeyCode::Char('e') => self.read_current(true),
            KeyCode::Char('o') => self.open_current(),
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(note) = self.current().cloned() {
                    if !self.is_busy() {
                        self.modal = Some(Modal::Delete(note));
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Home | KeyCode::Char('g') => self.step(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.step(isize::MAX),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(5),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(5),
            _ => {}
        }
        Ok(())
    }

    fn click(&mut self, position: Position) -> Result<()> {
        match &mut self.modal {
            Some(Modal::Root(picker)) => picker.click(position),
            None => {
                if let Some(index) = self.list_hit.item_at(position) {
                    if self.selected.selected() != Some(index) {
                        self.select_row(index);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn paste(&mut self, text: &str) {
        match self.modal.take() {
            Some(Modal::Draft(mut draft)) => {
                if draft.focus == 0 {
                    draft.title.paste_line(text);
                } else if let Err(error) = draft.body.paste_multiline(text) {
                    self.notify(Tone::Warning, error);
                } else {
                    draft.highlights = None;
                }
                self.modal = Some(Modal::Draft(draft));
            }
            Some(modal) => self.modal = Some(modal),
            None if self.filtering => {
                self.filter.paste_line(text);
                let keep = self.current().map(|note| note.id.clone());
                self.arrange(keep.as_deref());
            }
            None => {}
        }
    }

    fn has_modal(&self) -> bool {
        self.modal.is_some() || self.filtering
    }

    fn status(&self) -> Line<'static> {
        let theme = theme();
        if let Some(running) = &self.running {
            let text = match &self.book {
                Some(book) if running.job.is_waiting() => {
                    format!("◌ waiting for {}", book.provider)
                }
                _ => format!("◌ {}…", running.label),
            };
            return Line::styled(text, theme.warning());
        }
        match &self.state {
            State::Ready => {
                let count = self.rows.len();
                let label = if count == 1 { "note" } else { "notes" };
                Line::styled(format!("{count} {label}"), theme.muted())
            }
            State::NotSetUp | State::Failed(_) => {
                Line::styled("✗ unavailable", theme.error().bold())
            }
            State::NeedsRoot(_) => Line::styled("Root page needed", theme.warning()),
            State::Idle => Line::default(),
        }
    }

    fn footer_notice(&self) -> Option<&Notice> {
        self.notice
            .as_ref()
            .filter(|notice| !notice.is_toast() || self.modal.is_some())
    }

    fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        let cancel: Hint = ("esc", "cancel");
        match &self.modal {
            Some(Modal::Help) => return (vec![], vec![("esc", "close")]),
            Some(Modal::Quit(_)) => {
                return (vec![("y", "stop & quit"), ("n", "keep going")], vec![]);
            }
            Some(Modal::Draft(_)) => {
                return (
                    vec![("^S", "save"), ("tab", "next field"), ("⏎", "new line")],
                    vec![cancel],
                );
            }
            Some(Modal::Delete(_)) => {
                return (vec![("y", "delete"), ("n", "keep")], vec![cancel]);
            }
            Some(Modal::Root(picker)) => {
                return match self.running.as_ref().map(|running| &running.kind) {
                    Some(Work::SetRoot) => (vec![], vec![]),
                    Some(_) => (vec![], vec![cancel]),
                    None if picker.current().is_some() => (
                        vec![
                            ("↑↓", "browse"),
                            ("⏎", "use as root"),
                            ("r", "reload pages"),
                        ],
                        vec![cancel],
                    ),
                    None => (vec![("r", "reload pages")], vec![cancel]),
                };
            }
            Some(Modal::View { .. }) => {
                return (
                    vec![("↑↓", "scroll"), ("c", "copy"), ("e", "edit")],
                    vec![("esc", "close")],
                );
            }
            None => {}
        }
        if self.filtering {
            return (
                vec![("⏎", "keep filter"), ("↑↓", "browse"), ("^U", "clear")],
                vec![("esc", "clear & close")],
            );
        }
        let mut hints = vec![];
        if self.running.is_some() {
            hints.push(cancel);
        }
        if self.current().is_some() {
            hints.extend([("⏎", "read"), ("e", "edit"), ("↑↓", "browse")]);
        }
        if !self.notes.is_empty() {
            hints.push(("/", "filter"));
        }
        if matches!(self.state, State::Ready) {
            hints.push(("n", "new note"));
        }
        if matches!(self.state, State::Failed(_) | State::NotSetUp) {
            hints.push(("r", "try again"));
        }
        if matches!(self.state, State::NeedsRoot(_)) && self.running.is_none() {
            hints.push(("⏎", "choose root page"));
        }
        (hints, vec![("?", "help"), ("q", "quit")])
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.list_hit.clear();
        if self.modal.is_some() {
            self.draw_body(frame, area);
            self.draw_modal(frame, area);
        } else {
            self.draw_body(frame, area);
        }
        if let Some(notice) = self
            .notice
            .as_ref()
            .filter(|_| self.footer_notice().is_none())
        {
            widgets::toast(frame, area, notice);
        }
    }

    fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit)
    }

    fn quit_state(&self) -> QuitState {
        match &self.running {
            Some(running) if matches!(running.kind, Work::Change(_) | Work::SetRoot) => {
                if self.quitting {
                    QuitState::Finishing
                } else {
                    QuitState::Confirm
                }
            }
            _ => QuitState::Ready,
        }
    }

    fn confirm_quit(&mut self) {
        if !matches!(self.modal, Some(Modal::Quit(_))) {
            self.modal = Some(Modal::Quit(self.modal.take().map(Box::new)));
        }
    }

    fn shutdown(&mut self) {
        match &self.running {
            Some(running) => {
                running.job.cancel();
                self.quitting = true;
            }
            None => self.quit = true,
        }
    }
}

impl NotesTab {
    fn modal_key(&mut self, modal: Modal, key: KeyEvent) {
        match modal {
            Modal::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?')
                ) {
                    return;
                }
                self.modal = Some(Modal::Help);
            }
            Modal::Quit(previous) => match key.code {
                KeyCode::Char('y') => {
                    self.quitting = true;
                    if let Some(running) = &self.running {
                        running.job.cancel();
                    } else {
                        self.quit = true;
                    }
                }
                KeyCode::Char('n') | KeyCode::Esc => self.modal = previous.map(|modal| *modal),
                _ => self.modal = Some(Modal::Quit(previous)),
            },
            Modal::Draft(draft) => self.draft_key(draft, key),
            Modal::Root(picker) => self.root_key(picker, key),
            Modal::Delete(note) => match key.code {
                KeyCode::Char('y') => self.remove(note),
                KeyCode::Char('n') | KeyCode::Esc => {}
                _ => self.modal = Some(Modal::Delete(note)),
            },
            Modal::View {
                note,
                markdown,
                shown_markdown,
                highlights,
                mut scroll,
            } => {
                let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
                let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Char('e') => {
                        self.modal = Some(Modal::Draft(Draft::edit(&note, &markdown)));
                        return;
                    }
                    KeyCode::Char('c') if key.modifiers == KeyModifiers::NONE => {
                        self.copy(&markdown);
                    }
                    KeyCode::PageDown => scroll = scroll.saturating_add(8),
                    KeyCode::PageUp => scroll = scroll.saturating_sub(8),
                    KeyCode::Home | KeyCode::Char('g') => scroll = 0,
                    KeyCode::End | KeyCode::Char('G') => scroll = u16::MAX,
                    _ if down => scroll = scroll.saturating_add(1),
                    _ if up => scroll = scroll.saturating_sub(1),
                    _ => {}
                }
                self.modal = Some(Modal::View {
                    note,
                    markdown,
                    shown_markdown,
                    highlights,
                    scroll,
                });
            }
        }
    }

    fn draw_body(&mut self, frame: &mut Frame, area: Rect) {
        let mut body = area;
        if let (Some(running), Some(book)) = (&self.running, &self.book) {
            if running.job.is_waiting() {
                let [banner, _, rest] = Layout::vertical([
                    Constraint::Length(4),
                    Constraint::Length(1),
                    Constraint::Min(0),
                ])
                .areas(area);
                draw_waiting(frame, banner, book.provider);
                body = rest;
            }
        }
        match &self.state {
            State::Ready if !self.notes.is_empty() => {}
            _ => return self.draw_message(frame, body),
        }
        if body.width >= SPLIT_MIN_WIDTH {
            let list_width = (body.width * 2 / 5).clamp(34, 56);
            let [list, details] =
                Layout::horizontal([Constraint::Length(list_width), Constraint::Min(0)])
                    .areas(body);
            let list = Rect {
                width: list.width.saturating_sub(2),
                ..list
            };
            self.draw_list(frame, list);
            self.draw_details(frame, details, true);
        } else {
            let [list, details] =
                Layout::vertical([Constraint::Percentage(45), Constraint::Min(0)]).areas(body);
            self.draw_list(frame, list);
            self.draw_details(frame, details, false);
        }
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let [head, second, list] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(heading("Notes", None)), head);
        let count = self.rows.len();
        let position = self
            .selected
            .selected()
            .map_or(0, |selected| selected.saturating_add(1).min(count));
        frame.render_widget(
            Paragraph::new(format!("{position} of {count}"))
                .style(theme.muted())
                .alignment(Alignment::Right),
            head,
        );
        if self.filtering || !self.filter.is_empty() {
            let [sign, text] =
                Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(second);
            frame.render_widget(Paragraph::new("/").style(theme.key()), sign);
            widgets::input_text(
                frame,
                Rect { height: 1, ..text },
                &self.filter,
                "words in the title",
                self.filtering,
            );
        } else if let Some(book) = &self.book {
            frame.render_widget(
                Paragraph::new(truncate(&book.location, usize::from(second.width)))
                    .style(theme.muted()),
                second,
            );
        }
        if count == 0 {
            frame.render_widget(
                Paragraph::new("Nothing matches the filter.").style(theme.muted()),
                list,
            );
            return;
        }
        let columns = usize::from(list.width);
        let selected = self.selected.selected();
        let notes = &self.notes;
        let rows: Vec<ListItem> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(row, index)| {
                notes
                    .get(*index)
                    .map(|note| note_row(note, Some(row) == selected, columns))
            })
            .collect();
        self.list_hit.render(
            frame,
            list,
            &mut self.selected,
            List::default().highlight_spacing(HighlightSpacing::Never),
            rows,
        );
    }

    fn draw_details(&mut self, frame: &mut Frame, area: Rect, beside: bool) {
        let inner = widgets::detail_pane(frame, area, beside);
        let Some(note) = self.current() else {
            frame.render_widget(
                Paragraph::new("Select a note to see its details.").style(theme().muted()),
                inner,
            );
            return;
        };
        let location = self.book.as_ref().map_or("", |book| book.location.as_str());
        let lines = detail_lines(note, location, usize::from(inner.width));
        widgets::scroll_lines(frame, area, inner, lines, &mut self.scroll);
    }

    fn draw_message(&self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let action = |key: &'static str, label: &'static str| {
            Line::from(vec![
                Span::styled(format!("{key:<4}"), theme.key()),
                Span::raw(label),
            ])
        };
        let provider = self.book.as_ref().map_or("Notes", |book| book.provider);
        let lines = match &self.state {
            State::NotSetUp => vec![
                Line::styled("Notes are not set up", theme.title()),
                Line::default(),
                Line::styled(
                    "Create a connection by running this in a terminal:",
                    theme.muted(),
                ),
                Line::raw("sensei notes setup"),
                Line::default(),
                action("r", "Check again"),
            ],
            State::NeedsRoot(_) => vec![
                Line::styled("Choose where your notes live", theme.title()),
                Line::default(),
                Line::raw("Your Notion token is configured."),
                Line::raw("No notes are shown until you choose a root page."),
                Line::styled(
                    "Sensei will create a notes database under the page you choose. Only notes in that database appear here.",
                    theme.muted(),
                ),
                Line::default(),
                action("⏎", "Choose root page"),
            ],
            State::Failed(message) => vec![
                Line::styled("✗ Cannot load notes", theme.error().bold()),
                Line::default(),
                Line::raw(printable(message)),
                Line::default(),
                action("r", "Try again"),
            ],
            State::Idle => vec![Line::styled(
                format!("◌ Loading notes from {provider}…"),
                theme.muted(),
            )],
            State::Ready => vec![
                Line::styled("No notes yet", theme.title()),
                Line::default(),
                Line::styled(
                    "Notes you create here stay in the database Sensei manages. Others stay hidden.",
                    theme.muted(),
                ),
                Line::default(),
                action("n", "New note"),
                action("r", "Refresh"),
            ],
        };
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        let columns = area.width.min(68);
        let height = text.line_count(columns) as u16;
        frame.render_widget(text, widgets::centered(area, columns, height));
    }

    fn draw_modal(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        match self.modal.as_mut() {
            None => {}
            Some(Modal::Help) => {
                let lines = help_lines();
                let inner = widgets::dialog(
                    frame,
                    area,
                    "Keyboard shortcuts",
                    fitted(&lines, area),
                    None,
                );
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            }
            Some(Modal::Quit(_)) => {
                let inner =
                    widgets::dialog(frame, area, "Stop and quit?", (52, 8), Some(Tone::Warning));
                let message = if matches!(self.state, State::NeedsRoot(_)) {
                    "The notes database is still being set up."
                } else {
                    "A note is still being saved. Stopping may leave it partly written."
                };
                frame.render_widget(Paragraph::new(message).wrap(Wrap { trim: true }), inner);
            }
            Some(Modal::Root(picker)) => picker.draw(
                frame,
                area,
                self.running.as_ref().map(|running| running.label),
            ),
            Some(Modal::Delete(note)) => {
                let deletion = self.book.as_ref().map_or("", |book| book.deletion);
                let title = format!("Delete {:?}?", note.title);
                let inner = widgets::dialog(frame, area, &title, (64, 9), Some(Tone::Warning));
                frame.render_widget(
                    Paragraph::new(format!("{deletion}\n\nPress y to delete it."))
                        .wrap(Wrap { trim: true }),
                    inner,
                );
            }
            Some(Modal::View {
                note,
                markdown,
                shown_markdown,
                highlights,
                scroll,
            }) => {
                let title = truncate(&note.title, 48);
                let inner = widgets::dialog(frame, area, &title, fitted_area(area), None);
                let lines = highlights.lines(shown_markdown.as_deref().unwrap_or(markdown), theme);
                widgets::scroll_lines(frame, area, inner, lines, scroll);
            }
            Some(Modal::Draft(draft)) => {
                let title = if draft.existing.is_some() {
                    "Edit note"
                } else {
                    "New note"
                };
                let inner = widgets::dialog(frame, area, title, fitted_area(area), None);
                let [hint, title_area, _, body_area] = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Length(4),
                    Constraint::Length(1),
                    Constraint::Min(3),
                ])
                .areas(inner);
                frame.render_widget(
                    Paragraph::new("Markdown. Enter adds a line in the note. Ctrl+S saves.")
                        .style(theme.muted())
                        .wrap(Wrap { trim: true }),
                    hint,
                );
                widgets::input(
                    frame,
                    title_area,
                    "Title",
                    &draft.title,
                    "Name of the note",
                    draft.focus == 0,
                );
                let highlights = draft
                    .highlights
                    .get_or_insert_with(|| Highlights::new(&draft.body, theme));
                widgets::text_area(
                    frame,
                    body_area,
                    "Markdown",
                    &draft.body,
                    "Write the note",
                    widgets::TextAreaStyle::Highlighted(&mut highlights.styles()),
                    draft.focus == 1,
                );
            }
        }
    }
}

fn note_row(note: &Summary, active: bool, columns: usize) -> ListItem<'static> {
    let theme = theme();
    let date = local_time(note.updated);
    let reserved = width(&date) + 1;
    let title = truncate(&note.title, columns.saturating_sub(reserved).max(1));
    let gap = columns.saturating_sub(width(&title) + reserved);
    let spans = vec![
        Span::raw(title),
        Span::raw(" ".repeat(gap)),
        Span::styled(date, theme.muted()),
    ];
    let line = Line::from(spans).style(if active {
        theme.selected()
    } else {
        Style::new()
    });
    ListItem::new(line)
}

fn detail_lines(note: &Summary, location: &str, columns: usize) -> Vec<Line<'static>> {
    let theme = theme();
    let value = |text: &str| {
        vec![Span::raw(truncate(
            &printable(text),
            columns.saturating_sub(LABEL_WIDTH + 1).max(1),
        ))]
    };
    let mut lines = vec![
        heading("Note", None),
        Line::styled(printable(&note.title), theme.title()),
        Line::default(),
        field("Updated", LABEL_WIDTH, value(&local_time(note.updated))),
        field("Created", LABEL_WIDTH, value(&local_time(note.created))),
        field("Where", LABEL_WIDTH, value(location)),
    ];
    lines.push(Line::default());
    lines.push(Line::styled(
        "Enter reads the markdown. Sensei does not keep a copy.",
        theme.muted(),
    ));
    lines
}

fn fitted(lines: &[Line], area: Rect) -> (u16, u16) {
    let columns = area.width.min(88);
    let rows = Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(columns.saturating_sub(6).max(1));
    let height = rows
        .saturating_add(4)
        .clamp(8, usize::from(area.height).max(8));
    (columns, height as u16)
}

fn fitted_area(area: Rect) -> (u16, u16) {
    (
        area.width.clamp(40, 96),
        area.height.saturating_sub(1).max(12),
    )
}

fn draw_waiting(frame: &mut Frame, area: Rect, provider: &str) {
    let theme = theme();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.warning())
        .padding(Padding::horizontal(1));
    frame.render_widget(
        Paragraph::new(vec![
            Line::styled(format!("◌ Waiting for {provider}"), theme.warning().bold()),
            Line::raw("Esc cancels."),
        ])
        .block(block),
        area,
    );
}

fn help_lines() -> Vec<Line<'static>> {
    let theme = theme();
    let row = |key: &'static str, label: &'static str| {
        Line::from(vec![
            Span::styled(format!("{key:<16}"), theme.key()),
            Span::raw(label),
        ])
    };
    vec![
        heading("Notes", None),
        row("⏎", "Read the selected note"),
        row("c", "Copy the markdown while reading"),
        row("n", "Create a note"),
        row("e", "Edit the selected note"),
        row("^S", "Save the note you are editing"),
        row("o", "Open the note in the browser"),
        row("d  Delete", "Delete, after confirming with y"),
        Line::default(),
        heading("List", None),
        row("↑↓  j k", "Select a note"),
        row("Home End  g G", "First / last note"),
        row("/", "Filter by words in the title"),
        row("r", "Refresh"),
        Line::default(),
        heading("Everywhere", None),
        row("Tab", "Switch feature, or the next field"),
        row("Esc", "Close, cancel, or quit"),
        row("?", "This help"),
    ]
}

#[cfg(test)]
mod tests;
