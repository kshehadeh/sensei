//! A stand-in for the Notes app used by `tests/notes.rs`.
//!
//! The library is `notes.json` beside the executable, and every call's
//! arguments are appended to `calls.log` there. It speaks the same commands
//! Sensei sends to Notes, and returns the plaintext Notes would report for a
//! note Sensei wrote.

use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn beside(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn run(args: Vec<String>) -> Result<String> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(beside("calls.log"))
        .and_then(|mut log| writeln_log(&mut log, &args))
        .map_err(|error| error.to_string())?;
    let mut library = Library::load()?;
    let command = args.first().map(String::as_str).unwrap_or("");
    let reply = match command {
        "accounts" => {
            expect(&args, 1)?;
            library.accounts()
        }
        "ensure" => {
            expect(&args, 3)?;
            library.ensure(&args[1], &args[2])
        }
        "status" => {
            expect(&args, 3)?;
            library.status(&args[1], &args[2])
        }
        "list" => {
            expect(&args, 3)?;
            library.list(&args[1], &args[2])
        }
        "read" => {
            expect(&args, 4)?;
            library.read(&args[1], &args[2], &args[3])
        }
        "create" => {
            expect(&args, 3)?;
            library.create(&args[1], &args[2], &stdin()?)
        }
        "update" => {
            expect(&args, 4)?;
            library.update(&args[1], &args[2], &args[3], &stdin()?)
        }
        "delete" => {
            expect(&args, 4)?;
            library.delete(&args[1], &args[2], &args[3])
        }
        "show" => {
            expect(&args, 4)?;
            library.show(&args[1], &args[2], &args[3])
        }
        _ => return Err(format!("unknown command {command:?}")),
    }?;
    library.save()?;
    Ok(reply)
}

fn writeln_log(log: &mut impl io::Write, args: &[String]) -> io::Result<()> {
    writeln!(log, "{}", json!(args))
}

fn expect(args: &[String], count: usize) -> Result<()> {
    if args.len() == count {
        Ok(())
    } else {
        Err(format!("expected {count} arguments, got {}", args.len()))
    }
}

fn stdin() -> Result<Value> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(&text).map_err(|error| format!("cannot parse note content: {error}"))
}

struct Library {
    value: Value,
}

impl Library {
    fn load() -> Result<Self> {
        let data = fs::read(beside("notes.json")).map_err(|error| error.to_string())?;
        let value = serde_json::from_slice(&data).map_err(|error| error.to_string())?;
        Ok(Self { value })
    }

    fn save(&self) -> Result<()> {
        fs::write(beside("notes.json"), self.value.to_string()).map_err(|error| error.to_string())
    }

    fn accounts(&self) -> Result<String> {
        Ok(self.value["accounts"].to_string())
    }

