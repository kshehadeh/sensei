//! Runs one tab operation at a time away from the drawing loop.

use crate::process::Control;
use anyhow::{Result, anyhow};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
};

/// Describes the step an operation is on.
#[derive(Clone, Default)]
pub struct Progress {
    text: Arc<Mutex<String>>,
    waiting: Arc<AtomicBool>,
}

impl Progress {
    pub fn set(&self, text: String) {
        if let Ok(mut current) = self.text.lock() {
            *current = text;
        }
        // An earlier wait is over once another step begins.
        self.waiting.store(false, Ordering::Relaxed);
    }
}

/// A running operation. Dropping it cancels the operation and waits for it to
/// clean up, so that quitting never leaves part of a secret on disk.
pub struct Job<T> {
    receiver: Receiver<Result<T>>,
    control: Control,
    progress: Progress,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Job<T> {
    /// Run `work` on a thread named `worker`. The workspace's panic hook
    /// recognizes the name, so the worker's own panic report stays inside it.
    pub fn start(
        worker: &'static str,
        work: impl FnOnce(&Control, &Progress) -> Result<T> + Send + 'static,
    ) -> Self {
        let progress = Progress::default();
        let worker_progress = progress.clone();
        let slow = progress.waiting.clone();
        let control = Control::on_slow(move || slow.store(true, Ordering::Relaxed));
        let worker_control = control.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(worker.into())
            .spawn(move || {
                let result =
                    catch_unwind(AssertUnwindSafe(|| work(&worker_control, &worker_progress)))
                        .unwrap_or_else(|_| Err(anyhow!("The operation stopped unexpectedly")));
                let _ = sender.send(result);
            })
            .unwrap_or_else(|error| panic!("Cannot start {worker}: {error}"));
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
    /// Whether the operation has taken long enough to tell the user, such as
    /// while a provider waits for approval.
    pub fn is_waiting(&self) -> bool {
        self.progress.waiting.load(Ordering::Relaxed)
    }

    /// The current step, if the operation describes its steps.
    pub fn step(&self) -> Option<String> {
        let text = self.progress.text.lock().ok()?;
        Some(text.clone()).filter(|text| !text.is_empty())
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
