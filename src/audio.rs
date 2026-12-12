use anyhow::{Context, Result, bail, ensure};
use samplerate::{ConverterType, Samplerate};
use std::collections::VecDeque;

pub const RATE: u32 = 48_000;
pub type Frame = [f32; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    System,
    Mic,
}

pub struct Packet {
    pub track: Track,
    pub timestamp: f64,
    pub rate: u32,
    pub samples: Vec<f32>,
}

/// One resampler per source. Output timestamps refer to audio time, not callback arrival.
#[derive(Default)]
pub struct TrackConverter {
    converter: Option<Samplerate>,
    rate: u32,
    next_time: Option<f64>,
    expected_input: Option<f64>,
}

impl TrackConverter {
    pub fn process(&mut self, packet: Packet) -> Result<(f64, Vec<f32>)> {
        ensure!(packet.timestamp.is_finite(), "Invalid audio timestamp");
        ensure!(
            (8_000..=192_000).contains(&packet.rate),
            "Unsupported sample rate: {}",
            packet.rate
        );
        ensure!(
            packet.samples.len().is_multiple_of(2),
            "Audio packet is not stereo"
        );
        let discontinuity = self
            .expected_input
            .is_some_and(|expected| (packet.timestamp - expected).abs() > 0.01);
        if self.rate != packet.rate || discontinuity || self.next_time.is_none() {
            self.converter = if packet.rate == RATE {
                None
            } else {
                Some(
                    Samplerate::new(ConverterType::SincBestQuality, packet.rate, RATE, 2)
                        .context("Cannot initialize audio resampler")?,
                )
            };
            self.rate = packet.rate;
            self.next_time = Some(packet.timestamp);
        }
        self.expected_input =
            Some(packet.timestamp + packet.samples.len() as f64 / 2.0 / packet.rate as f64);
        let start = self.next_time.unwrap();
        let samples = match &self.converter {
            Some(converter) => converter
                .process(&packet.samples)
                .context("Cannot resample audio")?,
            None => packet.samples,
        };
        self.next_time = Some(start + samples.len() as f64 / 2.0 / RATE as f64);
        Ok((start, samples))
    }

    pub fn finish(&mut self) -> Result<Option<(f64, Vec<f32>)>> {
        match (self.converter.take(), self.next_time) {
            (Some(converter), Some(start)) => Ok(Some((start, converter.process_last(&[])?))),
            _ => Ok(None),
        }
    }
}

/// Fixed look-ahead window: silence fills gaps, and sources share one host-clock timeline.
pub struct Mixer {
    origin: f64,
    cursor: u64,
    pending: VecDeque<Frame>,
    gain: f32,
}

impl Mixer {
    pub fn new(origin: f64, both: bool) -> Self {
        Self {
            origin,
            cursor: 0,
            pending: VecDeque::new(),
            gain: if both { 0.5 } else { 1.0 },
        }
    }

    pub fn push(&mut self, timestamp: f64, samples: &[f32]) -> Result<()> {
        ensure!(timestamp.is_finite(), "Invalid mixed audio timestamp");
        ensure!(
            samples.len().is_multiple_of(2),
            "Audio samples are not stereo"
        );
        let first = ((timestamp - self.origin) * RATE as f64).round() as i64;
        let frames = samples.len() / 2;
        let last = first.saturating_add(frames as i64);
        if last <= self.cursor as i64 {
            return Ok(());
        }
        let needed = (last - self.cursor as i64) as usize;
        if needed > RATE as usize * 3 {
            bail!("Audio timestamps exceeded the three-second mixing window");
        }
        self.pending
            .resize(self.pending.len().max(needed), [0.0; 2]);
        let skip = (self.cursor as i64 - first).max(0) as usize;
        for (index, frame) in samples.as_chunks::<2>().0.iter().enumerate().skip(skip) {
            let offset = (first + index as i64 - self.cursor as i64) as usize;
            self.pending[offset][0] += frame[0] * self.gain;
            self.pending[offset][1] += frame[1] * self.gain;
        }
        Ok(())
    }

    pub fn drain_until(&mut self, frame: u64) -> Vec<Frame> {
        let count = frame.saturating_sub(self.cursor).min(4096);
        let mut result = Vec::with_capacity(count as usize);
        for _ in 0..count {
            result.push(self.pending.pop_front().unwrap_or([0.0; 2]));
        }
        self.cursor += count;
        result
    }

    pub fn cursor(&self) -> u64 {
        self.cursor
    }
}

pub fn pcm16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

