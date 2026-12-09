//! The sample rates of devices that the pipeline converts (ADR 0733).

use super::{FRAME_SAMPLES, SAMPLE_RATE};

/// The most frames of 10 ms in one step of a conversion.
pub const MAX_SPAN_FRAMES: usize = 4;
const LOWEST_RATE: u32 = 8_000;
/// The resampler of the call library takes at most 10 ms at this rate in one step.
const HIGHEST_RATE: u32 = 192_000;

/// One step of the conversion between a device and the pipeline: the smallest number of
/// frames of 10 ms that are a whole number of samples of the device. At 48 kHz and at
/// 44.1 kHz that is one frame; 22.05 kHz needs two, and 11.025 kHz needs four. A step
/// converts exactly, so the time of the device and the time of the pipeline stay equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub frames: usize,
    /// The samples of one channel of the device in the step.
    pub device_samples: usize,
}

fn common_divisor(mut one: u32, mut two: u32) -> u32 {
    while two != 0 {
        (one, two) = (two, one % two);
    }
    one
}

impl Span {
    /// The step for a rate, or nothing for a rate that the pipeline does not convert.
    pub fn of(sample_rate: u32) -> Option<Self> {
        if !(LOWEST_RATE..=HIGHEST_RATE).contains(&sample_rate) {
            return None;
        }
        let frames = 100 / common_divisor(sample_rate, 100);
        let device_samples = u64::from(sample_rate) * u64::from(frames) / 100;
        let fits =
            frames as usize <= MAX_SPAN_FRAMES && device_samples * 100 <= u64::from(HIGHEST_RATE);
        fits.then_some(Self {
            frames: frames as usize,
            device_samples: device_samples as usize,
        })
    }

    /// The samples of one channel of the pipeline in the step.
    pub fn pipeline_samples(self) -> usize {
        FRAME_SAMPLES * self.frames
    }

    /// The resampler converts 10 ms from one rate to another. A step of several frames is
    /// given to it as 10 ms at rates that are that many times higher: the ratio of the two
    /// rates, which is all that the conversion uses, is the same.
    pub fn device_rate(self) -> u32 {
        self.device_samples as u32 * 100
    }

    pub fn pipeline_rate(self) -> u32 {
        SAMPLE_RATE * self.frames as u32
    }
}

/// Whether the pipeline converts the rate of a device.
pub fn converts(sample_rate: u32) -> bool {
    Span::of(sample_rate).is_some()
}

/// The rate that the pipeline converts that is nearest to a rate from 8 kHz to 192 kHz, the
/// lower of two at the same distance: the rate itself when the pipeline converts it, and
/// otherwise the nearest multiple of 25 Hz up to 48 kHz, of 50 Hz up to 96 kHz and of 100 Hz
/// above. An imported sound at another rate is converted as if it had that rate (ADR 0524).
pub fn nearest_converted(sample_rate: u32) -> Option<u32> {
    if !(LOWEST_RATE..=HIGHEST_RATE).contains(&sample_rate) {
        return None;
    }
    (0..=50).find_map(|distance| {
        [sample_rate - distance, sample_rate + distance]
            .into_iter()
            .find(|rate| converts(*rate))
    })
}

/// The rates that a device is asked for when the pipeline does not convert its default
/// rate, the best first.
pub const PREFERRED_RATES: [u32; 8] = [
    48_000, 44_100, 96_000, 32_000, 88_200, 24_000, 16_000, 192_000,
];

