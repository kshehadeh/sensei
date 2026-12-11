//! Apple Notes, through the Notes app on this Mac.
//!
//! Notes has no tag field its scripting interface can set. A folder is the
//! metadata that marks managed notes: Sensei lists only the notes in the
//! folder named `Sensei`, and creates that folder when a connection is added.
//! Hashtags are not used, because Notes would treat a markdown heading as a tag.
//!
//! `SENSEI_NOTES_BIN` replaces `osascript` with another program that speaks the
//! same commands. Tests use it so they never touch the Notes app.

use super::{
    html,
    provider::{Check, Definition, Note, Preset, Provider, Settings, SetupUi, Summary},
};
use crate::process::{self, Control, Input};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{ffi::OsString, io::Cursor};

/// The folder whose notes Sensei shows. It is created if it is missing.
pub const FOLDER: &str = "Sensei";

const AUTOMATION: &str = "Open System Settings > Privacy & Security > Automation and allow this terminal to control Notes.";

pub const DEFINITION: Definition = Definition {
    name: "notes",
    display_name: "Notes",
    deletion: "Notes keeps deleted notes in Recently Deleted for 30 days.",
    setup: |ui, preset, control| setup(ui, preset, &Tool::new(control)),
    open: |settings, control| Ok(Box::new(AppleNotes::open(Tool::new(control), settings)?)),
    describe: |settings| {
        let get = |key| settings.get(key).map(String::as_str).unwrap_or("");
        format!("Notes folder {:?} in {:?}", get("folder"), get("account"))
    },
};

struct Tool {
    control: Control,
}

struct AppleNotes {
    tool: Tool,
    account: String,
    folder: String,
}

#[derive(Deserialize)]
struct Account {
    name: String,
}

#[derive(Deserialize)]
struct Ensured {
    created: bool,
}

#[derive(Deserialize)]
struct Status {
    account: bool,
    folder: bool,
    count: u64,
}

#[derive(Deserialize)]
struct RemoteNote {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    plaintext: String,
    created: Option<i64>,
    updated: Option<i64>,
    #[serde(default)]
    locked: bool,
}

impl Tool {
    fn new(control: Control) -> Self {
        Self { control }
    }

    fn call(&self, command: &str, args: &[&str], stdin: Option<&str>) -> Result<Value> {
        let (program, argv) = command_line(command, args)?;
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let input = stdin.map(|text| Box::new(Cursor::new(text.to_owned())) as Input);
        let output = process::run(&program, &refs, input, &self.control).with_context(|| {
            format!("Cannot run {} to talk to Notes", program.to_string_lossy())
        })?;
        if !output.status.success() {
            bail!("{}", explain(&output.stderr));
        }
        let text = String::from_utf8(output.stdout.to_vec())
            .context("Notes returned text that is not UTF-8")?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text).with_context(|| {
            let shown: String = text.chars().take(200).collect();
            format!("Cannot understand the reply from Notes: {shown}")
        })
    }
}

fn command_line(command: &str, args: &[&str]) -> Result<(OsString, Vec<String>)> {
    if let Some(path) = std::env::var_os("SENSEI_NOTES_BIN").filter(|path| !path.is_empty()) {
        let mut argv = vec![command.to_string()];
        argv.extend(args.iter().copied().map(str::to_string));
        return Ok((path, argv));
    }
    if cfg!(target_os = "macos") {
        let mut argv = vec![
            "-l".into(),
            "JavaScript".into(),
            "-e".into(),
            SCRIPT.into(),
            "--".into(),
            command.into(),
        ];
        argv.extend(args.iter().copied().map(str::to_string));
        return Ok(("osascript".into(), argv));
    }
    bail!("Notes is available on macOS. Sensei does not keep its own copy of a note.")
}

fn explain(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if text.is_empty() {
        return "Notes did not answer".into();
    }
    if lower.contains("not authorized") || lower.contains("apple event") || text.contains("-1743") {
        return format!("Sensei is not allowed to control Notes. {AUTOMATION}");
    }
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(text)
        .trim()
        .to_string()
}

