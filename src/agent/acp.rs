//! A minimal Agent Client Protocol client: it starts a coding agent, sends one
//! prompt, and returns the text of the answer.
//!
//! The agent is offered no file or terminal access, runs in an empty temporary
//! folder, and has every permission request rejected, so it can answer only
//! from the prompt. It is still a program running as the user.

use crate::process::{Cancelled, Control};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const PROTOCOL: u64 = 1;
const POLL: Duration = Duration::from_millis(50);
/// How long to wait for agent shutdown or for its stderr to finish draining.
const GRACE: Duration = Duration::from_secs(1);
/// Limits on what a misbehaving agent can make Sensei keep in memory.
const MAX_LINE: u64 = 8 << 20;
const MAX_REPLY: usize = 1 << 20;
const MAX_ERRORS: usize = 4 << 10;

/// Credentials for Sensei's own use that an agent has no need for.
const PRIVATE: &[&str] = &[
    "SENSEI_CATALOG_KEY",
    "OP_SERVICE_ACCOUNT_TOKEN",
    "OP_CONNECT_TOKEN",
];

/// How to start an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The agent's name for messages.
    pub name: String,
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: &'static [(&'static str, &'static str)],
}

impl Launch {
    /// The command line, for display.
    pub fn command_line(&self) -> String {
        std::iter::once(&self.program)
            .chain(&self.args)
            .map(|word| word.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Send one prompt and return the agent's answer.
pub fn ask(launch: &Launch, prompt: &str, control: &Control) -> Result<String> {
    let folder = tempfile::Builder::new()
        .prefix("sensei-agent-")
        .tempdir()
        .context("Cannot create a folder for the agent")?;
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .envs(launch.env.iter().copied())
        .current_dir(folder.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if PRIVATE.contains(&&*text) || text.starts_with("OP_SESSION") {
            command.env_remove(&name);
        }
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("Cannot start {} ({})", launch.name, launch.command_line()))?;
    let (errors, drained) = keep_errors(child.stderr.take().context("Missing agent errors")?);
    let mut connection = Connection {
        outgoing: write_lines(child.stdin.take().context("Missing agent input")?),
        incoming: read_lines(child.stdout.take().context("Missing agent output")?),
        next: 0,
        session: None,
        reply: String::new(),
        control,
    };
    let answer = connection.run(folder.path(), prompt);
    // Closing its input asks the agent to exit.
    drop(connection);
    stop(&mut child);
    answer.map_err(|error| {
        if error.is::<Cancelled>() {
            return error;
        }
        // Process exit and stdout EOF can both precede the stderr reader.
        // Bound the wait because a descendant may still hold the pipe open.
        let _ = drained.recv_timeout(GRACE);
        let errors = errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default();
        let errors = String::from_utf8_lossy(&errors);
        match errors.trim() {
            "" => anyhow!("{}: {error:#}", launch.name),
            output => anyhow!(
                "{}: {error:#}\n\nOutput from the agent:\n{output}",
                launch.name
            ),
        }
    })
}

/// Wait briefly for the agent to exit, then end it.
fn stop(child: &mut Child) {
    let started = Instant::now();
    while started.elapsed() < GRACE {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Write from another thread, so an agent that stops reading cannot block.
fn write_lines(mut stdin: impl Write + Send + 'static) -> Sender<String> {
    let (sender, receiver) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in receiver {
            if writeln!(stdin, "{line}")
                .and_then(|()| stdin.flush())
                .is_err()
            {
                break;
            }
        }
    });
    sender
}

/// Read JSON messages, skipping anything else the agent prints.
fn read_lines(stdout: impl Read + Send + 'static) -> Receiver<Value> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        loop {
            let mut line = vec![];
            match stdout.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if let Ok(message) = serde_json::from_slice(&line)
                && sender.send(message).is_err()
            {
                break;
            }
        }
    });
    receiver
}

/// Keep the end of what the agent prints as errors, to explain a failure.
fn keep_errors(mut stderr: impl Read + Send + 'static) -> (Arc<Mutex<Vec<u8>>>, Receiver<()>) {
    let kept = Arc::new(Mutex::new(vec![]));
    let shared = kept.clone();
    let (done, drained) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = [0; 1024];
        while let Ok(count @ 1..) = stderr.read(&mut buffer) {
            let Ok(mut kept) = shared.lock() else { break };
            kept.extend_from_slice(&buffer[..count]);
            let excess = kept.len().saturating_sub(MAX_ERRORS);
            kept.drain(..excess);
        }
        let _ = done.send(());
    });
    (kept, drained)
}

