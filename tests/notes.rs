//! End-to-end tests of `sensei notes` against a local stand-in for the Notion API.

use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

#[derive(Clone)]
struct Page {
    title: String,
    markdown: String,
    edited: String,
    source: String,
    trash: bool,
}

struct Library {
    pages: HashMap<String, Page>,
    next: u64,
    clock: u64,
    /// The next page read reports a newer edit time than the list does.
    conflict: bool,
    /// The next markdown read reports that the page was cut off.
    truncated: bool,
    /// The next markdown read reports blocks that cannot be rewritten.
    unknown: bool,
    /// The next markdown write is rejected and changes nothing.
    reject_markdown: bool,
    /// When set, search returns a page the integration can use.
    shared: bool,
    /// How many databases setup has created.
    databases: u64,
}

struct World {
    dir: tempfile::TempDir,
    url: String,
}

struct Output {
    stdout: String,
    stderr: String,
    ok: bool,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let library = Arc::new(Mutex::new(Library {
            pages: HashMap::from([(
                "personal".into(),
                Page {
                    title: "Personal".into(),
                    markdown: "not managed".into(),
                    edited: "2026-01-01T00:00:00.000Z".into(),
                    source: "other".into(),
                    trash: false,
                },
            )]),
            next: 1,
            clock: 1,
            conflict: false,
            truncated: false,
            unknown: false,
            reject_markdown: false,
            shared: false,
            databases: 0,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = handle(stream, &library);
            }
        });
        Self {
            dir,
            url: format!("http://127.0.0.1:{port}"),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, args: &[&str], input: Option<&str>) -> Output {
        self.run_with(args, input, |_| {})
    }

    fn run_with(
        &self,
        args: &[&str],
        input: Option<&str>,
        adjust: impl FnOnce(&mut Command),
    ) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sensei"));
        command
            .arg("notes")
            .args(args)
            .current_dir(self.path("home"))
            .env("HOME", self.path("home"))
            .env("SENSEI_CATALOG", self.path("sensei.db"))
            .env("SENSEI_NOTION_URL", &self.url)
            .env("SENSEI_NOTION_TOKEN", "test-token")
            .env("SENSEI_CONFIG", self.path("config.toml"))
            .env_remove("SENSEI_INTERACTIVE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            command.env("SENSEI_INTERACTIVE", "1");
        }
        adjust(&mut command);
        std::fs::create_dir_all(self.path("home")).unwrap();
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input.unwrap_or_default().as_bytes());
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        Output {
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            ok: output.status.success(),
        }
    }

    fn connection_settings(&self, id: &str) -> std::collections::BTreeMap<String, String> {
        let catalog =
            sensei::catalog::Catalog::open_with_test_key(&self.path("sensei.db")).unwrap();
        let mut stored = catalog.read_connections("notes").unwrap();
        stored.connections.remove(id).unwrap().settings
    }

    fn expect(&self, args: &[&str], input: Option<&str>) -> Output {
        let output = self.run(args, input);
        assert!(
            output.ok,
            "{args:?}\nstdout:\n{}\nstderr:\n{}",
            output.stdout, output.stderr
        );
        output
    }

    fn share(&self) {
        let mut stream =
            std::net::TcpStream::connect(self.url.trim_start_matches("http://")).unwrap();
        stream
            .write_all(
                b"POST /test/share HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        assert!(text.contains("200"), "{text}");
    }

    fn databases(&self) -> u64 {
        let mut stream =
            std::net::TcpStream::connect(self.url.trim_start_matches("http://")).unwrap();
        stream
            .write_all(
                b"GET /test/databases HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
        serde_json::from_str::<Value>(body).unwrap()["count"]
            .as_u64()
            .unwrap()
    }

    fn page(&self, id: &str) -> Value {
        let mut stream =
            std::net::TcpStream::connect(self.url.trim_start_matches("http://")).unwrap();
        let request = format!(
            "GET /test/pages/{id} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
        serde_json::from_str(body).unwrap()
    }
}

fn handle(mut stream: std::net::TcpStream, library: &Arc<Mutex<Library>>) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 2048];
    let header_end = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let length = head
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let request = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let body = &buffer[header_end..header_end + length.min(buffer.len() - header_end)];
    let mut lines = request.lines();
    let mut parts = lines.next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let authorized = request.to_ascii_lowercase().contains("bearer test-token");
    let (status, payload) = respond(method, target, body, authorized, library);
    let bytes = payload.to_string();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bytes}",
        bytes.len()
    )
}

