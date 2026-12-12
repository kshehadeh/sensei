use super::{Book, Connection, Modal, NotesTab, OpenNotes, notion, root::RootPicker};
use crate::notes::Summary;
use crate::notes::provider::{Check, Note, Provider};
use crate::process::{Cancelled, Control};
use crate::tui::feature::{Feature, QuitState};
use anyhow::{Result, bail};
use chrono::{DateTime, TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, style::Modifier};
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
    thread::yield_now,
    time::{Duration, Instant},
};

thread_local! {
    static STORE: RefCell<Option<Arc<Mutex<Memory>>>> = const { RefCell::new(None) };
}

struct Memory {
    notes: Vec<Summary>,
    bodies: Vec<(String, String)>,
    fail: Option<&'static str>,
    fail_on: &'static str,
    block: bool,
    calls: Vec<String>,
}

struct Fake {
    memory: Arc<Mutex<Memory>>,
    control: Control,
}

impl Fake {
    fn call(&self, name: &str) -> Result<()> {
        let block = {
            let mut memory = self.memory.lock().unwrap();
            memory.calls.push(name.into());
            if memory.fail.is_some_and(|_| name.contains(memory.fail_on)) {
                bail!(memory.fail.unwrap());
            }
            memory.block
        };
        if !block {
            return Ok(());
        }
        while !self.control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(Cancelled.into())
    }
}

impl Provider for Fake {
    fn status(&self, report: &mut dyn FnMut(Check)) {
        report(Check::ok("Folder", "Sensei"));
    }
    fn list(&self) -> Result<Vec<Summary>> {
        self.call("list")?;
        Ok(self.memory.lock().unwrap().notes.clone())
    }
    fn read(&self, id: &str) -> Result<Note> {
        self.call("read")?;
        let memory = self.memory.lock().unwrap();
        let summary = memory
            .notes
            .iter()
            .find(|note| note.id == id)
            .unwrap()
            .clone();
        let markdown = memory
            .bodies
            .iter()
            .find(|(note, _)| note == id)
            .map(|(_, body)| body.clone())
            .unwrap_or_default();
        Ok(Note { summary, markdown })
    }
    fn create(&self, title: &str, markdown: &str) -> Result<Summary> {
        self.call("create")?;
        let mut memory = self.memory.lock().unwrap();
        let id = format!("n{}", memory.notes.len() + 1);
        let note = Summary {
            id: id.clone(),
            title: title.trim().into(),
            created: Some(Utc.timestamp_opt(1_700_000_100, 0).unwrap()),
            updated: Some(Utc.timestamp_opt(1_700_000_100, 0).unwrap()),
        };
        memory.notes.push(note.clone());
        memory.bodies.push((id, markdown.into()));
        Ok(note)
    }
    fn update(
        &self,
        id: &str,
        updated: Option<DateTime<Utc>>,
        title: &str,
        markdown: &str,
    ) -> Result<()> {
        self.call("update")?;
        let mut memory = self.memory.lock().unwrap();
        {
            let note = memory.notes.iter_mut().find(|note| note.id == id).unwrap();
            if note.updated != updated {
                bail!("This note changed in Notes. Open it again before saving.");
            }
            note.title = title.trim().into();
            note.updated = Some(Utc.timestamp_opt(1_700_000_200, 0).unwrap());
        }
        if let Some((_, body)) = memory.bodies.iter_mut().find(|(note, _)| note == id) {
            *body = markdown.into();
        }
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<()> {
        self.call("delete")?;
        let mut memory = self.memory.lock().unwrap();
        memory.notes.retain(|note| note.id != id);
        memory.bodies.retain(|(note, _)| note != id);
        Ok(())
    }
    fn show(&self, _: &str) -> Result<()> {
        self.call("show")?;
        Ok(())
    }
}

fn note(id: &str, title: &str, updated: i64) -> Summary {
    Summary {
        id: id.into(),
        title: title.into(),
        created: Some(Utc.timestamp_opt(1_700_000_000, 0).unwrap()),
        updated: Some(Utc.timestamp_opt(updated, 0).unwrap()),
    }
}

fn tab() -> (Arc<Mutex<Memory>>, NotesTab) {
    let memory = Arc::new(Mutex::new(Memory {
        notes: vec![
            note("older", "Older note", 1_700_000_010),
            note("newer", "Newer note", 1_700_000_050),
            note("middle", "Middle note", 1_700_000_040),
        ],
        bodies: vec![
            ("older".into(), "older body".into()),
            ("newer".into(), "# Newer\n\nhello".into()),
        ],
        fail: None,
        fail_on: "",
        block: false,
        calls: vec![],
    }));
    STORE.with(|store| *store.borrow_mut() = Some(memory.clone()));
    let mut tab = NotesTab::new(None);
    tab.connect = |_| {
        let Some(memory) = STORE.with(|store| store.borrow().clone()) else {
            return Ok(None);
        };
        let open: OpenNotes = Arc::new(move |control| {
            Ok(Box::new(Fake {
                memory: memory.clone(),
                control,
            }))
        });
        Ok(Some(Connection::Book(Book {
            provider: "Notes",
            deletion: "Notes keeps deleted notes in Recently Deleted for 30 days.",
            location: "Notion database \"Sensei\"".into(),
            open,
        })))
    };
    (memory, tab)
}

fn settle(tab: &mut NotesTab) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while tab.running.is_some() {
        assert!(Instant::now() < deadline, "the operation did not finish");
        tab.tick().unwrap();
        yield_now();
    }
}

