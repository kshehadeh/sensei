//! 1Password through its official command line tool, `op`. Signing in is left
//! to `op`: the 1Password app integration, `op signin`, or a service account.

use super::provider::{
    Check, Created, Definition, Detail, Document, Field, Item, Kind, Note, Preset, Provider,
    Secret, Settings, SetupUi,
};
use crate::process::{self, Control, Input};
use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{ffi::OsString, io, path::Path};
use zeroize::Zeroizing;

const INSTALL_URL: &str = "https://developer.1password.com/docs/cli/get-started/";

pub const DEFINITION: Definition = Definition {
    name: "1password",
    display_name: "1Password",
    deletion: "1Password keeps deleted items in Recently Deleted for 30 days.",
    setup: |ui, preset, control| setup(&Op::new(control), ui, preset),
    open: |settings, control| Ok(Box::new(OnePassword::new(Op::new(control), settings)?)),
    describe: |settings| {
        let get = |key| settings.get(key).map_or("", String::as_str);
        let account = match get("account_label") {
            "" => String::new(),
            label => format!(" ({label})"),
        };
        format!("1Password vault {:?}{account}", get("vault_name"))
    },
};

/// Runs `op`. Content is passed on stdin, never as arguments, because other
/// processes can read a command's arguments.
trait Runner: Send {
    fn run(&self, input: Option<Input>, args: &[&str]) -> Result<Zeroizing<Vec<u8>>>;
}

struct Op {
    /// `op` on the PATH, unless `SENSEI_SECRETS_OP_BIN` is set.
    program: OsString,
    control: Control,
}

impl Op {
    fn new(control: Control) -> Self {
        let program = std::env::var_os("SENSEI_SECRETS_OP_BIN")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "op".into());
        Self { program, control }
    }
}

impl Runner for Op {
    fn run(&self, input: Option<Input>, args: &[&str]) -> Result<Zeroizing<Vec<u8>>> {
        let output =
            process::run(&self.program, args, input, &self.control).map_err(|error| match error
                .downcast_ref::<io::Error>()
                .map(io::Error::kind)
            {
                Some(io::ErrorKind::NotFound) => anyhow!(
                    "{} was not found; install the 1Password CLI from {INSTALL_URL}",
                    self.program.display()
                ),
                _ => error,
            })?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        // Name only the subcommand; arguments can include item details.
        let command = args
            .iter()
            .take(2)
            .enumerate()
            .take_while(|(index, arg)| *index == 0 || !arg.starts_with('-'))
            .map(|(_, arg)| *arg)
            .collect::<Vec<_>>()
            .join(" ");
        let message = clean_message(&String::from_utf8_lossy(&output.stderr));
        if message.is_empty() {
            bail!("op {command} failed ({})", output.status);
        }
        bail!("op {command}: {message}")
    }
}

/// Drop the `[ERROR] date time` prefix from each line of `op`'s errors.
fn clean_message(stderr: &str) -> String {
    let clean = |line: &str| {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("[ERROR]") else {
            return line.to_string();
        };
        let stamp = |word: &str, separator| {
            word.split(separator).count() == 3
                && word
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ch == separator)
        };
        let rest = rest.trim_start();
        let mut words = rest.splitn(3, ' ');
        match (words.next(), words.next(), words.next()) {
            (Some(date), Some(time), Some(message)) if stamp(date, '/') && stamp(time, ':') => {
                message.trim().to_string()
            }
            _ => rest.to_string(),
        }
    };
    stderr
        .lines()
        .map(clean)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Treat an explicit JSON null like a missing value.
