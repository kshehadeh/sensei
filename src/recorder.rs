use crate::{
    audio::{Mixer, Packet, RATE, Track, TrackConverter, pcm16},
    backend::{self, Capture},
    catalog::Catalog,
    cli::{RecordArgs, Source},
    output::Output,
    transcription::Live,
};
use anyhow::{Context, Result, bail};
use std::{
    io::{BufWriter, IsTerminal, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MAX_DURATION: Duration = Duration::from_secs(6 * 3600);
const LOOKAHEAD: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub enum Event {
    Started {
        path: PathBuf,
        source: Source,
        limit: Duration,
    },
    Progress(Duration),
    Saved {
        path: PathBuf,
        elapsed: Duration,
        partial: bool,
    },
    Warning(String),
    Input(String),
    TranscriptPreview(String),
    TranscriptSaved,
    TranscriptWarning(String),
}

pub fn record(args: RecordArgs) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let signal_stop = stop.clone();
    ctrlc::set_handler(move || signal_stop.store(true, Ordering::Relaxed))
        .context("Cannot install shutdown handler")?;
    let terminal = std::io::stderr().is_terminal();
    let args_live = args.live_transcription;
    let mut source = args.source;
    run(args, stop, |event| match event {
        Event::Started {
            path,
            source: selected,
            limit,
        } => {
            source = selected;
            eprintln!(
                "Recording {source} to {}\nCtrl+C to stop. Limit: {}s.",
                path.display(),
                limit.as_secs()
            );
        }
        Event::Progress(elapsed) if terminal && !args_live => {
            eprint!(
                "\rRecording {source} | {:02}:{:02}:{:02}",
                elapsed.as_secs() / 3600,
                elapsed.as_secs() / 60 % 60,
                elapsed.as_secs() % 60
            );
            let _ = std::io::stderr().flush();
        }
        Event::Saved {
            path,
            elapsed,
            partial,
        } => {
            if terminal {
                eprintln!();
            }
            if partial {
                eprintln!("Partial recording saved to {}", path.display());
            } else {
                println!("Saved {} ({:.2}s)", path.display(), elapsed.as_secs_f64());
            }
        }
        Event::Warning(message) => eprintln!("{message}"),
        Event::Input(name) => eprintln!("Microphone: {name}"),
        Event::TranscriptPreview(text) if terminal => eprintln!("{text}"),
        Event::TranscriptSaved => eprintln!("Transcript saved to the Sensei library"),
        Event::TranscriptWarning(text) => eprintln!("{text}"),
        _ => {}
    })
}

pub fn run(args: RecordArgs, stop: Arc<AtomicBool>, emit: impl FnMut(Event)) -> Result<()> {
    let name = args.name.clone();
    run_with(
        args,
        stop,
        emit,
        Capture::start,
        |path, started, source, partial| {
            let mut catalog = Catalog::open_default()?;
            let id =
                catalog.captured(path, started, &source.to_string(), partial, name.as_deref())?;
            Ok((catalog, id))
        },
    )
}

trait CaptureStream {
    fn stop(&mut self) -> Result<()>;
    fn check_device(&self) -> Result<()>;
    fn input_name(&self) -> Option<&str> {
        None
    }
}

impl CaptureStream for Capture {
    fn stop(&mut self) -> Result<()> {
        Capture::stop(self)
    }
    fn check_device(&self) -> Result<()> {
        Capture::check_device(self)
    }
    fn input_name(&self) -> Option<&str> {
        Capture::input_name(self)
    }
}

fn run_with<C: CaptureStream>(
    args: RecordArgs,
    stop: Arc<AtomicBool>,
    mut emit: impl FnMut(Event),
    start: impl FnOnce(Source, Option<&str>, mpsc::SyncSender<Packet>, backend::Failure) -> Result<C>,
    catalog: impl FnOnce(
        &std::path::Path,
        chrono::DateTime<chrono::Utc>,
        Source,
        bool,
    ) -> Result<(Catalog, i64)>,
) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    if args.source == Source::System && args.input_device.is_some() {
        bail!("--input-device only applies to --source mic or both");
    }
    let output = Output::prepare(args.output.as_deref(), args.overwrite)?;
    let failure = Arc::new(Mutex::new(None));
    // Bounded queue; callbacks never block on disk I/O or resampling.
    let (tx, rx) = mpsc::sync_channel(256);
    let mut capture = start(
        args.source,
        args.input_device.as_deref(),
        tx,
        failure.clone(),
    )?;
    if let Some(name) = capture.input_name() {
        emit(Event::Input(name.into()));
    }
    let origin = backend::clock();
    let started = Instant::now();
    let recorded_at = chrono::Utc::now();
    let duration = args.duration.unwrap_or(MAX_DURATION);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(output.file()?), spec)?;
    let mut live = if args.live_transcription {
        match (|| {
            writer.flush()?;
            Live::start(output.file()?)
        })() {
            Ok(live) => Some(live),
            Err(error) => {
                emit(Event::TranscriptWarning(format!(
                    "Live transcription unavailable: {error:#}"
                )));
                None
            }
        }
    } else {
        None
    };
    let mut mixer = Mixer::new(origin, args.source == Source::Both);
    let mut system = TrackConverter::default();
    let mut mic = TrackConverter::default();
    let mut mic_seen = None;
    let mut system_seen = false;
    let mut last_status = Instant::now();
    let mut last_publish = 0;
    let mut last_device_check = Instant::now();
    emit(Event::Started {
        path: output.path().to_path_buf(),
        source: args.source,
        limit: duration,
    });

    let recording: Result<()> = (|| {
        while !stop.load(Ordering::Relaxed) && started.elapsed() < duration {
            if let Some(error) = failure.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                bail!("{error}");
            }
            if last_device_check.elapsed() >= Duration::from_secs(1) {
                capture.check_device()?;
                last_device_check = Instant::now();
            }
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(packet) => {
                    if packet.track == Track::Mic {
                        mic_seen = Some(Instant::now());
                    } else {
                        system_seen = true;
                    }
                    process(packet, &mut system, &mut mic, &mut mixer)?;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("Native audio stream disconnected")
                }
            }
            if args.source.mic()
                && mic_seen.map_or(started.elapsed() > Duration::from_secs(3), |last| {
                    last.elapsed() > Duration::from_secs(3)
                })
            {
                bail!(
                    "Microphone produced no audio for three seconds. Check microphone permission and the selected device"
                );
            }
            let elapsed = started.elapsed().min(duration);
            let ready = elapsed.saturating_sub(LOOKAHEAD).as_secs_f64();
            write_until(&mut writer, &mut mixer, (ready * RATE as f64) as u64)?;
            if let Some(feed) = &live
                && mixer.cursor() - last_publish >= u64::from(RATE / 5)
            {
                match writer.flush() {
                    Ok(()) => {
                        last_publish = mixer.cursor();
                        feed.publish(last_publish);
                    }
                    Err(error) => {
                        live = None;
                        emit(Event::TranscriptWarning(format!(
                            "Live transcription stopped: {error:#}"
                        )));
                    }
                }
            }
            if last_status.elapsed() >= Duration::from_secs(1) {
                emit(Event::Progress(elapsed));
                if let Some(text) = live.as_ref().and_then(|live| live.job.take_update()) {
                    emit(Event::TranscriptPreview(text));
                }
                last_status = Instant::now();
            }
        }
        Ok(())
    })();

    let elapsed = started.elapsed().min(duration);
    let stop_result = capture.stop();
    drop(capture);
    // Stop first, then consume all queued callbacks and resampler tails.
    let finish_result: Result<()> = (|| {
        for packet in rx.try_iter() {
            if packet.track == Track::Mic {
                mic_seen = Some(Instant::now());
            } else {
                system_seen = true;
            }
            process(packet, &mut system, &mut mic, &mut mixer)?;
        }
        for converter in [&mut system, &mut mic] {
            if let Some((timestamp, samples)) = converter.finish()? {
                mixer.push(timestamp, &samples)?;
            }
        }
        write_until(
            &mut writer,
            &mut mixer,
            (elapsed.as_secs_f64() * RATE as f64).round() as u64,
        )?;
        Ok(())
    })();
    let callback_result: Result<()> = match failure
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
    {
        Some(error) => Err(anyhow::anyhow!(error)),
        None if args.source.mic() && mic_seen.is_none() && elapsed >= Duration::from_secs(1) => {
            Err(anyhow::anyhow!(
                "No microphone audio arrived; check microphone permission and the selected device"
            ))
        }
        None => Ok(()),
    };
    let written_frames = u64::from(writer.duration());
    writer.finalize().context("Cannot finalize WAV recording")?;
    let path = output.save()?;
    let partial = recording.is_err()
        || stop_result.is_err()
        || finish_result.is_err()
        || callback_result.is_err();
    emit(Event::Saved {
        path: path.clone(),
        elapsed,
        partial,
    });
    match catalog(&path, recorded_at, args.source, partial) {
        Ok((mut catalog, id)) => {
            if let Some(live) = live {
                emit(Event::TranscriptPreview("Finalizing transcript…".into()));
                match live
                    .finish(written_frames)
                    .and_then(|text| catalog.save_transcript(id, &text))
                {
                    Ok(()) => emit(Event::TranscriptSaved),
                    Err(error) => emit(Event::TranscriptWarning(format!(
                        "Live transcript not saved: {error:#}"
                    ))),
                }
            }
        }
        Err(error) => emit(Event::Warning(format!(
            "Audio saved at {}, but catalog update failed: {error:#}. Import it by path to retry.",
            path.display()
        ))),
    }
    recording?;
    stop_result?;
    finish_result?;
    callback_result?;
    if args.source.system() && !system_seen {
        emit(Event::Warning("No system audio packets arrived. If playback was active, check Screen & System Audio Recording permissions.".into()));
    }
    Ok(())
}

