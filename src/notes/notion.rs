//! Notion, through an internal integration.
//!
//! A connection owns one database titled `Sensei`. Pages in that database are
//! the notes Sensei manages. The integration token stays in the OS keychain.
//! `SENSEI_NOTION_TOKEN` overrides it, and `SENSEI_NOTION_URL` replaces the
//! API host so tests never call Notion.

use super::provider::{Check, Definition, Note, Preset, Provider, Settings, SetupUi, Summary};
use crate::process::Control;
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::sync::Arc;
use zeroize::Zeroizing;

const VERSION: &str = "2026-12-01";
const DATABASE: &str = "Sensei";
const TITLE: &str = "Name";
const SERVICE: &str = "com.iwonderdesigns.sensei";

pub const DEFINITION: Definition = Definition {
    name: "notion",
    display_name: "Notion",
    deletion: "Notion keeps a deleted note in Trash until you empty it.",
    setup: |ui, preset, control| setup(ui, preset, &control),
    open: |settings, control| Ok(Box::new(Notion::open(settings, control)?)),
    describe: |_| format!("Notion database {DATABASE:?}"),
    forget: forget_token,
};

struct Notion {
    client: Client,
    parent_id: String,
    data_source_id: String,
    connection_id: String,
}

struct Client {
    agent: ureq::Agent,
    base: String,
    token: Zeroizing<String>,
    control: Control,
}

pub fn forget_token(id: &str) {
    if env_token().is_some() {
        return;
    }
    if let Ok(entry) = token_entry(id) {
        let _ = entry.delete_credential();
    }
}

fn token_entry(id: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("notes:{id}"))
        .context("Cannot access the Notion credential")
}

fn save_token(id: &str, token: &str) -> Result<()> {
    if env_token().is_some() {
        return Ok(());
    }
    token_entry(id)?
        .set_secret(token.as_bytes())
        .context("Cannot save the Notion token in the system credential store")
}

fn env_token() -> Option<Zeroizing<String>> {
    std::env::var("SENSEI_NOTION_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
        .map(Zeroizing::new)
}

fn load_token(id: &str) -> Result<Zeroizing<String>> {
    if let Some(token) = env_token() {
        return Ok(token);
    }
    match token_entry(id)?.get_secret() {
        Ok(secret) => String::from_utf8(secret)
            .context("The saved Notion token is not text")
            .map(Zeroizing::new),
        Err(keyring::Error::NoEntry) => {
            bail!("No Notion token for this connection. Run `sensei notes setup`")
        }
        Err(error) => Err(error).context("Cannot read the Notion token"),
    }
}

fn agent() -> ureq::Agent {
    let base = api_base();
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .https_only(base.starts_with("https://"))
        .http_status_as_error(false)
        .user_agent("sensei")
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(provider))
                .build(),
        )
        .build()
        .new_agent()
}

fn api_base() -> String {
    std::env::var("SENSEI_NOTION_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| "https://api.notion.com".into())
        .trim_end_matches('/')
        .to_string()
}

impl Client {
    fn authorized<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        request
            .header("Authorization", &format!("Bearer {}", self.token.as_str()))
            .header("Notion-Version", VERSION)
            .header("Content-Type", "application/json")
    }

    fn open(connection_id: &str, control: Control) -> Result<Self> {
        Ok(Self {
            agent: agent(),
            base: api_base(),
            token: load_token(connection_id)?,
            control,
        })
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        if self.control.is_cancelled() {
            bail!(crate::process::Cancelled);
        }
        let url = format!("{}{path}", self.base);
        let payload = serde_json::to_vec(body.unwrap_or(&json!({})))?;
        let result = match method {
            "GET" => self.authorized(self.agent.get(&url)).call(),
            "POST" => self.authorized(self.agent.post(&url)).send(&payload),
            "PATCH" => self.authorized(self.agent.patch(&url)).send(&payload),
            other => bail!("Unknown Notion request {other}"),
        };
        let response = result.with_context(|| format!("Cannot reach Notion at {}", self.base))?;
        let status = response.status().as_u16();
        let mut response = response;
        let text = {
            let mut reader = response.body_mut().with_config().limit(2_000_000).reader();
            let mut text = String::new();
            std::io::Read::read_to_string(&mut reader, &mut text)
                .context("Cannot read Notion's reply")?;
            text
        };
        if !(200..300).contains(&status) {
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| value["message"].as_str().map(str::to_string))
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| {
                    if text.trim().is_empty() {
                        format!("Notion returned status {status}")
                    } else {
                        text.chars().take(300).collect()
                    }
                });
            bail!("{message}");
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).context("Cannot understand Notion's reply")
    }
}

