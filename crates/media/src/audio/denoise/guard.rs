//! The guard of strong noise suppression (ADR 0733). The network of Strong takes speech for
//! noise in two cases that RNNoise keeps: a voice that the echo canceller cut while the far end
//! speaks, and a voice without sound above 4 kHz, as of a telephone headset. In these cases the
//! sound of a frame may be at most `FLOOR_DB` below the one of RNNoise while RNNoise states a
//! voice. RNNoise is added in the share that reaches this floor, whatever the phase of the two
//! outputs, and the change of the share over the start of the frame counts as well. Only a frame
//! that would need a share over `MOST` stays below the floor: almost all of the sound of RNNoise
//! lies in the first samples of the frame, where the share still rises.

use super::super::SAMPLE_RATE;
use super::FRAME_SAMPLES;

/// The probability of voice of RNNoise from which a frame holds a voice. With 0.8, almost half more
/// of the voice of a narrow microphone stays muted.
const VOICE: f32 = 0.5;

/// How far a voice may be lowered below RNNoise, in dB. With 6 dB the guard lets through
/// more than twice the typing and the street and keeps as much of the voice.
const FLOOR_DB: f64 = 12.0;

/// The samples over which the guard comes in and goes out: 2.5 ms. Within the frame in which a
/// voice begins most of it is then kept.
const RAMP: usize = FRAME_SAMPLES / 4;

/// The largest share of RNNoise: its whole output. A share that stays the same needs at most
/// twice the floor, because the network has less than the floor and can take away no more.
const MOST: f64 = 1.0;

/// Adds RNNoise to the network in the frames in which it lowers a voice below the floor.
#[derive(Default)]
pub(super) struct Guard {
    /// The probability of voice of the frame before. The suppressors give the sound of that
    /// frame, and RNNoise states the probability of the one that it takes.
    before: f32,
    /// The share of RNNoise at the end of the frame before.
    share: f64,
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
        let before = std::mem::replace(&mut self.before, voice);
        let spoken = voice.max(before) > VOICE;
        let first = self.share;
        let target = if guarded && spoken {
            share(strong, standard, first)
        } else {
            0.0
        };
        if target == 0.0 && first == 0.0 {
            return;
        }
        for (index, (to, from)) in strong.iter_mut().zip(standard).enumerate() {
            let share = first + (target - first) * along(index);
            *to = (f64::from(*to) + share * f64::from(*from))
                .round()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        }
        self.share = target;
    }
}

/// How much of a change of the share is done at this sample.
fn along(index: usize) -> f64 {
    ((index + 1) as f64 / RAMP as f64).min(1.0)
}

