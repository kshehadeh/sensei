use super::{Device, Failure, fail};
use crate::{
    audio::{Packet, RATE, Track, decode_pcm},
    cli::Source,
};
use anyhow::{Context, Result, bail, ensure};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use screencapturekit::{
    audio_devices::AudioInputDevice, prelude::*, stream::delegate_trait::StreamCallbacks,
};
use std::{
    ffi::c_void,
    sync::mpsc::{self, SyncSender, TrySendError},
    time::Duration,
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMClockGetHostTimeClock() -> *mut c_void;
    fn CMClockGetTime(clock: *mut c_void) -> CMTime;
}

pub fn clock() -> f64 {
    // SAFETY: CoreMedia returns a process-lifetime clock; no ownership is transferred.
    let time = unsafe { CMClockGetTime(CMClockGetHostTimeClock()) };
    time.value as f64 / time.timescale as f64
}

/// Move a file to the user's Trash so it can be restored from Finder.
pub fn move_to_trash(path: &std::path::Path) -> Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let text = path
        .to_str()
        .context("Recording path is not valid Unicode")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| {
            anyhow::anyhow!(
                "Cannot move {} to the Trash: {}",
                path.display(),
                error.localizedDescription()
            )
        })
}

pub fn devices() -> Result<Vec<Device>> {
    Ok(AudioInputDevice::list()
        .into_iter()
        .map(|device| Device {
            id: device.id,
            name: device.name,
            is_default: device.is_default,
        })
        .collect())
}

fn request_permissions(microphone: bool) -> Result<()> {
    // SAFETY: Both functions have no arguments and expose a documented C API.
    if !unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() } {
        bail!(
            "System capture permission is missing. Enable sensei or your terminal in System Settings > Privacy & Security > Screen & System Audio Recording, then restart the terminal and retry. ScreenCaptureKit also requires this permission for mic-only recording; no video is saved"
        );
    }
    if microphone {
        // SAFETY: Apple's constant is a valid AVMediaTypeAudio string. The block captures
        // only a channel sender, and AVFoundation copies it until the request completes.
        let media =
            unsafe { AVMediaTypeAudio }.context("AVFoundation audio type is unavailable")?;
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
        if status == AVAuthorizationStatus::NotDetermined {
            let (tx, rx) = mpsc::channel();
            let callback = RcBlock::new(move |granted: Bool| {
                let _ = tx.send(granted.as_bool());
            });
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &callback)
            };
            ensure!(rx.recv_timeout(Duration::from_secs(60)).context("Timed out waiting for microphone permission; respond to the macOS prompt and retry")?, "Microphone access was denied. Enable sensei or your terminal in System Settings > Privacy & Security > Microphone");
        } else if status != AVAuthorizationStatus::Authorized {
            bail!(
                "Microphone permission is missing or restricted. Enable sensei or your terminal in System Settings > Privacy & Security > Microphone"
            );
        }
    }
    Ok(())
}

pub struct Capture {
    stream: SCStream,
    microphone: Option<String>,
    microphone_name: Option<String>,
    running: bool,
}

