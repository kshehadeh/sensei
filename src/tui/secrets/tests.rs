use super::*;
use crate::secrets::provider::{Check, Created, Document, Kind, Note, Secret};
use crate::tui::feature::QuitState;
use anyhow::{bail, ensure};
use ratatui::backend::TestBackend;
use std::{
    cell::{Cell, RefCell},
    io::Read,
    sync::Mutex,
    time::Duration,
};

/// A vault in memory. `behavior` is checked on every call.
#[derive(Clone, Default)]
struct FakeVault(Arc<Mutex<Behavior>>);

#[derive(Default)]
struct Behavior {
    items: Vec<Item>,
    description: String,
    /// What was last stored.
    content: String,
    /// Fail calls with this name only, or all calls when it is empty.
    fail_on: &'static str,
    fail: Option<&'static str>,
    /// Block until cancelled, like an unanswered approval prompt.
    block: bool,
    calls: Vec<String>,
}

struct FakeProvider {
    vault: FakeVault,
    control: Control,
}

impl FakeProvider {
    fn call(&self, name: &str) -> Result<()> {
        let block = {
            let mut vault = self.vault.0.lock().unwrap();
            vault.calls.push(name.into());
            match vault.fail {
                Some(problem) if name.contains(vault.fail_on) => bail!(problem),
                _ => {}
            }
            vault.block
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

impl Provider for FakeProvider {
    fn status(&self, _: &mut dyn FnMut(Check)) {}
    fn list_items(&self) -> Result<Vec<Item>> {
        self.call("list")?;
        Ok(self.vault.0.lock().unwrap().items.clone())
    }
    fn get_item(&self, id: &str) -> Result<Detail> {
        self.call("get")?;
        let vault = self.vault.0.lock().unwrap();
        let item = vault.items.iter().find(|item| item.id == id);
        Ok(Detail {
            item: item.unwrap().clone(),
            description: vault.description.clone(),
            file_name: Some("notes.txt".into()),
            fields: ["username", "password"]
                .map(|name| Field {
                    id: name.into(),
                    label: name.into(),
                    section: String::new(),
                })
                .into(),
        })
    }
    fn download_document(&self, _: &str, path: &Path) -> Result<()> {
        self.call("download")?;
        Ok(std::fs::write(path, "file content")?)
    }
    fn read_note(&self, _: &str) -> Result<Secret> {
        self.call("note")?;
        Ok("first line\n\tsecond\u{1b}[31m".to_string().into())
    }
    fn read_field(&self, _: &str, field: &str) -> Result<Secret> {
        self.call("field")?;
        Ok(format!("value of {field}").into())
    }
    fn item_link(&self, _: &str) -> Result<String> {
        bail!("no link")
    }
    fn create_document(&self, mut document: Document) -> Result<Created> {
        let mut content = String::new();
        document.content.read_to_string(&mut content)?;
        self.create(document.title, Kind::Document, document.tags, &content)
    }
    fn update_document(&self, id: &str, mut document: Document) -> Result<()> {
        let mut content = String::new();
        document.content.read_to_string(&mut content)?;
        self.change(id, "update", |item| item.tags = document.tags.to_vec())?;
        self.vault.0.lock().unwrap().content = content;
        Ok(())
    }
    fn create_note(&self, note: Note) -> Result<Created> {
        self.create(note.title, Kind::Note, note.tags, note.text)
    }
    fn update_note(&self, id: &str, note: Note) -> Result<()> {
        self.change(id, "update", |item| item.tags = note.tags.to_vec())?;
        self.vault.0.lock().unwrap().content = note.text.into();
        Ok(())
    }
    fn rename_item(&self, id: &str, title: &str) -> Result<()> {
        self.change(id, "rename", |item| item.title = title.into())
    }
    fn delete_item(&self, id: &str) -> Result<()> {
        self.call("delete")?;
        self.vault
            .0
            .lock()
            .unwrap()
            .items
            .retain(|item| item.id != id);
        Ok(())
    }
    fn update_metadata(&self, id: &str, text: Option<&str>, tags: &[String]) -> Result<()> {
        self.change(id, "metadata", |item| item.tags = tags.to_vec())?;
        if let Some(text) = text {
            self.vault.0.lock().unwrap().description = text.into();
        }
        Ok(())
    }
}

impl FakeProvider {
    fn create(&self, title: &str, kind: Kind, tags: &[String], content: &str) -> Result<Created> {
        self.call("create")?;
        let mut vault = self.vault.0.lock().unwrap();
        let id = format!("new{}", vault.items.len());
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        vault.items.push(item(&id, title, kind, &tags));
        vault.content = content.into();
        Ok(Created {
            id: Some(id),
            incomplete: None,
        })
    }

    fn change(&self, id: &str, name: &str, change: impl FnOnce(&mut Item)) -> Result<()> {
        self.call(name)?;
        let mut vault = self.vault.0.lock().unwrap();
        change(vault.items.iter_mut().find(|item| item.id == id).unwrap());
        Ok(())
    }
}

thread_local! {
    static VAULT: RefCell<Option<FakeVault>> = const { RefCell::new(None) };
    static GUIDANCE: RefCell<String> = const { RefCell::new(String::new()) };
    static SAVED: Cell<Option<View>> = const { Cell::new(None) };
}

fn item(id: &str, title: &str, kind: Kind, tags: &[&str]) -> Item {
    Item {
        id: id.into(),
        title: title.into(),
        category: if kind == Kind::Fields {
            "Login"
        } else {
            "Other"
        }
        .into(),
        kind,
        tags: tags.iter().map(|tag| tag.to_string()).collect(),
        created: None,
        updated: None,
    }
}

/// A tab on a vault holding one item of each kind.
fn tab() -> (FakeVault, SecretsTab) {
    let vault = FakeVault::default();
    vault.0.lock().unwrap().items = vec![
        item("f", "env file", Kind::Document, &["store/project/api"]),
        item(
            "l",
            "login",
            Kind::Fields,
            &["store/project/web", "store/x"],
        ),
        item("n", "note", Kind::Note, &["store/x"]),
        item("u", "unrelated", Kind::Note, &["personal"]),
    ];
    VAULT.set(Some(vault.clone()));
    SAVED.set(None);
    let mut tab = SecretsTab::new(None);
    tab.connect = |_| {
        let vault = VAULT.with_borrow(Clone::clone);
        Ok(vault.map(|vault| {
            let open: OpenVault = Arc::new(move |control| {
                Ok(Box::new(FakeProvider {
                    vault: vault.clone(),
                    control,
                }))
            });
            let vault = Vault {
                provider: "Test",
                deletion: "Deleted items are gone.",
                location: "Test vault".into(),
                open,
            };
            Connected {
                vault,
                view: View::default(),
                guidance: "short names".into(),
            }
        }))
    };
    tab.find_agent = || Ok(None);
    tab.save_guidance = |guidance| {
        GUIDANCE.set(guidance.into());
        Ok(())
    };
    tab.save_view = |view| {
        SAVED.set(Some(view));
        Ok(())
    };
    (vault, tab)
}

fn settle(tab: &mut SecretsTab) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while tab.running.is_some() {
        assert!(Instant::now() < deadline, "the operation did not finish");
        tab.tick().unwrap();
        std::thread::yield_now();
    }
}

fn loaded() -> (FakeVault, SecretsTab) {
    let (vault, mut tab) = tab();
    tab.activate();
    settle(&mut tab);
    (vault, tab)
}

fn press(tab: &mut SecretsTab, code: KeyCode) {
    tab.key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
}

fn type_text(tab: &mut SecretsTab, text: &str) {
    for ch in text.chars() {
        press(tab, KeyCode::Char(ch));
    }
}

fn screen(tab: &mut SecretsTab, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| tab.draw(frame, frame.area()))
        .unwrap();
    terminal.backend().to_string()
}

fn current(tab: &SecretsTab) -> &str {
    tab.current().map_or("", |item| &item.id)
}

#[test]
fn the_vault_is_contacted_only_once_selected() {
    let (vault, mut tab) = tab();
    tab.tick().unwrap();
    assert!(vault.0.lock().unwrap().calls.is_empty());
    tab.activate();
    assert!(screen(&mut tab, 100, 24).contains("Loading items from Test"));
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 24);
    for text in ["1 of 3", "▌ env file", "login", "Test vault", "project/api"] {
        assert!(shown.contains(text), "missing {text}:\n{shown}");
    }
    assert!(!shown.contains("unrelated"));
    assert_eq!(tab.status().to_string(), "3 items");
    // Coming back to the tab does not load it again.
    tab.activate();
    assert_eq!(vault.0.lock().unwrap().calls, ["list"]);
}