fn loaded() -> (Arc<Mutex<Memory>>, NotesTab) {
    let (memory, mut tab) = tab();
    tab.activate();
    settle(&mut tab);
    (memory, tab)
}

fn press(tab: &mut NotesTab, code: KeyCode) {
    tab.key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
}

fn control(tab: &mut NotesTab, ch: char) {
    tab.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
        .unwrap();
}

fn type_text(tab: &mut NotesTab, text: &str) {
    for ch in text.chars() {
        press(tab, KeyCode::Char(ch));
    }
}

fn screen(tab: &mut NotesTab, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| tab.draw(frame, frame.area()))
        .unwrap();
    terminal.backend().to_string()
}

fn notice(tab: &NotesTab) -> String {
    tab.notice
        .as_ref()
        .map(|notice| notice.text.clone())
        .unwrap_or_default()
}

#[test]
fn notes_are_read_only_after_the_tab_is_opened() {
    let (memory, mut tab) = tab();
    tab.tick().unwrap();
    assert!(memory.lock().unwrap().calls.is_empty());
    tab.activate();
    assert!(screen(&mut tab, 100, 24).contains("Loading notes from Notes"));
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 28);
    assert!(shown.contains("Newer note"), "{shown}");
    assert!(shown.contains("Older note"), "{shown}");
    assert!(shown.contains("Middle note"), "{shown}");
    assert!(!shown.contains("hello"), "{shown}");
    assert!(!shown.contains("older body"), "{shown}");
    assert!(shown.contains("Sensei"), "{shown}");
    assert_eq!(memory.lock().unwrap().calls, ["list"]);
}

#[test]
fn reading_shows_markdown_and_forgets_it_when_closed() {
    let (_, mut tab) = loaded();
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 28);
    assert!(shown.contains("# Newer"), "{shown}");
    assert!(shown.contains("hello"), "{shown}");
    press(&mut tab, KeyCode::Esc);
    let shown = screen(&mut tab, 100, 28);
    assert!(!shown.contains("hello"), "{shown}");
    assert!(shown.contains("does not keep a copy"), "{shown}");
}

#[test]
fn markdown_highlighting_updates_as_the_draft_is_edited() {
    let (memory, mut tab) = loaded();
    memory.lock().unwrap().bodies[1].1 = "# 世界\n\nhello".into();
    let mut terminal = Terminal::new(TestBackend::new(50, 18)).unwrap();
    let mut heading_is_bold = |tab: &mut NotesTab| {
        terminal
            .draw(|frame| tab.draw(frame, frame.area()))
            .unwrap()
            .buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == "界")
            .expect("note body is visible")
            .modifier
            .contains(Modifier::BOLD)
    };

    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(heading_is_bold(&mut tab));

    press(&mut tab, KeyCode::Char('e'));
    assert!(heading_is_bold(&mut tab));
    press(&mut tab, KeyCode::Up);
    press(&mut tab, KeyCode::Up);
    press(&mut tab, KeyCode::Home);
    press(&mut tab, KeyCode::Delete);
    assert!(!heading_is_bold(&mut tab));
    tab.paste("#");
    let Some(Modal::Draft(draft)) = &tab.modal else {
        panic!("expected the editor");
    };
    assert_eq!(&*draft.body, "# 世界\n\nhello");
    assert!(heading_is_bold(&mut tab));
}

