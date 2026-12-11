//! A stand-in for a coding agent used by `tests/agent.rs`. It is an example
//! only so that Cargo builds it for tests without installing it.
//!
//! The first argument chooses how it behaves. Like real agents, it asks for
//! things Sensei must turn down, and prints text that is not a message.

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn send(mut message: Value) {
    message["jsonrpc"] = json!("2.0");
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{message}").unwrap();
    stdout.flush().unwrap();
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    eprintln!("starting in {mode} mode");
    if mode == "crash" {
        eprintln!("sign in first");
        std::process::exit(1);
    }
    println!("not a message");
    let mut lines = io::stdin().lock().lines().map(|line| {
        let line = line.unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    });
    let mut read = move || lines.next().unwrap_or_else(|| std::process::exit(0));
    loop {
        let message = read();
        let id = message["id"].clone();
        match message["method"].as_str() {
            Some("initialize") => {
                let version = if mode == "version" { 99 } else { 1 };
                send(json!({ "id": id, "result": { "protocolVersion": version } }));
            }
            Some("session/new") if mode == "login" => {
                let error = json!({ "code": -32000, "message": "Authentication required" });
                send(json!({ "id": id, "error": error }));
            }
            Some("session/new") => {
                assert!(message["params"]["cwd"].as_str().is_some());
                send(json!({ "id": id, "result": { "sessionId": "s1" } }));
            }
            Some("session/prompt") if mode == "hang" => {}
            Some("session/prompt") => {
                assert_eq!(message["params"]["sessionId"], "s1");
                let prompt = message["params"]["prompt"][0]["text"].as_str().unwrap();
                let answer = answer(&mode, prompt, &mut read);
                for part in ["thought", "message"] {
                    let text = if part == "message" { &answer } else { "hm" };
                    send(json!({ "method": "session/update", "params": { "update": {
                        "sessionUpdate": format!("agent_{part}_chunk"),
                        "content": { "type": "text", "text": text },
                    }}}));
                }
                let reason = if mode == "refuse" {
                    "refusal"
                } else {
                    "end_turn"
                };
                send(json!({ "id": id, "result": { "stopReason": reason } }));
            }
            _ => {}
        }
    }
}

fn answer(mode: &str, prompt: &str, read: &mut impl FnMut() -> Value) -> String {
    match mode {
        // Report what the agent can reach, and how its requests are answered.
        "probe" => {
            send(json!({ "id": "a", "method": "fs/read_text_file", "params": {} }));
            let read_file = read();
            let options = json!([
                { "optionId": "yes", "kind": "allow_once" },
                { "optionId": "no", "kind": "reject_once" },
            ]);
            let params = json!({ "options": options });
            send(json!({ "id": 7, "method": "session/request_permission", "params": params }));
            let permission = read();
            let files = std::fs::read_dir(".").unwrap().count();
            let secret = std::env::var("OP_SERVICE_ACCOUNT_TOKEN").is_ok()
                || std::env::var("SENSEI_CATALOG_KEY").is_ok();
            json!({
                "fileError": read_file["error"]["code"],
                "fileId": read_file["id"],
                "permission": permission["result"]["outcome"]["optionId"],
                "files": files,
                "secret": secret,
                "prompt": prompt,
            })
            .to_string()
        }
        // Suggest a name for each item described in the prompt.
        "rename" => {
            let names: Vec<Value> = prompt
                .lines()
                .filter_map(|line| line.trim().strip_prefix("\"key\": \"")?.strip_suffix("\","))
                .map(|key| json!({ "key": key, "name": format!("renamed-{key}") }))
                .collect();
            format!("Here:\n```json\n{}\n```", json!({ "renames": names }))
        }
        _ => "hello".into(),
    }
}
