use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

#[test]
fn stdio_server_lists_memory_tools_without_loading_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_sensei"))
        .arg("mcp")
        .env("SENSEI_CATALOG", dir.path().join("sensei.db"))
        .env("FASTEMBED_CACHE_DIR", dir.path().join("models"))
        .env_remove("HF_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());

    let mut send = |message: Value| writeln!(input, "{message}").unwrap();
    let mut receive = || {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "sensei-test", "version": "1" }
        }
    }));
    let initialized = receive();
    assert_eq!(initialized["result"]["serverInfo"]["name"], "sensei");
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let listed = receive();
    let mut tool_names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    tool_names.sort_unstable();
    assert_eq!(
        tool_names,
        [
            "knowledge_search",
            "memory_add",
            "memory_delete",
            "memory_search",
            "memory_update"
        ]
    );

    send(json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": { "name": "memory_add", "arguments": { "text": "   " } }
    }));
    let invalid = receive();
    assert_eq!(invalid["result"]["isError"], true);
    assert!(!dir.path().join("models").exists());
    drop(input);
    assert!(server.wait().unwrap().success());
}
