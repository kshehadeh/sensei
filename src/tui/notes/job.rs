//! Runs one Notes operation at a time away from the drawing loop.

use crate::process::Control;
use anyhow::{Result, anyhow};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
};

pub(in crate::tui) const WORKER_NAME: &str = "sensei-notes";

/// Describes the step an operation is on.
#[derive(Clone, Default)]
pub struct Progress {
    waiting: Arc<AtomicBool>,
}

/// A running operation. Dropping it cancels the operation and waits for it.
pub struct Job<T> {
    receiver: Receiver<Result<T>>,
    control: Control,
    progress: Progress,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(work: impl FnOnce(&Control, &Progress) -> Result<T> + Send + 'static) -> Self {
        let progress = Progress::default();
        let slow = progress.waiting.clone();
        let control = Control::on_slow(move || slow.store(true, Ordering::Relaxed));
        let worker_control = control.clone();
        let worker_progress = progress.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(WORKER_NAME.into())
            .spawn(move || {
                let result =
                    catch_unwind(AssertUnwindSafe(|| work(&worker_control, &worker_progress)))
                        .unwrap_or_else(|_| Err(anyhow!("The operation stopped unexpectedly")));
                let _ = sender.send(result);
            })
            .expect("Cannot start the notes worker");
        Self {
            receiver,
            control,
            progress,
            thread: Some(thread),
        }
    }

    pub fn result(&self) -> Option<Result<T>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(anyhow!("The operation stopped unexpectedly")))
            }
        }
    }
}

impl<T> Job<T> {
    /// Whether Notes is taking long enough to be asking for permission.
    pub fn is_waiting(&self) -> bool {
        self.progress.waiting.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.control.cancel();
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