struct Connection<'a> {
    outgoing: Sender<String>,
    incoming: Receiver<Value>,
    next: u64,
    session: Option<String>,
    reply: String,
    control: &'a Control,
}

impl Connection<'_> {
    fn run(&mut self, folder: &Path, prompt: &str) -> Result<String> {
        let initialized = self.call(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
                "clientInfo": { "name": "sensei", "version": crate::cli::VERSION },
            }),
        )?;
        let version = &initialized["protocolVersion"];
        ensure!(
            version.as_u64() == Some(PROTOCOL),
            "It speaks version {version} of the Agent Client Protocol, but Sensei needs {PROTOCOL}"
        );
        let session = self.call(
            "session/new",
            json!({ "cwd": folder.to_string_lossy(), "mcpServers": [] }),
        )?;
        let session = session["sessionId"]
            .as_str()
            .filter(|session| !session.is_empty())
            .context("It did not start a session")?
            .to_string();
        self.session = Some(session.clone());
        let turn = self.call(
            "session/prompt",
            json!({ "sessionId": session, "prompt": [{ "type": "text", "text": prompt }] }),
        )?;
        match turn["stopReason"].as_str() {
            Some("end_turn") => Ok(std::mem::take(&mut self.reply)),
            Some("refusal") => bail!("It refused to answer"),
            Some("max_tokens" | "max_turn_requests") => {
                bail!("It stopped before finishing its answer")
            }
            other => bail!("It stopped unexpectedly ({})", other.unwrap_or("no reason")),
        }
    }

    fn send(&self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");
        // If the agent has exited, the closed output explains it better.
        let _ = self.outgoing.send(message.to_string());
    }

    /// Send a request and wait for its result, serving the agent meanwhile.
    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        self.send(json!({ "id": id, "method": method, "params": params }));
        loop {
            if self.control.is_cancelled() {
                if let Some(session) = &self.session {
                    let params = json!({ "sessionId": session });
                    self.send(json!({ "method": "session/cancel", "params": params }));
                }
                return Err(Cancelled.into());
            }
            let mut message = match self.incoming.recv_timeout(POLL) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => bail!("It exited before answering"),
            };
            if message["method"].is_string() {
                self.serve(&message)?;
            } else if message["id"] == id {
                if let Some(error) = message.get("error").filter(|error| !error.is_null()) {
                    let reason = error["message"].as_str().unwrap_or("unknown error");
                    bail!("{reason} ({method})");
                }
                return Ok(message["result"].take());
            }
        }
    }

    /// Collect answer text, and turn down everything the agent asks for.
    fn serve(&mut self, message: &Value) -> Result<()> {
        let method = message["method"].as_str().unwrap_or_default();
        if method == "session/update" {
            let update = &message["params"]["update"];
            if update["sessionUpdate"] == "agent_message_chunk" {
                let text = update["content"]["text"].as_str().unwrap_or_default();
                ensure!(
                    self.reply.len() + text.len() <= MAX_REPLY,
                    "Its answer is too long"
                );
                self.reply.push_str(text);
            }
            return Ok(());
        }
        let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
            return Ok(());
        };
        self.send(if method == "session/request_permission" {
            json!({ "id": id, "result": { "outcome": rejection(&message["params"]) } })
        } else {
            let reason = format!("Sensei does not support {method}");
            json!({ "id": id, "error": { "code": -32601, "message": reason } })
        });
        Ok(())
    }
}

/// Choose an option that rejects the request, or cancel if there is none.
fn rejection(params: &Value) -> Value {
    let options = params["options"].as_array().map_or(&[][..], Vec::as_slice);
    ["reject_once", "reject_always"]
        .iter()
        .find_map(|kind| options.iter().find(|option| option["kind"] == *kind))
        .map_or_else(
            || json!({ "outcome": "cancelled" }),
            |option| json!({ "outcome": "selected", "optionId": option["optionId"] }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_are_always_turned_down() {
        let options = |kinds: &[&str]| {
            let options: Vec<Value> = kinds
                .iter()
                .map(|kind| json!({ "optionId": format!("id-{kind}"), "kind": kind }))
                .collect();
            rejection(&json!({ "options": options }))
        };
        assert_eq!(
            options(&["allow_once", "reject_always", "reject_once"])["optionId"],
            "id-reject_once"
        );
        assert_eq!(options(&["allow_always"])["outcome"], "cancelled");
        assert_eq!(rejection(&Value::Null)["outcome"], "cancelled");
    }
}
