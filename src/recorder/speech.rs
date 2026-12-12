use crate::{
    audio::{RATE, Track, pcm16},
    cli::Source,
};
use std::time::Duration;
use webrtc_vad::{SampleRate, Vad, VadMode};

// WebRTC accepts 10 ms of mono PCM at 48 kHz.
const FRAME_SAMPLES: usize = RATE as usize / 100;

struct TrackSpeech {
    vad: Vad,
    frame: [i16; FRAME_SAMPLES],
    filled: usize,
    next_timestamp: Option<f64>,
}

impl TrackSpeech {
    fn new() -> Self {
        Self {
            vad: Vad::new_with_rate_and_mode(SampleRate::Rate48kHz, VadMode::Aggressive),
            frame: [0; FRAME_SAMPLES],
            filled: 0,
            next_timestamp: None,
        }
    }

    fn observe(&mut self, timestamp: f64, samples: &[f32]) -> Option<f64> {
        if samples.is_empty() {
            return None;
        }
        // System audio can stop delivering packets entirely between sounds.
        if self
            .next_timestamp
            .is_some_and(|next| (timestamp - next).abs() > 0.01)
        {
            self.filled = 0;
            self.vad.reset();
            self.vad.set_sample_rate(SampleRate::Rate48kHz);
            self.vad.set_mode(VadMode::Aggressive);
        }
        self.next_timestamp = Some(timestamp + (samples.len() / 2) as f64 / f64::from(RATE));

        let mut latest = None;
        for (index, pair) in samples.as_chunks::<2>().0.iter().enumerate() {
            self.frame[self.filled] = pcm16((pair[0] + pair[1]) * 0.5);
            self.filled += 1;
            if self.filled == FRAME_SAMPLES {
                self.filled = 0;
                if self.vad.is_voice_segment(&self.frame) == Ok(true) {
                    latest = Some(timestamp + (index + 1) as f64 / f64::from(RATE));
                }
            }
        }
        latest
    }
}

pub(super) struct SpeechTimeout {
    timeout: Duration,
    origin: f64,
    last_speech: Duration,
    system: Option<TrackSpeech>,
    mic: Option<TrackSpeech>,
}

impl SpeechTimeout {
    pub(super) fn new(timeout: Duration, origin: f64, source: Source) -> Self {
        Self {
            timeout,
            origin,
            last_speech: Duration::ZERO,
            system: source.system().then(TrackSpeech::new),
            mic: source.mic().then(TrackSpeech::new),
        }
    }

    pub(super) fn observe(&mut self, track: Track, timestamp: f64, samples: &[f32]) {
        // Analyze each source before mixing so one can still register speech
        // when the other is loud.
        let detector = match track {
            Track::System => &mut self.system,
            Track::Mic => &mut self.mic,
        };
        if let Some(end) = detector
            .as_mut()
            .and_then(|detector| detector.observe(timestamp, samples))
            && let Ok(elapsed) = Duration::try_from_secs_f64(end - self.origin)
        {
            self.last_speech = self.last_speech.max(elapsed);
        }
    }

    pub(super) fn expired(&self, ready: Duration) -> Option<Duration> {
        (ready.saturating_sub(self.last_speech) >= self.timeout).then_some(self.timeout)
    }
}
