//! Notion, through an internal integration.
//!
//! A connection owns one database titled `Sensei`. Pages in that database are
//! the notes Sensei manages. The integration token is a setting on the
//! connection, so it is stored in the encrypted catalog. `SENSEI_NOTION_TOKEN`
//! overrides it for one run and is not written. `SENSEI_NOTION_URL` replaces
//! the API host so tests never call Notion.

use super::{
    config::Config,
    provider::{Check, Definition, Note, Preset, Provider, Settings, SetupUi, Summary},
};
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
const TOKEN: &str = "token";
/// How to create an internal connection and copy its API token.
const TOKEN_GUIDE: &str =
    "https://developers.notion.com/guides/connections-and-tokens/internal-connections";

pub const DEFINITION: Definition = Definition {
    name: "notion",
    display_name: "Notion",
    deletion: "Notion keeps a deleted note in Trash until you empty it.",
    setup: |ui, preset, control| setup(ui, preset, &control),
    open: |settings, control| Ok(Box::new(Notion::open(settings, control)?)),
    describe: describe_connection,
    forget: forget_token,
};

struct Notion {
    client: Client,
    parent_id: String,
    database_id: String,
    data_source_id: String,
    connection_id: String,
}

/// Markdown read back from a page, and why it must not be written back.
struct Document {
    text: String,
    /// The page was cut off, so this is not the whole note.
    truncated: bool,
    /// The page has blocks this markdown cannot round-trip.
    unknown: bool,
}

struct Client {
    agent: ureq::Agent,
    base: String,
    token: Zeroizing<String>,
    control: Control,
}

/// Remove a token left in the system credential store by an older Sensei.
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