fn instant(millis: Option<i64>) -> Option<DateTime<Utc>> {
    millis.and_then(DateTime::from_timestamp_millis)
}

fn summary(note: RemoteNote) -> Summary {
    Summary {
        id: note.id,
        title: note.title,
        created: instant(note.created),
        updated: instant(note.updated),
        locked: note.locked,
    }
}

fn payload(title: &str, markdown: &str) -> Result<String> {
    let title = title.trim();
    html::validate(title, markdown)?;
    Ok(json!({
        "title": title,
        "html": html::document(title, markdown),
        // The Notes script stores `html`. A stand-in for Notes also receives
        // the markdown so a test can give back the plaintext Notes would.
        "markdown": markdown,
    })
    .to_string())
}

impl AppleNotes {
    fn open(tool: Tool, settings: &Settings) -> Result<Self> {
        let account = settings
            .get("account")
            .filter(|account| !account.is_empty())
            .context("This connection has no Notes account. Run `sensei notes setup`")?
            .clone();
        let folder = settings
            .get("folder")
            .filter(|folder| !folder.is_empty())
            .context("This connection has no Notes folder. Run `sensei notes setup`")?
            .clone();
        Ok(Self {
            tool,
            account,
            folder,
        })
    }

    fn write(&self, command: &str, args: &[&str], title: &str, markdown: &str) -> Result<Summary> {
        let body = payload(title, markdown)?;
        let note: RemoteNote =
            serde_json::from_value(self.tool.call(command, args, Some(&body))?)
                .context("Cannot understand the note Notes returned")?;
        Ok(summary(note))
    }
}

fn setup(ui: &mut dyn SetupUi, preset: &Preset, tool: &Tool) -> Result<Settings> {
    let accounts: Vec<Account> = serde_json::from_value(tool.call("accounts", &[], None)?)
        .context("Cannot understand the accounts Notes returned")?;
    ensure!(
        !accounts.is_empty(),
        "Notes has no accounts. Open Notes, turn on an account, and try again."
    );
    let names: Vec<String> = accounts.into_iter().map(|account| account.name).collect();
    let account = match &preset.account {
        Some(name) => {
            ensure!(
                names.iter().any(|account| account == name),
                "No Notes account named {name:?}; available: {}",
                names.join(", ")
            );
            name.clone()
        }
        None if names.len() == 1 => {
            ui.info(&format!("Using the only Notes account, {:?}.", names[0]));
            names[0].clone()
        }
        None => {
            let index = ui.choose("Select a Notes account", &names)?;
            names[index].clone()
        }
    };
    let ensured: Ensured =
        serde_json::from_value(tool.call("ensure", &[&account, FOLDER], None)?)
            .context("Cannot understand the folder Notes returned")?;
    let message = if ensured.created {
        format!("Created a folder named {FOLDER:?} in {account:?}.")
    } else {
        format!("Using the existing folder {FOLDER:?} in {account:?}.")
    };
    ui.info(&format!(
        "{message} Sensei shows only the notes in that folder."
    ));
    Ok(Settings::from([
        ("account".into(), account),
        ("folder".into(), FOLDER.into()),
    ]))
}

impl Provider for AppleNotes {
    fn status(&self, report: &mut dyn FnMut(Check)) {
        let value = match self
            .tool
            .call("status", &[&self.account, &self.folder], None)
        {
            Ok(value) => value,
            Err(error) => return report(Check::failed("Notes", format!("{error:#}"), None)),
        };
        let status = match serde_json::from_value::<Status>(value) {
            Ok(status) => status,
            Err(error) => return report(Check::failed("Notes", error.to_string(), None)),
        };
        if !status.account {
            return report(Check::failed(
                "Account",
                format!("No Notes account named {:?}", self.account),
                Some("run `sensei notes setup` again".into()),
            ));
        }
        report(Check::ok("Account", format!("{:?}", self.account)));
        if !status.folder {
            return report(Check::failed(
                "Folder",
                format!("No folder named {:?}", self.folder),
                Some("run `sensei notes setup` to create it".into()),
            ));
        }
        let notes = if status.count == 1 { "note" } else { "notes" };
        report(Check::ok(
            "Folder",
            format!("{:?} · {} {notes}", self.folder, status.count),
        ));
    }