#[test]
fn notion_bold_is_shown_as_markdown_and_a_rename_keeps_the_original_body() {
    let (memory, mut tab) = loaded();
    let raw = "<b>Important</b>\n\n`<b>literal</b>`";
    memory.lock().unwrap().bodies[1].1 = raw.into();

    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    let shown = screen(&mut tab, 80, 24);
    assert!(shown.contains("**Important**"), "{shown}");
    assert!(shown.contains("`<b>literal</b>`"), "{shown}");

    press(&mut tab, KeyCode::Char('e'));
    let shown = screen(&mut tab, 80, 24);
    assert!(shown.contains("**Important**"), "{shown}");
    press(&mut tab, KeyCode::Tab);
    type_text(&mut tab, " renamed");
    control(&mut tab, 's');
    settle(&mut tab);
    let memory = memory.lock().unwrap();
    assert_eq!(memory.notes[1].title, "Newer note renamed");
    assert_eq!(memory.bodies[1].1, raw);
}

#[test]
fn creates_a_note_from_the_editor() {
    let (memory, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('n'));
    type_text(&mut tab, "Standup");
    press(&mut tab, KeyCode::Enter);
    type_text(&mut tab, "line");
    press(&mut tab, KeyCode::Enter);
    type_text(&mut tab, "two");
    control(&mut tab, 's');
    settle(&mut tab);
    assert!(notice(&tab).contains("Created"), "{}", notice(&tab));
    let memory = memory.lock().unwrap();
    let note = memory
        .notes
        .iter()
        .find(|note| note.title == "Standup")
        .unwrap();
    let body = memory
        .bodies
        .iter()
        .find(|(id, _)| id == &note.id)
        .map(|(_, body)| body.as_str());
    assert_eq!(body, Some("line\ntwo"));
}

#[test]
fn filters_by_words_in_the_title() {
    let (_, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('/'));
    type_text(&mut tab, "older");
    let shown = screen(&mut tab, 90, 24);
    assert!(shown.contains("Older note"), "{shown}");
    assert!(!shown.contains("Newer note"), "{shown}");
    press(&mut tab, KeyCode::Esc);
    let shown = screen(&mut tab, 90, 24);
    assert!(shown.contains("Newer note"), "{shown}");
}

#[test]
fn deletes_only_after_confirmation() {
    let (memory, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('d'));
    let shown = screen(&mut tab, 100, 24);
    assert!(shown.contains("Recently Deleted"), "{shown}");
    press(&mut tab, KeyCode::Char('n'));
    assert!(tab.modal.is_none());
    assert_eq!(memory.lock().unwrap().notes.len(), 3);
    press(&mut tab, KeyCode::Delete);
    press(&mut tab, KeyCode::Char('y'));
    settle(&mut tab);
    assert!(notice(&tab).contains("Deleted"), "{}", notice(&tab));
    assert_eq!(memory.lock().unwrap().notes.len(), 2);
}

#[test]
fn explains_when_notes_are_not_set_up_or_unreachable() {
    let mut tab = NotesTab::new(None);
    tab.connect = |_| Ok(None);
    tab.activate();
    let shown = screen(&mut tab, 80, 20);
    assert!(shown.contains("sensei notes setup"), "{shown}");

    let mut tab = NotesTab::new(None);
    tab.connect = |_| bail!("Notes is not answering");
    tab.activate();
    let shown = screen(&mut tab, 80, 20);
    assert!(shown.contains("not answering"), "{shown}");
    assert!(shown.contains("Try again"), "{shown}");
}

#[test]
fn a_token_only_connection_explains_why_there_are_no_notes() {
    let mut tab = NotesTab::new(Some("work".into()));
    tab.connect = |id| Ok(Some(Connection::NeedsRoot(id.unwrap().into())));
    tab.activate();

    let shown = screen(&mut tab, 80, 20);
    assert!(shown.contains("Choose root page"), "{shown}");
    assert!(shown.contains("No notes are shown"), "{shown}");
    assert!(shown.contains("notes database"), "{shown}");
    assert!(tab.running.is_none());
    assert!(!tab.has_modal());
}

