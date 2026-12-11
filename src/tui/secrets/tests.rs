use super::*;
use crate::secrets::provider::{Check, Created, Document, Kind, Note, Secret};
use crate::tui::feature::QuitState;
use anyhow::{bail, ensure};
use ratatui::backend::TestBackend;
use std::{
    cell::{Cell, RefCell},
    sync::Mutex,
    time::Duration,
};

/// A vault in memory. `behavior` is checked on every call.
#[derive(Clone, Default)]
struct FakeVault(Arc<Mutex<Behavior>>);

#[derive(Default)]
struct Behavior {
    items: Vec<Item>,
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
            if let Some(problem) = vault.fail {
                bail!(problem);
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
            description: String::new(),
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
    fn create_document(&self, _: Document) -> Result<Created> {
        unreachable!()
    }
    fn update_document(&self, _: &str, _: Document) -> Result<()> {
        unreachable!()
    }
    fn create_note(&self, _: Note) -> Result<Created> {
        unreachable!()
    }
    fn update_note(&self, _: &str, _: Note) -> Result<()> {
        unreachable!()
    }
    fn rename_item(&self, _: &str, _: &str) -> Result<()> {
        unreachable!()
    }
    fn delete_item(&self, _: &str) -> Result<()> {
        unreachable!()
    }
    fn update_metadata(&self, _: &str, _: Option<&str>, _: &[String]) -> Result<()> {
        unreachable!()
    }
}

thread_local! {
    static VAULT: RefCell<Option<FakeVault>> = const { RefCell::new(None) };
    static SAVED: Cell<Option<View>> = const { Cell::new(None) };
}

fn item(id: &str, title: &str, kind: Kind, tags: &[&str]) -> Item {
    Item {
        id: id.into(),
        title: title.into(),
        category: "Login".into(),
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
                location: "Test vault".into(),
                open,
            };
            (vault, View::default())
        }))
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
                    value: "项目/".repeat(60),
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