/// Decode native PCM buffers without relying on alignment or assuming planar floats.
pub fn decode_pcm(
    buffers: &[(&[u8], u32)],
    frames: usize,
    channels: u32,
    bits: u32,
    float: bool,
    big_endian: bool,
) -> Result<Vec<f32>> {
    ensure!(
        channels == 1 || channels == 2,
        "Unsupported channel count: {channels}"
    );
    ensure!(
        matches!((float, bits), (true, 32 | 64) | (false, 16 | 32)),
        "Unsupported PCM format: {bits} bits, float={float}"
    );
    let width = (bits / 8) as usize;
    let total_channels: u32 = buffers.iter().map(|(_, channels)| channels).sum();
    ensure!(
        total_channels == channels,
        "Audio channel layout changed unexpectedly"
    );
    ensure!(
        frames <= RATE as usize * 2,
        "Audio packet is unexpectedly large"
    );
    let mut result = vec![0.0; frames * 2];
    let mut base_channel = 0;
    for &(bytes, count) in buffers {
        ensure!(
            count > 0 && count <= channels,
            "Invalid buffer channel count"
        );
        ensure!(
            bytes.len() >= frames * count as usize * width,
            "Truncated PCM buffer"
        );
        for frame in 0..frames {
            for channel in 0..count as usize {
                let offset = (frame * count as usize + channel) * width;
                let bytes = &bytes[offset..offset + width];
                let sample = match (float, bits) {
                    (true, 32) => {
                        if big_endian {
                            f32::from_be_bytes(bytes.try_into()?)
                        } else {
                            f32::from_le_bytes(bytes.try_into()?)
                        }
                    }
                    (true, 64) => {
                        (if big_endian {
                            f64::from_be_bytes(bytes.try_into()?)
                        } else {
                            f64::from_le_bytes(bytes.try_into()?)
                        }) as f32
                    }
                    (false, 16) => {
                        (if big_endian {
                            i16::from_be_bytes(bytes.try_into()?)
                        } else {
                            i16::from_le_bytes(bytes.try_into()?)
                        }) as f32
                            / 32768.0
                    }
                    (false, 32) => {
                        (if big_endian {
                            i32::from_be_bytes(bytes.try_into()?)
                        } else {
                            i32::from_le_bytes(bytes.try_into()?)
                        }) as f32
                            / 2147483648.0
                    }
                    _ => unreachable!(),
                };
                ensure!(
                    sample.is_finite(),
                    "Audio buffer contains non-finite samples"
                );
                result[frame * 2 + base_channel + channel] = sample;
                if channels == 1 {
                    result[frame * 2 + 1] = sample;
                }
            }
        }
        base_channel += count as usize;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_by_timestamp_not_callback_order() {
        let mut mixer = Mixer::new(10.0, true);
        mixer.push(10.0 + 2.0 / RATE as f64, &[0.8, -0.8]).unwrap();
        mixer.push(10.0, &[0.2, 0.4, 0.6, 0.8, 0.4, 0.2]).unwrap();
        let frames = mixer.drain_until(4);
        assert_eq!(frames[0], [0.1, 0.2]);
        assert_eq!(frames[1], [0.3, 0.4]);
        assert!((frames[2][0] - 0.6).abs() < 1e-6);
        assert!((frames[2][1] + 0.3).abs() < 1e-6);
        assert_eq!(frames[3], [0.0, 0.0]);
    }

    #[test]
    fn skips_prestart_audio_and_does_not_rewrite_committed_frames() {
        let mut mixer = Mixer::new(10.0, false);
        mixer
            .push(10.0 - 1.0 / RATE as f64, &[0.8, 0.8, 0.2, 0.2])
            .unwrap();
        assert_eq!(mixer.drain_until(1), vec![[0.2, 0.2]]);
        mixer.push(10.0, &[1.0, 1.0, 0.3, 0.3]).unwrap();
        assert_eq!(mixer.drain_until(2), vec![[0.3, 0.3]]);
        assert!(mixer.push(100.0, &[0.0, 0.0]).is_err());
    }

    #[test]
    fn decodes_planar_float_interleaved_integer_and_mono() {
        let left = [0.25_f32, 0.5].map(f32::to_le_bytes).concat();
        let right = [-0.25_f32, -0.5].map(f32::to_le_bytes).concat();
        assert_eq!(
            decode_pcm(&[(&left, 1), (&right, 1)], 2, 2, 32, true, false).unwrap(),
            [0.25, -0.25, 0.5, -0.5]
        );
        let pcm = [16384_i16, -16384].map(i16::to_be_bytes).concat();
        assert_eq!(
            decode_pcm(&[(&pcm, 2)], 1, 2, 16, false, true).unwrap(),
            [0.5, -0.5]
        );
        assert_eq!(
            decode_pcm(&[(&left, 1)], 2, 1, 32, true, false).unwrap(),
            [0.25, 0.25, 0.5, 0.5]
        );
        assert!(decode_pcm(&[(&[], 1)], 1, 1, 32, true, false).is_err());
        assert!(decode_pcm(&[(&left, 1)], 1, 1, 24, false, false).is_err());
    }

    #[test]
    fn clamps_pcm_and_handles_nonfinite_values() {
        assert_eq!(pcm16(2.0), 32767);
        assert_eq!(pcm16(-2.0), -32767);
        assert_eq!(pcm16(f32::NAN), 0);
    }

    #[test]
    fn resamples_streamed_44100_mono_to_48000_stereo_without_drift() {
        let mut converter = TrackConverter::default();
        let mut output = Vec::new();
        let mut input_frames = 0;
        for _ in 0..100 {
            let samples: Vec<_> = (0..441)
                .flat_map(|i| {
                    let x = (2.0 * std::f64::consts::PI * 1000.0 * (input_frames + i) as f64
                        / 44100.0)
                        .sin() as f32;
                    [x, x]
                })
                .collect();
            let (timestamp, samples) = converter
                .process(Packet {
                    track: Track::Mic,
                    timestamp: 10.0 + input_frames as f64 / 44100.0,
                    rate: 44100,
                    samples,
                })
                .unwrap();
            assert!((timestamp - (10.0 + output.len() as f64 / 2.0 / RATE as f64)).abs() < 1e-8);
            output.extend(samples);
            input_frames += 441;
        }
        if let Some((_, samples)) = converter.finish().unwrap() {
            output.extend(samples);
        }
        assert!(
            (output.len() as isize / 2 - 48000).abs() <= 1,
            "{}",
            output.len() / 2
        );
        // Independent analytic waveform, away from filter boundary transients.
        for frame in 200..47000 {
            let expected =
                (2.0 * std::f64::consts::PI * 1000.0 * frame as f64 / 48000.0).sin() as f32;
            assert!((output[frame * 2] - expected).abs() < 0.001);
            assert_eq!(output[frame * 2], output[frame * 2 + 1]);
        }
    }
}