#[test]
fn explains_how_to_set_up_and_checks_again() {
    let (vault, mut tab) = tab();
    VAULT.set(None);
    tab.activate();
    let shown = screen(&mut tab, 80, 20);
    assert!(shown.contains("sensei secrets setup"), "{shown}");
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Char('/'));
    assert!(!tab.has_modal());
    VAULT.set(Some(vault));
    press(&mut tab, KeyCode::Char('r'));
    settle(&mut tab);
    assert_eq!(current(&tab), "f");
}

#[test]
fn failures_keep_items_that_were_already_loaded() {
    let (vault, mut tab) = tab();
    vault.0.lock().unwrap().fail = Some("not signed in");
    tab.activate();
    settle(&mut tab);
    assert!(screen(&mut tab, 80, 20).contains("not signed in"));
    vault.0.lock().unwrap().fail = None;
    press(&mut tab, KeyCode::Char('r'));
    settle(&mut tab);
    press(&mut tab, KeyCode::Down);
    vault.0.lock().unwrap().fail = Some("offline");
    press(&mut tab, KeyCode::Char('r'));
    settle(&mut tab);
    assert_eq!(tab.footer_notice().unwrap().text, "offline");
    assert_eq!(current(&tab), "l");
}

#[test]
fn a_blocked_operation_is_explained_and_can_be_cancelled() {
    let (vault, mut tab) = loaded();
    vault.0.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Enter);
    assert_eq!(tab.status().to_string(), "◌ reading the item…");
    // Browsing still works, but a second operation does not start.
    press(&mut tab, KeyCode::Down);
    assert_eq!(current(&tab), "l");
    press(&mut tab, KeyCode::Enter);
    assert!(tab.notice.as_ref().unwrap().text.contains("esc to cancel"));
    press(&mut tab, KeyCode::Esc);
    settle(&mut tab);
    assert_eq!(tab.notice.as_ref().unwrap().text, "Canceled");
    assert!(!tab.take_quit_request());
    assert_eq!(vault.0.lock().unwrap().calls, ["list", "get"]);
    // Leaving cancels instead of waiting for an answer that may never come.
    press(&mut tab, KeyCode::Enter);
    assert_eq!(tab.quit_state(), QuitState::Ready);
    let started = Instant::now();
    drop(tab);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn filters_while_typing_and_clears_in_steps() {
    let (_vault, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('/'));
    assert!(tab.has_modal());
    type_text(&mut tab, "tag:x no");
    assert_eq!(current(&tab), "n");
    assert!(screen(&mut tab, 100, 24).contains("/ tag:x no"));
    press(&mut tab, KeyCode::Enter);
    assert!(!tab.has_modal());
    assert_eq!(tab.rows.len(), 1);
    press(&mut tab, KeyCode::Char('/'));
    tab.paste("thing\n");
    assert!(screen(&mut tab, 100, 24).contains("Nothing matches"));
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Enter);
    assert!(tab.running.is_none());
    press(&mut tab, KeyCode::Esc);
    assert_eq!((tab.rows.len(), tab.take_quit_request()), (3, false));
    press(&mut tab, KeyCode::Esc);
    assert!(tab.take_quit_request());
}