    fn account<'a>(&'a self, name: &str) -> Result<&'a Value> {
        self.value["accounts"]
            .as_array()
            .and_then(|accounts| {
                accounts
                    .iter()
                    .find(|account| account["name"].as_str() == Some(name))
            })
            .ok_or_else(|| format!("No Notes account named {name:?}"))
    }

    fn folder(&self, account: &str, name: &str) -> Option<usize> {
        self.value["folders"].as_array()?.iter().position(|folder| {
            folder["account"].as_str() == Some(account) && folder["name"].as_str() == Some(name)
        })
    }

    fn ensure(&mut self, account: &str, name: &str) -> Result<String> {
        self.account(account)?;
        if self.folder(account, name).is_some() {
            return Ok(json!({"id": format!("{account}/{name}"), "created": false}).to_string());
        }
        self.value["folders"]
            .as_array_mut()
            .ok_or("folders missing")?
            .push(json!({"id": format!("{account}/{name}"), "account": account, "name": name}));
        Ok(json!({"id": format!("{account}/{name}"), "created": true}).to_string())
    }

    fn status(&self, account: &str, folder: &str) -> Result<String> {
        let known = self.value["accounts"].as_array().is_some_and(|accounts| {
            accounts
                .iter()
                .any(|item| item["name"].as_str() == Some(account))
        });
        if !known {
            return Ok(json!({"account": false, "folder": false, "count": 0}).to_string());
        }
        if self.folder(account, folder).is_none() {
            return Ok(json!({"account": true, "folder": false, "count": 0}).to_string());
        }
        let count = self.notes_in(account, folder).len();
        Ok(json!({"account": true, "folder": true, "count": count}).to_string())
    }

    fn notes_in(&self, account: &str, folder: &str) -> Vec<&Value> {
        self.value["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|note| {
                note["account"].as_str() == Some(account) && note["folder"].as_str() == Some(folder)
            })
            .collect()
    }

    fn list(&self, account: &str, folder: &str) -> Result<String> {
        self.account(account)?;
        if self.folder(account, folder).is_none() {
            return Err(format!(
                "No folder named {folder:?}. Run sensei notes setup."
            ));
        }
        let notes: Vec<Value> = self
            .notes_in(account, folder)
            .into_iter()
            .map(describe)
            .collect();
        Ok(json!(notes).to_string())
    }

    fn position(&self, id: &str) -> Result<usize> {
        self.value["notes"]
            .as_array()
            .and_then(|notes| {
                notes
                    .iter()
                    .position(|note| note["id"].as_str() == Some(id))
            })
            .ok_or_else(|| "No note with that id".into())
    }

    fn read(&self, id: &str, account: &str, folder: &str) -> Result<String> {
        let index = self.managed(id, account, folder)?;
        let note = &self.value["notes"][index];
        if note["locked"].as_bool() == Some(true) {
            return Err("This note is locked in Notes".into());
        }
        let title = note["title"].as_str().unwrap_or("");
        let markdown = note["markdown"].as_str().unwrap_or("");
        let mut described = describe(note);
        described["plaintext"] = json!(format!("{title}\n\n{markdown}"));
        Ok(described.to_string())
    }

    fn create(&mut self, account: &str, folder: &str, body: &Value) -> Result<String> {
        self.account(account)?;
        if self.folder(account, folder).is_none() {
            return Err(format!(
                "No folder named {folder:?}. Run sensei notes setup."
            ));
        }
        let (title, markdown) = content(body)?;
        let next = self.value["next"].as_u64().unwrap_or(1);
        let id = format!("n{next}");
        let stamp = self.tick();
        let note = json!({
            "id": id,
            "account": account,
            "folder": folder,
            "title": title,
            "markdown": markdown,
            "created": stamp,
            "updated": stamp,
            "locked": false,
        });
        let described = describe(&note);
        self.value["notes"]
            .as_array_mut()
            .ok_or("notes missing")?
            .push(note);
        self.value["next"] = json!(next + 1);
        Ok(described.to_string())
    }

    fn update(&mut self, id: &str, account: &str, folder: &str, body: &Value) -> Result<String> {
        let index = self.managed(id, account, folder)?;
        if self.value["notes"][index]["locked"].as_bool() == Some(true) {
            return Err("This note is locked in Notes".into());
        }
        let (title, markdown) = content(body)?;
        let stamp = self.tick();
        self.value["notes"][index]["title"] = json!(title);
        self.value["notes"][index]["markdown"] = json!(markdown);
        self.value["notes"][index]["updated"] = json!(stamp);
        Ok(describe(&self.value["notes"][index]).to_string())
    }

    fn delete(&mut self, id: &str, account: &str, folder: &str) -> Result<String> {
        let index = self.managed(id, account, folder)?;
        self.value["notes"]
            .as_array_mut()
            .ok_or("notes missing")?
            .remove(index);
        Ok("{}".into())
    }

    fn show(&self, id: &str, account: &str, folder: &str) -> Result<String> {
        self.managed(id, account, folder)?;
        Ok("{}".into())
    }

    fn managed(&self, id: &str, account: &str, folder: &str) -> Result<usize> {
        let index = self.position(id)?;
        let note = &self.value["notes"][index];
        if note["account"].as_str() != Some(account) || note["folder"].as_str() != Some(folder) {
            return Err("That note is not in the managed folder".into());
        }
        Ok(index)
    }

    fn tick(&mut self) -> i64 {
        let clock = self.value["clock"].as_i64().unwrap_or(1_700_000_000_000);
        self.value["clock"] = json!(clock + 60_000);
        clock
    }
}

fn content(body: &Value) -> Result<(String, String)> {
    let title = body["title"].as_str().ok_or("missing title")?.to_string();
    let markdown = body["markdown"]
        .as_str()
        .ok_or("missing markdown")?
        .to_string();
    let html = body["html"].as_str().unwrap_or("");
    if !html.starts_with("<html><body>") || !html.contains("</body></html>") {
        return Err("missing html document".into());
    }
    Ok((title, markdown))
}

fn describe(note: &Value) -> Value {
    json!({
        "id": note["id"],
        "title": note["title"],
        "created": note["created"],
        "updated": note["updated"],
        "locked": note["locked"].as_bool().unwrap_or(false),
    })
}
