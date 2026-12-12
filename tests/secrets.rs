//! End-to-end tests of `sensei secrets` against a simulated 1Password CLI.

use sensei::secrets::{
    Control,
    config::Connection,
    discover,
    provider::{Document, Note, Provider},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::time::{Duration, Instant};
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
        fs::create_dir(dir.path().join("tmp")).unwrap();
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
        let catalog =
            sensei::catalog::Catalog::open_with_test_key(&self.path("sensei.db")).unwrap();
        let stored = catalog.read_connections("secrets").unwrap();
        let preferences = catalog.preferences("secrets").unwrap();
        let mut connections = serde_json::Map::new();
        for (id, connection) in stored.connections {
            let settings = connection
                .settings
                .into_iter()
                .map(|(key, value)| (key, Value::String(value)))
                .collect::<serde_json::Map<_, _>>();
            connections.insert(
                id,
                json!({"provider": connection.provider, "settings": settings}),
            );
        }
        json!({
            "default": stored.default_id,
            "connections": connections,
            "renameGuidance": preferences.get("rename_guidance").cloned().unwrap_or_default(),
        })
    }

    /// Run `sensei secrets`, answering prompts when `input` is given.
    fn run(&self, args: &[&str], input: Option<&str>, env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sensei"));
        command
            .arg("secrets")
            .args(args)
            .current_dir(self.path("home"))
            .env("HOME", self.path("home"))
            .env("SENSEI_CATALOG", self.path("sensei.db"))
            .env("SENSEI_SECRETS_OP_BIN", &self.op)
            .env("SENSEI_CONFIG", self.path("config.toml"))
            .env("STORE_CONFIG", self.path("store.json"))
            .env("SENSEI_SECRETS_HOSTNAME", "Laptop.local")
            .env("TMPDIR", self.path("tmp"))
            .env_remove("SENSEI_INTERACTIVE")
            .env_remove("OP_SERVICE_ACCOUNT_TOKEN")
            .env_remove("FAKEOP_SIGNED_OUT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            command.env("SENSEI_INTERACTIVE", "1");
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

    /// Answer prompts, or supply piped text to a command that asks nothing.
    fn answer(&self, args: &[&str], input: &str) -> Output {
        let output = self.run(args, Some(input), &[]);
        assert!(output.ok, "{args:?}\n{}\n{}", output.stdout, output.stderr);
        output
    }

    fn home(&self, name: &str) -> PathBuf {
        self.path("home").join(name)
    }

    fn item(&self, title: &str) -> Value {
        let items = self.items();
        let mut matches = items
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["title"] == title);
        let item = matches.next().unwrap_or_else(|| panic!("no item {title}"));
        assert!(matches.next().is_none(), "several items named {title}");
        item.clone()
    }

    /// Nothing temporary may be left beside restored content or elsewhere.
    fn assert_clean(&self) {
        for folder in ["home", "tmp"] {
            for entry in fs::read_dir(self.path(folder)).unwrap() {
                let name = entry.unwrap().file_name();
                assert!(!name.to_string_lossy().starts_with(".sensei-"), "{name:?}");
            }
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
    // Without a terminal there is no workspace to open, so show the help.
    assert!(world.ok(&[]).contains("sensei secrets [OPTIONS] [COMMAND]"));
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
        .env("SENSEI_CATALOG", world.path("sensei.db"))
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
    // The agent is a general setting, so it is not kept with the secrets ones.
    let saved = world.config();
    assert_eq!(saved["default"], "work");
    assert_eq!(saved["renameGuidance"], "kebab-case");
    assert_eq!(
        saved["connections"]["work"]["settings"]["vault_id"],
        "vshared"
    );
    assert_eq!(
        saved["connections"]["home"]["settings"]["vault_name"],
        "Private"
    );
    let settings = fs::read_to_string(world.path("config.toml")).unwrap();
    assert_eq!(settings, "[agent]\nname = \"claude\"\n");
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
    assert!(
        status.contains("Configuration: work: 1Password"),
        "{status}"
    );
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
            .env("SENSEI_CATALOG", world.dir.path().join("adapter.db"))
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

fn has_tag(item: &Value, tag: &str) -> bool {
    let tags = item["tags"].as_array().unwrap();
    tags.iter().any(|known| known == tag)
}

fn bytes(item: &Value) -> Vec<u8> {
    serde_json::from_value(item["content"].clone()).unwrap()
}

fn set_up() -> World {
    let world = World::new();
    world.ok(&["setup", "--vault", "Shared"]);
    world
}

#[test]
fn files_round_trip_and_never_replace_local_ones() {
    let world = set_up();
    let source = world.home(".env");
    fs::write(&source, "S3CRET=1\n").unwrap();
    let args = ["keep", ".env", "--name", "root-env"];
    let created = world.ok(&[
        &args[..],
        &["-t", "project/api", "--description", "Settings"],
    ]
    .concat());
    assert!(
        created.starts_with("Created \"root-env\" (file, 9 B) in 1Password"),
        "{created}"
    );
    let item = world.item("root-env");
    assert_eq!(item["file_name"], ".env");
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    for tag in [
        "store/meta/managed/v1",
        "store/meta/type/file",
        "store/meta/host/laptop",
        "store/project/api",
        &format!("store/meta/os/{os}"),
    ] {
        assert!(has_tag(&item, tag), "missing {tag} in {}", item["tags"]);
    }
    assert!(item["tags"].to_string().contains("store/meta/source/"));

    // Labels added elsewhere and the description survive an update.
    let mut items = world.items();
    items[0]["tags"]
        .as_array_mut()
        .unwrap()
        .push("personal".into());
    world.write_vault(items);
    fs::write(&source, "S3CRET=2\n").unwrap();
    assert!(world.ok(&args).starts_with("Updated"));
    let updated = world.item("root-env");
    assert_eq!(updated["id"], item["id"]);
    assert_eq!(bytes(&updated), b"S3CRET=2\n");
    assert!(has_tag(&updated, "personal") && has_tag(&updated, "store/project/api"));
    assert_eq!(updated["fields"][0]["value"], "Settings");

    // Nothing at the destination is ever replaced.
    world.fails(&["pull", "root-env", "--to", "."], "already exists");
    world.fails(&["pull", "root-env", "--to", ".env"], "already exists");
    world.fails(&["pull", "root-env", "--to", "no/where"], "does not exist");
    world.fails(&["pull", "root-env"], "--to PATH is needed");
    let pulled = world.run(&["pull", "root-env", "--to", "copy"], None, &[]);
    assert!(pulled.ok && pulled.stdout.is_empty(), "{}", pulled.stderr);
    assert_eq!(fs::read(world.home("copy")).unwrap(), b"S3CRET=2\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(world.home("copy")).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
    fs::remove_file(&source).unwrap();
    let asked = world.answer(&["pull", "root-env"], "\n");
    assert!(asked.stderr.contains("Save file to [."), "{}", asked.stderr);
    assert_eq!(fs::read(&source).unwrap(), b"S3CRET=2\n");
    world.assert_clean();
    assert!(!world.calls().contains("S3CRET"));
}

#[test]
fn folders_round_trip() {
    let world = set_up();
    let project = world.home("proj");
    fs::create_dir_all(project.join("sub/empty")).unwrap();
    fs::write(project.join(".hidden"), "h").unwrap();
    fs::write(project.join("sub/data.bin"), [0, 159, 146, 150]).unwrap();
    world.ok(&["keep", "proj/", "--name", "project"]);
    let item = world.item("project");
    assert_eq!(item["file_name"], "proj.zip");
    assert!(has_tag(&item, "store/meta/type/folder"));
    world.ok(&["pull", "project", "--to", "restored"]);
    assert_eq!(fs::read(world.home("restored/.hidden")).unwrap(), b"h");
    assert_eq!(
        fs::read(world.home("restored/sub/data.bin")).unwrap(),
        [0, 159, 146, 150]
    );
    assert!(world.home("restored/sub/empty").is_dir());
    // An existing folder is a container, never something to merge with.
    world.ok(&["pull", "project", "--to", "restored"]);
    assert!(world.home("restored/proj/.hidden").is_file());
    world.fails(&["pull", "project", "--to", "restored"], "already exists");
    world.ok(&["pull", "project", "--as-zip", "--to", "x.zip"]);
    assert!(fs::read(world.home("x.zip")).unwrap().starts_with(b"PK"));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", project.join("link")).unwrap();
        world.fails(&["keep", "proj", "--name", "bad"], "symlinks");
    }
    // A damaged or hostile archive leaves nothing behind.
    let mut items = world.items();
    items[0]["content"] = json!(b"not a zip");
    world.write_vault(items);
    world.fails(&["pull", "project", "--to", "broken"], "Cannot restore");
    assert!(!world.home("broken").exists());
    assert_eq!(world.items().as_array().unwrap().len(), 1);
    world.assert_clean();
}

#[test]
fn text_is_kept_exactly_and_stays_out_of_arguments() {
    let world = set_up();
    let keep = ["keep", "--text", "--name", "token"];
    assert!(
        world
            .answer(&keep, "s3cr3t\r\n\n")
            .stdout
            .contains("(text, 9 B)")
    );
    let item = world.item("token");
    assert_eq!(item["category"], "SECURE_NOTE");
    assert!(!item["tags"].to_string().contains("meta/source"));
    assert_eq!(world.ok(&["pull", "token"]), "s3cr3t\r\n\n");
    world.answer(&keep, "s3cr3t-2");
    assert_eq!(world.item("token")["id"], item["id"]);
    assert_eq!(world.ok(&["pull", "token"]), "s3cr3t-2");
    let saved = world.run(&["pull", "token", "--to", "."], None, &[]);
    assert!(saved.ok && saved.stdout.is_empty(), "{}", saved.stderr);
    assert_eq!(fs::read(world.home("token.txt")).unwrap(), b"s3cr3t-2");

    world.fails(&["keep", "--text", "--name", "empty"], "No text");
    world.fails(&["keep", "--name", "x"], "required");
    world.fails(&["keep", "a", "--text", "--name", "x"], "cannot be used");
    world.fails(&["keep", "missing", "--name", "x"], "does not exist");
    world.fails(
        &["keep", "missing", "--name", "x", "-t", "meta/type/file"],
        "reserved",
    );
    assert_eq!(world.items().as_array().unwrap().len(), 1);
    world.assert_clean();
    assert!(!world.calls().contains("s3cr3t"));
}

#[test]
fn keep_never_replaces_other_items() {
    let world = set_up();
    let managed = json!(["store/meta/managed/v1", "store/meta/type/text"]);
    let item = |id: &str, title: &str, category: &str, tags: &Value| {
        json!({"id": id, "title": title, "category": category, "vault": "vshared",
            "tags": tags, "content": b"old", "file_name": "old.txt"})
    };
    let items = json!([
        item("i1", "login", "LOGIN", &managed),
        item("i2", "plain", "DOCUMENT", &json!(["store/project"])),
        item("i3", "untagged", "SECURE_NOTE", &json!([])),
        item("i4", "dup", "DOCUMENT", &managed),
        item("i5", "dup", "DOCUMENT", &managed),
        item("i6", "note", "SECURE_NOTE", &managed),
        item("i7", "legacy", "DOCUMENT", &managed),
    ]);
    world.write_vault(items.clone());
    fs::write(world.home("f"), "new").unwrap();
    for (name, reason) in [
        ("login", "did not create"),
        ("plain", "did not create"),
        ("untagged", "did not create"),
        ("dup", "2 items"),
        ("note", "holds text"),
    ] {
        world.fails(&["keep", "f", "--name", name], reason);
    }
    assert_eq!(world.items(), items);
    // Text saved as a document by an old version of store stays one.
    world.answer(&["keep", "--text", "--name", "legacy"], "new text");
    let legacy = world.item("legacy");
    assert_eq!(
        (&legacy["id"], &legacy["category"]),
        (&json!("i7"), &json!("DOCUMENT"))
    );
    assert_eq!(world.ok(&["pull", "legacy"]), "new text");
}

#[test]
fn pulls_by_tag_field_and_choice() {
    let world = set_up();
    world.write_vault(json!([
        {"id": "i1", "title": "API Login", "category": "LOGIN", "vault": "vshared",
            "tags": ["store/project/api"], "updated_at": "2026-01-01T00:00:00Z", "fields": [
            {"id": "username", "type": "STRING", "label": "username", "value": "svc"},
            {"id": "password", "type": "CONCEALED", "label": "password", "value": "hunter2"},
            {"id": "h", "type": "STRING", "label": "host", "value": "db", "section": {"label": "Server"}}]},
        {"id": "i2", "title": "API Notes", "category": "SECURE_NOTE", "vault": "vshared",
            "tags": ["store/project/api", "store/notes"], "updated_at": "2026-02-01T00:00:00Z",
            "fields": [{"id": "notesPlain", "purpose": "NOTES", "value": "line1\nline2"}]},
        {"id": "i3", "title": "Other", "category": "LOGIN", "vault": "vshared", "tags": []},
    ]));
    let ambiguous = world.run(&["pull", "--tag", "project"], None, &[]);
    assert!(!ambiguous.ok && ambiguous.stderr.contains("2 items match tag project"));
    assert!(ambiguous.stderr.contains("--id") && ambiguous.stderr.contains("(i2)"));
    assert_eq!(world.ok(&["pull", "-t", "notes"]), "line1\nline2");
    // With no query, the newest item comes first and must still be chosen.
    let recent = world.answer(&["pull"], "1\n");
    assert_eq!(recent.stdout, "line1\nline2");
    assert!(recent.stderr.contains("1) API Notes"), "{}", recent.stderr);
    world.fails(&["pull"], "Specify a name");

    let unclear = world.run(&["pull", "API Login"], None, &[]);
    assert!(!unclear.ok && unclear.stderr.contains("username, password, Server.host"));
    assert!(!unclear.stderr.contains("hunter2"));
    assert_eq!(
        world.ok(&["pull", "API Login", "--field", "password"]),
        "hunter2"
    );
    assert_eq!(
        world.ok(&["pull", "API Login", "--field", "server.HOST"]),
        "db"
    );
    assert_eq!(world.answer(&["pull", "--id", "i1"], "1\n").stdout, "svc");
    world.fails(&["pull", "API Login", "--field", "pin"], "no field");
    world.fails(&["pull", "API Notes", "--field", "x"], "applies only");
    world.fails(&["pull", "API Notes", "--as-zip"], "only to folders");
    world.fails(&["pull", "Other"], "No stored item matches");
    world.fails(&["pull", "--id", "i3"], "has no store/ tag");
    world.fails(&["pull", "Other", "--id", "i1"], "does not match");
}

#[test]
fn delete_needs_a_typed_confirmation() {
    let world = set_up();
    world.write_vault(json!([
        {"id": "i1", "title": "old", "category": "LOGIN", "vault": "vshared", "tags": ["store/x"]},
        {"id": "i2", "title": "mine", "category": "LOGIN", "vault": "vshared", "tags": []},
    ]));
    world.fails(&["delete", "old"], "confirmation");
    world.fails(&["delete"], "required");
    for answer in ["\n", "y\n", "no\n"] {
        let kept = world.answer(&["delete", "old"], answer);
        assert!(
            kept.stderr.contains("Nothing was deleted"),
            "{}",
            kept.stderr
        );
        assert!(kept.stderr.contains("(i1)"));
    }
    let untagged = world.run(&["delete", "--id", "i2"], Some("yes\n"), &[]);
    assert!(!untagged.ok && untagged.stderr.contains("cannot be deleted"));
    assert_eq!(world.items().as_array().unwrap().len(), 2);
    world.answer(&["delete", "old"], "YES\n");
    let items = world.items();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["id"], "i2");
}

/// Ctrl+C while a secret is being downloaded must not leave part of it on disk.
#[cfg(unix)]
#[test]
fn interrupting_a_pull_removes_partial_content() {
    let world = set_up();
    fs::write(world.home("f"), "data").unwrap();
    world.ok(&["keep", "f", "--name", "file"]);
    let child = Command::new(env!("CARGO_BIN_EXE_sensei"))
        .args(["secrets", "pull", "file", "--to"])
        .arg(world.home("out"))
        .env("SENSEI_CATALOG", world.path("sensei.db"))
        .env("SENSEI_SECRETS_OP_BIN", &world.op)
        .env("FAKEOP_WAIT_DOWNLOAD", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let staged = || {
        fs::read_dir(world.path("home"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("payload").is_file())
    };
    let deadline = Instant::now() + Duration::from_secs(4);
    while staged().is_none() {
        assert!(Instant::now() < deadline, "the download did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    let interrupted = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    assert!(interrupted.unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Canceled"));
    assert!(staged().is_none() && !world.home("out").exists());
    world.assert_clean();
}

/// Connections kept at `SENSEI_SECRETS_CONFIG` by an older Sensei move into the catalog.
#[test]
fn imports_connections_from_the_configured_legacy_file() {
    let world = World::new();
    let legacy = world.path("custom-secrets.json");
    fs::write(
        &legacy,
        r#"{"version":2,"default":"work","connections":{"work":{"provider":"1password","settings":{"vault_id":"v1"}}}}"#,
    )
    .unwrap();
    let legacy_path = legacy.to_string_lossy().to_string();
    let listed = world.run(
        &["connection", "list"],
        None,
        &[("SENSEI_SECRETS_CONFIG", legacy_path.as_str())],
    );
    assert!(listed.ok, "{}\n{}", listed.stdout, listed.stderr);
    assert!(listed.stdout.contains("work"), "{}", listed.stdout);
    assert!(!legacy.exists());
    assert!(world.path("custom-secrets.json.imported").is_file());
    assert_eq!(world.config()["default"], "work");
}
