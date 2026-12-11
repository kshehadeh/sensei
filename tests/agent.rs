//! Tests of the coding agent against a simulated one.

use sensei::{
    agent::Agent,
    process::{Cancelled, Control},
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn fake_agent(mode: &str) -> Agent {
    let name = format!("fakeagent{}", std::env::consts::EXE_SUFFIX);
    let path = Path::new(env!("CARGO_BIN_EXE_sensei"))
        .with_file_name("examples")
        .join(name);
    assert!(
        path.is_file(),
        "{} is missing; run `cargo test` or `cargo build --example fakeagent`",
        path.display()
    );
    Agent::Command(vec![path.to_str().unwrap().into(), mode.into()])
}

#[test]
fn answers_come_only_from_the_prompt() {
    // Run again with credentials set, which tests must not change for others.
    if std::env::var_os("SENSEI_TEST_AGENT").is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "answers_come_only_from_the_prompt",
                "--nocapture",
            ])
            .env("SENSEI_TEST_AGENT", "1")
            .env("OP_SERVICE_ACCOUNT_TOKEN", "secret")
            .env("SENSEI_CATALOG_KEY", "secret")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && output.contains("1 passed"),
            "{output}"
        );
        return;
    }
    let prompt = format!("line one\nline \"two\" 项目 {}", "x".repeat(300_000));
    let answer = fake_agent("probe")
        .ask(&prompt, &Control::default())
        .unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["fileError"], -32601);
    assert_eq!(answer["fileId"], "a");
    assert_eq!(answer["permission"], "no");
    assert_eq!(answer["files"], 0);
    assert_eq!(answer["secret"], false);
    assert!(answer["prompt"] == prompt.as_str());
}

#[test]
fn failures_explain_themselves() {
    for (mode, expected) in [
        ("crash", "sign in first"),
        ("login", "Authentication required"),
        ("version", "version 99"),
        ("refuse", "refused"),
    ] {
        let error = fake_agent(mode).ask("x", &Control::default()).unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{mode}: {error}");
        assert!(error.contains("Output from the agent:"), "{mode}: {error}");
    }
    let missing = Agent::Command(vec!["/nonexistent/agent".into()]);
    let error = missing.ask("x", &Control::default()).unwrap_err();
    assert!(error.to_string().contains("not found"), "{error}");
}

#[test]
fn a_silent_agent_can_be_canceled() {
    let control = Control::default();
    let canceler = control.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceler.cancel();
    });
    let started = Instant::now();
    let error = fake_agent("hang").ask("x", &control).unwrap_err();
    assert!(error.is::<Cancelled>());
    assert!(started.elapsed() < Duration::from_secs(5));
}

struct Home(tempfile::TempDir);

impl Home {
    fn config(&self) -> PathBuf {
        self.0.path().join("config.toml")
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_sensei"))
            .arg("agent")
            .args(args)
            .env("SENSEI_CONFIG", self.config())
            .env("PATH", self.0.path())
            .env_remove("SENSEI_INTERACTIVE")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).unwrap())
    }
}

#[test]
fn the_agent_is_a_general_setting() {
    let home = Home(tempfile::tempdir().unwrap());
    std::fs::write(home.config(), "# Mine\nrecordings_dir = \"~/Audio\"\n").unwrap();
    let (ok, shown) = home.run(&["show"]);
    assert!(ok && shown.contains("No coding agent is set"), "{shown}");
    let (ok, set) = home.run(&["set", "claude"]);
    assert!(ok && set.contains("set to Claude Code"), "{set}");
    assert!(
        set.contains("Not ready") && set.contains("npm install"),
        "{set}"
    );
    let (ok, list) = home.run(&["list"]);
    assert!(
        ok && list.lines().any(|line| line.starts_with("*  claude")),
        "{list}"
    );
    assert!(
        list.contains("install: npm install -g @google/gemini-cli"),
        "{list}"
    );

    let (ok, set) = home.run(&["set", "my-agent", "--acp", "-c", "x"]);
    assert!(ok && set.contains("set to my-agent --acp -c x"), "{set}");
    let saved = std::fs::read_to_string(home.config()).unwrap();
    assert!(saved.starts_with("# Mine\nrecordings_dir"), "{saved}");
    assert!(
        saved.contains(r#"command = ["my-agent", "--acp", "-c", "x"]"#),
        "{saved}"
    );
    assert!(home.run(&["clear"]).0);
    let cleared = std::fs::read_to_string(home.config()).unwrap();
    assert_eq!(cleared, "# Mine\nrecordings_dir = \"~/Audio\"\n");

    let (ok, none) = home.run(&["set"]);
    assert!(!ok && none.contains("None of the agents"), "{none}");
}