impl Capture {
    pub fn start(
        source: Source,
        input: Option<&str>,
        tx: SyncSender<Packet>,
        failure: Failure,
    ) -> Result<Self> {
        let version = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()?;
        let version = String::from_utf8_lossy(&version.stdout);
        let major: u32 = version
            .trim()
            .split('.')
            .next()
            .unwrap_or("")
            .parse()
            .context("Cannot determine macOS version")?;
        ensure!(major >= 15, "sensei requires macOS 15 or newer");
        let selected = if source.mic() {
            let devices = AudioInputDevice::list();
            let selected = if let Some(id) = input {
                devices
                    .into_iter()
                    .find(|device| device.id == id)
                    .with_context(|| {
                        format!("Microphone ID {id:?} is unavailable. Run `sensei devices`")
                    })?
            } else {
                devices.into_iter().find(|device| device.is_default)
                    .context("No default microphone is available. Run `sensei devices` and select --input-device")?
            };
            Some(selected)
        } else {
            None
        };
        let microphone = selected.as_ref().map(|device| device.id.clone());
        let microphone_name = selected.map(|device| device.name);
        request_permissions(source.mic())?;
        let content = SCShareableContent::get().context("Cannot initialize system capture. Check Screen & System Audio Recording permissions and restart your terminal")?;
        let display = content.displays().into_iter().next().context(
            "No display is available; ScreenCaptureKit needs a logged-in desktop session",
        )?;
        let filter = SCContentFilter::create()
            .with_display(&display)
            .with_excluding_windows(&[])
            .build()
            .context("Cannot create system capture filter")?;
        let mut config = SCStreamConfiguration::new()
            .with_width(2)
            .with_height(2)
            .with_minimum_frame_interval(&CMTime::new(1, 1))
            .with_captures_audio(source.system())
            .with_sample_rate(RATE as i32)
            .with_channel_count(2)
            .with_excludes_current_process_audio(true)
            .with_captures_microphone(source.mic())?;
        if let Some(id) = &microphone {
            config.set_microphone_capture_device_id(id)?;
        }
        let delegate_failure = failure.clone();
        let delegate = StreamCallbacks::new().on_error(move |error| {
            fail(
                &delegate_failure,
                format!("Native audio capture stopped: {error}"),
            );
        });
        let mut stream = SCStream::new_with_delegate(&filter, &config, delegate)?;
        // Register a tiny, discarded screen output because ScreenCaptureKit is a screen
        // stream even when used for audio. No pixels leave this callback.
        stream.add_output_handler(
            |_: CMSampleBuffer, _: SCStreamOutputType| {},
            SCStreamOutputType::Screen,
        )?;
        for (enabled, kind, track) in [
            (source.system(), SCStreamOutputType::Audio, Track::System),
            (source.mic(), SCStreamOutputType::Microphone, Track::Mic),
        ] {
            if !enabled {
                continue;
            }
            let tx = tx.clone();
            let failure = failure.clone();
            stream.add_output_handler(move |sample: CMSampleBuffer, _: SCStreamOutputType| {
                let result = packet(&sample, track);
                match result {
                    Ok(Some(packet)) => match tx.try_send(packet) {
                        Ok(()) => {},
                        Err(TrySendError::Full(_)) => fail(&failure, "Audio processing could not keep up; recording stopped rather than silently dropping samples"),
                        Err(TrySendError::Disconnected(_)) => {},
                    },
                    Ok(None) => {},
                    Err(error) => fail(&failure, format!("Cannot decode {track:?} audio: {error:#}")),
                }
            }, kind)?;
        }
        stream.start_capture().context(
            "Cannot start native audio capture; check recording and microphone permissions",
        )?;
        Ok(Self {
            stream,
            microphone,
            microphone_name,
            running: true,
        })
    }

    pub fn input_name(&self) -> Option<&str> {
        self.microphone_name.as_deref()
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.running {
            self.running = false;
            self.stream
                .stop_capture()
                .context("Cannot stop native audio capture")?;
        }
        Ok(())
    }

    pub fn check_device(&self) -> Result<()> {
        if let Some(id) = &self.microphone {
            ensure!(
                AudioInputDevice::list()
                    .iter()
                    .any(|device| &device.id == id),
                "Selected microphone disconnected. Recording stopped; reconnect it and run `sensei devices`"
            );
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn packet(sample: &CMSampleBuffer, track: Track) -> Result<Option<Packet>> {
    if !sample.is_valid() || !sample.data_is_ready() || sample.num_samples() == 0 {
        return Ok(None);
    }
    let frames = usize::try_from(sample.num_samples()).context("Invalid audio sample count")?;
    let format = sample
        .format_description()
        .context("Audio sample has no format description")?;
    let rate = format
        .audio_sample_rate()
        .context("Audio sample has no sample rate")?;
    ensure!(
        rate.is_finite() && (rate - rate.round()).abs() < 0.01,
        "Invalid native sample rate"
    );
    let channels = format
        .audio_channel_count()
        .context("Audio sample has no channel count")?;
    let bits = format
        .audio_bits_per_channel()
        .context("Audio sample has no PCM bit depth")?;
    let buffers = sample
        .audio_buffer_list()
        .map_err(|status| anyhow::anyhow!("Cannot read audio buffers (OSStatus {status})"))?;
    let views: Vec<_> = buffers
        .iter()
        .map(|buffer| (buffer.data(), buffer.number_channels))
        .collect();
    let samples = decode_pcm(
        &views,
        frames,
        channels,
        bits,
        format.audio_is_float(),
        format.audio_is_big_endian(),
    )?;
    let time = sample.presentation_timestamp();
    ensure!(time.timescale > 0, "Audio sample has no valid timestamp");
    Ok(Some(Packet {
        track,
        timestamp: time.value as f64 / time.timescale as f64,
        rate: rate.round() as u32,
        samples,
    }))
}
