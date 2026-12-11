//! Sample vault used only to render help-site screenshots.

use super::{Ask, Connected, Modal, OpenVault, SecretsTab, Vault, View};
use crate::{
    secrets::{
        Control,
        provider::{Check, Created, Detail, Document, Field, Item, Kind, Note, Provider, Secret},
        rename::{Proposal, Suggestions},
    },
    tui::{feature::Feature, secrets::batch::Review},
};
use anyhow::{Result, bail};
use chrono::{DateTime, TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct FakeVault(Arc<Mutex<VaultData>>);

struct VaultData {
    items: Vec<Item>,
    notes: HashMap<String, String>,
    descriptions: HashMap<String, String>,
}

thread_local! {
    static VAULT: RefCell<Option<FakeVault>> = const { RefCell::new(None) };
}

struct FakeProvider {
    vault: FakeVault,
}

impl Provider for FakeProvider {
    fn status(&self, _: &mut dyn FnMut(Check)) {}

    fn list_items(&self) -> Result<Vec<Item>> {
        Ok(self.vault.0.lock().unwrap().items.clone())
    }

    fn get_item(&self, id: &str) -> Result<Detail> {
        let vault = self.vault.0.lock().unwrap();
        let item = vault
            .items
            .iter()
            .find(|item| item.id == id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing item"))?;
        let file_name = match item.kind {
            Kind::Note => Some("note.txt".into()),
            Kind::Document => source_name(&item),
            Kind::Fields => None,
        };
        Ok(Detail {
            description: vault.descriptions.get(id).cloned().unwrap_or_default(),
            file_name,
            fields: vec![Field {
                id: "password".into(),
                label: "password".into(),
                section: String::new(),
            }],
            item,
        })
    }

    fn read_note(&self, id: &str) -> Result<Secret> {
        let vault = self.vault.0.lock().unwrap();
        Ok(vault
            .notes
            .get(id)
            .cloned()
            .unwrap_or_else(|| "stored text".into())
            .into())
    }

    fn read_field(&self, _: &str, field: &str) -> Result<Secret> {
        Ok(format!("value of {field}").into())
    }

    fn download_document(&self, _: &str, _: &std::path::Path) -> Result<()> {
        bail!("screenshots do not download files")
    }

    fn item_link(&self, _: &str) -> Result<String> {
        bail!("no link")
    }

    fn create_document(&self, _: Document) -> Result<Created> {
        bail!("screenshots do not change the vault")
    }

    fn update_document(&self, _: &str, _: Document) -> Result<()> {
        bail!("screenshots do not change the vault")
    }

    fn create_note(&self, _: Note) -> Result<Created> {
        bail!("screenshots do not change the vault")
    }

    fn update_note(&self, _: &str, _: Note) -> Result<()> {
        bail!("screenshots do not change the vault")
    }

    fn rename_item(&self, _: &str, _: &str) -> Result<()> {
        bail!("screenshots do not change the vault")
    }

    fn delete_item(&self, _: &str) -> Result<()> {
        bail!("screenshots do not change the vault")
    }

    fn update_metadata(&self, _: &str, _: Option<&str>, _: &[String]) -> Result<()> {
        bail!("screenshots do not change the vault")
    }
}

fn source_name(item: &Item) -> Option<String> {
    crate::secrets::source(item).and_then(|path| {
        std::path::Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    })
}

fn when(month: u32, day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, hour, 15, 0).unwrap()
}

fn item(
    id: &str,
    title: &str,
    kind: Kind,
    category: &str,
    tags: &[&str],
    updated: DateTime<Utc>,
) -> Item {
    Item {
        id: id.into(),
        title: title.into(),
        category: category.into(),
        kind,
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        created: Some(updated - chrono::Duration::days(40)),
        updated: Some(updated),
    }
}

fn sample() -> FakeVault {
    let file = |user: &str, kind: &str, host: &str, source: &str| {
        vec![
            format!("store/{user}"),
            format!("store/meta/type/{kind}"),
            format!("store/meta/host/{host}"),
            format!("store/meta/source/{source}"),
            "store/meta/managed/v1".into(),
        ]
    };
    let api = file(
        "project/api",
        "file",
        "laptop",
        "Users/you/projects/api/.env",
    );
    let token = file(
        "project/api",
        "text",
        "laptop",
        "Users/you/notes/github.txt",
    );
    let dots = file("personal/dotfiles", "folder", "laptop", "Users/you/.config");
    let ssh = file("personal/ssh", "file", "desktop", "Users/you/.ssh/config");
    let key = file(
        "project/web",
        "text",
        "laptop",
        "Users/you/notes/openai.txt",
    );
    let api_tags = api.clone();
    let token_tags = token.clone();
    let dots_tags = dots.clone();
    let ssh_tags = ssh.clone();
    let key_tags = key.clone();
    let items = vec![
        item(
            "env",
            "api-env",
            Kind::Document,
            "Document",
            &api_tags.iter().map(String::as_str).collect::<Vec<_>>(),
            when(12, 10, 9),
        ),
        item(
            "token",
            "github-token",
            Kind::Note,
            "Secure Note",
            &token_tags.iter().map(String::as_str).collect::<Vec<_>>(),
            when(12, 8, 16),
        ),
        item(
            "dots",
            "dotfiles",
            Kind::Document,
            "Document",
            &dots_tags.iter().map(String::as_str).collect::<Vec<_>>(),
            when(11, 2, 11),
        ),
        item(
            "ssh",
            "ssh-config",
            Kind::Document,
            "Document",
            &ssh_tags.iter().map(String::as_str).collect::<Vec<_>>(),
            when(10, 18, 8),
        ),
        item(
            "key",
            "openai-key",
            Kind::Note,
            "Secure Note",
            &key_tags.iter().map(String::as_str).collect::<Vec<_>>(),
            when(12, 1, 13),
        ),
    ];
    let mut notes = HashMap::new();
    notes.insert(
        "token".into(),
        "github_pat_example\n# not a real token — pulled on the other machine".into(),
    );
    notes.insert(
        "key".into(),
        "OPENAI_API_KEY=sk-example\n# kept in the vault, not in the repo".into(),
    );
    let mut descriptions = HashMap::new();
    descriptions.insert("env".into(), "Local API environment".into());
    descriptions.insert("token".into(), "GitHub token for this laptop".into());
    descriptions.insert("dots".into(), "Shared dotfiles".into());
    descriptions.insert("ssh".into(), "SSH client config".into());
    descriptions.insert("key".into(), "API key for local scripts".into());
    FakeVault(Arc::new(Mutex::new(VaultData {
        items,
        notes,
        descriptions,
    })))
}

fn connect(_: Option<&str>) -> Result<Option<Connected>> {
    let vault = VAULT.with(|cell| cell.borrow().clone());
    Ok(vault.map(|vault| {
        let open: OpenVault = Arc::new(move |_control: Control| {
            Ok(Box::new(FakeProvider {
                vault: vault.clone(),
            }))
        });
        Connected {
            vault: Vault {
                provider: "1Password",
                deletion: "Deleted items stay in Recently Deleted for 30 days.",
                location: "Shared · my.1password.com".into(),
                open,
            },
            view: View::default(),
            guidance: "kebab-case, starting with the project".into(),
        }
    }))
}

fn ignore_view(_: View) -> Result<()> {
    Ok(())
}

fn ignore_guidance(_: &str) -> Result<()> {
    Ok(())
}

fn no_agent() -> Result<Option<(String, Ask)>> {
    Ok(None)
}

fn settle(tab: &mut SecretsTab) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while tab.running.is_some() {
        if Instant::now() > deadline {
            bail!("the sample vault did not finish loading");
        }
        tab.tick()?;
        thread::yield_now();
    }
    Ok(())
}