fn setup(ui: &mut dyn SetupUi, preset: &Preset, control: &Control) -> Result<Settings> {
    let token = match env_token() {
        Some(token) => token,
        None => ui.secret("Notion integration token")?,
    };
    ensure!(!token.trim().is_empty(), "A Notion token is required");
    save_token(&preset.connection_id, token.trim())?;
    let client = Client::open(&preset.connection_id, control.clone())?;
    let parent = match &preset.parent {
        Some(id) => id.clone(),
        None => choose_parent(ui, &client)?,
    };
    let created = client
        .call(
            "POST",
            "/v1/databases",
            Some(&json!({
                "parent": {"type": "page_id", "page_id": parent},
                "title": [{"type": "text", "text": {"content": DATABASE}}],
                "initial_data_source": {
                    "properties": { TITLE: {"title": {}} }
                }
            })),
        )
        .context("Cannot create the Sensei database")?;
    let data_source = created["data_sources"]
        .as_array()
        .and_then(|sources| sources.first())
        .and_then(|source| source["id"].as_str())
        .context("Notion did not return a data source for the Sensei database")?
        .to_string();
    let database = created["id"]
        .as_str()
        .context("Notion did not return an id for the Sensei database")?
        .to_string();
    ui.info(&format!(
        "Created a database named {DATABASE:?}. Sensei shows only the pages in it."
    ));
    Ok(Settings::from([
        ("connection_id".into(), preset.connection_id.clone()),
        ("parent_id".into(), parent),
        ("database_id".into(), database),
        ("data_source_id".into(), data_source),
    ]))
}

fn choose_parent(ui: &mut dyn SetupUi, client: &Client) -> Result<String> {
    let found = client.call(
        "POST",
        "/v1/search",
        Some(&json!({
            "filter": {"property": "object", "value": "page"},
            "page_size": 25
        })),
    )?;
    let pages = found["results"]
        .as_array()
        .context("Cannot list Notion pages")?;
    let mut choices: Vec<(String, String)> = pages
        .iter()
        .filter_map(|page| {
            let id = page["id"].as_str()?.to_string();
            Some((id, page_title(page)))
        })
        .collect();
    ensure!(
        !choices.is_empty(),
        "Share a Notion page with this integration, then run `sensei notes setup` again."
    );
    if choices.len() == 1 {
        ui.info(&format!("Using the only shared page, {:?}.", choices[0].1));
        return Ok(choices.remove(0).0);
    }
    let labels: Vec<String> = choices.iter().map(|(_, title)| title.clone()).collect();
    let index = ui.choose(
        "Select the page that will hold the Sensei database",
        &labels,
    )?;
    Ok(choices.remove(index).0)
}

fn page_title(page: &Value) -> String {
    page["properties"]
        .as_object()
        .and_then(|properties| {
            properties.values().find_map(|property| {
                property["title"].as_array().and_then(|parts| {
                    let text: String = parts
                        .iter()
                        .filter_map(|part| part["plain_text"].as_str())
                        .collect();
                    if text.is_empty() { None } else { Some(text) }
                })
            })
        })
        .unwrap_or_else(|| "Untitled".into())
}

fn validate(title: &str, markdown: &str) -> Result<String> {
    let title = title.trim();
    ensure!(!title.is_empty(), "A note needs a title");
    ensure!(
        title.chars().count() <= 200,
        "A title can be at most 200 characters"
    );
    ensure!(
        !title.chars().any(char::is_control),
        "A title cannot contain a line break or other control character"
    );
    ensure!(
        markdown.len() <= 1_000_000,
        "A note cannot be larger than 1 MB"
    );
    ensure!(
        !markdown
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t'),
        "A note must be plain text"
    );
    Ok(title.to_string())
}

fn title_property(title: &str) -> Value {
    json!({ TITLE: { "title": [{ "type": "text", "text": { "content": title } }] } })
}

fn edited(page: &Value) -> Option<DateTime<Utc>> {
    page["last_edited_time"]
        .as_str()
        .and_then(|stamp| DateTime::parse_from_rfc3339(stamp).ok())
        .map(|stamp| stamp.with_timezone(&Utc))
}

fn summary_of(page: &Value) -> Result<Summary> {
    Ok(Summary {
        id: page["id"]
            .as_str()
            .context("Notion page has no id")?
            .to_string(),
        title: page_title(page),
        created: page["created_time"]
            .as_str()
            .and_then(|stamp| DateTime::parse_from_rfc3339(stamp).ok())
            .map(|stamp| stamp.with_timezone(&Utc)),
        updated: edited(page),
        locked: false,
    })
}

