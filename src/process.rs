//! Runs other programs without putting content in their arguments, and lets a
//! running operation be canceled.

use anyhow::{Context, Result};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const POLL: Duration = Duration::from_millis(10);

/// Content streamed to a command. It is read on another thread.
pub type Input = Box<dyn Read + Send>;

/// How long a command may run before it is reported as slow.
const SLOW: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1500 });

/// Watches over running commands, which can wait indefinitely for the user to
/// approve access in another window.
#[derive(Clone, Default)]
pub struct Control {
    cancelled: Arc<AtomicBool>,
    on_slow: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Control {
    /// Call `notify` for each command that has not finished promptly.
    pub fn on_slow(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            on_slow: Some(Arc::new(notify)),
            ..Self::default()
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// The error returned when a command was stopped by [`Control::cancel`].
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Canceled")
    }
}
impl std::error::Error for Cancelled {}

pub struct Output {
    pub status: ExitStatus,
    /// Wiped when dropped, since it may hold secret values.
    pub stdout: Zeroizing<Vec<u8>>,
    pub stderr: Vec<u8>,
}

/// Run a command to completion. If `input` cannot be read in full the command
/// is killed before it sees the end of its input, so that it never acts on
/// partial content.
pub fn run(
    program: &OsStr,
    args: &[&str],
    input: Option<Input>,
    control: &Control,
) -> Result<Output> {
    if control.is_cancelled() {
        return Err(Cancelled.into());
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Separate threads keep the pipes moving so neither side can block the
    // other. They are only joined after a normal exit: when a command is
    // killed, a helper it started may still hold the pipes open.
    let stdout = read_all(child.stdout.take().context("Missing command output")?);
    let stderr = read_all(child.stderr.take().context("Missing command errors")?);
    let mut writer = match (input, child.stdin.take()) {
        (Some(input), Some(stdin)) => Some(thread::spawn(move || feed(input, stdin))),
        _ => None,
    };
    let started = Instant::now();
    let mut on_slow = control.on_slow.as_ref();
    let status = loop {
        if control.is_cancelled() {
            stop(&mut child);
            return Err(Cancelled.into());
        }
        if writer.as_ref().is_some_and(|writer| writer.is_finished()) {
            let fed = writer
                .take()
                .and_then(|writer| writer.join().ok())
                .context("Cannot send content to the command")?;
            // The unfinished pipe in the error stays open until after the kill.
            if let Err((error, _stdin)) = fed {
                stop(&mut child);
                return Err(error).context("Cannot read the content to send");
            }
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= SLOW {
            if let Some(notify) = on_slow.take() {
                notify();
            }
        }
        thread::sleep(POLL);
    };
    // Ctrl+C reaches the command too, so it may fail before it is stopped here.
    if control.is_cancelled() && !status.success() {
        return Err(Cancelled.into());
    }
    let join = |reader: thread::JoinHandle<io::Result<Zeroizing<Vec<u8>>>>| {
        reader
            .join()
            .map_err(|_| anyhow::anyhow!("Cannot read command output"))?
            .context("Cannot read command output")
    };
    Ok(Output {
        status,
        stdout: join(stdout)?,
        stderr: join(stderr)?.to_vec(),
    })
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn read_all(
    mut source: impl Read + Send + 'static,
) -> thread::JoinHandle<io::Result<Zeroizing<Vec<u8>>>> {
    thread::spawn(move || {
        let mut data = Zeroizing::new(vec![]);
        source.read_to_end(&mut data)?;
        Ok(data)
    })
}

fn feed(mut input: Input, mut stdin: ChildStdin) -> Result<(), (io::Error, ChildStdin)> {
    let mut buffer = Zeroizing::new(vec![0; 64 * 1024]);
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err((error, stdin)),
        };
        match stdin.write_all(&buffer[..count]) {
            Ok(()) => {}
            // The command stopped reading; its exit status explains why.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err((error, stdin)),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn sh(script: &str, input: Option<Input>, cancel: &Control) -> Result<Output> {
        run(OsStr::new("sh"), &["-c", script], input, cancel)
    }

    #[test]
    fn large_content_passes_through_without_blocking() {
        let content: Vec<u8> = (0..3_000_000_u32).map(|n| n as u8).collect();
        let output = sh(
            "cat; echo problem >&2; exit 3",
            Some(Box::new(io::Cursor::new(content.clone()))),
            &Control::default(),
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(*output.stdout == content);
        assert_eq!(output.stderr, b"problem\n");
        // A command that ignores its input is not an error.
        let output = sh(
            "exit 0",
            Some(Box::new(io::Cursor::new(content))),
            &Control::default(),
        );
        assert!(output.unwrap().status.success());
    }

    #[test]
    fn cancellation_stops_a_blocked_command() {
        let cancel = Control::default();
        let other = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            other.cancel();
        });
        let started = Instant::now();
        // The background sleep keeps the output pipe open after the kill.
        let error = sh("sleep 20 & sleep 20", None, &cancel).err().unwrap();
        assert!(error.is::<Cancelled>());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(sh("true", None, &cancel).err().unwrap().is::<Cancelled>());
    }

    #[test]
    fn slow_commands_are_reported_once_each() {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let control = Control::on_slow(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        sh("true", None, &control).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 0);
        sh("sleep 0.3", None, &control).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn unreadable_content_never_looks_complete() {
        struct Failing(bool);
        impl Read for Failing {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if std::mem::replace(&mut self.0, true) {
                    return Err(io::Error::other("disk failed"));
                }
                buffer[..4].copy_from_slice(b"part");
                Ok(4)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("finished");
        let script = format!("cat >/dev/null; touch '{}'", marker.display());
        let error = sh(&script, Some(Box::new(Failing(false))), &Control::default())
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("disk failed"));
        thread::sleep(Duration::from_millis(100));
        assert!(!marker.exists(), "the command saw a complete input");
    }
}
