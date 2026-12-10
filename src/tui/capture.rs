use crate::{
    cli::RecordArgs,
    recorder::{self, Event},
};
use anyhow::Result;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
};

pub(super) const WORKER_NAME: &str = "sensei-capture";

pub enum Message {
    Event(Event),
    Finished(Result<(), String>),
}

pub struct Session {
    pub receiver: Receiver<Message>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    pub fn start(args: RecordArgs) -> Self {
        Self::spawn(move |stop, emit| recorder::run(args, stop, emit))
    }

    pub(super) fn spawn(
        worker: impl FnOnce(Arc<AtomicBool>, Box<dyn FnMut(Event) + Send>) -> Result<()>
        + Send
        + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(WORKER_NAME.into())
            .spawn(move || {
                let events = sender.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker(
                        worker_stop,
                        Box::new(move |event| {
                            let _ = events.send(Message::Event(event));
                        }),
                    )
                }));
                let result = match result {
                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                    Err(payload) => {
                        let message = payload
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| payload.downcast_ref::<&str>().copied())
                            .unwrap_or("unknown panic");
                        Err(format!("Recording worker panicked: {message}"))
                    }
                };
                let _ = sender.send(Message::Finished(result));
            })
            .expect("Cannot start recording worker");
        Self {
            receiver,
            stop,
            thread: Some(thread),
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn worker_panics_are_reported_as_failures() {
        let session = Session::spawn(|_, _| panic!("fixture panic"));
        let Message::Finished(Err(error)) = session
            .receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
        else {
            panic!("missing worker failure")
        };
        assert!(error.contains("fixture panic"));
    }

    #[test]
    fn repeated_start_stop_finalizes_before_completion() {
        for _ in 0..3 {
            let session = Session::spawn(|stop, mut emit| {
                emit(Event::Progress(Duration::ZERO));
                while !stop.load(Ordering::Relaxed) {
                    thread::park_timeout(Duration::from_millis(1));
                }
                emit(Event::Saved {
                    path: "fixture.wav".into(),
                    elapsed: Duration::from_secs(1),
                    partial: false,
                });
                Ok(())
            });
            assert!(matches!(
                session
                    .receiver
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap(),
                Message::Event(Event::Progress(_))
            ));
            session.stop();
            session.stop();
            assert!(matches!(
                session
                    .receiver
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap(),
                Message::Event(Event::Saved { .. })
            ));
            assert!(matches!(
                session
                    .receiver
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap(),
                Message::Finished(Ok(()))
            ));
        }
    }

    #[test]
    fn failed_start_and_quit_cleanup() {
        let session = Session::spawn(|_, _| anyhow::bail!("permission denied"));
        assert!(matches!(
            session
                .receiver
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            Message::Finished(Err(_))
        ));
        let stopped = Arc::new(AtomicBool::new(false));
        let done = stopped.clone();
        let session = Session::spawn(move |stop, _| {
            while !stop.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(1));
            }
            done.store(true, Ordering::Relaxed);
            Ok(())
        });
        drop(session);
        assert!(stopped.load(Ordering::Relaxed));
    }
}