#[test]
fn groups_sort_and_remember_the_view() {
    let (_vault, mut tab) = loaded();
    press(&mut tab, KeyCode::End);
    assert_eq!(current(&tab), "n");
    press(&mut tab, KeyCode::Char('v'));
    press(&mut tab, KeyCode::Down);
    assert!(screen(&mut tab, 100, 24).contains("● Group by tag"));
    press(&mut tab, KeyCode::Enter);
    assert_eq!(SAVED.get().unwrap().grouping, Grouping::Tag);
    // The same item stays selected, and titles are never selected.
    assert_eq!(current(&tab), "n");
    let shown = screen(&mut tab, 100, 24);
    assert!(
        shown.contains("1 of 4") || shown.contains("4 of 4"),
        "{shown}"
    );
    press(&mut tab, KeyCode::Home);
    let mut seen = vec![];
    for _ in 0..5 {
        seen.push(current(&tab).to_string());
        press(&mut tab, KeyCode::Down);
    }
    assert_eq!(seen, ["f", "l", "l", "n", "n"]);
    press(&mut tab, KeyCode::Char('s'));
    press(&mut tab, KeyCode::Char(' '));
    assert!(screen(&mut tab, 100, 24).contains("↓ Descending"));
    press(&mut tab, KeyCode::Enter);
    assert!(SAVED.get().unwrap().descending);
    // Canceling a dialog changes nothing.
    press(&mut tab, KeyCode::Char('v'));
    press(&mut tab, KeyCode::Down);
    press(&mut tab, KeyCode::Esc);
    assert_eq!(tab.view.grouping, Grouping::Tag);
}