fn env_token() -> Option<Zeroizing<String>> {
    std::env::var("SENSEI_NOTION_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())
        .map(Zeroizing::new)
}

/// A token saved by an older Sensei in the system credential store.
pub(crate) fn legacy_keychain_token(id: &str) -> Result<Option<String>> {
    if env_token().is_some() {
        return Ok(None);
    }
    // A missing credential service means there is no older token to move.
    // Setup and everyday notes commands must not require the keychain.
    let Ok(entry) = token_entry(id) else {
        return Ok(None);
    };
    match entry.get_secret() {
        Ok(secret) => String::from_utf8(secret)
            .context("The saved Notion token is not text")
            .map(Some),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Ok(None),
    }
}

fn load_token(settings: &Settings, id: &str) -> Result<Zeroizing<String>> {
    if let Some(token) = env_token() {
        return Ok(token);
    }
    if let Some(token) = settings.get(TOKEN).filter(|token| !token.is_empty()) {
        return Ok(Zeroizing::new(token.clone()));
    }
    legacy_keychain_token(id)?
        .map(Zeroizing::new)
        .context("No Notion token for this connection. Run `sensei notes setup`")
}

/// Token to keep in the catalog. An environment override is never written.
fn token_to_store(preset: &Preset, entered: &str, from_env: bool) -> Option<String> {
    let token = if from_env {
        preset.token.as_deref().map(String::as_str).unwrap_or("")
    } else {
        entered
    };
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn remember(mut settings: Settings, token: Option<String>) -> Settings {
    if let Some(token) = token {
        settings.insert(TOKEN.into(), token);
    }
    settings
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

    fn with_token(token: Zeroizing<String>, control: Control) -> Self {
        Self {
            agent: agent(),
            base: api_base(),
            token,
            control,
        }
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

fn describe_connection(settings: &Settings) -> String {
    if database_ready(settings) {
        format!("Notion database {DATABASE:?}")
    } else {
        "Notion (token saved, no page yet)".into()
    }
}

pub(crate) fn database_ready(settings: &Settings) -> bool {
    settings.get("database_id").is_some_and(|id| !id.is_empty())
}

pub(crate) fn needs_root(settings: &Settings) -> bool {
    !database_ready(settings)
        && (settings.get(TOKEN).is_some_and(|token| !token.is_empty()) || env_token().is_some())
}

fn token_prompt() -> String {
    format!(
        "Notion integration token\n\
         Create one, then paste it here. It is saved in the encrypted catalog.\n\
         {TOKEN_GUIDE}"
    )
}

fn setup(ui: &mut dyn SetupUi, preset: &Preset, control: &Control) -> Result<Settings> {
    if let Some(existing) = &preset.existing {
        return replace_token(ui, preset, existing, control);
    }
    let from_env = env_token();
    let token = if let Some(token) = from_env.clone() {
        token
    } else if let Some(token) = preset
        .token
        .clone()
        .filter(|token| !token.trim().is_empty())
    {
        token
    } else if let Some(token) = legacy_keychain_token(&preset.connection_id)? {
        Zeroizing::new(token)
    } else {
        ui.secret(&token_prompt())?
    };
    ensure!(!token.trim().is_empty(), "A Notion token is required");
    let stored = token_to_store(preset, token.trim(), from_env.is_some());
    let client = Client::with_token(Zeroizing::new(token.trim().to_string()), control.clone());
    let parent = match &preset.parent {
        Some(id) => id.clone(),
        None => match choose_parent(ui, &client)? {
            Some(id) => id,
            None => {
                ui.info(&format!(
                    "The token is saved. Share a Notion page with this integration, then run `sensei notes setup` again.\n{TOKEN_GUIDE}"
                ));
                return Ok(remember(
                    Settings::from([("connection_id".into(), preset.connection_id.clone())]),
                    stored,
                ));
            }
        },
    };
    let settings = create_database(&client, &preset.connection_id, &parent)?;
    ui.info(&format!(
        "Created a database named {DATABASE:?}. Sensei shows only the pages in it."
    ));
    Ok(remember(settings, stored))
}

fn create_database(client: &Client, connection_id: &str, parent: &str) -> Result<Settings> {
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
    Ok(Settings::from([
        ("connection_id".into(), connection_id.into()),
        ("parent_id".into(), parent.into()),
        ("database_id".into(), database),
        ("data_source_id".into(), data_source),
    ]))
}

pub(crate) fn set_root(id: &str, parent: &str, control: Control) -> Result<()> {
    let connection = pending_connection(&Config::open()?, id)?.clone();
    let client = Client::with_token(load_token(&connection.settings, id)?, control);
    let settings = create_database(&client, id, parent)?;
    let save = || {
        let mut config = Config::open()?;
        let mut current = pending_connection(&config, id)?.clone();
        ensure!(
            current == connection,
            "The Notion connection changed during setup"
        );
        current.settings.extend(settings);
        config.replace(id, current)?;
        config.save()
    };
    save().context("The Sensei database was created in Notion, but the catalog could not save it")
}

fn pending_connection<'a>(config: &'a Config, id: &str) -> Result<&'a super::config::Connection> {
    let (_, connection) = config.select(Some(id))?;
    ensure!(
        connection.provider == DEFINITION.name && !database_ready(&connection.settings),
        "This connection already has a notes database or is no longer a Notion connection"
    );
    Ok(connection)
}

/// Ask for a new token for a connection that already has its database, and
/// keep that database. The token must be able to reach it.
fn replace_token(
    ui: &mut dyn SetupUi,
    preset: &Preset,
    existing: &Settings,
    control: &Control,
) -> Result<Settings> {
    let data_source = existing
        .get("data_source_id")
        .filter(|id| !id.is_empty())
        .context("This connection has no database yet")?;
    let from_env = env_token();
    let token = match from_env.clone() {
        Some(token) => token,
        None => ui.secret(&token_prompt())?,
    };
    ensure!(!token.trim().is_empty(), "A Notion token is required");
    let stored = token_to_store(preset, token.trim(), from_env.is_some());
    let client = Client::with_token(Zeroizing::new(token.trim().to_string()), control.clone());
    client
        .call("GET", &format!("/v1/data_sources/{data_source}"), None)
        .with_context(|| {
            format!(
                "This token cannot reach the {DATABASE:?} database. Share the page that holds it with the integration"
            )
        })?;
    ui.info(&format!(
        "The token can reach the {DATABASE:?} database. Your notes stay where they are."
    ));
    let mut settings = existing.clone();
    settings.remove(TOKEN);
    Ok(remember(settings, stored))
}

/// `Ok(None)` when the integration cannot see a page yet. The token stays saved.
fn choose_parent(ui: &mut dyn SetupUi, client: &Client) -> Result<Option<String>> {
    let (mut choices, next) = search_pages(client, None)?;
    if next.is_some() {
        ui.info(
            "Notion has more shared pages than this list. Pass --parent PAGE for a page that is not listed.",
        );
    }
    if choices.is_empty() {
        return Ok(None);
    }
    if choices.len() == 1 {
        ui.info(&format!(
            "Using the only shared page, {:?}.",
            choices[0].title
        ));
        return Ok(Some(choices.remove(0).id));
    }
    let labels: Vec<String> = choices.iter().map(|page| page.title.clone()).collect();
    let index = ui.choose(
        "Select the page that will hold the Sensei database",
        &labels,
    )?;
    Ok(Some(choices.remove(index).id))
}

pub(crate) struct RootPage {
    pub id: String,
    pub title: String,
}

pub(crate) fn root_pages(id: &str, control: Control) -> Result<Vec<RootPage>> {
    let config = Config::open()?;
    let connection = pending_connection(&config, id)?;
    let client = Client::with_token(load_token(&connection.settings, id)?, control);
    let mut pages = Vec::new();
    let mut cursor = None;
    loop {
        let (batch, next) = search_pages(&client, cursor.as_deref())?;
        pages.extend(batch);
        if next.is_none() {
            break;
        }
        cursor = next;
    }
    pages.sort_by_cached_key(|page| page.title.to_lowercase());
    Ok(pages)
}

fn search_pages(client: &Client, cursor: Option<&str>) -> Result<(Vec<RootPage>, Option<String>)> {
    let mut query = json!({
        "filter": {"property": "object", "value": "page"},
        "page_size": 100
    });
    if let Some(cursor) = cursor {
        query["start_cursor"] = json!(cursor);
    }
    let found = client.call("POST", "/v1/search", Some(&query))?;
    let pages = found["results"]
        .as_array()
        .context("Cannot list Notion pages")?;
    let choices = pages
        .iter()
        .filter_map(|page| {
            Some(RootPage {
                id: page["id"].as_str()?.into(),
                title: page_title(page),
            })
        })
        .collect();
    let next = if found["has_more"].as_bool() == Some(true) {
        let next = found["next_cursor"]
            .as_str()
            .filter(|next| !next.is_empty() && Some(*next) != cursor)
            .context("Notion did not return the next page of search results")?;
        Some(next.into())
    } else {
        None
    };
    Ok((choices, next))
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
        let page = |key: &str| {
            settings
                .get(key)
                .filter(|value| !value.is_empty())
                .cloned()
                .context(
                    "The Notion token is saved, but no page is connected yet. Share a page with the integration, then run `sensei notes setup` again.",
                )
        };
        Ok(Self {
            client: Client::with_token(load_token(settings, &connection_id)?, control),
            parent_id: page("parent_id")?,
            database_id: page("database_id")?,
            data_source_id: page("data_source_id")?,
            connection_id,
        })
    }

    fn document(&self, id: &str) -> Result<Document> {
        let markdown = self.client.call(
            "GET",
            &format!("/v1/pages/{id}/markdown?markdown_version=v2"),
            None,
        )?;
        Ok(Document {
            text: markdown["markdown"].as_str().unwrap_or("").to_string(),
            truncated: markdown["truncated"].as_bool() == Some(true),
            unknown: markdown["unknown_block_ids"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty()),
        })
    }

    fn page(&self, id: &str) -> Result<Value> {
        let page = self.client.call("GET", &format!("/v1/pages/{id}"), None)?;
        let in_source =
            page["parent"]["data_source_id"].as_str() == Some(self.data_source_id.as_str());
        let in_database = page["parent"]["database_id"].as_str() == Some(self.database_id.as_str());
        ensure!(
            in_source || in_database,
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
                Some(format!(
                    "share the database's page with the integration, or replace the token with `sensei notes setup --as {}`",
                    self.connection_id
                )),
            )),
        }
    }

    fn list(&self) -> Result<Vec<Summary>> {
        let mut notes = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut body = json!({"page_size": 100});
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
                if result["in_trash"].as_bool() == Some(true)
                    || result["archived"].as_bool() == Some(true)
                {
                    continue;
                }
                notes.push(summary_of(result)?);
            }
            if !page["has_more"]
                .as_bool()
                .context("Missing pagination state")?
            {
                break;
            }
            cursor = page["next_cursor"].as_str().map(str::to_string);
            ensure!(cursor.is_some(), "Missing pagination cursor");
        }
        Ok(notes)
    }

    fn read(&self, id: &str) -> Result<Note> {
        let page = self.page(id)?;
        let document = self.document(id)?;
        ensure!(
            !document.truncated,
            "This note is too large for Sensei to read in full. Open it in Notion so the rest is not lost."
        );
        Ok(Note {
            summary: summary_of(&page)?,
            markdown: document.text,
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
        crate::catalog::knowledge::changed("data_source_id", &self.data_source_id, None);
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
        let document = self.document(id)?;
        // Replacing a partial read would delete the part Sensei never received.
        ensure!(
            !document.truncated,
            "This note is too large for Sensei to read in full. Open it in Notion so the rest is not lost."
        );
        ensure!(
            !document.unknown,
            "This note contains content Sensei cannot rewrite. Open it in Notion."
        );
        if edited(&current) != updated {
            if page_title(&current) == title && document.text == markdown {
                return Ok(());
            }
            bail!("This note changed in Notion. Open it again before saving.");
        }
        // Write the body first. A rejected body then leaves the title unchanged,
        // so saving can be tried again.
        if document.text != markdown {
            self.client
                .call(
                    "PATCH",
                    &format!("/v1/pages/{id}/markdown"),
                    Some(&json!({
                        "markdown_version": "v2",
                        "type": "replace_content",
                        "replace_content": {"new_str": markdown}
                    })),
                )
                .context("Cannot save the note")?;
        }
        if page_title(&current) != title {
            let saved_body = document.text != markdown;
            self.client
                .call(
                    "PATCH",
                    &format!("/v1/pages/{id}"),
                    Some(&json!({"properties": title_property(&title)})),
                )
                .with_context(|| {
                    if saved_body {
                        "The note text was saved, but the title was not. Open the note again before renaming it."
                    } else {
                        "Cannot rename the note"
                    }
                })?;
        }
        crate::catalog::knowledge::changed("data_source_id", &self.data_source_id, Some(id));
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.page(id)?;
        self.client.call(
            "PATCH",
            &format!("/v1/pages/{id}"),
            Some(&json!({"in_trash": true})),
        )?;
        crate::catalog::knowledge::changed("data_source_id", &self.data_source_id, Some(id));
        Ok(())
    }

    fn show(&self, id: &str) -> Result<()> {
        let page = self.page(id)?;
        let url = page["url"].as_str().context("Notion page has no link")?;
        crate::secrets::open_link(url, &self.client.control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(token: Option<&str>) -> Preset {
        Preset {
            parent: None,
            connection_id: "notion".into(),
            token: token.map(|token| Zeroizing::new(token.into())),
            existing: None,
        }
    }

    #[test]
    fn an_environment_token_is_not_written_to_the_catalog() {
        assert_eq!(
            token_to_store(&preset(Some("saved-token")), "from-env", true).as_deref(),
            Some("saved-token")
        );
        assert_eq!(token_to_store(&preset(None), "from-env", true), None);
        assert_eq!(
            token_to_store(&preset(None), "  pasted  ", false).as_deref(),
            Some("pasted")
        );
        assert_eq!(token_to_store(&preset(None), "   ", false), None);
    }

    #[test]
    fn remember_stores_only_a_real_token() {
        let settings = remember(
            Settings::from([("connection_id".into(), "notion".into())]),
            Some("pasted".into()),
        );
        assert_eq!(settings.get("token").map(String::as_str), Some("pasted"));
        let settings = remember(settings, None);
        assert_eq!(settings.get("token").map(String::as_str), Some("pasted"));
    }
}