    fn list(&self) -> Result<Vec<Summary>> {
        let notes: Vec<RemoteNote> = serde_json::from_value(self.tool.call(
            "list",
            &[&self.account, &self.folder],
            None,
        )?)
        .context("Cannot understand the notes Notes returned")?;
        Ok(notes.into_iter().map(summary).collect())
    }

    fn read(&self, id: &str) -> Result<Note> {
        let note: RemoteNote = serde_json::from_value(self.tool.call(
            "read",
            &[id, &self.account, &self.folder],
            None,
        )?)
        .context("Cannot understand the note Notes returned")?;
        ensure!(!note.locked, "This note is locked in Notes");
        let title = note.title.clone();
        let markdown = html::markdown(&title, &note.plaintext);
        Ok(Note {
            summary: summary(note),
            markdown,
        })
    }

    fn create(&self, title: &str, markdown: &str) -> Result<Summary> {
        self.write("create", &[&self.account, &self.folder], title, markdown)
    }

    fn update(
        &self,
        id: &str,
        updated: Option<DateTime<Utc>>,
        title: &str,
        markdown: &str,
    ) -> Result<()> {
        let current = self.read(id)?;
        ensure!(
            current.summary.updated == updated,
            "This note changed in Notes. Open it again before saving."
        );
        self.write(
            "update",
            &[id, &self.account, &self.folder],
            title,
            markdown,
        )?;
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.tool
            .call("delete", &[id, &self.account, &self.folder], None)?;
        Ok(())
    }

    fn show(&self, id: &str) -> Result<()> {
        self.tool
            .call("show", &[id, &self.account, &self.folder], None)?;
        Ok(())
    }
}

/// JavaScript for Automation. `run` receives the command and its arguments;
/// create and update also read a JSON object from standard input.
const SCRIPT: &str = r#"
function run(argv) {
  var Notes = Application('Notes')
  var result = handle(Notes, argv[0], argv.slice(1))
  return result == null ? '' : JSON.stringify(result)
}

function handle(Notes, command, args) {
  if (command === 'accounts') return listAccounts(Notes)
  if (command === 'ensure') return ensureFolder(Notes, args[0], args[1])
  if (command === 'status') return status(Notes, args[0], args[1])
  if (command === 'list') return listNotes(Notes, args[0], args[1])
  if (command === 'read') return readNote(Notes, args[0], args[1], args[2])
  if (command === 'create') return createNote(Notes, args[0], args[1])
  if (command === 'update') return updateNote(Notes, args[0], args[1], args[2])
  if (command === 'delete') {
    Notes.delete(managedNote(Notes, args[0], args[1], args[2]))
    return {}
  }
  if (command === 'show') {
    var note = managedNote(Notes, args[0], args[1], args[2])
    Notes.activate()
    Notes.show(note)
    return {}
  }
  throw new Error('Unknown command ' + command)
}

function listAccounts(Notes) {
  var accounts = Notes.accounts
  var out = []
  for (var i = 0; i < accounts.length; i++) {
    out.push({name: accounts[i].name(), id: accounts[i].id()})
  }
  return out
}

function accountNamed(Notes, name) {
  var accounts = Notes.accounts
  for (var i = 0; i < accounts.length; i++) {
    if (accounts[i].name() === name) return accounts[i]
  }
  throw new Error('No Notes account named ' + JSON.stringify(name))
}

function folderNamed(account, name) {
  var folders = account.folders
  for (var i = 0; i < folders.length; i++) {
    if (folders[i].name() === name) return folders[i]
  }
  return null
}