#[test]
fn pulls_text_and_chosen_fields() {
    let (_vault, mut tab) = loaded();
    press(&mut tab, KeyCode::End);
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 24);
    assert!(
        shown.contains("first line") && shown.contains("    second"),
        "{shown}"
    );
    assert!(!shown.contains('\u{1b}'));
    let Some(Modal::Text { text, .. }) = &tab.modal else {
        panic!("the text is not shown")
    };
    // What is copied is exact, even though the screen shows a safe version.
    assert_eq!(**text, "first line\n\tsecond\u{1b}[31m");
    press(&mut tab, KeyCode::Esc);
    assert!(!screen(&mut tab, 100, 24).contains("first line"));

    press(&mut tab, KeyCode::Up);
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    press(&mut tab, KeyCode::Down);
    assert!(screen(&mut tab, 100, 24).contains("● password"));
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 24);
    assert!(shown.contains("value of password"), "{shown}");
    assert!(shown.contains("login · password"), "{shown}");
}

#[test]
fn saves_files_without_replacing_any() {
    let (_vault, mut tab) = loaded();
    let dir = tempfile::tempdir().unwrap();
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(screen(&mut tab, 100, 24).contains("notes.txt"));
    tab.paste(&format!("{}\n", dir.path().display()));
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    let saved = dir.path().join("notes.txt");
    assert_eq!(std::fs::read(&saved).unwrap(), b"file content");
    assert!(tab.notice.as_ref().unwrap().text.starts_with("Saved to"));

    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    tab.paste(saved.to_str().unwrap());
    press(&mut tab, KeyCode::Enter);
    // The dialog stays open so the path can be corrected.
    assert!(tab.has_modal() && tab.running.is_none());
    assert!(tab.footer_notice().unwrap().text.contains("already exists"));
}

#[test]
fn every_layout_renders_safely() -> Result<()> {
    let (vault, mut tab) = loaded();
    vault.0.lock().unwrap().items.extend((0..200).map(|number| {
        let title = format!("项目 {number} \u{1b}[31m{}", "long ".repeat(number % 30));
        item(&number.to_string(), &title, Kind::Fields, &["store/a/b"])
    }));
    press(&mut tab, KeyCode::Char('r'));
    settle(&mut tab);
    press(&mut tab, KeyCode::End);
    let detail = FakeProvider {
        vault,
        control: Control::default(),
    }
    .get_item("f")?;
    for (width, height) in [(1, 1), (20, 6), (56, 12), (83, 20), (84, 20), (200, 60)] {
        for filtering in [false, true] {
            tab.filtering = filtering;
            tab.modal = None;
            let shown = screen(&mut tab, width, height);
            ensure!(!shown.contains('\u{1b}'));
            for modal in [
                Modal::Help,
                Modal::Quit,
                Modal::Guidance {
                    agent: "Agent ".repeat(20),
                    ask: Arc::new(|_, _| Ok(String::new())),
                    text: "x".into(),
                },
                Modal::Report {
                    title: "Report",
                    text: "项目 text\n".repeat(100),
                    scroll: u16::MAX,
                },
                Modal::Edit(Edit::add()),
                Modal::Edit(Edit::rename(&detail.item)),
                Modal::Edit(Edit::describe(detail.clone())),
                Modal::Edit(Edit::Delete(detail.item.clone())),
                Modal::Group(0),
                Modal::Sort {
                    index: 3,
                    descending: true,
                },
                Modal::Field {
                    detail: detail.clone(),
                    index: 1,
                },
                Modal::Destination {
                    detail: detail.clone(),
                    content: Content::File("x".into()),
                    default: "x".into(),
                    value: "项目/".repeat(60).into(),
                },
                Modal::Text {
                    title: "title ".repeat(40),
                    text: Zeroizing::new("wide 项目\n".repeat(300)),
                    lossy: true,
                    scroll: u16::MAX,
                },
            ] {
                tab.modal = Some(modal);
                screen(&mut tab, width, height);
            }
        }
    }
    Ok(())
}

