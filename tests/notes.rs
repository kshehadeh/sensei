//! End-to-end tests of `sensei notes` against a simulated Notes app.

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct World {
    dir: tempfile::TempDir,
    notes: PathBuf,
}

struct Output {
    stdout: String,
    stderr: String,
    ok: bool,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let name = format!("fakenotes{}", std::env::consts::EXE_SUFFIX);
        let built = Path::new(env!("CARGO_BIN_EXE_sensei"))
            .with_file_name("examples")
            .join(&name);
        assert!(
            built.is_file(),
            "{} is missing; run `cargo test` or `cargo build --example fakenotes`",
            built.display()
        );
        let notes = dir.path().join(name);
        if fs::hard_link(&built, &notes).is_err() {
            fs::copy(&built, &notes).unwrap();
        }
        fs::create_dir(dir.path().join("home")).unwrap();
        let world = Self { dir, notes };
        world.write(json!({
            "accounts": [
                {"name": "iCloud", "id": "acct-icloud"},
                {"name": "On My Mac", "id": "acct-local"}
            ],
            "folders": [
                {"id": "folder-notes", "account": "iCloud", "name": "Notes"},
                {"id": "folder-sensei", "account": "iCloud", "name": "Sensei"}
            ],
            "notes": [
                {
                    "id": "personal",
                    "account": "iCloud",
                    "folder": "Notes",
                    "title": "Personal",
                    "markdown": "not managed",
                    "created": 1700000000000_i64,
                    "updated": 1700000000000_i64,
                    "locked": false
                },
                {
                    "id": "locked",
                    "account": "iCloud",
                    "folder": "Sensei",
                    "title": "Locked",
                    "markdown": "hidden",
                    "created": 1700000001000_i64,
                    "updated": 1700000001000_i64,
                    "locked": true
                }
            ],
            "next": 1,
            "clock": 1700000100000_i64
        }));
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, library: Value) {
        fs::write(self.notes.with_file_name("notes.json"), library.to_string()).unwrap();
    }

    fn library(&self) -> Value {
        serde_json::from_slice(&fs::read(self.notes.with_file_name("notes.json")).unwrap()).unwrap()
    }

    fn run(&self, args: &[&str], input: Option<&str>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sensei"));
        command
            .arg("notes")
            .args(args)
            .current_dir(self.path("home"))
            .env("HOME", self.path("home"))
            .env("SENSEI_NOTES_CONFIG", self.path("notes-config.json"))
            .env("SENSEI_NOTES_BIN", &self.notes)
            .env_remove("SENSEI_INTERACTIVE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            command.env("SENSEI_INTERACTIVE", "1");
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let _ = std::io::Write::write_all(&mut stdin, input.unwrap_or_default().as_bytes());
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        Output {
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            ok: output.status.success(),
        }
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
}

#[test]
fn setup_lists_only_the_sensei_folder_and_round_trips_markdown() {
    let world = World::new();
    let setup = world.expect(&["setup", "--account", "iCloud"], None);
    assert!(setup.stdout.contains("icloud"), "{}", setup.stdout);
    assert!(setup.stderr.contains("existing folder"), "{}", setup.stderr);

    let listed = world.expect(&["list"], None);
    assert!(listed.stdout.contains("Locked"));
    assert!(!listed.stdout.contains("Personal"), "{}", listed.stdout);

    let outside = world.run(&["show", "--id", "personal"], None);
    assert!(!outside.ok);
    assert!(outside.stdout.is_empty(), "{}", outside.stdout);
    assert!(
        outside.stderr.contains("No managed note"),
        "{}",
        outside.stderr
    );
    assert_eq!(
        world.library()["notes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|note| note["id"] == "personal")
            .unwrap()["markdown"],
        "not managed"
    );

    let markdown = "# Week\n\nA <tag> & more\n";
    world.expect(&["create", "--name", "Week & review"], Some(markdown));
    let shown = world.expect(&["show", "Week & review"], None);
    assert_eq!(shown.stdout, markdown);

    let notes = world.library()["notes"].as_array().unwrap().clone();
    let personal = notes.iter().find(|note| note["id"] == "personal").unwrap();
    assert_eq!(personal["markdown"], "not managed");
    let created = notes
        .iter()
        .find(|note| note["title"] == "Week & review")
        .unwrap();
    assert_eq!(created["folder"], "Sensei");
    assert_eq!(created["markdown"], markdown);
    assert!(
        created["html"].is_null(),
        "the library keeps markdown, and Sensei keeps neither"
    );

    let id = created["id"].as_str().unwrap().to_string();
    world.expect(
        &["edit", "--id", &id, "--title", "Renamed"],
        Some("replaced\n"),
    );
    assert_eq!(
        world.expect(&["show", "Renamed"], None).stdout,
        "replaced\n"
    );

    let locked = world.run(&["show", "Locked"], None);
    assert!(!locked.ok);
    assert!(locked.stderr.contains("locked"), "{}", locked.stderr);
    assert!(locked.stdout.is_empty());

    assert!(
        world
            .run(&["create", "--name", "Renamed"], Some("other\n"))
            .ok
    );
    let both = world.run(&["show", "Renamed"], None);
    assert!(!both.ok);
    assert!(both.stderr.contains("--id"), "{}", both.stderr);

    let kept = world.run(&["delete", "--id", &id], Some("no\n"));
    assert!(kept.ok, "{}", kept.stderr);
    assert!(
        kept.stderr.contains("Nothing was deleted"),
        "{}",
        kept.stderr
    );
    let removed = world.expect(&["delete", "--id", &id], Some("yes\n"));
    assert!(removed.stdout.contains("Deleted"), "{}", removed.stdout);
    let notes = world.library()["notes"].as_array().unwrap().clone();
    assert!(notes.iter().all(|note| note["id"] != id));
    assert!(notes.iter().any(|note| note["title"] == "Personal"));
    assert!(notes.iter().any(|note| note["markdown"] == "other\n"));
}

#[test]
fn status_reports_a_missing_account_without_writing() {
    let world = World::new();
    world.expect(&["setup", "--account", "On My Mac", "--as", "local"], None);
    let before = fs::read(world.notes.with_file_name("notes.json")).unwrap();
    let status = world.expect(&["status"], None);
    assert!(
        status.stdout.contains("Notes are ready."),
        "{}",
        status.stdout
    );
    assert!(status.stdout.contains("On My Mac"), "{}", status.stdout);
    // Setup created the folder. Status must not change the library further.
    world.expect(&["status"], None);
    assert_eq!(
        before,
        fs::read(world.notes.with_file_name("notes.json")).unwrap()
    );

    let unknown = world.run(&["setup", "--account", "Work"], None);
    assert!(!unknown.ok);
    assert!(unknown.stderr.contains("Work"), "{}", unknown.stderr);
}

#[test]
fn json_list_omits_note_text() {
    let world = World::new();
    world.expect(&["setup", "--account", "iCloud"], None);
    world.expect(&["create", "--name", "Token"], Some("secret-body\n"));
    let listed = world.expect(&["list", "--json"], None);
    let value: Value = serde_json::from_str(&listed.stdout).unwrap();
    let text = value.to_string();
    assert!(!text.contains("secret-body"), "{text}");
    assert!(text.contains("Token"), "{text}");
    assert!(text.contains("Locked"), "{text}");
}
