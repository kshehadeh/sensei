//! End-to-end tests of `sensei secrets` against a simulated 1Password CLI.

use sensei::secrets::{
    Control,
    config::Connection,
    discover,
    provider::{Document, Note, Provider},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// A vault and one computer's home folder.
struct World {
    dir: tempfile::TempDir,
    op: PathBuf,
}

struct Output {
    stdout: String,
    stderr: String,
    ok: bool,
}

impl World {
    fn new() -> Self {
        // On the same volume as the build, so the tool can be linked.
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let name = format!("fakeop{}", std::env::consts::EXE_SUFFIX);
        let built = Path::new(env!("CARGO_BIN_EXE_sensei"))
            .with_file_name("examples")
            .join(&name);
        assert!(
            built.is_file(),
            "{} is missing; run `cargo test` or `cargo build --example fakeop`",
            built.display()
        );
        let op = dir.path().join(name);
        if fs::hard_link(&built, &op).is_err() {
            fs::copy(&built, &op).unwrap();
        }
        fs::create_dir(dir.path().join("home")).unwrap();
        let world = Self { dir, op };
        world.write_vault(json!([]));
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write_vault(&self, items: Value) {
        let vault = json!({
            "accounts": [{
                "url": "example.1password.com", "email": "me@example.com", "account_uuid": "ACCT1"
            }],
            "vaults": [{"id": "vprivate", "name": "Private"}, {"id": "vshared", "name": "Shared"}],
            "items": items,
        });
        fs::write(self.path("vault.json"), vault.to_string()).unwrap();
    }

    fn items(&self) -> Value {
        let vault = fs::read(self.path("vault.json")).unwrap();
        serde_json::from_slice::<Value>(&vault).unwrap()["items"].take()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.path("calls.log")).unwrap_or_default()
    }

    fn config(&self) -> Value {
        serde_json::from_slice(&fs::read(self.path("secrets.json")).unwrap()).unwrap()
    }

    /// Run `sensei secrets`, answering prompts when `input` is given.
    fn run(&self, args: &[&str], input: Option<&str>, env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sensei"));
        command
            .arg("secrets")
            .args(args)
            .current_dir(self.path("home"))
            .env("HOME", self.path("home"))
            .env("SENSEI_SECRETS_CONFIG", self.path("secrets.json"))
            .env("SENSEI_SECRETS_OP_BIN", &self.op)
            .env("STORE_CONFIG", self.path("store.json"))
            .env_remove("SENSEI_SECRETS_INTERACTIVE")
            .env_remove("OP_SERVICE_ACCOUNT_TOKEN")
            .env_remove("FAKEOP_SIGNED_OUT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            command.env("SENSEI_SECRETS_INTERACTIVE", "1");
        }
        command.envs(env.iter().copied());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // The command may finish without reading its answers.
        let _ = stdin.write_all(input.unwrap_or_default().as_bytes());
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        Output {
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            ok: output.status.success(),
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args, None, &[]);
        assert!(output.ok, "{args:?}\n{}\n{}", output.stdout, output.stderr);
        output.stdout
    }

    fn fails(&self, args: &[&str], reason: &str) {
        let output = self.run(args, None, &[]);
        assert!(!output.ok, "{args:?} succeeded: {}", output.stdout);
        assert!(output.stderr.contains(reason), "{}", output.stderr);
    }
}

#[test]
fn setup_and_status() {
    let world = World::new();
    let status = world.run(&["status"], None, &[]);
    assert!(!status.ok && status.stdout.contains("sensei secrets setup"));
    // The report explains the failure, so there is no second error.
    assert_eq!(status.stderr, "");
    world.fails(&["list"], "not set up");
    world.fails(&["setup"], "not interactive");
    world.fails(&["setup", "--vault", "Nope"], "\"Nope\" was not found");

    let setup = world.run(&["setup"], Some("2\n"), &[]);
    assert!(setup.ok, "{}", setup.stderr);
    assert!(setup.stderr.contains("1) Private"), "{}", setup.stderr);
    assert!(setup.stdout.contains("\"Shared\""), "{}", setup.stdout);
    let config = world.config();
    assert_eq!(config["default"], "shared");
    let settings = &config["connections"]["shared"]["settings"];
    assert_eq!(settings["vault_id"], "vshared");
    assert_eq!(settings["account"], "ACCT1");

    let status = world.ok(&["status"]);
    for line in [
        "ok   Configuration: 1Password vault \"Shared\"",
        "ok   1Password CLI: op 2.42.0",
        "ok   Vault access: can read vault \"Shared\"",
        "ok   Signed in: me@example.com",
        "ok   Items: 0 stored",
        "Secrets are ready.",
    ] {
        assert!(status.contains(line), "missing {line:?}:\n{status}");
    }
    let signed_out = world.run(&["status"], None, &[("FAKEOP_SIGNED_OUT", "1")]);
    assert!(!signed_out.ok && signed_out.stdout.contains("FAIL Vault access"));
    assert!(signed_out.stdout.contains("not signed in") && signed_out.stdout.contains("Fix:"));
    let missing = world.run(
        &["status"],
        None,
        &[("SENSEI_SECRETS_OP_BIN", "no-such-op")],
    );
    assert!(!missing.ok && missing.stdout.contains("FAIL 1Password CLI"));
    assert!(missing.stdout.contains("was not found"));
    assert_eq!(world.items(), json!([]));
}

/// The tool can wait for approval in another window, so a command must say what
/// it is waiting for and show what it already knows.
#[test]
fn explains_a_wait_for_approval() {
    let world = World::new();
    world.ok(&["setup", "--vault", "Shared"]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_sensei"))
        .args(["secrets", "status"])
        .env("SENSEI_SECRETS_CONFIG", world.path("secrets.json"))
        .env("SENSEI_SECRETS_OP_BIN", &world.op)
        .env("FAKEOP_WAIT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut message = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut message)
        .unwrap();
    assert!(message.contains("Waiting for 1Password"), "{message}");
    child.kill().unwrap();
    let output = child.wait_with_output().unwrap();
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("ok   Configuration") && shown.contains("ok   1Password CLI"));
    assert!(!shown.contains("Vault access"), "{shown}");
}

#[test]
fn imports_store_settings() {
    let world = World::new();
    world.fails(&["setup", "--from-store"], "no connections");
    let store = json!({
        "version": 2,
        "default": "work",
        "connections": {
            "work": {"provider": "1password", "settings": {
                "account": "ACCT1", "vault_id": "vshared", "vault_name": "Shared"}},
            "home": {"provider": "1password", "settings": {
                "account": "ACCT1", "vault_id": "vprivate", "vault_name": "Private"}},
        },
        "agent": {"preset": "claude"},
        "renameGuidance": "kebab-case",
    });
    fs::write(world.path("store.json"), store.to_string()).unwrap();
    // An unconfigured computer is told about the import, and setup offers it.
    let status = world.run(&["status"], None, &[]);
    assert!(status.stdout.contains("--from-store"), "{}", status.stdout);
    let declined = world.run(&["setup"], Some("n\n1\n"), &[]);
    assert!(declined.ok, "{}", declined.stderr);
    assert_eq!(world.config()["default"], "private");
    world.fails(&["setup", "--from-store"], "already configured");
    world.ok(&["connection", "remove", "private"]);

    let accepted = world.run(&["setup"], Some("\n"), &[]);
    assert!(accepted.ok, "{}", accepted.stderr);
    assert!(accepted.stderr.contains("work: 1Password vault \"Shared\""));
    assert_eq!(world.config(), store);
    assert!(world.ok(&["status"]).contains("Secrets are ready."));
}

#[test]
fn manages_several_connections() {
    let world = World::new();
    world.ok(&["connection", "add", "--vault", "Private", "--as", "home"]);
    let added = world.ok(&["setup", "--vault", "vshared", "--as", "work"]);
    assert!(
        added.contains("The default connection is \"home\""),
        "{added}"
    );
    world.fails(
        &["setup", "--vault", "Shared", "--as", "work"],
        "already exists",
    );
    let list = world.ok(&["connection", "list"]);
    assert_eq!(
        list.lines().map(str::trim_end).collect::<Vec<_>>(),
        [
            "ID    DEFAULT  LOCATION",
            "home  *        1Password vault \"Private\" (me@example.com on example.1password.com)",
            "work           1Password vault \"Shared\" (me@example.com on example.1password.com)",
        ]
    );
    let status = world.ok(&["status", "-c", "work"]);
    assert!(status.contains("connection \"work\""), "{status}");
    world.fails(&["list", "--connection", "nope"], "Unknown connection");
    world.ok(&["connection", "default", "work"]);
    let removed = world.ok(&["connection", "remove", "work"]);
    assert!(removed.contains("now \"home\""), "{removed}");
    world.fails(&["connection", "default", "work"], "Unknown connection");
}

#[test]
fn lists_only_tagged_items_without_reading_them() {
    let world = World::new();
    let item = |id: &str, title: &str, category: &str, vault: &str, tags: Value| {
        json!({
            "id": id, "title": title, "category": category, "vault": vault, "tags": tags,
            "updated_at": "2026-01-02T03:04:05Z",
        })
    };
    world.write_vault(json!([
        item(
            "i1",
            "root-env",
            "DOCUMENT",
            "vshared",
            json!([
                "store/project/api",
                "store/meta/type/file",
                "store/meta/host/laptop",
                "store/meta/source/Users/me",
                "personal"
            ])
        ),
        item(
            "i2",
            "API Login",
            "LOGIN",
            "vshared",
            json!(["store/project/api"])
        ),
        item(
            "i3",
            "Projectile\u{1b}[31m",
            "SECURE_NOTE",
            "vshared",
            json!(["store/projectile"])
        ),
        item("i4", "Unrelated", "LOGIN", "vshared", json!(["work"])),
        item(
            "i5",
            "Elsewhere",
            "LOGIN",
            "vprivate",
            json!(["store/project/api"])
        ),
    ]));
    world.ok(&["setup", "--vault", "Shared"]);
    let names = |args: &[&str]| -> Vec<String> {
        let args = [&["list", "--json"], args].concat();
        let entries: Value = serde_json::from_str(&world.ok(&args)).unwrap();
        let entries = entries.as_array().unwrap();
        entries
            .iter()
            .map(|entry| entry["id"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(names(&[]), ["i2", "i3", "i1"]);
    for filter in ["project", "project/api", "store/project"] {
        assert_eq!(names(&["--tag", filter]), ["i2", "i1"], "{filter}");
    }
    assert_eq!(names(&["-t", "project", "-t", "meta/type/file"]), ["i1"]);
    assert_eq!(names(&["-t", "project,meta/type/file"]), ["i1"]);
    assert!(names(&["-t", "nothing"]).is_empty());
    world.fails(&["list", "--tag", "project//api"], "empty segment");

    let table = world.ok(&["list"]);
    let rows: Vec<Vec<&str>> = table
        .lines()
        .map(|line| {
            line.split("  ")
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect()
        })
        .collect();
    assert_eq!(
        rows[0],
        ["NAME", "TYPE", "HOST", "SOURCE", "TAGS", "UPDATED", "ID"]
    );
    assert_eq!(
        rows[1][..5],
        ["API Login", "login", "-", "-", "project/api"]
    );
    assert_eq!(
        rows[3][..5],
        ["root-env", "file", "laptop", "/Users/me", "project/api"]
    );
    assert!(!table.contains('\u{1b}'), "{table:?}");
    let json = world.ok(&["list", "--json", "-t", "meta/type/file"]);
    let entry: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(entry[0]["updated"], "2026-01-02T03:04:05Z");
    assert_eq!(entry[0]["host"], "laptop");
    assert!(!json.contains("personal"));
    assert!(!world.calls().contains("--reveal"));
}

/// Exercise every vault operation through a real process and real pipes.
#[test]
fn adapter_round_trips_content() {
    // The adapter finds the tool through the environment, so run this test
    // again in a process of its own rather than changing it for every test.
    let Some(root) = std::env::var_os("SENSEI_TEST_WORLD").map(PathBuf::from) else {
        let world = World::new();
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "adapter_round_trips_content", "--nocapture"])
            .env("SENSEI_TEST_WORLD", world.dir.path())
            .env("SENSEI_SECRETS_OP_BIN", &world.op)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!world.calls().is_empty());
        assert!(!world.calls().contains("s3cr3t"), "secret in arguments");
        return;
    };
    let connection = Connection {
        provider: "1password".into(),
        settings: [("vault_id", "vshared"), ("account", "ACCT1")]
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .into(),
    };
    let vault: Box<dyn Provider> = sensei::secrets::open(&connection, Control::default()).unwrap();
    let tags = ["store/a".to_string()];

    let content: Vec<u8> = (0..300_000_u32).map(|n| (n % 251) as u8).collect();
    let document = |description, content: Vec<u8>| Document {
        title: "-dash title",
        file_name: "data.bin",
        tags: &tags,
        description,
        content: Box::new(Cursor::new(content)),
    };
    let created = vault
        .create_document(document(Some("About"), content.clone()))
        .unwrap();
    assert!(created.incomplete.is_none());
    let id = created.id.unwrap();
    let detail = vault.get_item(&id).unwrap();
    assert_eq!(detail.item.title, "-dash title");
    assert_eq!(detail.file_name.as_deref(), Some("data.bin"));
    assert_eq!(detail.description, "About");
    let out = root.join("out.bin");
    vault.download_document(&id, &out).unwrap();
    assert!(fs::read(&out).unwrap() == content);
    vault
        .update_document(&id, document(None, b"short".to_vec()))
        .unwrap();
    vault.download_document(&id, &out).unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"short");

    let secret = "s3cr3t \"quoted\"\nline two\t项目";
    let note = |text| Note {
        title: "note",
        tags: &tags,
        description: Some("Why"),
        text,
    };
    let id = vault.create_note(note(secret)).unwrap().id.unwrap();
    assert_eq!(&*vault.read_note(&id).unwrap(), secret);
    vault.update_note(&id, note("s3cr3t again")).unwrap();
    assert_eq!(&*vault.read_note(&id).unwrap(), "s3cr3t again");
    assert_eq!(&*vault.read_field(&id, "d").unwrap(), "Why");
    assert!(vault.read_field(&id, "nope").is_err());
    vault.rename_item(&id, "renamed").unwrap();
    vault
        .update_metadata(&id, Some("New"), &["store/b".into()])
        .unwrap();
    let detail = vault.get_item(&id).unwrap();
    assert_eq!(
        (
            &*detail.item.title,
            &*detail.description,
            &*detail.item.tags[0]
        ),
        ("renamed", "New", "store/b")
    );
    assert!(vault.item_link(&id).unwrap().ends_with(&id));
    vault.delete_item(&id).unwrap();
    assert_eq!(discover(vault.as_ref(), &[]).unwrap().len(), 1);
    let error = format!("{:#}", vault.get_item(&id).unwrap_err());
    assert!(error.starts_with("op item get:"), "{error}");
}