const MANAGED: &str = "store/meta/managed/v1";

fn control(tab: &mut SecretsTab, ch: char) {
    tab.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
        .unwrap();
}

/// The note in the text field or dialog, or an empty string.
fn notice(tab: &SecretsTab) -> &str {
    tab.notice.as_ref().map_or("", |notice| &notice.text)
}

fn calls(vault: &FakeVault) -> Vec<String> {
    std::mem::take(&mut vault.0.lock().unwrap().calls)
}

#[test]
fn adds_hidden_text_and_selects_it() {
    let (vault, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('/'));
    type_text(&mut tab, "login");
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Char('n'));
    press(&mut tab, KeyCode::Up);
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Enter);
    assert!(screen(&mut tab, 100, 30).contains("Enter some text first"));
    tab.paste("s3cr3t\r");
    type_text(&mut tab, "two");
    assert!(!screen(&mut tab, 100, 30).contains("s3cr3t"));
    control(&mut tab, 't');
    assert!(screen(&mut tab, 100, 30).contains("s3cr3t"));
    press(&mut tab, KeyCode::Enter);
    let shown = screen(&mut tab, 100, 30);
    assert!(
        shown.contains("text · 10 B") && !shown.contains("s3cr3t"),
        "{shown}"
    );
    // Saving needs a name, and nothing entered is lost on the way.
    type_text(&mut tab, "   ");
    control(&mut tab, 's');
    settle(&mut tab);
    assert!(
        tab.footer_notice()
            .unwrap()
            .text
            .contains("name is required")
    );
    control(&mut tab, 'u');
    type_text(&mut tab, "new token");
    press(&mut tab, KeyCode::Enter);
    type_text(&mut tab, "About it");
    press(&mut tab, KeyCode::Tab);
    type_text(&mut tab, "team/web, x,");
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(!tab.has_modal(), "{}", notice(&tab));
    assert_eq!(notice(&tab), "Added new token (text, 10 B)");
    // The filter would have hidden it.
    assert!(tab.filter.is_empty());
    let added = tab.current().unwrap();
    assert_eq!(added.title, "new token");
    assert_eq!(labels(added), ["team/web", "x"]);
    assert_eq!(vault.0.lock().unwrap().content, "s3cr3t\ntwo");
}

#[test]
fn adds_a_chosen_file_and_keeps_entries_after_a_failure() {
    let (vault, mut tab) = loaded();
    let dir = tempfile::tempdir().unwrap();
    for name in ["one.txt", "login"] {
        std::fs::write(dir.path().join(name), name).unwrap();
    }
    press(&mut tab, KeyCode::Char('n'));
    press(&mut tab, KeyCode::Enter);
    tab.paste(dir.path().join("one.txt").to_str().unwrap());
    assert!(screen(&mut tab, 100, 30).contains("one.txt"));
    // Going back and choosing again replaces the suggested name.
    press(&mut tab, KeyCode::Esc);
    tab.paste(dir.path().join("login").to_str().unwrap());
    press(&mut tab, KeyCode::Tab);
    type_text(&mut tab, "My description");
    control(&mut tab, 's');
    settle(&mut tab);
    let failed = screen(&mut tab, 100, 30);
    assert!(
        notice(&tab).contains("\"login\" already exists"),
        "{failed}"
    );
    assert!(failed.contains("My description"), "{failed}");
    press(&mut tab, KeyCode::BackTab);
    type_text(&mut tab, "-2");
    vault.0.lock().unwrap().fail = Some("offline");
    vault.0.lock().unwrap().fail_on = "create";
    control(&mut tab, 's');
    settle(&mut tab);
    assert_eq!(notice(&tab), "offline");
    vault.0.lock().unwrap().fail = None;
    control(&mut tab, 's');
    settle(&mut tab);
    assert_eq!(tab.current().unwrap().title, "login-2");
    assert_eq!(vault.0.lock().unwrap().content, "login");
}