/// The smallest share of RNNoise, at most `MOST`, with which the frame reaches the floor after
/// the share `first` of the frame before, and with which a frame like it reaches the floor when
/// the share stays. Without the second condition the share would fall while the rest of the one
/// before carries the frame, and rise again in the next frame.
fn share(strong: &[i16; FRAME_SAMPLES], standard: &[i16; FRAME_SAMPLES], first: f64) -> f64 {
    let floor = 10f64.powf(-FLOOR_DB / 10.0)
        * standard
            .iter()
            .map(|from| f64::from(*from).powi(2))
            .sum::<f64>();
    // The power of the frame above the floor at the share x, as a x^2 + 2 b x + c: for a steady
    // share, and for one that rises or falls to x from `first`.
    let above = |base: &dyn Fn(usize) -> f64, part: &dyn Fn(usize) -> f64| {
        let (mut a, mut b, mut c) = (0.0, 0.0, -floor);
        for (index, (strong, standard)) in strong.iter().zip(standard).enumerate() {
            let standard = f64::from(*standard);
            let base = f64::from(*strong) + base(index) * standard;
            let part = part(index) * standard;
            a += part * part;
            b += base * part;
            c += base * base;
        }
        (a, b, c)
    };
    let steady = above(&|_| 0.0, &|_| 1.0);
    let ramped = above(&|index| first * (1.0 - along(index)), &along);
    [steady, ramped]
        .into_iter()
        .fold(0.0, |least: f64, (a, b, c)| {
            if a == 0.0 || (a * least + 2.0 * b) * least + c >= 0.0 {
                return least;
            }
            // The power is below the floor at `least`, so it reaches it at the larger root.
            ((b * b - a * c).max(0.0).sqrt() - b) / a
        })
        .min(MOST)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn power(samples: &[i16]) -> f64 {
        samples.iter().map(|x| f64::from(*x).powi(2)).sum()
    }

    /// The level of `frame` against `standard` in dB.
    fn against(frame: &[i16], standard: &[i16]) -> f64 {
        10.0 * (power(frame).max(1e-3) / power(standard)).log10()
    }

    /// Two tones that have no correlation over a frame.
    fn tone(periods: usize, amplitude: f64) -> [i16; FRAME_SAMPLES] {
        std::array::from_fn(|index| {
            let phase = std::f64::consts::TAU * (periods * index) as f64 / FRAME_SAMPLES as f64;
            (phase.sin() * amplitude).round() as i16
        })
    }

    /// The probability of voice of each frame before and at the start of the guard, and whether
    /// the first guarded frame is one of the voice.
    #[test]
    fn the_guard_knows_the_voice_of_the_frame_before_it_starts() {
        let standard = tone(10, 10_000.0);
        let muted = tone(14, 10.0);
        for (unguarded, spoken) in [
            // A voice in the frame before the guard starts, whose sound comes out now.
            (&[0.1, 0.1, 0.9][..], true),
            // A voice long before.
            (&[0.9, 0.1, 0.1, 0.1][..], false),
            (&[0.9, 0.1][..], false),
        ] {
            let mut guard = Guard::default();
            for voice in unguarded {
                let mut frame = muted;
                guard.process(&mut frame, &standard, *voice, false);
                assert_eq!(frame, muted, "a frame without the guard changed");
            }
            let mut frame = muted;
            guard.process(&mut frame, &standard, 0.1, true);
            assert_eq!(
                frame != muted,
                spoken,
                "the probabilities {unguarded:?} and then 0.1 with the guard"
            );
        }
    }

    /// Every frame of a voice is at most `FLOOR_DB` below RNNoise, with the first frame of the
    /// guard and for every correlation of the two outputs. It is not lifted above that level once
    /// the share is the one of the sound.
    #[test]
    fn the_guard_keeps_the_floor_for_every_correlation() {
        let standard = tone(10, 10_000.0);
        for correlated in [-0.25, -0.2, -0.1, 0.0, 0.1, 0.2] {
            for other in [0.0, 100.0, 200.0] {
                let strong: [i16; FRAME_SAMPLES] = {
                    let other = tone(14, other);
                    std::array::from_fn(|index| {
                        (f64::from(standard[index]) * correlated).round() as i16 + other[index]
                    })
                };
                assert!(against(&strong, &standard) < -FLOOR_DB);
                let mut guard = Guard::default();
                for index in 0..5 {
                    let mut frame = strong;
                    guard.process(&mut frame, &standard, 0.9, true);
                    let level = against(&frame, &standard);
                    let case = format!(
                        "frame {index} with {correlated} of RNNoise and a tone of {other}: {level:.3} dB"
                    );
                    assert!(level > -FLOOR_DB - 0.01, "{case}");
                    assert!(index < 2 || level < -FLOOR_DB + 0.01, "{case}");
                }
            }
        }
    }

    /// The floor holds in each frame while the correlation changes from frame to frame, so that
    /// the share changes in each, and in the frame in which the network is heard again.
    #[test]
    fn the_guard_keeps_the_floor_while_its_share_changes() {
        let standard = tone(10, 10_000.0);
        let mut guard = Guard::default();
        for (index, correlated) in [-0.25, 0.2, -0.2, 0.0, -0.1, 0.25, -0.25, -0.26, 0.5, -0.26]
            .into_iter()
            .enumerate()
        {
            let mut frame = standard.map(|x| (f64::from(x) * correlated).round() as i16);
            guard.process(&mut frame, &standard, 0.9, true);
            let level = against(&frame, &standard);
            assert!(
                level > -FLOOR_DB - 0.01,
                "frame {index} with {correlated} of RNNoise: {level:.3} dB"
            );
        }
    }

    /// The share ends when no voice is stated, when the guard ends and when the network is louder.
    #[test]
    fn the_guard_leaves_the_network_alone_otherwise() {
        let standard = tone(10, 10_000.0);
        let muted = tone(14, 10.0);
        for (strong, voice, guarded) in [
            (muted, 0.1, true),
            (muted, 0.9, false),
            (tone(14, 3_000.0), 0.9, true),
        ] {
            let mut guard = Guard::default();
            for _ in 0..3 {
                guard.process(&mut muted.clone(), &standard, 0.9, true);
            }
            let mut frame = strong;
            for _ in 0..3 {
                frame = strong;
                guard.process(&mut frame, &standard, voice, guarded);
            }
            assert_eq!(frame, strong, "voice {voice}, guarded {guarded}");
        }
    }
}
