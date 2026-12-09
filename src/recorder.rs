use crate::{
    audio::{Mixer, Packet, RATE, Track, TrackConverter, pcm16},
    backend::{self, Capture},
    cli::{RecordArgs, Source},
    output::Output,
};
use anyhow::{Context, Result, bail};
use std::{
    io::{BufWriter, IsTerminal, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MAX_DURATION: Duration = Duration::from_secs(6 * 3600);
const LOOKAHEAD: Duration = Duration::from_millis(500);

pub fn record(args: RecordArgs) -> Result<()> {
    if args.source == Source::System && args.input_device.is_some() {
        bail!("--input-device only applies to --source mic or both");
    }
    let output = Output::prepare(args.output.as_deref(), args.overwrite)?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal_stop = stop.clone();
    ctrlc::set_handler(move || signal_stop.store(true, Ordering::Relaxed))
        .context("Cannot install shutdown handler")?;
    let failure = Arc::new(Mutex::new(None));
    // Bounded queue; callbacks never block on disk I/O or resampling.
    let (tx, rx) = mpsc::sync_channel(256);
    let mut capture = Capture::start(
        args.source,
        args.input_device.as_deref(),
        tx,
        failure.clone(),
    )?;
    let origin = backend::clock();
    let started = Instant::now();
    let duration = args.duration.unwrap_or(MAX_DURATION);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(output.file()?), spec)?;
    let mut mixer = Mixer::new(origin, args.source == Source::Both);
    let mut system = TrackConverter::default();
    let mut mic = TrackConverter::default();
    let mut mic_seen = None;
    let mut system_seen = false;
    let mut last_status = Instant::now();
    let mut last_device_check = Instant::now();
    let terminal = std::io::stderr().is_terminal();
    eprintln!(
        "Recording {} to {}\nCtrl+C to stop. Limit: {}s.",
        args.source,
        output.path().display(),
        duration.as_secs()
    );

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
            if last_status.elapsed() >= Duration::from_secs(1) {
                if terminal {
                    eprint!(
                        "\rRecording {} | {:02}:{:02}:{:02}",
                        args.source,
                        elapsed.as_secs() / 3600,
                        elapsed.as_secs() / 60 % 60,
                        elapsed.as_secs() % 60
                    );
                    std::io::stderr().flush()?;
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
    writer.finalize().context("Cannot finalize WAV recording")?;
    let path = output.save()?;
    if terminal {
        eprintln!();
    }
    if recording.is_err()
        || stop_result.is_err()
        || finish_result.is_err()
        || callback_result.is_err()
    {
        eprintln!("Partial recording saved to {}", path.display());
    } else {
        println!("Saved {} ({:.2}s)", path.display(), elapsed.as_secs_f64());
    }
    recording?;
    stop_result?;
    finish_result?;
    callback_result?;
    if args.source.system() && !system_seen {
        eprintln!(
            "No system audio packets arrived. If playback was active, check Screen & System Audio Recording permissions."
        );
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