#[test]
fn replaces_only_managed_content_after_confirmation() {
    let (vault, mut tab) = loaded();
    press(&mut tab, KeyCode::End);
    press(&mut tab, KeyCode::Char('u'));
    assert!(!tab.has_modal());
    assert!(notice(&tab).starts_with("Only files"));
    vault.0.lock().unwrap().items[2].tags.push(MANAGED.into());
    press(&mut tab, KeyCode::Char('r'));
    settle(&mut tab);
    press(&mut tab, KeyCode::Char('u'));
    tab.paste("new");
    press(&mut tab, KeyCode::Enter);
    let shown = screen(&mut tab, 100, 30);
    assert!(
        shown.contains("Replace content?") && shown.contains("text · 3 B"),
        "{shown}"
    );
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Esc);
    press(&mut tab, KeyCode::Enter);
    calls(&vault);
    press(&mut tab, KeyCode::Char('y'));
    settle(&mut tab);
    assert_eq!(calls(&vault), ["get", "update", "list"]);
    assert_eq!(vault.0.lock().unwrap().content, "new");
    assert_eq!(
        (current(&tab), labels(tab.current().unwrap())),
        ("n", vec!["x"])
    );

    // The item is checked again in case it changed since it was listed.
    press(&mut tab, KeyCode::Char('u'));
    tab.paste("newer");
    press(&mut tab, KeyCode::Enter);
    vault.0.lock().unwrap().items[2].title = "renamed elsewhere".into();
    press(&mut tab, KeyCode::Char('y'));
    settle(&mut tab);
    assert!(notice(&tab).contains("changed"), "{}", notice(&tab));
    assert_eq!(vault.0.lock().unwrap().content, "new");
}

#[test]
fn renames_and_edits_details() {
    let (vault, mut tab) = loaded();
    vault.0.lock().unwrap().description = "line one\nline two".into();
    press(&mut tab, KeyCode::Down);
    press(&mut tab, KeyCode::Char('e'));
    press(&mut tab, KeyCode::Home);
    type_text(&mut tab, "z ");
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert_eq!(notice(&tab), "Renamed to z login");
    assert_eq!(
        (current(&tab), &*tab.current().unwrap().title),
        ("l", "z login")
    );

    vault.0.lock().unwrap().items[1]
        .tags
        .push("personal".into());
    press(&mut tab, KeyCode::Char('a'));
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 30);
    assert!(
        shown.contains("line one line two") && shown.contains("project/web, x"),
        "{shown}"
    );
    press(&mut tab, KeyCode::Tab);
    control(&mut tab, 'u');
    type_text(&mut tab, "y, meta/host/x");
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(notice(&tab).contains("reserved"), "{}", notice(&tab));
    control(&mut tab, 'u');
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(
        notice(&tab).contains("at least one tag"),
        "{}",
        notice(&tab)
    );
    type_text(&mut tab, "y");
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    {
        let state = vault.0.lock().unwrap();
        assert_eq!(state.items[1].tags, ["personal", "store/y"]);
        // It was not edited, so its line break was not flattened.
        assert_eq!(state.description, "line one\nline two");
    }
    press(&mut tab, KeyCode::Char('a'));
    settle(&mut tab);
    type_text(&mut tab, "!");
    calls(&vault);
    control(&mut tab, 's');
    settle(&mut tab);
    assert_eq!(calls(&vault), ["get", "metadata", "list"]);
    assert_eq!(vault.0.lock().unwrap().description, "line one line two!");
    // Saving without changes does not touch the vault.
    press(&mut tab, KeyCode::Char('a'));
    settle(&mut tab);
    calls(&vault);
    control(&mut tab, 's');
    settle(&mut tab);
    assert_eq!(calls(&vault), ["get", "list"]);
}

