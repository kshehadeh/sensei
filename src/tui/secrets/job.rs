//! Runs one vault operation at a time away from the drawing loop.

use crate::secrets::Control;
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

pub(in crate::tui) const WORKER_NAME: &str = "sensei-secrets";

/// A running operation. Dropping it cancels the operation and waits for it to
/// clean up, so that quitting never leaves part of a secret on disk.
pub struct Job<T> {
    receiver: Receiver<Result<T>>,
    control: Control,
    waiting: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(work: impl FnOnce(&Control) -> Result<T> + Send + 'static) -> Self {
        let waiting = Arc::new(AtomicBool::new(false));
        let slow = waiting.clone();
        let control = Control::on_slow(move || slow.store(true, Ordering::Relaxed));
        let worker_control = control.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(WORKER_NAME.into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| work(&worker_control)))
                    .unwrap_or_else(|_| Err(anyhow!("The operation stopped unexpectedly")));
                let _ = sender.send(result);
            })
            .expect("Cannot start the secrets worker");
        Self {
            receiver,
            control,
            waiting,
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
    /// Whether the provider is taking long enough to be asking for approval.
    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Relaxed)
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