impl Notion {
    fn open(settings: &Settings, control: Control) -> Result<Self> {
        let need = |key: &str| {
            settings
                .get(key)
                .filter(|value| !value.is_empty())
                .cloned()
                .with_context(|| format!("This connection has no {key}. Run `sensei notes setup`"))
        };
        let connection_id = need("connection_id")?;
        Ok(Self {
            client: Client::open(&connection_id, control)?,
            parent_id: need("parent_id")?,
            data_source_id: need("data_source_id")?,
            connection_id,
        })
    }

    fn page(&self, id: &str) -> Result<Value> {
        let page = self.client.call("GET", &format!("/v1/pages/{id}"), None)?;
        let parent = page["parent"]["data_source_id"]
            .as_str()
            .or_else(|| page["parent"]["database_id"].as_str());
        ensure!(
            parent == Some(self.data_source_id.as_str())
                || page["parent"]["database_id"].as_str() == Some(self.data_source_id.as_str()),
            "That note is not in the managed database"
        );
        ensure!(
            page["in_trash"].as_bool() != Some(true) && page["archived"].as_bool() != Some(true),
            "That note is in Notion's Trash"
        );
        Ok(page)
    }
}

impl Provider for Notion {
    fn status(&self, report: &mut dyn FnMut(Check)) {
        report(Check::ok(
            "Connection",
            format!("{:?} · parent {:?}", self.connection_id, self.parent_id),
        ));
        match self.client.call(
            "GET",
            &format!("/v1/data_sources/{}", self.data_source_id),
            None,
        ) {
            Ok(_) => report(Check::ok("Database", format!("{DATABASE:?}"))),
            Err(error) => report(Check::failed(
                "Database",
                format!("{error:#}"),
                Some("run `sensei notes setup` again".into()),
            )),
        }
    }

    fn list(&self) -> Result<Vec<Summary>> {
        let mut notes = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut body = json!({});
            if let Some(cursor) = &cursor {
                body["start_cursor"] = json!(cursor);
            }
            let path = format!(
                "/v1/data_sources/{}/query?filter_properties={TITLE}",
                self.data_source_id
            );
            let page = self.client.call("POST", &path, Some(&body))?;
            let results = page["results"]
                .as_array()
                .context("Cannot understand the pages Notion returned")?;
            for result in results {
                if result["in_trash"].as_bool() == Some(true) {
                    continue;
                }
                notes.push(summary_of(result)?);
            }
            if page["has_more"].as_bool() != Some(true) {
                break;
            }
            cursor = page["next_cursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(notes)
    }

    fn read(&self, id: &str) -> Result<Note> {
        let page = self.page(id)?;
        let markdown = self.client.call(
            "GET",
            &format!("/v1/pages/{id}/markdown?markdown_version=v2"),
            None,
        )?;
        let body = markdown["markdown"].as_str().unwrap_or("").to_string();
        Ok(Note {
            summary: summary_of(&page)?,
            markdown: body,
        })
    }

    fn create(&self, title: &str, markdown: &str) -> Result<Summary> {
        let title = validate(title, markdown)?;
        let page = self.client.call(
            "POST",
            "/v1/pages",
            Some(&json!({
                "parent": {"type": "data_source_id", "data_source_id": self.data_source_id},
                "properties": title_property(&title),
                "markdown": markdown,
                "markdown_version": "v2"
            })),
        )?;
        summary_of(&page)
    }

    fn update(
        &self,
        id: &str,
        updated: Option<DateTime<Utc>>,
        title: &str,
        markdown: &str,
    ) -> Result<()> {
        let title = validate(title, markdown)?;
        let current = self.page(id)?;
        ensure!(
            edited(&current) == updated,
            "This note changed in Notion. Open it again before saving."
        );
        self.client.call(
            "PATCH",
            &format!("/v1/pages/{id}"),
            Some(&json!({"properties": title_property(&title)})),
        )?;
        self.client.call(
            "PATCH",
            &format!("/v1/pages/{id}/markdown"),
            Some(&json!({
                "markdown_version": "v2",
                "type": "replace_content",
                "replace_content": {"new_str": markdown}
            })),
        )?;
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.page(id)?;
        self.client.call(
            "PATCH",
            &format!("/v1/pages/{id}"),
            Some(&json!({"in_trash": true})),
        )?;
        Ok(())
    }

    fn show(&self, id: &str) -> Result<()> {
        let page = self.page(id)?;
        let url = page["url"].as_str().context("Notion page has no link")?;
        crate::secrets::open_link(url, &self.client.control)
    }
}