#[test]
fn deletes_after_confirmation_and_stays_nearby() {
    let (vault, mut tab) = loaded();
    press(&mut tab, KeyCode::End);
    press(&mut tab, KeyCode::Char('d'));
    let shown = screen(&mut tab, 100, 30);
    assert!(shown.contains("Deleted items are gone."), "{shown}");
    press(&mut tab, KeyCode::Enter);
    assert!(tab.has_modal() && tab.running.is_none());
    press(&mut tab, KeyCode::Char('n'));
    assert!(!tab.has_modal());
    press(&mut tab, KeyCode::Delete);
    press(&mut tab, KeyCode::Char('y'));
    settle(&mut tab);
    assert_eq!(notice(&tab), "Deleted note");
    assert_eq!((tab.items.len(), current(&tab)), (2, "l"));
    // A failed refresh must not look like a failed deletion.
    vault.0.lock().unwrap().fail = Some("offline");
    vault.0.lock().unwrap().fail_on = "list";
    press(&mut tab, KeyCode::Char('d'));
    press(&mut tab, KeyCode::Char('y'));
    settle(&mut tab);
    assert!(!tab.has_modal());
    assert!(notice(&tab).starts_with("Deleted login · The list is out of date"));
}

#[test]
fn leaving_during_a_change_asks_first() {
    let (vault, mut tab) = loaded();
    vault.0.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Char('d'));
    press(&mut tab, KeyCode::Char('y'));
    assert_eq!(tab.quit_state(), QuitState::Confirm);
    tab.confirm_quit();
    assert!(screen(&mut tab, 100, 30).contains("Stop and quit?"));
    press(&mut tab, KeyCode::Char('n'));
    assert!(tab.running.is_some() && !tab.take_quit_request());
    tab.confirm_quit();
    press(&mut tab, KeyCode::Char('y'));
    assert_eq!(tab.quit_state(), QuitState::Finishing);
    settle(&mut tab);
    assert!(tab.take_quit_request());

    // Canceling without leaving shows what the vault holds now.
    let (vault, mut tab) = loaded();
    vault.0.lock().unwrap().block = true;
    press(&mut tab, KeyCode::Char('d'));
    press(&mut tab, KeyCode::Char('y'));
    while vault.0.lock().unwrap().calls.len() < 2 {
        std::thread::yield_now();
    }
    vault.0.lock().unwrap().block = false;
    press(&mut tab, KeyCode::Esc);
    settle(&mut tab);
    assert!(notice(&tab).starts_with("Canceled"), "{}", notice(&tab));
    assert_eq!(calls(&vault).last().unwrap(), "list");
}