fn nullable<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Default, Deserialize)]
struct OpSection {
    #[serde(default, deserialize_with = "nullable")]
    label: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpField {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(rename = "type", deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    purpose: String,
    #[serde(deserialize_with = "nullable")]
    label: String,
    #[serde(deserialize_with = "nullable")]
    value: Secret,
    section: Option<OpSection>,
}

impl OpField {
    fn is_note_text(&self) -> bool {
        self.purpose == "NOTES" || self.id == "notesPlain"
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpFile {
    #[serde(deserialize_with = "nullable")]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpItem {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    category: String,
    #[serde(deserialize_with = "nullable")]
    tags: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    created_at: String,
    #[serde(deserialize_with = "nullable")]
    updated_at: String,
    #[serde(deserialize_with = "nullable")]
    fields: Vec<OpField>,
    #[serde(deserialize_with = "nullable")]
    files: Vec<OpFile>,
}

impl From<OpItem> for Item {
    fn from(item: OpItem) -> Self {
        let date = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|date| date.with_timezone(&Utc))
        };
        Self {
            created: date(&item.created_at),
            updated: date(&item.updated_at),
            kind: match item.category.as_str() {
                "DOCUMENT" => Kind::Document,
                "SECURE_NOTE" => Kind::Note,
                _ => Kind::Fields,
            },
            category: category_label(&item.category),
            id: item.id,
            title: item.title,
            tags: item.tags,
        }
    }
}

fn category_label(category: &str) -> String {
    match category {
        "API_CREDENTIAL" => return "API Credential".into(),
        "SSH_KEY" => return "SSH Key".into(),
        _ => {}
    }
    category
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or(String::new(), |first| {
                first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse `op`'s output. The error leaves out the text, which may be secret.
fn parse<T: DeserializeOwned>(output: &[u8], command: &str) -> Result<T> {
    serde_json::from_slice(output).map_err(|error| {
        anyhow!(
            "Unexpected output from op {command} (line {}, column {})",
            error.line(),
            error.column()
        )
    })
}

/// Like [`parse`] for lists, which `op` may print as nothing when empty.
fn parse_list<T: DeserializeOwned>(output: &[u8], command: &str) -> Result<Vec<T>> {
    if output.trim_ascii().is_empty() {
        return Ok(vec![]);
    }
    Ok(parse::<Option<Vec<T>>>(output, command)?.unwrap_or_default())
}

fn with_account<'a>(args: &[&'a str], account: &'a str) -> Vec<&'a str> {
    let mut args = args.to_vec();
    if !account.is_empty() {
        args.extend(["--account", account]);
    }
    args
}

fn json_input(value: &Value) -> Result<Input> {
    Ok(Box::new(io::Cursor::new(Zeroizing::new(
        serde_json::to_vec(value)?,
    ))))
}

struct OnePassword<R> {
    runner: R,
    account: String,
    vault: String,
}

impl<R: Runner> OnePassword<R> {
    fn new(runner: R, settings: &Settings) -> Result<Self> {
        let vault = settings
            .get("vault_id")
            .filter(|vault| !vault.is_empty())
            .context("The connection has no 1Password vault; run `sensei secrets setup`")?;
        Ok(Self {
            runner,
            account: settings.get("account").cloned().unwrap_or_default(),
            vault: vault.clone(),
        })
    }

    fn op(&self, input: Option<Input>, args: &[&str]) -> Result<Zeroizing<Vec<u8>>> {
        let result = self.runner.run(input, &with_account(args, &self.account))?;
        if matches!(args.first(), Some(&"item" | &"document"))
            && matches!(args.get(1), Some(&"create" | &"edit" | &"delete"))
        {
            crate::catalog::knowledge::changed(
                "vault_id",
                &self.vault,
                args.get(2).copied().filter(|id| *id != "-"),
            );
        }
        Ok(result)
    }

    fn item_json(&self, id: &str, reveal: bool) -> Result<Zeroizing<Vec<u8>>> {
        let mut args = vec![
            "item",
            "get",
            id,
            "--vault",
            &self.vault,
            "--format",
            "json",
        ];
        if reveal {
            args.push("--reveal");
        }
        self.op(None, &args)
    }

    fn item(&self, id: &str, reveal: bool) -> Result<OpItem> {
        parse(&self.item_json(id, reveal)?, "item get")
    }

    fn set_description(&self, id: &str, description: &str) -> Result<()> {
        let assignment = format!("Description[text]={description}");
        self.op(
            None,
            &["item", "edit", id, &assignment, "--vault", &self.vault],
        )?;
        Ok(())
    }

    /// Finish a create. The item exists by now, so nothing here may report
    /// the create itself as failed.
    fn created(&self, output: &[u8], description: Option<&str>) -> Created {
        #[derive(Default, Deserialize)]
        struct New {
            uuid: Option<String>,
            id: Option<String>,
        }
        let new: New = serde_json::from_slice(output).unwrap_or_default();
        let id = new.uuid.or(new.id).filter(|id| !id.is_empty());
        let incomplete = match (&id, description) {
            (_, None) => None,
            (None, Some(_)) => {
                Some("1Password returned no item ID, so the description was not set".into())
            }
            (Some(id), Some(description)) => self
                .set_description(id, description)
                .err()
                .map(|error| format!("The description was not set: {error:#}")),
        };
        Created { id, incomplete }
    }

    fn update_description(&self, id: &str, description: Option<&str>) -> Result<()> {
        match description {
            Some(description) => self
                .set_description(id, description)
                .context("The content was updated, but the description was not"),
            None => Ok(()),
        }
    }
}

impl<R: Runner> Provider for OnePassword<R> {
    fn status(&self, report: &mut dyn FnMut(Check)) {
        const CLI: &str = "1Password CLI";
        const VAULT: &str = "Vault access";
        match self.runner.run(None, &["--version"]) {
            Ok(version) => report(Check::ok(
                CLI,
                format!("op {}", String::from_utf8_lossy(&version).trim()),
            )),
            Err(error) => {
                let fix = format!("install the 1Password CLI: {INSTALL_URL}");
                report(Check::failed(CLI, format!("{error:#}"), Some(fix)));
                return;
            }
        }
        match self
            .op(None, &["vault", "get", &self.vault, "--format", "json"])
            .and_then(|output| parse::<OpVault>(&output, "vault get"))
        {
            Ok(vault) => report(Check::ok(
                VAULT,
                format!("can read vault {:?} ({})", vault.name, self.vault),
            )),
            Err(error) => {
                report(Check::failed(
                    VAULT,
                    format!("{error:#}"),
                    Some("sign in: turn on \"Integrate with 1Password CLI\" in the 1Password app (Settings > Developer), or run `eval $(op signin)`. If the vault was removed, add it again with `sensei secrets setup`".into()),
                ));
                return;
            }
        }
        // Vault access already proves sign-in; this only adds the identity.
        #[derive(Deserialize)]
        struct Identity {
            email: String,
            url: String,
        }
        let identity = self
            .op(None, &["whoami", "--format", "json"])
            .and_then(|output| parse::<Identity>(&output, "whoami"));
        if let Ok(Identity { email, url }) = identity {
            report(Check::ok("Signed in", format!("{email} on {url}")));
        }
    }

    fn list_items(&self) -> Result<Vec<Item>> {
        let output = self.op(
            None,
            &["item", "list", "--vault", &self.vault, "--format", "json"],
        )?;
        let items: Vec<OpItem> = parse_list(&output, "item list")?;
        Ok(items.into_iter().map(Item::from).collect())
    }

    fn get_item(&self, id: &str) -> Result<Detail> {
        let mut item = self.item(id, false)?;
        let mut description = String::new();
        let mut fields = vec![];
        for field in std::mem::take(&mut item.fields) {
            if field.id.is_empty() {
                continue;
            }
            if field.label == "Description" && field.kind == "STRING" {
                description = field.value.to_string();
            }
            fields.push(Field {
                id: field.id,
                label: field.label,
                section: field.section.unwrap_or_default().label,
            });
        }
        Ok(Detail {
            file_name: std::mem::take(&mut item.files)
                .into_iter()
                .next()
                .map(|file| file.name)
                .filter(|name| !name.is_empty()),
            item: item.into(),
            description,
            fields,
        })
    }

    fn create_document(&self, document: Document) -> Result<Created> {
        let output = self.op(
            Some(document.content),
            &[
                "document",
                "create",
                "-",
                "--vault",
                &self.vault,
                "--title",
                document.title,
                "--file-name",
                document.file_name,
                "--tags",
                &document.tags.join(","),
                "--format",
                "json",
            ],
        )?;
        Ok(self.created(&output, document.description))
    }

    fn update_document(&self, id: &str, document: Document) -> Result<()> {
        self.op(
            Some(document.content),
            &[
                "document",
                "edit",
                id,
                "-",
                "--vault",
                &self.vault,
                "--title",
                document.title,
                "--file-name",
                document.file_name,
                "--tags",
                &document.tags.join(","),
            ],
        )?;
        self.update_description(id, document.description)
    }

    fn create_note(&self, note: Note) -> Result<Created> {
        let template = json!({
            "title": note.title,
            "category": "SECURE_NOTE",
            "vault": { "id": self.vault },
            "tags": note.tags,
            "fields": [note_field(note.text)],
        });
        let output = self.op(
            Some(json_input(&template)?),
            &["item", "create", "-", "--format", "json"],
        )?;
        Ok(self.created(&output, note.description))
    }

    fn update_note(&self, id: &str, note: Note) -> Result<()> {
        // Send the item's own JSON back with only the text, title, and tags
        // changed, so that no other field is lost.
        let mut item: Value = parse(&self.item_json(id, true)?, "item get")?;
        let object = item
            .as_object_mut()
            .context("Unexpected output from op item get")?;
        object.insert("title".into(), json!(note.title));
        object.insert("tags".into(), json!(note.tags));
        let fields = object.entry("fields").or_insert_with(|| json!([]));
        if fields.is_null() {
            *fields = json!([]);
        }
        let fields = fields
            .as_array_mut()
            .context("Unexpected output from op item get")?;
        let mut updated = false;
        for field in fields.iter_mut() {
            if field["purpose"] == "NOTES" || field["id"] == "notesPlain" {
                field["value"] = json!(note.text);
                updated = true;
            }
        }
        if !updated {
            fields.push(note_field(note.text));
        }
        self.op(
            Some(json_input(&item)?),
            &["item", "edit", id, "--vault", &self.vault],
        )?;
        self.update_description(id, note.description)
    }

    fn rename_item(&self, id: &str, title: &str) -> Result<()> {
        self.op(
            None,
            &["item", "edit", id, "--vault", &self.vault, "--title", title],
        )?;
        Ok(())
    }

    fn delete_item(&self, id: &str) -> Result<()> {
        self.op(None, &["item", "delete", id, "--vault", &self.vault])?;
        Ok(())
    }

    fn update_metadata(&self, id: &str, description: Option<&str>, tags: &[String]) -> Result<()> {
        let assignment = description.map(|text| format!("Description[text]={text}"));
        let tags = tags.join(",");
        let mut args = vec!["item", "edit", id];
        args.extend(assignment.as_deref());
        args.extend(["--vault", &self.vault, "--tags", &tags]);
        self.op(None, &args)?;
        Ok(())
    }

    fn download_document(&self, id: &str, path: &Path) -> Result<()> {
        let path = path
            .to_str()
            .with_context(|| format!("{} is not valid Unicode", path.display()))?;
        self.op(
            None,
            &[
                "document",
                "get",
                id,
                "--vault",
                &self.vault,
                "--out-file",
                path,
                "--file-mode",
                "0600",
                "--force",
            ],
        )?;
        Ok(())
    }

    fn read_note(&self, id: &str) -> Result<Secret> {
        let item = self.item(id, true)?;
        Ok(item
            .fields
            .into_iter()
            .find(OpField::is_note_text)
            .map(|field| field.value)
            .unwrap_or_default())
    }

    fn read_field(&self, id: &str, field_id: &str) -> Result<Secret> {
        let item = self.item(id, true)?;
        item.fields
            .into_iter()
            .find(|field| field.id == field_id)
            .map(|field| field.value)
            .with_context(|| format!("Field {field_id:?} was not found on item {id}"))
    }

    fn item_link(&self, id: &str) -> Result<String> {
        // Unlike `op item share`, this links to the original item and grants
        // no one access.
        let output = self.op(
            None,
            &[
                "item",
                "get",
                id,
                "--vault",
                &self.vault,
                "--share-link",
                "--format",
                "human-readable",
            ],
        )?;
        let link = std::str::from_utf8(&output).unwrap_or_default().trim();
        ensure!(
            is_private_link(link),
            "The 1Password CLI did not return a private item link"
        );
        Ok(link.into())
    }
}

/// Only `https://<host>/open/i?…` is safe to hand to the system to open.
fn is_private_link(link: &str) -> bool {
    let Some((host, path)) = link
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    !host.is_empty()
        && host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | ':'))
        && path.split(['?', '#']).next() == Some("open/i")
        && link.chars().all(|ch| ch.is_ascii_graphic())
}

fn note_field(text: &str) -> Value {
    json!({
        "id": "notesPlain",
        "type": "STRING",
        "purpose": "NOTES",
        "label": "notesPlain",
        "value": text,
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpAccount {
    url: String,
    email: String,
    account_uuid: String,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct OpVault {
    id: String,
    name: String,
}

/// Choose an account and vault, verify they can be read, and return their
/// identifiers.
fn setup(runner: &dyn Runner, ui: &mut dyn SetupUi, preset: &Preset) -> Result<Settings> {
    runner
        .run(None, &["--version"])
        .context("The 1Password CLI is not available")?;
    let (account, label) = choose_account(runner, ui, preset.account.as_deref())?;
    let vault = choose_vault(runner, ui, &account, preset.vault.as_deref())?;
    runner
        .run(
            None,
            &with_account(
                &["item", "list", "--vault", &vault.id, "--format", "json"],
                &account,
            ),
        )
        .with_context(|| format!("Cannot read items in vault {:?}", vault.name))?;
    Ok([
        ("account", account),
        ("account_label", label),
        ("vault_id", vault.id),
        ("vault_name", vault.name),
    ]
    .map(|(key, value)| (key.to_string(), value))
    .into())
}

fn choose_account(
    runner: &dyn Runner,
    ui: &mut dyn SetupUi,
    preset: Option<&str>,
) -> Result<(String, String)> {
    if let Some(account) = preset {
        return Ok((account.into(), account.into()));
    }
    let output = runner
        .run(None, &["account", "list", "--format", "json"])
        .context("Cannot list 1Password accounts")?;
    let mut accounts: Vec<OpAccount> = parse_list(&output, "account list")?;
    if accounts.is_empty() {
        ensure!(
            std::env::var_os("OP_SERVICE_ACCOUNT_TOKEN").is_some_and(|token| !token.is_empty()),
            "No 1Password accounts are available to the CLI; turn on \"Integrate with 1Password CLI\" in the 1Password app (Settings > Developer) or run `op account add`"
        );
        ui.info("Using the 1Password service account from OP_SERVICE_ACCOUNT_TOKEN");
        return Ok((String::new(), "service account".into()));
    }
    let labels: Vec<String> = accounts
        .iter()
        .map(|account| format!("{} on {}", account.email, account.url))
        .collect();
    let index = if accounts.len() == 1 {
        ui.info(&format!("Using 1Password account {}", labels[0]));
        0
    } else {
        ui.choose("Select a 1Password account", &labels)?
    };
    let account = accounts.swap_remove(index);
    let id = if account.account_uuid.is_empty() {
        account.url
    } else {
        account.account_uuid
    };
    Ok((id, labels[index].clone()))
}

fn choose_vault(
    runner: &dyn Runner,
    ui: &mut dyn SetupUi,
    account: &str,
    preset: Option<&str>,
) -> Result<OpVault> {
    let output = runner
        .run(
            None,
            &with_account(&["vault", "list", "--format", "json"], account),
        )
        .context("Cannot list vaults (are you signed in?)")?;
    let mut vaults: Vec<OpVault> = parse_list(&output, "vault list")?;
    ensure!(
        !vaults.is_empty(),
        "This 1Password account has no vaults you can read"
    );
    let names: Vec<String> = vaults.iter().map(|vault| vault.name.clone()).collect();
    if let Some(wanted) = preset {
        // An ID is unique, so it wins over a vault that happens to share it as
        // a name.
        if let Some(vault) = vaults.iter().find(|vault| vault.id == wanted) {
            return Ok(vault.clone());
        }
        vaults.retain(|vault| vault.name == wanted);
        ensure!(
            !vaults.is_empty(),
            "Vault {wanted:?} was not found; available vaults: {}",
            names.join(", ")
        );
        ensure!(
            vaults.len() == 1,
            "Several vaults are named {wanted:?}; pass the vault ID instead"
        );
        return Ok(vaults.swap_remove(0));
    }
    if vaults.len() == 1 {
        ui.info(&format!("Using vault {:?}", names[0]));
        return Ok(vaults.swap_remove(0));
    }
    let index = ui.choose(
        "Select the vault to keep items in (use the same vault on every computer)",
        &names,
    )?;
    Ok(vaults.swap_remove(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    /// Records calls and answers by the first two arguments.
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(Vec<String>, String)>>,
        answers: HashMap<&'static str, &'static str>,
    }
    impl Runner for Recorder {
        fn run(&self, input: Option<Input>, args: &[&str]) -> Result<Zeroizing<Vec<u8>>> {
            let mut text = String::new();
            if let Some(mut input) = input {
                input.read_to_string(&mut text)?;
            }
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            let key = args[..args.len().min(2)].join(" ");
            self.calls.lock().unwrap().push((args, text));
            let answer = self.answers.get(key.as_str()).copied().unwrap_or("");
            ensure!(answer != "FAIL", "op {key}: refused");
            Ok(Zeroizing::new(answer.into()))
        }
    }

    fn adapter(answers: &[(&'static str, &'static str)]) -> OnePassword<Recorder> {
        let settings = [("vault_id", "V1"), ("account", "ACCT")]
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .into();
        let runner = Recorder {
            answers: answers.iter().copied().collect(),
            ..Recorder::default()
        };
        OnePassword::new(runner, &settings).unwrap()
    }

    fn calls(adapter: &OnePassword<Recorder>) -> Vec<(String, String)> {
        let calls = std::mem::take(&mut *adapter.runner.calls.lock().unwrap());
        calls
            .into_iter()
            .map(|(args, input)| {
                let args = args.join(" ");
                assert!(!args.contains("s3cr3t"), "secret in arguments: {args}");
                (args, input)
            })
            .collect()
    }

    fn tags(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn documents_are_piped_and_described_separately() {
        let op = adapter(&[("document create", r#"{"uuid":"d1"}"#)]);
        let document = |description| Document {
            title: "env",
            file_name: ".env",
            tags: &[],
            description,
            content: Box::new(io::Cursor::new(b"s3cr3t")),
        };
        let created = op
            .create_document(document(Some("Local settings")))
            .unwrap();
        assert_eq!(created.id.as_deref(), Some("d1"));
        assert!(created.incomplete.is_none());
        let seen = calls(&op);
        assert_eq!(seen[0].1, "s3cr3t");
        assert_eq!(
            seen[0].0,
            "document create - --vault V1 --title env --file-name .env --tags  --format json --account ACCT"
        );
        assert_eq!(
            seen[1].0,
            "item edit d1 Description[text]=Local settings --vault V1 --account ACCT"
        );
        op.update_document("d1", document(None)).unwrap();
        let seen = calls(&op);
        assert_eq!(seen.len(), 1);
        assert!(seen[0].0.starts_with("document edit d1 - --vault V1"));
    }

    #[test]
    fn a_created_item_is_never_reported_as_failed() {
        for (answers, id) in [
            (
                vec![("item create", r#"{"id":"n1"}"#), ("item edit", "FAIL")],
                Some("n1"),
            ),
            (vec![("item create", "unexpected")], None),
        ] {
            let op = adapter(&answers);
            let created = op
                .create_note(Note {
                    title: "t",
                    tags: &[],
                    description: Some("d"),
                    text: "x",
                })
                .unwrap();
            assert_eq!(created.id.as_deref(), id);
            assert!(created.incomplete.unwrap().contains("description"));
        }
        let failed = adapter(&[("item create", "FAIL")]).create_note(Note {
            title: "t",
            tags: &[],
            description: None,
            text: "x",
        });
        assert!(failed.is_err());
    }

    #[test]
    fn notes_are_created_from_a_piped_template() {
        let op = adapter(&[("item create", r#"{"id":"n1"}"#)]);
        op.create_note(Note {
            title: "token",
            tags: &tags(&["store/a"]),
            description: None,
            text: "s3cr3t",
        })
        .unwrap();
        let (args, input) = calls(&op).remove(0);
        assert_eq!(args, "item create - --format json --account ACCT");
        let template: Value = serde_json::from_str(&input).unwrap();
        assert_eq!(template["category"], "SECURE_NOTE");
        assert_eq!(template["vault"]["id"], "V1");
        assert_eq!(template["tags"], json!(["store/a"]));
        assert_eq!(template["fields"][0]["purpose"], "NOTES");
        assert_eq!(template["fields"][0]["value"], "s3cr3t");
    }

    #[test]
    fn updating_a_note_keeps_its_other_fields() {
        let op = adapter(&[(
            "item get",
            r#"{"id":"n1","title":"old","tags":["store/old"],"extra":1,"fields":[
                {"id":"notesPlain","purpose":"NOTES","value":"old"},
                {"id":"d","label":"Description","value":"keep me"}]}"#,
        )]);
        let note = || Note {
            title: "new",
            tags: &[],
            description: None,
            text: "s3cr3t",
        };
        op.update_note("n1", note()).unwrap();
        let seen = calls(&op);
        assert!(seen[0].0.contains("--reveal"));
        assert_eq!(seen[1].0, "item edit n1 --vault V1 --account ACCT");
        let item: Value = serde_json::from_str(&seen[1].1).unwrap();
        assert_eq!((&item["title"], &item["extra"]), (&json!("new"), &json!(1)));
        assert_eq!(item["fields"][0]["value"], "s3cr3t");
        assert_eq!(item["fields"][1]["value"], "keep me");
        // A note without a text field gains one.
        for answer in [r#"{"id":"n1"}"#, r#"{"id":"n1","fields":null}"#] {
            let op = adapter(&[("item get", answer)]);
            op.update_note("n1", note()).unwrap();
            let item: Value = serde_json::from_str(&calls(&op)[1].1).unwrap();
            assert_eq!(item["fields"][0]["value"], "s3cr3t");
        }
    }

    #[test]
    fn reads_metadata_without_revealing_values() {
        let op = adapter(&[
            (
                "item list",
                r#"[{"id":"1","title":"A","category":"API_CREDENTIAL","tags":null,"updated_at":"2026-01-02T03:04:05Z"},
                    {"id":"2","title":"B","category":"SECURE_NOTE"},
                    {"id":"3","title":"C","category":"DOCUMENT","updated_at":"bad"}]"#,
            ),
            (
                "item get",
                r#"{"id":"3","title":"C","category":"LOGIN","files":[{"name":"c.txt"}],"fields":[
                    {"id":"d","type":"STRING","label":"Description","value":"About C"},
                    {"id":"p","type":"CONCEALED","label":"password","section":{"id":"s","label":"Server"}},
                    {"label":"no id"}]}"#,
            ),
        ]);
        let items = op.list_items().unwrap();
        assert_eq!(items[0].category, "API Credential");
        assert_eq!(items[1].category, "Secure Note");
        assert_eq!(
            items.iter().map(|item| item.kind).collect::<Vec<_>>(),
            [Kind::Fields, Kind::Note, Kind::Document]
        );
        assert!(items[0].updated.is_some() && items[2].updated.is_none());
        let detail = op.get_item("3").unwrap();
        assert_eq!(detail.description, "About C");
        assert_eq!(detail.file_name.as_deref(), Some("c.txt"));
        assert_eq!(detail.fields.len(), 2);
        assert_eq!(detail.fields[1].section, "Server");
        assert!(calls(&op).iter().all(|(args, _)| !args.contains("reveal")));
        assert!(adapter(&[]).list_items().unwrap().is_empty());
    }

    #[test]
    fn knowledge_uses_only_listing_metadata() {
        let op = adapter(&[(
            "item list",
            r#"[{"id":"1","title":"Demo","category":"LOGIN","tags":["work"],"fields":[{"value":"never-index"}],"notesPlain":"never-index"}]"#,
        )]);
        let items = crate::catalog::knowledge::vault_metadata(&op).unwrap();
        assert_eq!(
            items,
            vec![("1".into(), "Demo".into(), "Login work".into())]
        );
        assert_eq!(calls(&op).len(), 1);
    }

    #[test]
    fn parse_errors_do_not_quote_the_output() {
        let op = adapter(&[("item get", r#"{"fields":"s3cr3t"}"#)]);
        let error = format!("{:#}", op.read_note("n1").unwrap_err());
        assert!(error.contains("op item get") && !error.contains("s3cr3t"));
    }

    #[test]
    fn edits_metadata_in_one_call() {
        let op = adapter(&[]);
        op.update_metadata("i", Some("text"), &tags(&["a", "b"]))
            .unwrap();
        op.update_metadata("i", None, &[]).unwrap();
        let seen = calls(&op);
        assert_eq!(
            seen[0].0,
            "item edit i Description[text]=text --vault V1 --tags a,b --account ACCT"
        );
        assert_eq!(seen[1].0, "item edit i --vault V1 --tags  --account ACCT");
    }

    #[test]
    fn only_private_item_links_are_accepted() {
        assert!(is_private_link(
            "https://start.1password.com/open/i?a=1&v=2"
        ));
        for bad in [
            "http://start.1password.com/open/i?a=1",
            "https://share.1password.com/s#token",
            "https://user@evil.example/open/i",
            "https:///open/i",
            "https://start.1password.com/open/i/more",
            "https://start.1password.com/open/i?a=1 --flag",
            "",
        ] {
            assert!(!is_private_link(bad), "{bad}");
        }
    }

    #[test]
    fn cleans_error_prefixes() {
        for (raw, clean) in [
            (
                "[ERROR] 2026/01/02 03:04:05 account is not signed in\n",
                "account is not signed in",
            ),
            ("[ERROR] plain problem", "plain problem"),
            ("one\n\n two ", "one; two"),
        ] {
            assert_eq!(clean_message(raw), clean);
        }
    }

    #[test]
    fn setup_handles_ids_duplicates_and_missing_vaults() {
        struct Silent;
        impl SetupUi for Silent {
            fn choose(&mut self, _: &str, options: &[String]) -> Result<usize> {
                Ok(options.len() - 1)
            }
            fn info(&mut self, _: &str) {}
        }
        let runner = Recorder {
            answers: [
                (
                    "account list",
                    r#"[{"url":"a.1password.com","email":"a"},{"url":"b.1password.com","email":"b","account_uuid":"B"}]"#,
                ),
                (
                    "vault list",
                    r#"[{"id":"v1","name":"Team"},{"id":"v2","name":"Team"},{"id":"v3","name":"v1"}]"#,
                ),
            ]
            .into(),
            ..Recorder::default()
        };
        let run = |vault: Option<&str>| {
            let preset = Preset {
                account: None,
                vault: vault.map(Into::into),
            };
            setup(&runner, &mut Silent, &preset)
        };
        let chosen = run(None).unwrap();
        assert_eq!((&*chosen["account"], &*chosen["vault_id"]), ("B", "v3"));
        assert_eq!(chosen["account_label"], "b on b.1password.com");
        assert_eq!(run(Some("v1")).unwrap()["vault_id"], "v1");
        assert!(
            run(Some("Team"))
                .unwrap_err()
                .to_string()
                .contains("vault ID")
        );
        assert!(
            run(Some("Nope"))
                .unwrap_err()
                .to_string()
                .contains("not found")
        );
    }
}