fn process(
    packet: Packet,
    system: &mut TrackConverter,
    mic: &mut TrackConverter,
    mixer: &mut Mixer,
) -> Result<()> {
    let converter = match packet.track {
        Track::System => system,
        Track::Mic => mic,
    };
    let (timestamp, samples) = converter.process(packet)?;
    mixer.push(timestamp, &samples)
}

fn write_frames<W: Write + std::io::Seek>(
    writer: &mut hound::WavWriter<W>,
    frames: Vec<[f32; 2]>,
) -> Result<()> {
    for frame in frames {
        for sample in frame {
            writer
                .write_sample(pcm16(sample))
                .context("Cannot write WAV audio (check available disk space)")?;
        }
    }
    Ok(())
}

fn write_until<W: Write + std::io::Seek>(
    writer: &mut hound::WavWriter<W>,
    mixer: &mut Mixer,
    target: u64,
) -> Result<()> {
    while mixer.cursor() < target {
        write_frames(writer, mixer.drain_until(target))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    struct Fixture {
        _sender: mpsc::SyncSender<Packet>,
        fail_stop: bool,
    }
    impl CaptureStream for Fixture {
        fn stop(&mut self) -> Result<()> {
            if self.fail_stop {
                bail!("fixture stop failure");
            }
            Ok(())
        }
        fn check_device(&self) -> Result<()> {
            Ok(())
        }
    }
    fn args(path: &Path) -> RecordArgs {
        RecordArgs {
            source: Source::System,
            output: Some(path.into()),
            input_device: None,
            duration: Some(Duration::from_millis(25)),
            overwrite: false,
            name: None,
            live_transcription: false,
        }
    }

    #[test]
    fn shared_capture_publishes_and_catalogs_complete_and_partial_wavs() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let catalog = Catalog::open_for_tests(&db).unwrap();
        for partial in [false, true] {
            let path = dir.path().join(if partial {
                "partial.wav"
            } else {
                "complete.wav"
            });
            let mut saved = false;
            let result = run_with(
                args(&path),
                Arc::new(AtomicBool::new(false)),
                |event| {
                    if let Event::Saved {
                        path,
                        partial: actual,
                        ..
                    } = event
                    {
                        assert!(hound::WavReader::open(path).unwrap().duration() > 0);
                        assert_eq!(actual, partial);
                        saved = true;
                    }
                },
                |_, _, tx, _| {
                    Ok(Fixture {
                        _sender: tx,
                        fail_stop: partial,
                    })
                },
                |path, date, source, partial| {
                    let mut catalog = Catalog::open_for_tests(&db)?;
                    let id = catalog.captured(path, date, &source.to_string(), partial, None)?;
                    Ok((catalog, id))
                },
            );
            assert_eq!(result.is_err(), partial);
            assert!(saved);
        }
        let rows = catalog.list().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].status, "partial");
        assert_eq!(rows[1].status, "complete");
    }

    #[test]
    fn failed_start_never_replaces_audio_or_catalogs_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing.wav");
        std::fs::write(&path, b"original").unwrap();
        let mut args = args(&path);
        args.overwrite = true;
        let result = run_with::<Fixture>(
            args,
            Arc::new(AtomicBool::new(false)),
            |_| panic!("unexpected event"),
            |_, _, _, _| bail!("fixture permission denied"),
            |_, _, _, _| panic!("failed capture must not be cataloged"),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("permission denied")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn cancellation_and_database_failure_preserve_saved_audio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stopped.wav");
        let stop = Arc::new(AtomicBool::new(false));
        let event_stop = stop.clone();
        let mut warned = false;
        run_with(
            args(&path),
            stop,
            |event| match event {
                Event::Started { .. } => event_stop.store(true, Ordering::Relaxed),
                Event::Warning(message) if message.contains("catalog update failed") => {
                    assert!(message.contains(path.to_str().unwrap()));
                    warned = true;
                }
                _ => {}
            },
            |_, _, tx, _| {
                Ok(Fixture {
                    _sender: tx,
                    fail_stop: false,
                })
            },
            |_, _, _, _| bail!("database read-only"),
        )
        .unwrap();
        assert!(warned);
        assert!(hound::WavReader::open(path).is_ok());
    }
}