fn respond(
    method: &str,
    target: &str,
    body: &[u8],
    authorized: bool,
    library: &Arc<Mutex<Library>>,
) -> (u16, Value) {
    let path = target.split('?').next().unwrap_or(target);
    if path == "/test/conflict" {
        library.lock().unwrap().conflict = true;
        return (200, json!({"ok": true}));
    }
    if path == "/test/truncate" {
        library.lock().unwrap().truncated = true;
        return (200, json!({"ok": true}));
    }
    if path == "/test/unknown" {
        library.lock().unwrap().unknown = true;
        return (200, json!({"ok": true}));
    }
    if path == "/test/share" {
        library.lock().unwrap().shared = true;
        return (200, json!({"ok": true}));
    }
    if path == "/test/databases" {
        return (200, json!({"count": library.lock().unwrap().databases}));
    }
    if path == "/test/reject-markdown" {
        library.lock().unwrap().reject_markdown = true;
        return (200, json!({"ok": true}));
    }
    if let Some(id) = path.strip_prefix("/test/pages/") {
        let library = library.lock().unwrap();
        let Some(page) = library.pages.get(id) else {
            return (404, json!({"message": "missing"}));
        };
        return (
            200,
            json!({"title": page.title, "markdown": page.markdown, "trash": page.trash, "source": page.source}),
        );
    }
    if !authorized {
        return (401, json!({"message": "unauthorized"}));
    }
    let json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let mut library = library.lock().unwrap();
    if method == "POST" && path == "/v1/search" {
        let results = if library.shared {
            json!([{
                "id": "parent-page",
                "properties": {"title": {"title": [{"plain_text": "Notes"}]}}
            }])
        } else {
            json!([])
        };
        return (200, json!({"results": results, "has_more": false}));
    }
    if method == "POST" && path == "/v1/databases" {
        let parent = json["parent"]["page_id"].as_str().unwrap_or("");
        if parent != "parent-page" {
            return (400, json!({"message": "unknown parent"}));
        }
        library.databases += 1;
        return (
            200,
            json!({"id": "db-sensei", "data_sources": [{"id": "ds-sensei"}]}),
        );
    }
    if method == "GET" && path == "/v1/data_sources/ds-sensei" {
        return (200, json!({"id": "ds-sensei"}));
    }
    if method == "POST" && path == "/v1/data_sources/ds-sensei/query" {
        let results: Vec<Value> = library
            .pages
            .iter()
            .filter(|(_, page)| page.source == "ds-sensei" && !page.trash)
            .map(|(id, page)| page_json(id, page))
            .collect();
        return (200, json!({"results": results, "has_more": false}));
    }
    if method == "POST" && path == "/v1/pages" {
        let source = json["parent"]["data_source_id"].as_str().unwrap_or("");
        if source != "ds-sensei" {
            return (400, json!({"message": "wrong database"}));
        }
        let id = format!("n{}", library.next);
        library.next += 1;
        let title = text_of(&json["properties"]["Name"]);
        let markdown = json["markdown"].as_str().unwrap_or("").to_string();
        let edited = stamp(&mut library);
        library.pages.insert(
            id.clone(),
            Page {
                title: title.clone(),
                markdown,
                edited: edited.clone(),
                source: source.into(),
                trash: false,
            },
        );
        return (200, page_json(&id, library.pages.get(&id).unwrap()));
    }
    if let Some(rest) = path.strip_prefix("/v1/pages/") {
        let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
        let Some(page) = library.pages.get(id).cloned() else {
            return (404, json!({"message": "No note with that id"}));
        };
        if action == "markdown" && method == "GET" {
            let unknown = if library.unknown {
                json!(["block-1"])
            } else {
                json!([])
            };
            return (
                200,
                json!({
                    "markdown": page.markdown,
                    "truncated": library.truncated,
                    "unknown_block_ids": unknown
                }),
            );
        }
        if action == "markdown" && method == "PATCH" {
            if library.reject_markdown {
                return (400, json!({"message": "markdown rejected"}));
            }
            let markdown = json["replace_content"]["new_str"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let edited = stamp(&mut library);
            let page = library.pages.get_mut(id).unwrap();
            page.markdown = markdown;
            page.edited = edited;
            return (200, json!({}));
        }
        if method == "GET" {
            let mut value = page_json(id, &page);
            if library.conflict {
                library.conflict = false;
                value["last_edited_time"] = json!("2026-06-01T00:00:00.000Z");
            }
            return (200, value);
        }
        if method == "PATCH" {
            let page = library.pages.get_mut(id).unwrap();
            if json["in_trash"].as_bool() == Some(true) {
                page.trash = true;
            }
            if json["properties"]["Name"].is_object() {
                page.title = text_of(&json["properties"]["Name"]);
            }
            let edited = page.edited.clone();
            let title = page.title.clone();
            let source = page.source.clone();
            let trash = page.trash;
            return (
                200,
                json!({
                    "id": id,
                    "url": format!("https://www.notion.so/{id}"),
                    "last_edited_time": edited,
                    "properties": {"Name": {"title": [{"plain_text": title}]}},
                    "parent": {"data_source_id": source},
                    "in_trash": trash
                }),
            );
        }
    }
    (404, json!({"message": format!("unknown {method} {path}")}))
}

fn page_json(id: &str, page: &Page) -> Value {
    json!({
        "id": id,
        "url": format!("https://www.notion.so/{id}"),
        "last_edited_time": page.edited,
        "created_time": "2026-01-01T00:00:00.000Z",
        "properties": {"Name": {"title": [{"plain_text": page.title}]}},
        "parent": {"data_source_id": page.source},
        "in_trash": page.trash
    })
}

fn text_of(property: &Value) -> String {
    property["title"]
        .as_array()
        .and_then(|parts| parts.first())
        .and_then(|part| part["text"]["content"].as_str())
        .unwrap_or("")
        .to_string()
}

fn stamp(library: &mut Library) -> String {
    library.clock += 1;
    format!("2026-01-01T00:00:{:02}.000Z", library.clock)
}

#[test]
fn a_token_is_saved_before_a_page_is_shared() {
    let world = World::new();
    let setup = world.expect(&["setup", "--as", "notion"], None);
    assert!(
        setup.stderr.contains("The token is saved"),
        "{}",
        setup.stderr
    );
    assert!(
        setup.stdout.contains("token saved, no page yet"),
        "{}",
        setup.stdout
    );
    let settings = world.connection_settings("notion");
    assert!(
        !settings.contains_key("token"),
        "an environment token must not be written"
    );
    assert_eq!(
        settings.get("connection_id").map(String::as_str),
        Some("notion")
    );

    let status = world.run(&["status"], None);
    assert!(!status.ok);
    assert!(
        status.stdout.contains("token is saved"),
        "{}",
        status.stdout
    );

    world.share();
    let again = world.expect(&["setup"], None);
    assert!(
        again.stderr.contains("Created a database"),
        "{}",
        again.stderr
    );
    assert!(
        again.stdout.contains("Updated connection"),
        "{}",
        again.stdout
    );
    let settings = world.connection_settings("notion");
    assert!(
        !settings.contains_key("token"),
        "an environment token must not be written"
    );
    assert!(settings.contains_key("database_id"));
    world.expect(&["status"], None);
}

#[test]
fn setup_lists_only_the_sensei_database_and_round_trips_markdown() {
    let world = World::new();
    let setup = world.expect(
        &["setup", "--parent", "parent-page", "--as", "notion"],
        None,
    );
    assert!(
        setup.stderr.contains("Created a database"),
        "{}",
        setup.stderr
    );

    let listed = world.expect(&["list"], None);
    assert!(!listed.stdout.contains("Personal"), "{}", listed.stdout);

    let outside = world.run(&["show", "--id", "personal"], None);
    assert!(!outside.ok);
    assert!(outside.stdout.is_empty(), "{}", outside.stdout);
    assert_eq!(world.page("personal")["markdown"], "not managed");

    let markdown = "# Week\n\nA <tag> & more\n";
    world.expect(&["create", "--name", "Week review"], Some(markdown));
    assert_eq!(
        world.expect(&["show", "Week review"], None).stdout,
        markdown
    );
    assert_eq!(world.page("n1")["source"], "ds-sensei");

    world.expect(&["create", "--name", "Week review"], Some("other\n"));
    let both = world.run(&["show", "Week review"], None);
    assert!(!both.ok);
    assert!(both.stderr.contains("--id"), "{}", both.stderr);

    let changed = world.run(&["edit", "--id", "n1"], Some("replaced\n"));
    assert!(changed.ok, "{}", changed.stderr);
    assert_eq!(
        world.expect(&["show", "--id", "n1"], None).stdout,
        "replaced\n"
    );

    world.arm_conflict();
    let conflict = world.run(&["edit", "--id", "n1", "--title", "Nope"], Some("nope\n"));
    assert!(!conflict.ok, "{}", conflict.stdout);
    assert!(conflict.stderr.contains("changed"), "{}", conflict.stderr);
    assert_eq!(world.page("n1")["markdown"], "replaced\n");
    assert_eq!(world.page("n1")["title"], "Week review");

    let kept = world.run(&["delete", "--id", "n1"], Some("no\n"));
    assert!(
        kept.stderr.contains("Nothing was deleted"),
        "{}",
        kept.stderr
    );
    assert!(!world.page("n1")["trash"].as_bool().unwrap());
    world.expect(&["delete", "--id", "n1"], Some("yes\n"));
    assert!(world.page("n1")["trash"].as_bool().unwrap());
    assert_eq!(world.page("personal")["markdown"], "not managed");
}

#[test]
fn json_list_omits_note_text_and_status_does_not_write() {
    let world = World::new();
    world.expect(&["setup", "--parent", "parent-page"], None);
    world.expect(&["create", "--name", "Token"], Some("secret-body\n"));
    let before = world.page("n1");
    let listed = world.expect(&["list", "--json"], None);
    assert!(!listed.stdout.contains("secret-body"), "{}", listed.stdout);
    assert!(listed.stdout.contains("Token"), "{}", listed.stdout);
    let status = world.expect(&["status"], None);
    assert!(
        status.stdout.contains("Notes are ready."),
        "{}",
        status.stdout
    );
    assert_eq!(world.page("n1"), before);

    let removed = world.expect(&["connection", "remove", "notion"], None);
    assert!(removed.stdout.contains("Forgot"), "{}", removed.stdout);
    assert_eq!(world.page("n1")["markdown"], "secret-body\n");
    let again = world.run(&["list"], None);
    assert!(!again.ok);
}

#[test]
fn a_rejected_body_does_not_rename_the_note() {
    let world = World::new();
    world.expect(&["setup", "--parent", "parent-page"], None);
    world.expect(&["create", "--name", "Week review"], Some("kept\n"));
    world.arm_reject_markdown();
    let edit = world.run(
        &["edit", "--id", "n1", "--title", "Renamed"],
        Some("replaced\n"),
    );
    assert!(!edit.ok, "{}", edit.stdout);
    assert!(edit.stderr.contains("Cannot save"), "{}", edit.stderr);
    assert_eq!(world.page("n1")["title"], "Week review");
    assert_eq!(world.page("n1")["markdown"], "kept\n");
}

#[test]
fn an_incomplete_note_is_not_shown_or_replaced() {
    let world = World::new();
    world.expect(&["setup", "--parent", "parent-page"], None);
    world.expect(&["create", "--name", "Large"], Some("full\n"));
    world.arm_truncated();
    let shown = world.run(&["show", "Large"], None);
    assert!(!shown.ok, "{}", shown.stdout);
    assert!(shown.stdout.is_empty(), "{}", shown.stdout);
    assert!(shown.stderr.contains("too large"), "{}", shown.stderr);
    let edit = world.run(&["edit", "Large"], Some("partial\n"));
    assert!(!edit.ok, "{}", edit.stdout);
    assert_eq!(world.page("n1")["markdown"], "full\n");
    assert_eq!(world.page("n1")["title"], "Large");
}

#[test]
fn a_note_with_content_that_cannot_be_rewritten_can_be_read() {
    let world = World::new();
    world.expect(&["setup", "--parent", "parent-page"], None);
    world.expect(&["create", "--name", "Mixed"], Some("visible\n"));
    world.arm_unknown();
    assert_eq!(world.expect(&["show", "Mixed"], None).stdout, "visible\n");
    let edit = world.run(&["edit", "Mixed"], Some("rewritten\n"));
    assert!(!edit.ok, "{}", edit.stdout);
    assert!(edit.stderr.contains("cannot rewrite"), "{}", edit.stderr);
    assert_eq!(world.page("n1")["markdown"], "visible\n");
}

#[test]
fn an_existing_notes_file_is_imported_once() {
    let world = World::new();
    std::fs::write(
        world.path("notes.json"),
        r#"{"version":1,"default":"notion","connections":{"notion":{"provider":"notion","settings":{"connection_id":"notion","parent_id":"parent-page","database_id":"db-sensei","data_source_id":"ds-sensei"}}}}"#,
    )
    .unwrap();
    let listed = world.expect(&["connection", "list"], None);
    assert!(listed.stdout.contains("notion"), "{}", listed.stdout);
    assert!(world.path("notes.json.imported").is_file());
    assert!(!world.path("notes.json").exists());
    std::fs::write(
        world.path("notes.json"),
        r#"{"version":1,"default":"other","connections":{}}"#,
    )
    .unwrap();
    let again = world.expect(&["connection", "list"], None);
    assert!(again.stdout.contains("notion"), "{}", again.stdout);
    assert!(world.path("notes.json").is_file());
}

impl World {
    fn arm_conflict(&self) {
        self.signal("/test/conflict");
    }

    fn arm_truncated(&self) {
        self.signal("/test/truncate");
    }

    fn arm_unknown(&self) {
        self.signal("/test/unknown");
    }

    fn arm_reject_markdown(&self) {
        self.signal("/test/reject-markdown");
    }

    fn signal(&self, path: &str) {
        let mut stream =
            std::net::TcpStream::connect(self.url.trim_start_matches("http://")).unwrap();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
    }
}

#[test]
fn an_invalid_connection_id_creates_nothing_in_notion() {
    let world = World::new();
    let setup = world.run(&["setup", "--parent", "parent-page", "--as", "Work"], None);
    assert!(!setup.ok);
    assert!(
        setup.stderr.contains("Invalid connection id"),
        "{}",
        setup.stderr
    );
    assert_eq!(world.databases(), 0);
}

#[test]
fn setup_replaces_the_token_of_a_finished_connection_and_keeps_its_database() {
    let world = World::new();
    world.expect(
        &["setup", "--parent", "parent-page", "--as", "notion"],
        None,
    );
    assert_eq!(world.databases(), 1);
    let without_env_token = |command: &mut Command| {
        command.env_remove("SENSEI_NOTION_TOKEN");
    };

    let rejected = world.run_with(
        &["setup", "--as", "notion"],
        Some("wrong-token\n"),
        without_env_token,
    );
    assert!(!rejected.ok);
    assert!(
        rejected.stderr.contains("cannot reach"),
        "{}",
        rejected.stderr
    );
    assert!(!world.connection_settings("notion").contains_key("token"));

    let replaced = world.run_with(
        &["setup", "--as", "notion"],
        Some("test-token\n"),
        without_env_token,
    );
    assert!(replaced.ok, "{}\n{}", replaced.stdout, replaced.stderr);
    assert!(
        replaced.stdout.contains("Updated connection"),
        "{}",
        replaced.stdout
    );
    assert_eq!(world.databases(), 1);
    let settings = world.connection_settings("notion");
    assert_eq!(
        settings.get("token").map(String::as_str),
        Some("test-token")
    );
    assert_eq!(
        settings.get("data_source_id").map(String::as_str),
        Some("ds-sensei")
    );
    let status = world.run_with(&["status"], None, without_env_token);
    assert!(status.ok, "{}\n{}", status.stdout, status.stderr);

    let parent = world.run(
        &["setup", "--parent", "parent-page", "--as", "notion"],
        None,
    );
    assert!(!parent.ok);
    assert!(
        parent.stderr.contains("already has its database"),
        "{}",
        parent.stderr
    );
    assert_eq!(world.databases(), 1);
}