function requireFolder(account, name) {
  var folder = folderNamed(account, name)
  if (!folder) {
    throw new Error('No folder named ' + JSON.stringify(name) + '. Run sensei notes setup.')
  }
  return folder
}

function ensureFolder(Notes, accountName, folderName) {
  var account = accountNamed(Notes, accountName)
  var existing = folderNamed(account, folderName)
  if (existing) return {id: existing.id(), created: false}
  var folder = Notes.Folder({name: folderName})
  account.folders.push(folder)
  return {id: folder.id(), created: true}
}

function status(Notes, accountName, folderName) {
  var accounts = Notes.accounts
  var account = null
  for (var i = 0; i < accounts.length; i++) {
    if (accounts[i].name() === accountName) account = accounts[i]
  }
  if (!account) return {account: false, folder: false, count: 0}
  var folder = folderNamed(account, folderName)
  if (!folder) return {account: true, folder: false, count: 0}
  return {account: true, folder: true, count: folder.notes.length}
}

function listNotes(Notes, accountName, folderName) {
  var folder = requireFolder(accountNamed(Notes, accountName), folderName)
  var notes = folder.notes
  var out = []
  for (var i = 0; i < notes.length; i++) out.push(describe(notes[i], false))
  return out
}

function readNote(Notes, id, accountName, folderName) {
  var note = managedNote(Notes, id, accountName, folderName)
  if (note.passwordProtected()) throw new Error('This note is locked in Notes')
  return describe(note, true)
}

function createNote(Notes, accountName, folderName) {
  var folder = requireFolder(accountNamed(Notes, accountName), folderName)
  var body = payload()
  var note = Notes.Note({name: body.title, body: body.html})
  folder.notes.push(note)
  note.name = body.title
  note.body = body.html
  return describe(note, false)
}

function updateNote(Notes, id, accountName, folderName) {
  var note = managedNote(Notes, id, accountName, folderName)
  if (note.passwordProtected()) throw new Error('This note is locked in Notes')
  var body = payload()
  note.name = body.title
  note.body = body.html
  return describe(note, false)
}

function noteById(Notes, id) {
  try {
    var note = Notes.notes.byId(id)
    note.id()
    return note
  } catch (error) {
    throw new Error('No note with that id')
  }
}

function managedNote(Notes, id, accountName, folderName) {
  var note = noteById(Notes, id)
  var folder = note.container()
  var owner = folder.container()
  if (folder.name() !== folderName || owner.name() !== accountName) {
    throw new Error('That note is not in the managed folder')
  }
  return note
}

function describe(note, withText) {
  var result = {
    id: note.id(),
    title: note.name() || '',
    created: stamp(note.creationDate()),
    updated: stamp(note.modificationDate()),
    locked: !!note.passwordProtected()
  }
  if (withText) result.plaintext = note.plaintext() || ''
  return result
}

function stamp(value) {
  if (value == null) return null
  try {
    if (typeof value.getTime === 'function') {
      var ms = value.getTime()
      return isFinite(ms) ? ms : null
    }
  } catch (error) {}
  try {
    var seconds = Number(value.timeIntervalSince1970())
    return isFinite(seconds) ? Math.round(seconds * 1000) : null
  } catch (error) {
    return null
  }
}

function payload() {
  var data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile
  var text = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding))
  if (text == null || text === '') throw new Error('Missing note content')
  return JSON.parse(text)
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_a_missing_automation_permission() {
        let stderr = b"execution error: Not authorized to send Apple events to Notes. (-1743)";
        let message = explain(stderr);
        assert!(message.contains("Automation"), "{message}");
    }

    #[test]
    fn the_script_covers_every_command() {
        for command in [
            "accounts", "ensure", "status", "list", "read", "create", "update", "delete", "show",
        ] {
            assert!(SCRIPT.contains(&format!("'{command}'")), "{command}");
        }
    }
}