/// Puts the samples of one step into `step`: the samples that a conversion gave, made `samples`
/// long. A shorter result is filled with silence and a longer one is cut, so that each step
/// gives the time of its step whatever the resampler returns (ADR 0733).
pub fn whole_step(step: &mut Vec<i16>, converted: &[i16], samples: usize) {
    step.clear();
    step.extend_from_slice(&converted[..converted.len().min(samples)]);
    step.resize(samples, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_the_fewest_frames_that_are_whole_samples_of_the_device() {
        let step = |rate| Span::of(rate).map(|span| (span.frames, span.device_samples));
        assert_eq!(step(48_000), Some((1, 480)));
        assert_eq!(step(44_100), Some((1, 441)));
        assert_eq!(step(16_000), Some((1, 160)));
        assert_eq!(step(192_000), Some((1, 1920)));
        assert_eq!(step(22_050), Some((2, 441)));
        assert_eq!(step(11_025), Some((4, 441)));
        // No rate of a real device, and no whole step of at most 40 ms.
        assert_eq!(step(44_101), None);
        // Above what the resampler takes in one step.
        assert_eq!(step(384_000), None);
        assert_eq!(step(96_025), None);
        assert_eq!(step(4_000), None);
        assert_eq!(step(0), None);
        let span = Span::of(11_025).unwrap();
        assert_eq!(
            (span.device_rate(), span.pipeline_rate()),
            (44_100, 192_000)
        );
        assert_eq!(span.pipeline_samples(), 1920);
        assert!(PREFERRED_RATES.iter().all(|rate| converts(*rate)));
    }

    #[test]
    fn a_rate_is_converted_as_the_nearest_rate_that_the_pipeline_converts() {
        let mut exact = 0;
        for rate in (LOWEST_RATE..=HIGHEST_RATE).step_by(25) {
            if converts(rate) {
                assert_eq!(nearest_converted(rate), Some(rate));
                exact += 1;
            }
        }
        assert_eq!(exact, 3_521);
        assert_eq!(nearest_converted(44_101), Some(44_100));
        assert_eq!(nearest_converted(8_001), Some(8_000));
        assert_eq!(nearest_converted(8_013), Some(8_025));
        assert_eq!(nearest_converted(48_025), Some(48_000));
        assert_eq!(nearest_converted(50_026), Some(50_050));
        assert_eq!(nearest_converted(96_050), Some(96_000));
        assert_eq!(nearest_converted(191_951), Some(192_000));
        assert_eq!(nearest_converted(7_999), None);
        assert_eq!(nearest_converted(192_001), None);
        let mut worst = 0.0f64;
        for rate in LOWEST_RATE..=HIGHEST_RATE {
            let Some(near) = nearest_converted(rate) else {
                panic!("{rate} Hz has no nearest rate");
            };
            assert!(converts(near), "{rate} Hz");
            worst = worst.max((f64::from(near) - f64::from(rate)).abs() / f64::from(rate));
        }
        assert!(worst < 0.0016, "{worst}");
    }

    #[test]
    fn a_step_is_filled_with_silence_or_cut_to_its_samples() {
        let mut step = vec![9; 7];
        whole_step(&mut step, &[1, 2, 3], 5);
        assert_eq!(step, [1, 2, 3, 0, 0]);
        whole_step(&mut step, &[1, 2, 3, 4, 5, 6, 7], 5);
        assert_eq!(step, [1, 2, 3, 4, 5]);
        whole_step(&mut step, &[], 3);
        assert_eq!(step, [0, 0, 0]);
    }

    /// The chains of the capture, the playout and the shared sound convert one step at a
    /// time; each step must give the samples of its time in both directions.
    #[test]
    fn the_resampler_gives_a_whole_step_for_every_rate_that_the_pipeline_converts() {
        use livekit::webrtc::native::audio_resampler::AudioResampler;
        let mut resampler = AudioResampler::default();
        let mut checked = 0;
        for rate in (LOWEST_RATE..=HIGHEST_RATE).step_by(25) {
            let Some(span) = Span::of(rate) else {
                continue;
            };
            // The playout gives two channels to a device of one or two; the capture and the
            // shared sound keep their channels.
            for (from, to) in [(1, 1), (2, 2), (2, 1)] {
                let pipeline = vec![0i16; span.pipeline_samples() * from];
                let to_device = resampler.remix_and_resample(
                    &pipeline,
                    span.pipeline_samples() as u32,
                    from as u32,
                    span.pipeline_rate(),
                    to as u32,
                    span.device_rate(),
                );
                assert_eq!(to_device.len(), span.device_samples * to, "{rate} Hz");
                let device = vec![0i16; span.device_samples * from];
                let to_pipeline = resampler.remix_and_resample(
                    &device,
                    span.device_samples as u32,
                    from as u32,
                    span.device_rate(),
                    to as u32,
                    span.pipeline_rate(),
                );
                assert_eq!(to_pipeline.len(), span.pipeline_samples() * to, "{rate} Hz");
            }
            checked += 1;
        }
        assert_eq!(checked, 3_521);
    }
}