fn press(tab: &mut SecretsTab, code: KeyCode) -> Result<()> {
    tab.key(KeyEvent::new(code, KeyModifiers::NONE))?;
    settle(tab)
}

fn loaded() -> Result<SecretsTab> {
    VAULT.with(|cell| *cell.borrow_mut() = Some(sample()));
    let mut tab = SecretsTab::new(None);
    tab.connect = connect;
    tab.find_agent = no_agent;
    tab.save_guidance = ignore_guidance;
    tab.save_view = ignore_view;
    tab.activate();
    settle(&mut tab)?;
    Ok(tab)
}

fn review() -> Review {
    Review::new(Suggestions {
        proposals: vec![
            Proposal {
                id: "env".into(),
                from: "api-env".into(),
                to: "project-api-env".into(),
                warning: None,
                selected: true,
            },
            Proposal {
                id: "token".into(),
                from: "github-token".into(),
                to: "project-github-token".into(),
                warning: None,
                selected: true,
            },
            Proposal {
                id: "ssh".into(),
                from: "ssh-config".into(),
                to: "project-api-env".into(),
                warning: Some("This name is already used".into()),
                selected: false,
            },
        ],
        unchanged: 1,
        invalid: 0,
    })
    .expect("review has suggestions")
}

/// One loaded Secrets tab for each help screenshot.
pub(crate) fn scenes() -> Result<Vec<(&'static str, SecretsTab)>> {
    let list = loaded()?;

    let mut filter = loaded()?;
    press(&mut filter, KeyCode::Char('/'))?;
    for ch in ['a', 'p', 'i'] {
        press(&mut filter, KeyCode::Char(ch))?;
    }

    let mut pull = loaded()?;
    press(&mut pull, KeyCode::Down)?;
    press(&mut pull, KeyCode::Down)?;
    press(&mut pull, KeyCode::Enter)?;

    let mut add = loaded()?;
    press(&mut add, KeyCode::Char('n'))?;

    let mut rename = loaded()?;
    rename.modal = Some(Modal::Review(review()));

    Ok(vec![
        ("list", list),
        ("filter", filter),
        ("pull", pull),
        ("add", add),
        ("rename", rename),
    ])
}
