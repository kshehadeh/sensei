use std::process::{Command, Stdio};

fn setup() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sensei"));
    cmd.args(["memory", "setup"]).stdin(Stdio::null());
    cmd
}

#[test]
fn detects_cli_and_adapter_without_assuming_codex() {
    let temp = tempfile::tempdir().unwrap();
    let run = || setup().env("PATH", temp.path()).output().unwrap();
    assert!(String::from_utf8_lossy(&run().stderr).contains("No supported agents"));
    for name in ["claude", "codex-acp"] {
        let path = temp
            .path()
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&path, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let result = run();
    assert!(!result.status.success());
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("Claude Code")
            && message.contains("Codex")
            && !message.contains("Gemini CLI"),
        "{message}"
    );
}

#[test]
fn explicit_targets_only_write_selected_files() {
    let temp = tempfile::tempdir().unwrap();
    let run = || {
        let mut cmd = setup();
        cmd.env("CODEX_HOME", temp.path())
            .env("CLAUDE_CONFIG_DIR", temp.path())
            .args(["--agent", "codex,claude", "--agent", "codex"]);
        cmd
    };
    assert!(run().arg("--dry-run").output().unwrap().status.success());
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
    let output = run().output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 2);
    for name in ["AGENTS.md", "CLAUDE.md"] {
        assert!(
            std::fs::read_to_string(temp.path().join(name))
                .unwrap()
                .contains("memory_search")
        );
    }
}
