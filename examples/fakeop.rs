//! A stand-in for the 1Password CLI used by `tests/secrets.rs`. It is an
//! example only so that Cargo builds it for tests without installing it.
//!
//! The vault is `vault.json` beside the executable, and every call's arguments
//! are appended to `calls.log` there. Commands and flags that Sensei is not
//! expected to use are rejected, so mistakes fail tests.

use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, String>;

const BOOLEAN: &[&str] = &["--version", "--reveal", "--share-link", "--force"];
const ALLOWED: &[(&str, &[&str])] = &[
    ("whoami", &[]),
    ("account list", &[]),
    ("vault list", &[]),
    ("vault get", &[]),
    ("item list", &["--vault"]),
    ("item get", &["--vault", "--reveal", "--share-link"]),
    ("item delete", &["--vault"]),
    ("item create", &[]),
    ("item edit", &["--vault", "--tags", "--title"]),
    (
        "document create",
        &["--vault", "--title", "--file-name", "--tags"],
    ),
    (
        "document edit",
        &["--vault", "--title", "--file-name", "--tags"],
    ),
    (
        "document get",
        &["--vault", "--out-file", "--file-mode", "--force"],
    ),
];

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("[ERROR] 2026/01/02 03:04:05 {message}");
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
        .and_then(|mut log| writeln!(log, "{}", json!(args)))
        .map_err(|error| error.to_string())?;
    let (words, flags) = parse(args)?;
    if flags.contains_key("--version") && words.is_empty() {
        return Ok("2.42.0\n".into());
    }
    let word = |index: usize| words.get(index).map_or("", String::as_str);
    let command = match word(0) {
        "whoami" => "whoami".into(),
        first => format!("{first} {}", word(1)),
    };
    let allowed = ALLOWED
        .iter()
        .find(|(name, _)| *name == command)
        .ok_or_else(|| format!("unknown command {command:?}"))?
        .1;
    for flag in flags.keys() {
        if !["--account", "--format"].contains(&flag.as_str()) && !allowed.contains(&flag.as_str())
        {
            return Err(format!("unknown flag: {flag} for {command}"));
        }
    }
    if std::env::var_os("FAKEOP_SIGNED_OUT").is_some() && command != "account list" {
        return Err("account is not signed in".into());
    }
    if std::env::var_os("FAKEOP_WAIT").is_some() {
        // Long enough to look like an approval prompt, but not left behind.
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    let flag = |name: &str| flags.get(name).map(String::as_str);

    let path = beside("vault.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
        .map_err(|error| error.to_string())?;
    if let Some(account) = flag("--account") {
        let known = state["accounts"].as_array().unwrap().iter().any(|known| {
            ["account_uuid", "url", "email"]
                .iter()
                .any(|key| known[key] == account)
        });
        if !known {
            return Err(format!("no account found for filter {account:?}"));
        }
    }
    let vault = |state: &Value, wanted: &str| -> Result<Value> {
        state["vaults"]
            .as_array()
            .unwrap()
            .iter()
            .find(|vault| vault["id"] == wanted || vault["name"] == wanted)
            .cloned()
            .ok_or_else(|| format!("{wanted:?} isn't a vault in this account"))
    };
    // Position of the item named by the third word, within --vault.
    let find = |state: &Value| -> Result<usize> {
        let vault = vault(state, flag("--vault").unwrap_or_default())?["id"].clone();
        state["items"]
            .as_array()
            .unwrap()
            .iter()
            .position(|item| item["vault"] == vault && item["id"] == word(2))
            .ok_or_else(|| format!("{:?} isn't an item in the vault", word(2)))
    };
    let emit = |value: &Value| Ok(format!("{value}\n"));
    let split = |tags: &str| -> Value {
        tags.split(',')
            .filter(|tag| !tag.is_empty())
            .collect::<Vec<_>>()
            .into()
    };
    let save = |state: &Value| fs::write(&path, state.to_string()).map_err(|e| e.to_string());
    let add = |state: &mut Value, mut item: Value| -> Result<String> {
        let items = state["items"].as_array_mut().unwrap();
        let id = format!("new{}", items.len() + 1);
        item["id"] = json!(id);
        item["updated_at"] = json!("2026-02-03T04:05:06Z");
        items.push(item);
        save(state)?;
        Ok(id)
    };
    let public = |item: &Value| {
        let mut item = item.clone();
        item.as_object_mut().unwrap().remove("content");
        item
    };

    match command.as_str() {
        "whoami" => emit(&state["accounts"][0]),
        "account list" => emit(&state["accounts"]),
        "vault list" => emit(&state["vaults"]),
        "vault get" => emit(&vault(&state, word(2))?),
        "item list" => {
            let vault = vault(&state, flag("--vault").unwrap_or_default())?["id"].clone();
            let items: Vec<Value> = state["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["vault"] == vault)
                .map(|item| {
                    let mut item = public(item);
                    item.as_object_mut().unwrap().remove("fields");
                    item
                })
                .collect();
            emit(&items.into())
        }
        "item get" => {
            let index = find(&state)?;
            let item = &state["items"][index];
            if flags.contains_key("--share-link") {
                let id = item["id"].as_str().unwrap();
                return Ok(format!("https://start.1password.com/open/i?i={id}\n"));
            }
            let mut item = public(item);
            if !flags.contains_key("--reveal") {
                for field in item["fields"].as_array_mut().into_iter().flatten() {
                    if field["type"] == "CONCEALED" {
                        field.as_object_mut().unwrap().remove("value");
                    }
                }
            }
            if let Some(name) = item.get("file_name").cloned() {
                item["files"] = json!([{ "id": "file", "name": name }]);
            }
            emit(&item)
        }
        "item delete" => {
            let index = find(&state)?;
            state["items"].as_array_mut().unwrap().remove(index);
            save(&state)?;
            Ok(String::new())
        }
        "item create" => {
            let mut item: Value =
                serde_json::from_slice(&piped(word(2))?).map_err(|e| e.to_string())?;
            let vault = vault(&state, item["vault"]["id"].as_str().unwrap_or_default())?;
            item["vault"] = vault["id"].clone();
            let id = add(&mut state, item)?;
            emit(&json!({ "id": id }))
        }
        "item edit" => {
            let index = find(&state)?;
            let mut input = vec![];
            io::stdin()
                .read_to_end(&mut input)
                .map_err(|error| error.to_string())?;
            if !input.is_empty() {
                let template: Value =
                    serde_json::from_slice(&input).map_err(|error| error.to_string())?;
                for key in ["title", "tags", "fields"] {
                    state["items"][index][key] = template[key].clone();
                }
            }
            let item = &mut state["items"][index];
            if let Some(assignment) = words.get(3) {
                let text = assignment
                    .strip_prefix("Description[text]=")
                    .ok_or("unsupported assignment")?;
                if !item["fields"].is_array() {
                    item["fields"] = json!([]);
                }
                let fields = item["fields"].as_array_mut().unwrap();
                fields.retain(|field| field["label"] != "Description");
                fields.push(
                    json!({ "id": "d", "type": "STRING", "label": "Description", "value": text }),
                );
            }
            if let Some(title) = flag("--title") {
                item["title"] = json!(title);
            }
            if let Some(tags) = flag("--tags") {
                item["tags"] = split(tags);
            }
            save(&state)?;
            Ok(String::new())
        }
        "document create" | "document edit" => {
            let create = command == "document create";
            let content = piped(word(if create { 2 } else { 3 }))?;
            let vault = vault(&state, flag("--vault").unwrap_or_default())?;
            let document = json!({
                "title": flag("--title"),
                "file_name": flag("--file-name"),
                "tags": split(flag("--tags").unwrap_or_default()),
                "category": "DOCUMENT",
                "vault": vault["id"],
                "content": content,
            });
            if create {
                let id = add(&mut state, document)?;
                return emit(&json!({ "uuid": id }));
            }
            let index = find(&state)?;
            for (key, value) in document.as_object().unwrap() {
                state["items"][index][key] = value.clone();
            }
            save(&state)?;
            Ok(String::new())
        }
        "document get" => {
            let index = find(&state)?;
            if std::env::var_os("FAKEOP_WAIT_DOWNLOAD").is_some() {
                // Leave a partial file behind, like an interrupted download.
                let partial = flag("--out-file").ok_or("missing --out-file")?;
                fs::write(partial, "partial").map_err(|error| error.to_string())?;
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            let content: Vec<u8> = state["items"][index]["content"]
                .as_array()
                .ok_or("item is not a document")?
                .iter()
                .map(|byte| byte.as_u64().unwrap() as u8)
                .collect();
            if flag("--file-mode") != Some("0600") {
                return Err("expected a private file mode".into());
            }
            fs::write(flag("--out-file").ok_or("missing --out-file")?, content)
                .map_err(|error| error.to_string())?;
            Ok(String::new())
        }
        _ => Err("unhandled command".into()),
    }
}

fn parse(args: Vec<String>) -> Result<(Vec<String>, HashMap<String, String>)> {
    let (mut words, mut flags) = (vec![], HashMap::new());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "-" || !arg.starts_with('-') {
            words.push(arg);
        } else if BOOLEAN.contains(&arg.as_str()) {
            flags.insert(arg, String::new());
        } else {
            let value = args
                .next()
                .ok_or_else(|| format!("flag needs an argument: {arg}"))?;
            flags.insert(arg, value);
        }
    }
    Ok((words, flags))
}

/// Read content from stdin. Like the real tool, refuse a regular file.
fn piped(marker: &str) -> Result<Vec<u8>> {
    if marker != "-" {
        return Err("expected '-' to read from stdin".into());
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let stdin = io::stdin().as_fd().try_clone_to_owned();
        let file = fs::File::from(stdin.map_err(|error| error.to_string())?);
        if file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            return Err("expected data on stdin but none found".into());
        }
    }
    let mut content = vec![];
    io::stdin()
        .read_to_end(&mut content)
        .map_err(|error| error.to_string())?;
    Ok(content)
}
