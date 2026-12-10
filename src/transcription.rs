use anyhow::{Context, Result, bail};
use std::{
    fs::File,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

#[derive(Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

pub fn check() -> Receiver<Result<()>> {
    let (send, receive) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("sensei-speech-check".into())
        .spawn(move || {
            let _ = send.send(native::run(None, None, &Mutex::new(None)).map(|_| ()));
        });
    receive
}

pub struct Job {
    pub result: Receiver<Result<Vec<Segment>>>,
    update: Arc<Mutex<Option<String>>>,
}

impl Job {
    fn spawn(path: Option<PathBuf>, input: Option<LiveReader>) -> Result<Self> {
        let (sender, result) = mpsc::channel();
        let update = Arc::new(Mutex::new(None));
        let worker_update = update.clone();
        thread::Builder::new()
            .name("sensei-speech".into())
            .spawn(move || {
                let result = native::run(path, input, &worker_update).and_then(|segments| {
                    if segments.is_empty() {
                        bail!("No speech detected");
                    }
                    Ok(segments)
                });
                if let Err(error) = &result {
                    *worker_update.lock().unwrap() = Some(format!("Transcription: {error:#}"));
                }
                let _ = sender.send(result);
            })?;
        Ok(Self { result, update })
    }

    pub fn take_update(&self) -> Option<String> {
        self.update.lock().unwrap().take()
    }
}

pub fn file(path: PathBuf) -> Result<Job> {
    Job::spawn(Some(path), None)
}

#[derive(Default)]
struct Published {
    frames: u64,
    finished: bool,
}

// The recorder publishes only flushed frames. A slow model can catch up from
// disk without queuing PCM in memory or holding up capture.
#[derive(Default)]
struct Feed {
    state: Mutex<Published>,
    ready: Condvar,
}

struct LiveReader {
    #[cfg(macos_transcription)]
    file: File,
    #[cfg(macos_transcription)]
    feed: Arc<Feed>,
    #[cfg(macos_transcription)]
    cursor: u64,
}

pub struct Live {
    pub job: Job,
    feed: Arc<Feed>,
}

impl Live {
    pub fn start(input: File) -> Result<Self> {
        #[cfg(macos_transcription)]
        {
            let mut input = input;
            // Parse the header without buffering so the read position is at the PCM data.
            hound::WavReader::new(&mut input).context("Cannot read live WAV header")?;
            let feed = Arc::new(Feed::default());
            let job = Job::spawn(
                None,
                Some(LiveReader {
                    file: input,
                    feed: feed.clone(),
                    cursor: 0,
                }),
            )?;
            Ok(Self { job, feed })
        }
        #[cfg(not(macos_transcription))]
        {
            drop(input);
            bail!("{}", native::UNAVAILABLE);
        }
    }

    pub fn publish(&self, frames: u64) {
        self.feed.state.lock().unwrap().frames = frames;
        self.feed.ready.notify_one();
    }

    pub fn finish(&self, frames: u64) -> Result<Vec<Segment>> {
        self.publish(frames);
        self.close();
        self.job
            .result
            .recv_timeout(Duration::from_secs(30))
            .context("Live transcription did not finish after saving the recording")?
    }

    fn close(&self) {
        self.feed.state.lock().unwrap().finished = true;
        self.feed.ready.notify_one();
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(not(macos_transcription))]
mod native {
    use super::*;

    pub const UNAVAILABLE: &str = if cfg!(target_os = "macos") {
        "This build does not include Apple transcription"
    } else {
        "Requires a supported Mac with macOS 26 or later"
    };

    pub fn run(
        _: Option<PathBuf>,
        _: Option<LiveReader>,
        _: &Mutex<Option<String>>,
    ) -> Result<Vec<Segment>> {
        bail!("{UNAVAILABLE}")
    }
}

#[cfg(macos_transcription)]
mod native {
    use super::*;
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        io::Read,
        os::unix::ffi::OsStrExt,
        ptr,
    };

    type Output = unsafe extern "C" fn(*mut c_void, i32, f64, f64, *const c_char);
    type Input = unsafe extern "C" fn(*mut c_void, *mut i16, i32) -> i32;

    unsafe extern "C" {
        fn sensei_speech(
            mode: i32,
            path: *const c_char,
            context: *mut c_void,
            output: Output,
            input: Option<Input>,
        );
    }

    #[derive(Default)]
    struct Results {
        error: Option<String>,
        segments: Vec<Segment>,
    }

    struct Call<'a> {
        results: Mutex<Results>,
        update: &'a Mutex<Option<String>>,
        reader: Mutex<Option<LiveReader>>,
        live: bool,
    }

    pub fn run(
        path: Option<PathBuf>,
        input: Option<LiveReader>,
        update: &Mutex<Option<String>>,
    ) -> Result<Vec<Segment>> {
        let live = input.is_some();
        let path = path
            .map(|path| CString::new(path.as_os_str().as_bytes()))
            .transpose()?;
        let call = Call {
            results: Mutex::default(),
            update,
            reader: Mutex::new(input),
            live,
        };
        // The bridge waits for all Swift work and callbacks before returning.
        unsafe {
            sensei_speech(
                i32::from(live || path.is_some()),
                path.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
                ptr::from_ref(&call).cast_mut().cast(),
                output,
                live.then_some(input_frames),
            );
        }
        let mut results = call.results.into_inner().unwrap();
        if let Some(error) = results.error {
            bail!("{error}");
        }
        results.segments.sort_by(|a, b| a.start.total_cmp(&b.start));
        Ok(results.segments)
    }

    unsafe extern "C" fn output(
        context: *mut c_void,
        kind: i32,
        start: f64,
        end: f64,
        text: *const c_char,
    ) {
        // The bridge supplies a valid context and a NUL-terminated string for this call.
        let call = unsafe { &*context.cast::<Call<'_>>() };
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        match kind {
            0 => call.results.lock().unwrap().error = Some(text.into_owned()),
            1 | 2 => *call.update.lock().unwrap() = Some(text.into_owned()),
            3 if start.is_finite()
                && end.is_finite()
                && end >= start
                && !text.trim().is_empty() =>
            {
                if call.live {
                    *call.update.lock().unwrap() = Some(text.trim().to_owned());
                }
                call.results.lock().unwrap().segments.push(Segment {
                    start,
                    end,
                    text: text.trim().to_owned(),
                });
            }
            _ => {}
        }
    }

    unsafe extern "C" fn input_frames(
        context: *mut c_void,
        samples: *mut i16,
        capacity: i32,
    ) -> i32 {
        let call = unsafe { &*context.cast::<Call<'_>>() };
        let mut input = call.reader.lock().unwrap();
        let Some(reader) = &mut *input else {
            return -1;
        };
        let count = {
            let state = reader.feed.state.lock().unwrap();
            let state = reader
                .feed
                .ready
                .wait_while(state, |state| {
                    state.frames == reader.cursor && !state.finished
                })
                .unwrap();
            state
                .frames
                .saturating_sub(reader.cursor)
                .min(capacity as u64) as usize
        };
        // Stereo PCM16 is little-endian on disk and on both supported Mac targets.
        let bytes = unsafe { std::slice::from_raw_parts_mut(samples.cast::<u8>(), count * 4) };
        if reader.file.read_exact(bytes).is_err() {
            return -1;
        }
        reader.cursor += count as u64;
        count as i32
    }
}
