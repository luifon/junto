//! The guard of strong noise suppression (ADR 0733). The network of Strong takes speech for
//! noise in two cases that RNNoise keeps: a voice that the echo canceller cut while the far end
//! speaks, and a voice without sound above 4 kHz, as of a telephone headset. In these cases the
//! output of the network may be at most `FLOOR_DB` below the one of RNNoise while RNNoise states
//! a voice.

use super::super::SAMPLE_RATE;
use super::FRAME_SAMPLES;

/// The probability of voice of RNNoise from which a frame holds a voice. With 0.8, almost half more
/// of the voice of a narrow microphone stays muted.
const VOICE: f32 = 0.5;

/// How far the network may lower a voice below RNNoise, in dB. With 6 dB the guard lets through
/// more than twice the typing and the street and keeps as much of the voice.
const FLOOR_DB: f32 = 12.0;

/// The samples over which the guard comes in and goes out: 2.5 ms. Within the frame in which a
/// voice begins most of it is then kept.
const RAMP: usize = FRAME_SAMPLES / 4;

/// Adds RNNoise to the network, `FLOOR_DB` lower, in the frames in which it lowers a voice more.
#[derive(Default)]
pub(super) struct Guard {
    /// The probability of voice of the frame before. The suppressors give the sound of that
    /// frame, and RNNoise states the probability of the one that it takes.
    before: f32,
    /// The share of RNNoise at the end of the frame before.
    share: f32,
}

impl Guard {
    /// Follows a frame in which the network is not heard.
    pub(super) fn pass(&mut self, voice: f32) {
        self.before = voice;
        self.share = 0.0;
    }

    /// Adds to the output of the network its share of the output of RNNoise.
    pub(super) fn process(
        &mut self,
        strong: &mut [i16; FRAME_SAMPLES],
        standard: &[i16; FRAME_SAMPLES],
        voice: f32,
        guarded: bool,
    ) {
        let spoken = guarded && voice.max(std::mem::replace(&mut self.before, voice)) > VOICE;
        let floor = 10f32.powf(-FLOOR_DB / 20.0);
        let lowered = power(strong) < power(standard) * floor * floor;
        let target = if spoken && lowered { floor } else { 0.0 };
        if target == 0.0 && self.share == 0.0 {
            return;
        }
        let first = self.share;
        for (index, (to, from)) in strong.iter_mut().zip(standard).enumerate() {
            let along = ((index + 1) as f32 / RAMP as f32).min(1.0);
            let share = first + (target - first) * along;
            *to = (f32::from(*to) + share * f32::from(*from))
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        }
        self.share = target;
    }
}

fn power(frame: &[i16; FRAME_SAMPLES]) -> f32 {
    frame.iter().map(|x| f32::from(*x).powi(2)).sum()
}

/// The frequency above which a microphone that is not narrow has sound: above the 4 kHz of a
/// telephone headset, with room for the slopes of its resampler and of the filter here, and below
/// the 8 kHz of a microphone at 16 kHz.
const ABOVE_HZ: f32 = 6500.0;

/// The sound above `ABOVE_HZ` that shows a wide microphone, against the whole frame.
const WIDE_SHARE_DB: f32 = -40.0;

/// The lowest level of that sound in dBFS, above the rounding to 16 bits and the resampler.
const WIDE_DBFS: f32 = -85.0;

/// How long a microphone counts as wide after such a frame, in frames: a change to a narrow
/// device is taken as one after this time. The consonants and the pauses of a wide microphone
/// show it again within a second or two.
const WIDE_FRAMES: usize = 500;

/// Whether the microphone is narrow: without sound above `ABOVE_HZ` in the last frames. It counts
/// as narrow until it has shown such sound, so that no voice is muted before. The frame is the one
/// before the processing module, which adds comfort noise above the voice.
pub(in crate::audio) struct Bandwidth {
    high_pass: [Section; 4],
    wide: usize,
}

impl Default for Bandwidth {
    fn default() -> Self {
        // The four sections of a Butterworth high-pass of the eighth order.
        Self {
            high_pass: std::array::from_fn(|index| {
                let angle = std::f32::consts::PI * (2 * index + 1) as f32 / 16.0;
                Section::high_pass(ABOVE_HZ, 1.0 / (2.0 * angle.cos()))
            }),
            wide: 0,
        }
    }
}

impl Bandwidth {
    /// Follows one frame of the microphone and gives whether the microphone is narrow.
    pub(in crate::audio) fn narrow(&mut self, frame: &[i16]) -> bool {
        let (mut all, mut above) = (0.0, 0.0);
        for sample in frame {
            let sample = f32::from(*sample) / 32768.0;
            all += sample * sample;
            let high = self
                .high_pass
                .iter_mut()
                .fold(sample, |x, section| section.process(x));
            above += high * high;
        }
        let above_db = 10.0 * (above / frame.len().max(1) as f32).max(1e-12).log10();
        let share_db = 10.0 * (above.max(1e-12) / all.max(1e-12)).log10();
        self.wide = if above_db > WIDE_DBFS && share_db > WIDE_SHARE_DB {
            WIDE_FRAMES
        } else {
            self.wide.saturating_sub(1)
        };
        self.wide == 0
    }
}

struct Section {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Section {
    fn high_pass(hz: f32, q: f32) -> Self {
        let w = std::f32::consts::TAU * hz / SAMPLE_RATE as f32;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b = (1.0 + cos) / 2.0 / a0;
        Self {
            b: [b, -2.0 * b, b],
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}
