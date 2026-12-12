//! The Secrets tab: browse a vault and retrieve what it holds.

mod batch;
mod edit;
mod picker;
mod view;

use super::{
    editor::TextField,
    feature::{Feature, QuitState},
    job::{Job, Progress},
    theme::theme,
    widgets::{self, Hint, Notice, Tone, display_path, field, heading, printable, truncate, width},
};
use crate::{
    agent,
    secrets::{
        self, Cancelled, Control,
        config::{Config, Connection},
        host, labels,
        provider::{Detail, Field, Item, Provider},
        pull::{self, Content},
        rename::{self, Applied, Proposal, Suggestions},
        resolve_destination, source, type_label,
    },
};
use anyhow::Result;
use batch::Review;
use chrono::{DateTime, Local, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use edit::{Change, Changed, Edit, Step};
use ratatui::{
    prelude::*,
    widgets::{
        Block, BorderType, HighlightSpacing, List, ListItem, ListState, Padding, Paragraph, Wrap,
    },
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use view::{Grouping, Row, Sort, View};
use zeroize::Zeroizing;

pub(super) const WORKER_NAME: &str = "sensei-secrets";
const SPLIT_MIN_WIDTH: u16 = 84;
const LABEL_WIDTH: usize = 11;

/// Asks the coding agent a question.
type Ask = Arc<dyn Fn(&str, &Control) -> Result<String> + Send + Sync>;
type OpenVault = Arc<dyn Fn(Control) -> Result<Box<dyn Provider>> + Send + Sync>;

/// The vault the tab shows. It is opened again for each operation.
#[derive(Clone)]
struct Vault {
    /// The provider's name, such as "1Password".
    provider: &'static str,
    /// What happens to deleted items.
    deletion: &'static str,
    location: String,
    open: OpenVault,
}

/// Finds the vault for a connection, or nothing when none is set up.
type Connect = fn(Option<&str>) -> Result<Option<Connected>>;

struct Connected {
    vault: Vault,
    view: View,
    guidance: String,
}

enum State {
    /// The tab has not been opened yet, so the vault has not been contacted.
    Idle,
    NotSetUp,
    /// Nothing could be loaded.
    Failed(String),
    Ready,
}

enum Modal {
    Help,
    /// Confirm leaving while the vault is being changed.
    Quit,
    Edit(Edit),
    /// Ask how to name the marked items before asking an agent.
    Guidance {
        /// The agent's name.
        agent: String,
        ask: Ask,
        text: TextField,
    },
    Review(Review),
    /// A message too long for a notice.
    Report {
        title: &'static str,
        text: String,
        scroll: u16,
    },
    Group(usize),
    Sort {
        index: usize,
        descending: bool,
    },
    Field {
        detail: Detail,
        index: usize,
    },
    Destination {
        detail: Detail,
        content: Content,
        default: String,
        value: TextField,
    },
    Text {
        title: String,
        text: Zeroizing<String>,
        /// Whether the content was not text and is shown only approximately.
        lossy: bool,
        scroll: u16,
    },
}

/// What a finished operation produced.
enum Done {
    Items(Vec<Item>),
    Detail(Detail),
    /// Metadata to edit.
    Describe(Detail),
    /// A change was made, and the items were listed again if possible.
    Changed(Changed, Result<Vec<Item>>),
    Suggested(Suggestions),
    Renamed(Applied, Result<Vec<Item>>),
    Text {
        title: String,
        data: Zeroizing<Vec<u8>>,
    },
    Saved(PathBuf),
    Opened,
}

struct Running {
    label: &'static str,
    job: Job<Done>,
    kind: Work,
}

/// What is running, which decides how it may be interrupted.
enum Work {
    /// Nothing depends on it finishing.
    Read,
    /// A question for the agent, which can fail at length.
    Suggest,
    /// A change to the vault, with the dialog to show again if it fails.
    Change(Option<Box<Edit>>),
}

/// The agent to ask, and its name, or nothing when none is chosen.
type FindAgent = fn() -> Result<Option<(String, Ask)>>;

fn find_agent() -> Result<Option<(String, Ask)>> {
    let Some(agent) = agent::load()? else {
        return Ok(None);
    };
    agent.check()?;
    let name = agent.name();
    let ask: Ask = Arc::new(move |prompt, control| agent.ask(prompt, control));
    Ok(Some((name, ask)))
}

pub struct SecretsTab {
    /// Connection to use instead of the default.
    connection: Option<String>,
    connect: Connect,
    save_view: fn(View) -> Result<()>,
    find_agent: FindAgent,
    save_guidance: fn(&str) -> Result<()>,
    vault: Option<Vault>,
    state: State,
    items: Vec<Item>,
    /// IDs of the items marked for a batch rename.
    marks: HashSet<String>,
    /// The last naming guidance given.
    guidance: String,
    view: View,
    filter: TextField,
    /// Whether keys go to the filter field.
    filtering: bool,
    rows: Vec<Row>,
    selected: ListState,
    list_hit: super::mouse::ListHit,
    scroll: u16,
    modal: Option<Modal>,
    running: Option<Running>,
    notice: Option<Notice>,
    quit: bool,
    /// Quit once the running change has stopped.
    quitting: bool,
    /// Whether the user asked for the refresh that is running.
    announce: bool,
    clipboard: Option<arboard::Clipboard>,
}

fn connect(id: Option<&str>) -> Result<Option<Connected>> {
    let config = Config::open()?;
    if config.connections.is_empty() {
        return Ok(None);
    }
    let (id, connection): (&str, &Connection) = config.select(id)?;
    let definition = secrets::definition(connection)?;
    let mut location = secrets::describe(connection);
    if config.connections.len() > 1 {
        location = format!("{id}: {location}");
    }
    let connection = connection.clone();
    let vault = Vault {
        provider: definition.display_name,
        deletion: definition.deletion,
        location: printable(&location),
        open: Arc::new(move |control| secrets::open(&connection, control)),
    };
    Ok(Some(Connected {
        vault,
        view: View::from(&config.tui_view),
        guidance: config.rename_guidance,
    }))
}

/// Change the saved settings. They are read again first, so that changes made
/// by commands in the meantime are kept.
fn update_config(change: impl FnOnce(&mut Config)) -> Result<()> {
    let mut config = Config::open()?;
    change(&mut config);
    config.save()
}

fn save_view(view: View) -> Result<()> {
    update_config(|config| config.tui_view = view.into())
}

fn save_guidance(guidance: &str) -> Result<()> {
    update_config(|config| config.rename_guidance = guidance.into())
}

impl SecretsTab {
    pub fn new(connection: Option<String>) -> Self {
        Self {
            connection,
            connect,
            save_view,
            find_agent,
            save_guidance,
            vault: None,
            state: State::Idle,
            items: vec![],
            marks: HashSet::new(),
            guidance: String::new(),
            view: View::default(),
            filter: TextField::default(),
            filtering: false,
            rows: vec![],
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

    fn current(&self) -> Option<&Item> {
        match self.rows.get(self.selected.selected()?)? {
            Row::Item { index, .. } => self.items.get(*index),
            Row::Group { .. } => None,
        }
    }

    /// Read the settings and the vault's items again.
    fn load(&mut self) {
        match (self.connect)(self.connection.as_deref()) {
            Ok(Some(Connected {
                vault,
                view,
                guidance,
            })) => {
                self.vault = Some(vault);
                self.guidance = guidance;
                if !matches!(self.state, State::Ready) {
                    self.view = view;
                    self.state = State::Idle;
                }
                self.run("loading items", |vault, _| {
                    secrets::discover(vault, &[]).map(Done::Items)
                });
            }
            Ok(None) => self.state = State::NotSetUp,
            Err(error) => self.fail(&error),
        }
    }

    fn fail(&mut self, error: &anyhow::Error) {
        if matches!(self.state, State::Ready) {
            self.notify(Tone::Error, format!("{error:#}"));
        } else {
            self.state = State::Failed(format!("{error:#}"));
        }
    }

    /// Start reading from the vault unless something is already running.
    fn run(
        &mut self,
        label: &'static str,
        work: impl FnOnce(&dyn Provider, &Control) -> Result<Done> + Send + 'static,
    ) {
        self.start(Work::Read, label, |vault, control, _| work(vault, control));
    }

    fn start(
        &mut self,
        kind: Work,
        label: &'static str,
        work: impl FnOnce(&dyn Provider, &Control, &Progress) -> Result<Done> + Send + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        let Some(vault) = &self.vault else {
            return;
        };
        let open = vault.open.clone();
        let job = Job::start(WORKER_NAME, move |control, progress| {
            work(open(control.clone())?.as_ref(), control, progress)
        });
        self.running = Some(Running { label, job, kind });
    }

    /// Whether something is running, after saying so.
    fn is_busy(&mut self) -> bool {
        if let Some(running) = &self.running {
            let busy = format!("Still {} · esc to cancel", running.label);
            self.notify(Tone::Info, busy);
        }
        self.running.is_some()
    }

    /// Make a change, then list the items again.
    fn submit(&mut self, dialog: Edit, change: Change) {
        if self.is_busy() {
            self.modal = Some(Modal::Edit(dialog));
            return;
        }
        let label = change.label();
        self.start(
            Work::Change(Some(Box::new(dialog))),
            label,
            move |vault, control, _| {
                let changed = change.apply(vault, control)?;
                Ok(Done::Changed(changed, secrets::discover(vault, &[])))
            },
        );
    }

    /// Mark the selected item or remove its mark, then move to the next one.
    fn toggle_mark(&mut self) {
        if let Some(id) = self.current().map(|item| item.id.clone()) {
            if !self.marks.remove(&id) {
                self.marks.insert(id);
            }
            self.step(1);
        }
    }

    /// Mark every item shown, or remove their marks if all have one.
    fn toggle_all_marks(&mut self) {
        let shown: Vec<String> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Item { index, .. } => Some(self.items[*index].id.clone()),
                Row::Group { .. } => None,
            })
            .collect();
        if shown.iter().all(|id| self.marks.contains(id)) {
            for id in &shown {
                self.marks.remove(id);
            }
        } else {
            self.marks.extend(shown);
        }
    }

    /// Begin renaming the marked items.
    fn rename_marked(&mut self) {
        match (self.find_agent)() {
            Ok(Some((agent, ask))) => {
                self.modal = Some(Modal::Guidance {
                    agent,
                    ask,
                    text: self.guidance.as_str().into(),
                });
            }
            Ok(None) => self.report(
                "No coding agent is set",
                format!(
                    "Renaming several items at once asks a coding agent for names. {}",
                    agent::setup_hint()
                ),
            ),
            Err(error) => self.report("The coding agent cannot be used", format!("{error:#}")),
        }
    }

    fn report(&mut self, title: &'static str, text: String) {
        self.filtering = false;
        self.modal = Some(Modal::Report {
            title,
            text,
            scroll: 0,
        });
    }

    fn suggest(&mut self, ask: Ask, guidance: String) {
        if guidance != self.guidance {
            // Remembering it is a convenience, so a failure does not matter.
            let _ = (self.save_guidance)(&guidance);
            self.guidance.clone_from(&guidance);
        }
        let (marked, others): (Vec<Item>, Vec<Item>) = self
            .items
            .iter()
            .cloned()
            .partition(|item| self.marks.contains(&item.id));
        self.start(
            Work::Suggest,
            "asking for names",
            move |vault, control, progress| {
                rename::suggest(
                    vault,
                    &marked,
                    &others,
                    &guidance,
                    &|prompt| ask(prompt, control),
                    &|step| progress.set(step),
                )
                .map(Done::Suggested)
            },
        );
    }

    fn apply_names(&mut self, proposals: Vec<Proposal>) {
        self.start(
            Work::Change(None),
            "renaming items",
            move |vault, control, progress| {
                let applied = rename::apply(vault, &proposals, control, &|step| progress.set(step));
                // List the items even after canceling, to show what was done.
                let items = match applied.stopped {
                    true => Err(Cancelled.into()),
                    false => secrets::discover(vault, &[]),
                };
                Ok(Done::Renamed(applied, items))
            },
        );
    }

    /// Show what a batch rename did.
    fn renamed(&mut self, applied: Applied, items: Result<Vec<Item>>) {
        let count = applied.renamed;
        let noun = if count == 1 { "item" } else { "items" };
        let mut message = format!("Renamed {count} {noun}");
        self.marks.clear();
        match items {
            Ok(items) => {
                let selected = self.selection();
                self.items = items;
                self.arrange(selected);
            }
            Err(_) if applied.stopped => {
                message.push_str(" before stopping");
                if !self.quitting {
                    self.load();
                }
            }
            Err(error) => message.push_str(&format!(" · The list is out of date: {error:#}")),
        }
        if applied.failures.is_empty() {
            return self.notify(Tone::Success, message);
        }
        let failures = applied.failures.join("\n\n");
        self.report(
            "Some items were not renamed",
            format!("{message}. These were not:\n\n{failures}"),
        );
    }

    fn changed(&mut self, changed: Changed, items: Result<Vec<Item>>) {
        let mut tone = Tone::Success;
        let mut message = changed.message;
        if let Some(warning) = changed.warning {
            tone = Tone::Warning;
            message.push_str(&format!(" · {warning}"));
        }
        match items {
            Ok(items) => {
                let group = self.selection().map(|(_, group)| group);
                // After a deletion, stay near where the item was.
                let position = self.selected.selected();
                self.items = items;
                let Some(id) = changed.select else {
                    self.arrange(None);
                    self.select_near(position);
                    return self.notify(tone, message);
                };
                let selected = Some((id.clone(), group.unwrap_or_default()));
                self.arrange(selected.clone());
                if self.current().is_none_or(|item| item.id != id) && !self.filter.is_empty() {
                    // Never hide what was just changed.
                    self.filter.clear();
                    self.arrange(selected);
                }
            }
            Err(error) => {
                tone = Tone::Warning;
                message.push_str(&format!(" · The list is out of date: {error:#}"));
            }
        }
        self.notify(tone, message);
    }

    /// Finish a change that failed or was canceled.
    fn change_failed(&mut self, dialog: Edit, error: &anyhow::Error) {
        if error.is::<Cancelled>() {
            // It may have been made anyway, so show what the vault holds now.
            self.notify(
                Tone::Warning,
                "Canceled. Check the list: the vault may already have been changed",
            );
            if !self.quitting {
                self.load();
            }
        } else {
            self.notify(Tone::Error, format!("{error:#}"));
            self.filtering = false;
            self.modal = Some(Modal::Edit(dialog));
        }
    }

    fn finish(&mut self, result: Result<Done>) {
        // A result that needs an answer takes over from typing a filter.
        match result {
            Ok(Done::Items(items)) => {
                let first = !matches!(self.state, State::Ready);
                self.state = State::Ready;
                let selected = self.selection();
                self.items = items;
                self.arrange(selected);
                if !first && std::mem::take(&mut self.announce) {
                    self.notify(Tone::Success, "Items refreshed");
                }
            }
            Ok(Done::Detail(detail)) => self.pull_detail(detail),
            Ok(Done::Describe(detail)) => {
                self.filtering = false;
                self.modal = Some(Modal::Edit(Edit::describe(detail)));
            }
            Ok(Done::Changed(changed, items)) => self.changed(changed, items),
            Ok(Done::Suggested(suggestions)) => {
                let kept = suggestions.unchanged;
                let invalid = suggestions.invalid;
                self.filtering = false;
                match Review::new(suggestions) {
                    Some(review) => self.modal = Some(Modal::Review(review)),
                    None if invalid > 0 => self.notify(
                        Tone::Warning,
                        format!("No usable names were suggested ({invalid} invalid)"),
                    ),
                    None => self.notify(
                        Tone::Info,
                        format!("The agent kept all {kept} names as they are"),
                    ),
                }
            }
            Ok(Done::Renamed(applied, items)) => self.renamed(applied, items),
            Ok(Done::Text { title, data }) => {
                let text = std::str::from_utf8(&data);
                let lossy = text.is_err();
                let text = match text {
                    Ok(text) => text.into(),
                    Err(_) => String::from_utf8_lossy(&data).into_owned(),
                };
                self.filtering = false;
                self.modal = Some(Modal::Text {
                    title,
                    text: Zeroizing::new(text),
                    lossy,
                    scroll: 0,
                });
            }
            Ok(Done::Saved(path)) => {
                self.notify(Tone::Success, format!("Saved to {}", display_path(&path)));
            }
            Ok(Done::Opened) => self.notify(Tone::Success, "Opened the item"),
            Err(error) if error.is::<Cancelled>() => {
                if matches!(self.state, State::Ready) {
                    self.notify(Tone::Info, "Canceled");
                } else {
                    self.state = State::Failed("Canceled before the items were loaded.".into());
                }
            }
            Err(error) => self.fail(&error),
        }
    }

    /// Continue a pull once the item's metadata is known.
    fn pull_detail(&mut self, detail: Detail) {
        match pull::content(&detail, false) {
            Ok(Content::Text) => self.read(detail, None),
            Ok(Content::Field) if detail.fields.is_empty() => {
                self.notify(Tone::Warning, "This item has no fields to read");
            }
            Ok(Content::Field) => {
                self.filtering = false;
                self.modal = Some(Modal::Field { detail, index: 0 });
            }
            Ok(content @ (Content::File(_) | Content::Folder(_))) => {
                let (Content::File(name) | Content::Folder(name)) = &content else {
                    return;
                };
                self.filtering = false;
                self.modal = Some(Modal::Destination {
                    default: name.clone(),
                    value: TextField::default(),
                    detail,
                    content,
                });
            }
            Err(error) => self.fail(&error),
        }
    }

    fn read(&mut self, detail: Detail, field: Option<Field>) {
        let title = match &field {
            Some(field) => format!("{} · {}", detail.item.title, pull::field_name(field)),
            None => detail.item.title.clone(),
        };
        self.run("reading the item", move |vault, _| {
            let data = pull::read(vault, &detail, field.as_ref())?;
            Ok(Done::Text { title, data })
        });
    }

    fn selection(&self) -> Option<(String, String)> {
        match self.rows.get(self.selected.selected()?)? {
            Row::Item { index, group } => Some((self.items.get(*index)?.id.clone(), group.clone())),
            Row::Group { .. } => None,
        }
    }

    /// Lay out the list again, keeping `selected` (an item and its group), or
    /// the same item in another group, or else choosing the first item.
    fn arrange(&mut self, selected: Option<(String, String)>) {
        self.marks
            .retain(|id| self.items.iter().any(|item| item.id == *id));
        self.rows = view::rows(&self.items, &self.filter, self.view);
        let find = |wanted: &dyn Fn(&str, &str) -> bool| {
            self.rows.iter().position(|row| match row {
                Row::Item { index, group } => wanted(&self.items[*index].id, group),
                Row::Group { .. } => false,
            })
        };
        let index = selected
            .as_ref()
            .and_then(|(id, group)| {
                find(&|known, in_group| known == id && in_group == group)
                    .or_else(|| find(&|known, _| known == id))
            })
            .or_else(|| find(&|_, _| true));
        self.selected = ListState::default().with_selected(index);
        self.scroll = 0;
    }

    /// Select the item at a list position, or the last one before it.
    fn select_near(&mut self, position: Option<usize>) {
        let is_item = |index: &usize| matches!(self.rows.get(*index), Some(Row::Item { .. }));
        let near = position.and_then(|position| {
            Some(position)
                .filter(is_item)
                .or_else(|| (0..position).rev().find(is_item))
        });
        if near.is_some() {
            self.selected.select(near);
        }
    }

    /// Move by items, skipping group titles.
    fn step(&mut self, delta: isize) {
        let positions: Vec<usize> = (0..self.rows.len())
            .filter(|index| matches!(self.rows[*index], Row::Item { .. }))
            .collect();
        let Some(last) = positions.len().checked_sub(1) else {
            return;
        };
        let current = self
            .selected
            .selected()
            .and_then(|selected| positions.iter().position(|index| *index == selected))
            .unwrap_or(0);
        let next = current.saturating_add_signed(delta).min(last);
        self.selected.select(Some(positions[next]));
        if next == 0 {
            // Show the first group's title too.
            *self.selected.offset_mut() = 0;
        }
        self.scroll = 0;
    }

    fn set_filter(&mut self, change: impl FnOnce(&mut TextField)) {
        let before = self.filter.to_string();
        change(&mut self.filter);
        if *self.filter != *before {
            let selected = self.selection();
            self.arrange(selected);
        }
    }

    fn set_view(&mut self, view: View) {
        let selected = self.selection();
        self.view = view;
        self.arrange(selected);
        if let Err(error) = (self.save_view)(view) {
            self.notify(Tone::Warning, format!("View not saved: {error:#}"));
        }
    }

    fn filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.filtering = false;
                self.set_filter(TextField::clear);
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab => self.filtering = false,
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            _ => self.set_filter(|filter| {
                filter.key(key);
            }),
        }
    }

    fn pull(&mut self) {
        if let Some(id) = self.current().map(|item| item.id.clone()) {
            self.run("reading the item", move |vault, _| {
                vault.get_item(&id).map(Done::Detail)
            });
        }
    }

    fn open_item(&mut self) {
        if let Some(id) = self.current().map(|item| item.id.clone()) {
            self.run("opening the item", move |vault, control| {
                secrets::open_link(&vault.item_link(&id)?, control)?;
                Ok(Done::Opened)
            });
        }
    }

    fn modal_key(&mut self, modal: Modal, key: KeyEvent) {
        if let Modal::Edit(dialog) = modal {
            // A problem stays visible until the next attempt or edit.
            self.notice = None;
            match dialog.key(key) {
                Step::Stay(dialog) => self.modal = Some(Modal::Edit(dialog)),
                Step::Close => {}
                Step::Submit(dialog, change) => self.submit(dialog, change),
            }
            return;
        }
        if key.code == KeyCode::Esc {
            return;
        }
        let up = matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
        let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
        let turn = |index: usize, count: usize| {
            if up {
                (index + count - 1) % count
            } else if down {
                (index + 1) % count
            } else {
                index
            }
        };
        match modal {
            Modal::Help | Modal::Edit(_) => {}
            Modal::Guidance {
                agent,
                ask,
                mut text,
            } => {
                if key.code == KeyCode::Enter {
                    return self.suggest(ask, text.trim().into());
                }
                text.key(key);
                self.modal = Some(Modal::Guidance { agent, ask, text });
            }
            Modal::Review(review) => match review.key(key) {
                batch::Step::Stay(review) => self.modal = Some(Modal::Review(review)),
                batch::Step::Close => {}
                batch::Step::Apply(proposals) => self.apply_names(proposals),
            },
            Modal::Report {
                title,
                text,
                mut scroll,
            } => {
                match key.code {
                    KeyCode::Enter => return,
                    _ if down => scroll = scroll.saturating_add(1),
                    _ if up => scroll = scroll.saturating_sub(1),
                    KeyCode::PageDown => scroll = scroll.saturating_add(8),
                    KeyCode::PageUp => scroll = scroll.saturating_sub(8),
                    _ => {}
                }
                self.modal = Some(Modal::Report {
                    title,
                    text,
                    scroll,
                });
            }
            Modal::Quit => match key.code {
                KeyCode::Char('y') => self.shutdown(),
                KeyCode::Char('n') => {}
                _ => self.modal = Some(Modal::Quit),
            },
            Modal::Group(index) => {
                if key.code == KeyCode::Enter {
                    let grouping = Grouping::ALL[index].0;
                    return self.set_view(View {
                        grouping,
                        ..self.view
                    });
                }
                self.modal = Some(Modal::Group(turn(index, Grouping::ALL.len())));
            }
            Modal::Sort { index, descending } => {
                if key.code == KeyCode::Enter {
                    let sort = Sort::ALL[index].0;
                    return self.set_view(View {
                        sort,
                        descending,
                        ..self.view
                    });
                }
                let flip = matches!(
                    key.code,
                    KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                );
                self.modal = Some(Modal::Sort {
                    index: turn(index, Sort::ALL.len()),
                    descending: descending != flip,
                });
            }
            Modal::Field { detail, index } => {
                if key.code == KeyCode::Enter {
                    let field = detail.fields[index].clone();
                    return self.read(detail, Some(field));
                }
                let index = turn(index, detail.fields.len());
                self.modal = Some(Modal::Field { detail, index });
            }
            Modal::Destination {
                detail,
                content,
                default,
                mut value,
            } => {
                if key.code == KeyCode::Enter {
                    let to = match value.trim() {
                        "" => Path::new(&default),
                        to => Path::new(to),
                    };
                    match resolve_destination(to, &default) {
                        Ok(destination) => {
                            return self.run("saving the item", move |vault, control| {
                                pull::save(vault, &detail, &content, &destination, control)?;
                                Ok(Done::Saved(destination))
                            });
                        }
                        Err(error) => self.notify(Tone::Error, format!("{error:#}")),
                    }
                } else {
                    self.notice = None;
                    value.key(key);
                }
                self.modal = Some(Modal::Destination {
                    detail,
                    content,
                    default,
                    value,
                });
            }
            Modal::Text {
                title,
                text,
                lossy,
                mut scroll,
            } => {
                match key.code {
                    _ if down => scroll = scroll.saturating_add(1),
                    _ if up => scroll = scroll.saturating_sub(1),
                    KeyCode::PageDown => scroll = scroll.saturating_add(8),
                    KeyCode::PageUp => scroll = scroll.saturating_sub(8),
                    KeyCode::Home => scroll = 0,
                    KeyCode::End => scroll = u16::MAX,
                    KeyCode::Char('c') if key.modifiers == KeyModifiers::NONE => {
                        if lossy {
                            self.notify(Tone::Warning, "This content is not text, so it cannot be copied. Use `sensei secrets pull --to` instead");
                        } else {
                            match copy(&mut self.clipboard, &text) {
                                Ok(()) => self.notify(Tone::Success, "Copied to clipboard"),
                                Err(error) => {
                                    self.notify(Tone::Error, format!("Cannot copy: {error}"));
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Text {
                    title,
                    text,
                    lossy,
                    scroll,
                });
            }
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
        frame.render_widget(Paragraph::new(heading("Secrets", None)), head);
        let is_item = |row: &&Row| matches!(row, Row::Item { .. });
        let count = self.rows.iter().filter(is_item).count();
        let position = self.selected.selected().map_or(0, |selected| {
            self.rows.iter().take(selected + 1).filter(is_item).count()
        });
        let mut counts = format!("{position} of {count}");
        if !self.marks.is_empty() {
            counts.insert_str(0, &format!("{} marked · ", self.marks.len()));
        }
        frame.render_widget(
            Paragraph::new(counts)
                .style(theme.muted())
                .alignment(Alignment::Right),
            head,
        );
        if self.filtering || !self.filter.is_empty() {
            let [sign, text] =
                Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(second);
            frame.render_widget(Paragraph::new("/").style(theme.key()), sign);
            let text = Rect { height: 1, ..text };
            widgets::input_text(
                frame,
                text,
                &self.filter,
                "text or tag:project",
                self.filtering,
            );
        } else {
            frame.render_widget(
                Paragraph::new(self.view.summary()).style(theme.muted()),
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
        let rows: Vec<ListItem> = self
            .rows
            .iter()
            .enumerate()
            .map(|(position, row)| match row {
                Row::Group { title, count } => {
                    let mut lines = vec![group_line(title, *count, columns)];
                    if position > 0 {
                        lines.insert(0, Line::default());
                    }
                    ListItem::new(lines)
                }
                Row::Item { index, .. } => {
                    let item = &self.items[*index];
                    let marked = (!self.marks.is_empty()).then(|| self.marks.contains(&item.id));
                    item_row(item, Some(position) == selected, marked, columns)
                }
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
        let Some(item) = self.current() else {
            frame.render_widget(
                Paragraph::new("Select an item to see its details.").style(theme().muted()),
                inner,
            );
            return;
        };
        let location = self.vault.as_ref().map_or("", |vault| &vault.location);
        let lines = detail_lines(item, location, usize::from(inner.width));
        widgets::scroll_lines(frame, area, inner, lines, &mut self.scroll);
    }

    /// What to show in place of the list when there are no items.
    fn draw_message(&self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let action = |key: &'static str, label: &'static str| {
            Line::from(vec![
                Span::styled(format!("{key:<4}"), theme.key()),
                Span::raw(label),
            ])
        };
        let provider = self
            .vault
            .as_ref()
            .map_or("the vault", |vault| vault.provider);
        let lines = match &self.state {
            State::NotSetUp => vec![
                Line::styled("Secrets are not set up", theme.title()),
                Line::default(),
                Line::styled(
                    "Choose a vault by running this in a terminal:",
                    theme.muted(),
                ),
                Line::raw("sensei secrets setup"),
                Line::default(),
                action("r", "Check again"),
            ],
            State::Failed(message) => vec![
                Line::styled("✗ Cannot load secrets", theme.error().bold()),
                Line::default(),
                Line::raw(printable(message)),
                Line::default(),
                action("r", "Try again"),
            ],
            State::Idle => vec![Line::styled(
                format!("◌ Loading items from {provider}…"),
                theme.muted(),
            )],
            State::Ready => vec![
                Line::styled("No secrets yet", theme.title()),
                Line::default(),
                Line::styled(
                    "Items you add, or tag with store/ yourself, appear here.",
                    theme.muted(),
                ),
                Line::default(),
                action("n", "Add a file, folder, or text"),
                action("r", "Refresh"),
            ],
        };
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        let columns = area.width.min(64);
        let height = text.line_count(columns) as u16;
        frame.render_widget(text, widgets::centered(area, columns, height));
    }

    fn draw_modal(&mut self, frame: &mut Frame, area: Rect) {
        let theme = theme();
        let choices = |names: &[String], selected: usize| -> Vec<Line<'static>> {
            names
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let name = printable(name);
                    if index == selected {
                        Line::from(vec![
                            Span::styled("● ", theme.accent()),
                            Span::styled(name, theme.selected()),
                        ])
                    } else {
                        Line::from(vec![Span::styled("○ ", theme.muted()), Span::raw(name)])
                    }
                })
                .collect()
        };
        match &mut self.modal {
            None => {}
            Some(Modal::Edit(dialog)) => {
                let deletion = self.vault.as_ref().map_or("", |vault| vault.deletion);
                dialog.draw(frame, area, deletion, &mut self.list_hit);
            }
            Some(Modal::Guidance { agent, text, .. }) => {
                let count = self.marks.len();
                let title = format!(
                    "Suggest names for {count} item{}",
                    if count == 1 { "" } else { "s" }
                );
                let inner = widgets::dialog(frame, area, &title, (76, 12), None);
                let [intro, input] =
                    Layout::vertical([Constraint::Min(0), Constraint::Length(4)]).areas(inner);
                let about = format!(
                    "{} will be sent their names, tags, descriptions, file names, field labels, hosts, and source paths, and the names of your other items. Contents are never sent.",
                    printable(agent)
                );
                frame.render_widget(
                    Paragraph::new(about)
                        .style(theme.muted())
                        .wrap(Wrap { trim: true }),
                    intro,
                );
                let hint = "Optional, such as: kebab-case, starting with the project";
                widgets::input(frame, input, "Naming guidance", text, hint, true);
            }
            Some(Modal::Review(review)) => review.draw(frame, area),
            Some(Modal::Report {
                title,
                text,
                scroll,
            }) => {
                let lines: Vec<Line> = text
                    .lines()
                    .map(|line| Line::raw(printable(line)))
                    .collect();
                let size = fitted(&lines, area);
                let inner = widgets::dialog(frame, area, title, size, Some(Tone::Warning));
                widgets::scroll_lines(frame, inner, inner, lines, scroll);
            }
            Some(Modal::Quit) => {
                let tone = Some(Tone::Warning);
                let inner = widgets::dialog(frame, area, "Stop and quit?", (64, 9), tone);
                let text = vec![
                    Line::raw("The vault is still being changed. If you quit now, the change"),
                    Line::raw("may or may not be made."),
                    Line::default(),
                    Line::raw("y  Stop and quit       n / Esc  Keep going"),
                ];
                frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
            }
            Some(Modal::Help) => {
                let lines = help_lines();
                let size = (64, lines.len() as u16 + 3);
                let inner = widgets::dialog(frame, area, "Keyboard shortcuts", size, None);
                frame.render_widget(Paragraph::new(lines), inner);
            }
            Some(Modal::Group(index)) => {
                let inner = widgets::dialog(frame, area, "View", (40, 7), None);
                let names = Grouping::ALL.map(|(_, name)| name.to_string());
                self.list_hit.single_lines(inner, names.len());
                frame.render_widget(Paragraph::new(choices(&names, *index)), inner);
            }
            Some(Modal::Sort { index, descending }) => {
                let inner = widgets::dialog(frame, area, "Sort", (40, 10), None);
                let names = Sort::ALL.map(|(_, name)| name.to_string());
                self.list_hit.single_lines(inner, names.len());
                let mut lines = choices(&names, *index);
                lines.push(Line::default());
                lines.push(field(
                    "Order",
                    LABEL_WIDTH,
                    vec![Span::raw(if *descending {
                        "↓ Descending"
                    } else {
                        "↑ Ascending"
                    })],
                ));
                frame.render_widget(Paragraph::new(lines), inner);
            }
            Some(Modal::Field { detail, index }) => {
                let names = pull::field_names(detail);
                let height = (names.len() as u16).saturating_add(6).min(area.height);
                let inner = widgets::dialog(frame, area, "Choose a field", (60, height), None);
                let [title, _, list] = Layout::vertical([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(0),
                ])
                .areas(inner);
                let name = truncate(&printable(&detail.item.title), usize::from(title.width));
                frame.render_widget(Paragraph::new(name).style(theme.muted()), title);
                let mut state = ListState::default().with_selected(Some(*index));
                self.list_hit.render(
                    frame,
                    list,
                    &mut state,
                    List::default(),
                    choices(&names, *index)
                        .into_iter()
                        .map(ListItem::new)
                        .collect(),
                );
            }
            Some(Modal::Destination {
                content,
                default,
                value,
                ..
            }) => {
                let (title, kind) = match content {
                    Content::Folder(_) => ("Save folder", "folder"),
                    _ => ("Save file", "file"),
                };
                let inner = widgets::dialog(frame, area, title, (68, 11), None);
                let [intro, _, input] = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Length(1),
                    Constraint::Length(4),
                ])
                .areas(inner);
                let here = std::env::current_dir()
                    .map(|path| display_path(&path))
                    .unwrap_or_else(|_| "the current folder".into());
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::raw(format!("An existing folder receives the {kind} inside it.")),
                        Line::raw(widgets::truncate_start(
                            &format!("Relative to {here}"),
                            usize::from(intro.width),
                        )),
                    ])
                    .style(theme.muted()),
                    intro,
                );
                widgets::input(frame, input, "Save to", value, default, true);
            }
            Some(Modal::Text {
                title,
                text,
                lossy,
                scroll,
            }) => {
                let title = truncate(&printable(title), 60);
                let mut lines: Vec<Line> = text
                    .split('\n')
                    .map(|line| Line::raw(printable(&line.replace('\t', "    "))))
                    .collect();
                if *lossy {
                    let warning = "! This is not text; some characters cannot be shown.";
                    lines.insert(0, Line::styled(warning, theme.warning()));
                } else if text.is_empty() {
                    lines = vec![Line::styled("This is empty.", theme.muted())];
                }
                let size = fitted(&lines, area);
                let inner = widgets::dialog(frame, area, &title, size, None);
                widgets::scroll_lines(frame, inner, inner, lines, scroll);
            }
        }
    }
}

impl Feature for SecretsTab {
    fn title(&self) -> &'static str {
        "Secrets"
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
            if matches!(self.modal, Some(Modal::Quit)) {
                self.modal = None;
            }
            match (kind, result) {
                (Some(Work::Change(Some(dialog))), Err(error)) => {
                    self.change_failed(*dialog, &error);
                }
                (Some(Work::Suggest), Err(error)) if !error.is::<Cancelled>() => {
                    self.report("No names were suggested", format!("{error:#}"));
                }
                (_, result) => self.finish(result),
            }
            self.quit |= std::mem::take(&mut self.quitting);
        }
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> Result<()> {
        if let Some(modal) = self.modal.take() {
            self.modal_key(modal, key);
            return Ok(());
        }
        self.notice = None;
        if self.filtering {
            self.filter_key(key);
            return Ok(());
        }
        match key.code {
            KeyCode::Esc => {
                if let Some(running) = &self.running {
                    running.job.cancel();
                } else if !self.filter.is_empty() {
                    self.set_filter(TextField::clear);
                } else if !self.marks.is_empty() {
                    self.marks.clear();
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('r') => {
                self.announce = true;
                self.load();
            }
            KeyCode::Char('n') if matches!(self.state, State::Ready) => {
                if !self.is_busy() {
                    self.modal = Some(Modal::Edit(Edit::add()));
                }
            }
            KeyCode::Char(' ') => self.toggle_mark(),
            KeyCode::Char('*') => self.toggle_all_marks(),
            KeyCode::Char('e') if !self.marks.is_empty() => {
                if !self.is_busy() {
                    self.rename_marked();
                }
            }
            KeyCode::Char('e' | 'u' | 'd') | KeyCode::Delete => {
                let Some(item) = self.current().cloned() else {
                    return Ok(());
                };
                if self.is_busy() {
                    return Ok(());
                }
                let dialog = match key.code {
                    KeyCode::Char('e') => Some(Edit::rename(&item)),
                    KeyCode::Char('u') => Edit::replace(&item),
                    _ => Some(Edit::Delete(item)),
                };
                match dialog {
                    Some(dialog) => self.modal = Some(Modal::Edit(dialog)),
                    None => self.notify(
                        Tone::Warning,
                        "Only files, folders, and text added by Sensei or store can be replaced",
                    ),
                }
            }
            KeyCode::Char('a') => {
                if let Some(id) = self.current().map(|item| item.id.clone()) {
                    self.run("reading the item", move |vault, _| {
                        vault.get_item(&id).map(Done::Describe)
                    });
                }
            }
            KeyCode::Char('/') if !self.items.is_empty() => self.filtering = true,
            KeyCode::Char('v') if !self.items.is_empty() => {
                let current = Grouping::ALL
                    .iter()
                    .position(|(grouping, _)| *grouping == self.view.grouping);
                self.modal = Some(Modal::Group(current.unwrap_or(0)));
            }
            KeyCode::Char('s') if !self.items.is_empty() => {
                let current = Sort::ALL
                    .iter()
                    .position(|(sort, _)| *sort == self.view.sort);
                self.modal = Some(Modal::Sort {
                    index: current.unwrap_or(0),
                    descending: self.view.descending,
                });
            }
            KeyCode::Enter => self.pull(),
            KeyCode::Char('o') => self.open_item(),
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
        let hit = self.list_hit.item_at(position);
        match &mut self.modal {
            Some(Modal::Edit(dialog)) => dialog.click(position, hit),
            Some(Modal::Review(review)) => review.click(position),
            Some(Modal::Group(index) | Modal::Sort { index, .. } | Modal::Field { index, .. }) => {
                if let Some(row) = hit {
                    *index = row;
                }
            }
            None => {
                if let Some(index) = hit {
                    if matches!(self.rows.get(index), Some(Row::Item { .. }))
                        && self.selected.selected() != Some(index)
                    {
                        self.selected.select(Some(index));
                        self.scroll = 0;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn paste(&mut self, text: &str) {
        self.modal = match self.modal.take() {
            Some(Modal::Edit(dialog)) => Some(Modal::Edit(dialog.paste(text))),
            modal => modal,
        };
        match &mut self.modal {
            Some(Modal::Destination { value, .. } | Modal::Guidance { text: value, .. }) => {
                value.paste_line(text);
            }
            None if self.filtering => {
                self.set_filter(|filter| filter.paste_line(text));
            }
            _ => {}
        }
    }

    fn has_modal(&self) -> bool {
        self.modal.is_some() || self.filtering
    }

    fn status(&self) -> Line<'static> {
        let theme = theme();
        if let Some(running) = &self.running {
            let text = match &self.vault {
                Some(vault) if running.job.is_waiting() => {
                    format!("◌ waiting for {}", vault.provider)
                }
                _ => {
                    let step = running.job.step();
                    format!("◌ {}…", step.as_deref().unwrap_or(running.label))
                }
            };
            return Line::styled(text, theme.warning());
        }
        match &self.state {
            State::Idle => Line::default(),
            State::NotSetUp => Line::styled("not set up", theme.muted()),
            State::Failed(_) => Line::styled("✗ not loaded", theme.error().bold()),
            State::Ready => {
                let count = self.items.len();
                let noun = if count == 1 { "item" } else { "items" };
                Line::styled(format!("{count} {noun}"), theme.muted())
            }
        }
    }

    fn activity(&self) -> Option<Line<'static>> {
        self.running
            .as_ref()
            .filter(|running| running.job.is_waiting())
            .map(|_| self.status())
    }

    fn footer_notice(&self) -> Option<&Notice> {
        self.notice
            .as_ref()
            .filter(|notice| !notice.is_toast() || self.modal.is_some())
    }

    fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        const CANCEL: Hint = ("esc", "cancel");
        match &self.modal {
            Some(Modal::Help) => return (vec![], vec![("esc", "close")]),
            Some(Modal::Edit(dialog)) => return dialog.hints(),
            Some(Modal::Guidance { .. }) => {
                return (vec![("⏎", "ask"), ("^U", "clear")], vec![CANCEL]);
            }
            Some(Modal::Review(review)) => return review.hints(),
            Some(Modal::Report { .. }) => {
                return (vec![("↑↓", "scroll")], vec![("esc", "close")]);
            }
            Some(Modal::Quit) => return (vec![("y", "stop & quit"), ("n", "keep going")], vec![]),
            Some(Modal::Group(_)) => return (vec![("↑↓", "choose"), ("⏎", "apply")], vec![CANCEL]),
            Some(Modal::Sort { .. }) => {
                return (
                    vec![("↑↓", "choose"), ("space", "reverse"), ("⏎", "apply")],
                    vec![CANCEL],
                );
            }
            Some(Modal::Field { .. }) => {
                return (vec![("↑↓", "choose"), ("⏎", "show")], vec![CANCEL]);
            }
            Some(Modal::Destination { .. }) => {
                return (vec![("⏎", "save"), ("^U", "clear")], vec![CANCEL]);
            }
            Some(Modal::Text { .. }) => {
                return (
                    vec![("c", "copy"), ("↑↓", "scroll"), ("PgUp/PgDn", "page")],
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
            hints.push(CANCEL);
        }
        if !self.marks.is_empty() {
            hints.extend([
                ("e", "rename marked"),
                ("space", "mark"),
                ("*", "mark all"),
                ("esc", "unmark"),
            ]);
        }
        if self.current().is_some() {
            hints.extend([("⏎", "pull"), ("↑↓", "browse")]);
        }
        if !self.items.is_empty() {
            hints.push(("/", "filter"));
        }
        if matches!(self.state, State::Ready) {
            hints.push(("n", "add"));
        }
        if self.current().is_some() {
            if self.marks.is_empty() {
                hints.push(("e", "rename"));
            }
            hints.extend([
                ("a", "details"),
                ("d", "delete"),
                ("o", "open"),
                ("u", "replace"),
            ]);
        }
        if !self.items.is_empty() {
            hints.extend([("v", "view"), ("s", "sort")]);
        }
        hints.push(("r", "refresh"));
        (hints, vec![("?", "help"), ("q", "quit")])
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.list_hit.clear();
        if area.width < 20 || area.height < 6 {
            return;
        }
        let mut body = area;
        if let (Some(running), Some(vault)) = (&self.running, &self.vault) {
            if running.job.is_waiting() {
                let [banner, _, rest] = Layout::vertical([
                    Constraint::Length(4),
                    Constraint::Length(1),
                    Constraint::Min(0),
                ])
                .areas(area);
                draw_waiting(frame, banner, vault.provider);
                body = rest;
            }
        }
        if self.items.is_empty() {
            self.draw_message(frame, body);
        } else if body.width >= SPLIT_MIN_WIDTH {
            let list_width = (body.width * 2 / 5).clamp(34, 56);
            let [list, details] =
                Layout::horizontal([Constraint::Length(list_width), Constraint::Min(0)])
                    .areas(body);
            let list = Rect {
                width: list.width - 2,
                ..list
            };
            self.draw_list(frame, list);
            self.draw_details(frame, details, true);
        } else {
            let [list, details] =
                Layout::vertical([Constraint::Percentage(50), Constraint::Min(0)]).areas(body);
            self.draw_list(frame, list);
            self.draw_details(frame, details, false);
        }
        if let Some(notice) = self
            .notice
            .as_ref()
            .filter(|_| self.footer_notice().is_none())
        {
            widgets::toast(frame, area, notice);
        }
        if self.modal.is_some() {
            self.list_hit.clear();
            self.draw_modal(frame, area);
        }
    }

    fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit)
    }

    fn quit_state(&self) -> QuitState {
        match &self.running {
            Some(running) if matches!(running.kind, Work::Change(_)) => {
                if self.quitting {
                    QuitState::Finishing
                } else {
                    QuitState::Confirm
                }
            }
            // Anything else can be stopped without consequences.
            _ => QuitState::Ready,
        }
    }

    fn confirm_quit(&mut self) {
        self.modal = Some(Modal::Quit);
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

/// The size of a dialog that fits `lines`, allowing for its border and padding.
fn fitted(lines: &[Line], area: Rect) -> (u16, u16) {
    let columns = area.width.min(96);
    let rows = Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(columns.saturating_sub(6).max(1));
    let height = rows
        .saturating_add(4)
        .clamp(7, usize::from(area.height).max(7));
    (columns, height as u16)
}

/// Copy a secret, asking clipboard history tools not to keep it.
fn copy(clipboard: &mut Option<arboard::Clipboard>, text: &str) -> Result<()> {
    // On Linux the clipboard handle must stay alive to serve paste requests.
    let clipboard = match clipboard {
        Some(clipboard) => clipboard,
        None => clipboard.insert(arboard::Clipboard::new()?),
    };
    let set = clipboard.set();
    #[cfg(target_os = "macos")]
    let set = arboard::SetExtApple::exclude_from_history(set);
    #[cfg(windows)]
    let set = arboard::SetExtWindows::exclude_from_monitoring(set);
    set.text(text)?;
    Ok(())
}

/// `marked` is left out when nothing is marked, so no space is kept for it.
fn item_row(item: &Item, active: bool, marked: Option<bool>, columns: usize) -> ListItem<'static> {
    let theme = theme();
    let mark = match marked {
        Some(true) => "● ",
        Some(false) => "  ",
        None => "",
    };
    let columns = columns.saturating_sub(width(mark));
    let kind = truncate(&printable(&type_label(item)), 16);
    let name = truncate(
        &printable(&item.title),
        columns.saturating_sub(2 + width(&kind) + 2),
    );
    let fill = columns.saturating_sub(2 + width(&name) + width(&kind));
    ListItem::new(Line::from(vec![
        widgets::selection_bar(active),
        Span::styled(mark, theme.accent()),
        if active {
            Span::styled(name, theme.selected())
        } else {
            Span::raw(name)
        },
        Span::raw(" ".repeat(fill)),
        Span::styled(kind, if active { Style::new() } else { theme.muted() }),
    ]))
}

fn group_line(title: &str, count: usize, columns: usize) -> Line<'static> {
    let theme = theme();
    let count = count.to_string();
    let title = truncate(&printable(title), columns.saturating_sub(width(&count) + 2));
    Line::from(vec![
        Span::styled(title, theme.accent().bold()),
        Span::raw("  "),
        Span::styled(count, theme.muted()),
    ])
}

fn detail_lines(item: &Item, location: &str, columns: usize) -> Vec<Line<'static>> {
    let theme = theme();
    let date = |date: Option<DateTime<Utc>>| {
        date.map(|date| {
            date.with_timezone(&Local)
                .format("%a %b %-d %Y, %H:%M")
                .to_string()
        })
    };
    let row = |label, value: Option<String>| {
        let value = value.filter(|value| !value.is_empty());
        field(
            label,
            LABEL_WIDTH,
            vec![match value {
                Some(value) => Span::raw(printable(&value)),
                None => Span::styled("–", theme.muted()),
            }],
        )
    };
    vec![
        Line::styled(truncate(&printable(&item.title), columns), theme.title()),
        Line::styled(truncate(location, columns), theme.muted()),
        Line::default(),
        row("Type", Some(type_label(item))),
        row("Category", Some(item.category.clone())),
        row("Tags", Some(labels(item).join(", "))),
        row("Host", host(item).map(String::from)),
        row("Source", source(item)),
        row("Created", date(item.created)),
        row("Updated", date(item.updated)),
        row("ID", Some(item.id.clone())),
    ]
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
            Line::raw("If it asks for approval, its window may be behind others. Esc cancels."),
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
        heading("Items", None),
        row("⏎", "Pull: show text, or save a file or folder"),
        row("c", "Copy text while viewing it"),
        row("o", "Open the item in its own app"),
        row("n", "Add a file, folder, or text"),
        row("e", "Rename, or rename all marked items"),
        row("a", "Edit description and tags"),
        row("u", "Replace content"),
        row("d  Delete", "Delete"),
        Line::default(),
        heading("List", None),
        row("↑↓  j k", "Select an item"),
        row("Home End  g G", "First / last item"),
        row("PgUp PgDn", "Scroll details"),
        row("/", "Filter by text or tag:project/api"),
        row("Space", "Mark for renaming together"),
        row("*", "Mark everything shown, or remove the marks"),
        row("v", "Group by tag or type"),
        row("s", "Sort"),
        row("r", "Refresh"),
        Line::default(),
        heading("General", None),
        row("Tab", "Next feature"),
        row("Esc", "Cancel, clear the filter, or quit"),
        row("q  ^C", "Quit"),
    ]
}

#[cfg(feature = "screenshots")]
mod fixtures;

#[cfg(feature = "screenshots")]
pub(crate) fn screenshot_scenes() -> Result<Vec<(&'static str, SecretsTab)>> {
    fixtures::scenes()
}

#[cfg(test)]
mod tests;