/// An agent that answers with two names, after checking what it is sent.
fn answering(tab: &mut SecretsTab) {
    tab.find_agent = || {
        let ask: Ask = Arc::new(|prompt, _| {
            assert!(prompt.contains("User guidance: kebab-case"), "{prompt}");
            assert!(prompt.contains("[\"note\"]"), "{prompt}");
            Ok(r#"{"renames":[{"key":"1","name":"env-file"},{"key":"2","name":"Note"}]}"#.into())
        });
        Ok(Some(("Helper".into(), ask)))
    };
}

#[test]
fn marks_survive_filters_and_clear_in_steps() {
    let (_vault, mut tab) = loaded();
    press(&mut tab, KeyCode::Char(' '));
    assert_eq!(current(&tab), "l");
    let shown = screen(&mut tab, 100, 24);
    assert!(
        shown.contains("1 marked · 2 of 3") && shown.contains("● env file"),
        "{shown}"
    );
    press(&mut tab, KeyCode::Char('/'));
    type_text(&mut tab, "note");
    press(&mut tab, KeyCode::Enter);
    press(&mut tab, KeyCode::Char('*'));
    assert_eq!(tab.marks.len(), 2);
    press(&mut tab, KeyCode::Char('*'));
    assert_eq!(tab.marks.len(), 1);
    press(&mut tab, KeyCode::Esc);
    assert_eq!((tab.rows.len(), tab.marks.len()), (3, 1));
    press(&mut tab, KeyCode::Esc);
    assert!(tab.marks.is_empty() && !tab.take_quit_request());
    // An item in several groups is marked once, and marks follow the vault.
    tab.view.grouping = Grouping::Tag;
    tab.arrange(None);
    press(&mut tab, KeyCode::Char('*'));
    assert_eq!(tab.marks.len(), 3);
    tab.items.pop();
    tab.arrange(None);
    assert_eq!(tab.marks.len(), 2);
}

#[test]
fn renames_marked_items_after_review() {
    let (vault, mut tab) = loaded();
    answering(&mut tab);
    press(&mut tab, KeyCode::Char(' '));
    press(&mut tab, KeyCode::Char(' '));
    press(&mut tab, KeyCode::Char('e'));
    let shown = screen(&mut tab, 100, 24);
    for text in [
        "Suggest names for 2 items",
        "Helper will be sent",
        "short names",
    ] {
        assert!(shown.contains(text), "missing {text}:\n{shown}");
    }
    control(&mut tab, 'u');
    type_text(&mut tab, "kebab-case");
    calls(&vault);
    press(&mut tab, KeyCode::Enter);
    assert_eq!(tab.quit_state(), QuitState::Ready);
    settle(&mut tab);
    assert_eq!(GUIDANCE.take(), "kebab-case");
    // Contents are never read to make suggestions.
    assert_eq!(calls(&vault), ["get", "get"]);
    let shown = screen(&mut tab, 100, 24);
    assert!(shown.contains("[x] env file → env-file"), "{shown}");
    assert!(shown.contains("[ ] login    → ! Note"), "{shown}");
    press(&mut tab, KeyCode::Char('a'));
    // One item is renamed elsewhere while the names are reviewed.
    vault.0.lock().unwrap().items[1].title = "changed".into();
    press(&mut tab, KeyCode::Enter);
    assert_eq!(tab.quit_state(), QuitState::Confirm);
    settle(&mut tab);
    let shown = screen(&mut tab, 100, 24);
    assert!(shown.contains("Renamed 1 item"), "{shown}");
    assert!(shown.contains("renamed to \"changed\" in the"), "{shown}");
    press(&mut tab, KeyCode::Esc);
    assert!(tab.marks.is_empty());
    let mut titles: Vec<&str> = tab.items.iter().map(|item| item.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["changed", "env-file", "note"]);
}

#[test]
fn agent_problems_are_explained_in_full() {
    let (_vault, mut tab) = loaded();
    press(&mut tab, KeyCode::Char('*'));
    press(&mut tab, KeyCode::Char('e'));
    let shown = screen(&mut tab, 100, 24);
    assert!(shown.contains("No coding agent is set"), "{shown}");
    assert!(shown.contains("sensei agent"), "{shown}");
    press(&mut tab, KeyCode::Esc);
    tab.find_agent = || bail!("it is not installed");
    press(&mut tab, KeyCode::Char('e'));
    assert!(screen(&mut tab, 100, 24).contains("it is not installed"));
    press(&mut tab, KeyCode::Enter);
    tab.find_agent = || {
        let ask: Ask = Arc::new(|_, _| bail!("failed\n\nOutput from the agent:\nlog in first"));
        Ok(Some(("Helper".into(), ask)))
    };
    press(&mut tab, KeyCode::Char('e'));
    press(&mut tab, KeyCode::Enter);
    settle(&mut tab);
    assert!(screen(&mut tab, 100, 24).contains("log in first"));
    press(&mut tab, KeyCode::Esc);
    // The marks are kept so that it can be tried again.
    assert_eq!(tab.marks.len(), 3);
    // A slow agent can be canceled.
    tab.find_agent = || {
        let ask: Ask = Arc::new(|_, control| {
            while !control.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(Cancelled.into())
        });
        Ok(Some(("Helper".into(), ask)))
    };
    press(&mut tab, KeyCode::Char('e'));
    press(&mut tab, KeyCode::Enter);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !tab.status().to_string().contains("asking for names…") {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    press(&mut tab, KeyCode::Esc);
    settle(&mut tab);
    assert_eq!(notice(&tab), "Canceled");
    assert_eq!(tab.marks.len(), 3);
}