#[test]
fn root_picker_explains_missing_access_and_can_be_dismissed() {
    let mut tab = NotesTab::new(None);
    tab.modal = Some(Modal::Root(RootPicker::default()));
    let shown = screen(&mut tab, 50, 18);
    assert!(shown.contains("Choose a Notion root page"), "{shown}");
    assert!(shown.contains("No Notion pages are shared"), "{shown}");
    assert!(shown.contains("Press r to reload"), "{shown}");
    assert!(
        !tab.hints()
            .0
            .iter()
            .any(|(_, action)| *action == "use as root")
    );

    tab.finish(Ok(super::Done::RootPages(vec![
        notion::RootPage {
            id: "a".into(),
            title: "Personal".into(),
        },
        notion::RootPage {
            id: "b".into(),
            title: "Work".into(),
        },
    ])));
    press(&mut tab, KeyCode::Down);
    let shown = screen(&mut tab, 50, 18);
    assert!(shown.contains("› Work"), "{shown}");
    press(&mut tab, KeyCode::Esc);
    assert!(!tab.has_modal());
    assert!(!tab.take_quit_request());
}

#[test]
fn leaving_during_a_save_asks_first() {
    let (memory, mut tab) = loaded();
    memory.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Char('n'));
    type_text(&mut tab, "Hold");
    control(&mut tab, 's');
    assert_eq!(tab.quit_state(), QuitState::Confirm);
    tab.confirm_quit();
    assert!(screen(&mut tab, 80, 20).contains("Stop and quit?"));
    press(&mut tab, KeyCode::Char('n'));
    assert!(tab.running.is_some() && !tab.take_quit_request());
    tab.confirm_quit();
    press(&mut tab, KeyCode::Char('y'));
    assert_eq!(tab.quit_state(), QuitState::Finishing);
    settle(&mut tab);
    assert!(tab.take_quit_request());
}

#[test]
fn a_narrow_terminal_still_lists_the_notes() {
    let (_, mut tab) = loaded();
    let shown = screen(&mut tab, 70, 24);
    assert!(shown.contains("Newer note"), "{shown}");
    assert!(shown.contains("NOTES"), "{shown}");
}

#[test]
fn canceling_a_save_keeps_the_draft() {
    let (memory, mut tab) = loaded();
    memory.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Char('n'));
    type_text(&mut tab, "Keep me");
    control(&mut tab, 's');
    assert!(tab.modal.is_none() && tab.running.is_some());
    // Cancel while the write is blocked, before anything is saved.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !memory
        .lock()
        .unwrap()
        .calls
        .iter()
        .any(|call| call == "create")
    {
        assert!(Instant::now() < deadline, "the save did not start");
        yield_now();
    }
    press(&mut tab, KeyCode::Esc);
    memory.lock().unwrap().block = false;
    settle(&mut tab);
    match &tab.modal {
        Some(super::Modal::Draft(draft)) => assert_eq!(draft.title.to_string(), "Keep me"),
        _ => panic!("the draft was not restored"),
    }
    assert!(notice(&tab).contains("Canceled"), "{}", notice(&tab));
    assert!(
        !memory
            .lock()
            .unwrap()
            .notes
            .iter()
            .any(|note| note.title == "Keep me")
    );
}

#[test]
fn a_confirmed_quit_happens_even_when_the_save_finishes() {
    let (memory, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('n'));
    type_text(&mut tab, "Done anyway");
    control(&mut tab, 's');
    // The fake ignores cancellation unless it is blocked, so the save succeeds.
    tab.shutdown();
    settle(&mut tab);
    assert!(tab.take_quit_request());
    assert!(
        memory
            .lock()
            .unwrap()
            .notes
            .iter()
            .any(|note| note.title == "Done anyway")
    );
}

#[test]
fn refreshing_during_an_operation_keeps_the_connection() {
    let (memory, mut tab) = loaded();
    memory.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Enter);
    assert!(tab.running.is_some());
    tab.connect = |_| bail!("switched connection");
    press(&mut tab, KeyCode::Char('r'));
    assert!(notice(&tab).contains("Still"), "{}", notice(&tab));
    assert!(!tab.announce);
    press(&mut tab, KeyCode::Esc);
    memory.lock().unwrap().block = false;
    settle(&mut tab);
    assert!(tab.book.is_some());
}
