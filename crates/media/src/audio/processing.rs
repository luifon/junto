//! Echo cancellation and gain control: the audio processing module of the call library,
//! shared by the microphone side and the playout side (ADR 0701, ADR 0733), and noise
//! suppression by the suppressor of `denoise` after it. Sending follows the voice settings.
//! A separate echo filter receives copies of both sides for the muted-speech notice.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use livekit::webrtc::native::apm::AudioProcessingModule;

use super::denoise::{Bandwidth, ModelLoad, Suppressor, model_load};
use super::level::dbfs;
use super::{FRAME_SAMPLES, PLAYOUT_CHANNELS, SAMPLE_RATE};

/// The noise suppressor of the microphone (ADR 0733).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoiseSuppression {
    Off,
    /// RNNoise.
    #[default]
    Standard,
    /// DeepFilterNet, from the model file of the installation; RNNoise while it loads.
    Strong,
}

/// The processing of the microphone that a person can turn off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Processing {
    pub echo_cancellation: bool,
    pub noise_suppression: NoiseSuppression,
    pub automatic_gain: bool,
}

impl Default for Processing {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: NoiseSuppression::Standard,
            automatic_gain: true,
        }
    }
}

impl Processing {
    pub const OFF: Self = Self {
        echo_cancellation: false,
        noise_suppression: NoiseSuppression::Off,
        automatic_gain: false,
    };

    fn any(self) -> bool {
        self.echo_cancellation
            || self.noise_suppression != NoiseSuppression::Off
            || self.automatic_gain
    }

    /// The parts that the module of the call library runs; absent while every part is off.
    fn module(self) -> Option<(bool, bool)> {
        self.any()
            .then_some((self.echo_cancellation, self.automatic_gain))
    }
}

/// The level of the playout from which the far end speaks for the guard of strong noise
/// suppression, in dBFS.
const FAR_END_DBFS: f32 = -60.0;

/// How long the guard counts the far end as speaking after its sound, in frames: the echo
/// canceller still lowers the near voice after it (ADR 0733).
const FAR_END_FRAMES: usize = 30;

struct Module {
    settings: Processing,
    /// Absent while every part is off: the frames pass unchanged.
    apm: Option<AudioProcessingModule>,
    /// The frames for which the guard still counts the far end as speaking.
    far_end: usize,
    /// A failure of the module is logged once per module.
    failed: bool,
}

impl Module {
    fn new(settings: Processing) -> Self {
        Self {
            settings,
            apm: apm(settings),
            far_end: 0,
            failed: false,
        }
    }
}

/// What only the microphone side uses.
struct Noise {
    /// The noise suppressor, while noise suppression is on.
    denoiser: Option<Suppressor>,
    /// The bandwidth of the microphone, for the guard of strong noise suppression.
    bandwidth: Bandwidth,
    /// What each frame counts as, in the place of the time that it took.
    #[cfg(any(test, feature = "test-support"))]
    frame_time: Option<Duration>,
}

impl Noise {
    fn frame_time(&self, start: Instant) -> Duration {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(time) = self.frame_time {
            return time;
        }
        start.elapsed()
    }

    fn paused(&self) -> bool {
        self.denoiser.as_ref().is_some_and(Suppressor::paused)
    }
}

fn apm(settings: Processing) -> Option<AudioProcessingModule> {
    settings
        .module()
        .map(|(echo_cancellation, automatic_gain)| {
            AudioProcessingModule::new(
                echo_cancellation,
                automatic_gain,
                // The high-pass filter removes the hum below speech. The module applies
                // it together with its other parts.
                true,
                // The suppressor of `denoise` replaces the one of the module (ADR 0733).
                false,
            )
        })
}

fn suppressor(settings: Processing, load: &ModelLoad) -> Option<Suppressor> {
    match settings.noise_suppression {
        NoiseSuppression::Off => None,
        NoiseSuppression::Standard => Some(Suppressor::new(load.clone(), false)),
        NoiseSuppression::Strong => Some(Suppressor::new(load.clone(), true)),
    }
}

pub struct Processor {
    /// Held for a whole frame of the microphone, which takes some milliseconds while the network
    /// of strong noise suppression runs. It is taken before `module`.
    noise: Mutex<Noise>,
    /// Shared with the playout, so it is not held while a noise suppressor runs.
    module: Mutex<Module>,
    speech: Mutex<Module>,
    load: ModelLoad,
    /// Strong noise suppression is paused because the microphone did not keep up with it.
    paused: AtomicBool,
}

impl Drop for Processor {
    fn drop(&mut self) {
        drop(self.load.leave());
    }
}

impl Processor {
    pub fn new(settings: Processing) -> Self {
        Self::with_model(settings, None)
    }

    fn with_model(settings: Processing, model: Option<PathBuf>) -> Self {
        Self::with_load(settings, model_load(model))
    }

    /// A processor whose network of strong noise suppression comes from this load.
    pub(super) fn with_load(settings: Processing, load: ModelLoad) -> Self {
        Self {
            noise: Mutex::new(Noise {
                denoiser: suppressor(settings, &load),
                bandwidth: Bandwidth::default(),
                #[cfg(any(test, feature = "test-support"))]
                frame_time: None,
            }),
            module: Mutex::new(Module::new(settings)),
            speech: Mutex::new(Module::new(Processing {
                echo_cancellation: true,
                noise_suppression: NoiseSuppression::Off,
                automatic_gain: false,
            })),
            load,
            paused: AtomicBool::default(),
        }
    }

    /// A processor whose strong noise suppression reads this model file. It never pauses the
    /// network unless [`Processor::set_frame_time_for_test`] says so: the time of a frame of a
    /// test depends on the machine.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_model_file(settings: Processing, model: PathBuf) -> Self {
        let processor = Self::with_model(settings, Some(model));
        processor.set_frame_time_for_test(Duration::ZERO);
        processor
    }

    /// Each frame of the microphone counts as one that took this time.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_frame_time_for_test(&self, time: Duration) {
        self.noise().frame_time = Some(time);
    }

    /// Whether strong noise suppression is paused because the microphone did not keep up with
    /// it. It does not wait for a frame of the microphone.
    pub fn strong_noise_suppression_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn pause_strong_noise_suppression_for_test(&self) {
        self.paused.store(true, Ordering::Relaxed);
    }

    /// Ends a pause of strong noise suppression, because the person chose it again.
    pub fn resume_strong_noise_suppression(&self) {
        let mut noise = self.noise();
        if let Some(denoiser) = &mut noise.denoiser {
            denoiser.resume();
        }
        self.tell_paused(&noise);
    }

    fn tell_paused(&self, noise: &Noise) {
        self.paused.store(noise.paused(), Ordering::Relaxed);
    }

    /// Whether the network of strong noise suppression processes the frames of the microphone.
    #[cfg(any(test, feature = "test-support"))]
    pub fn strong_noise_suppression_runs(&self) -> bool {
        self.noise()
            .denoiser
            .as_ref()
            .is_some_and(Suppressor::strong)
    }

    /// Whether a loaded network waits for a frame.
    #[cfg(any(test, feature = "test-support"))]
    pub fn strong_noise_suppression_waits(&self) -> bool {
        self.load.waits()
    }

    /// Whether a thread loads the model of strong noise suppression.
    #[cfg(any(test, feature = "test-support"))]
    pub fn strong_noise_suppression_loads(&self) -> bool {
        self.load.runs()
    }

    pub fn settings(&self) -> Processing {
        self.lock().settings
    }

    /// Applies changed settings. A part whose settings did not change goes on with its history:
    /// the module of the call library starts again without it when echo cancellation or the
    /// gain control changes, and the suppressor stays while noise suppression is on. What is
    /// replaced is dropped after the locks are released, so that the frames of the microphone do
    /// not wait while the network of strong noise suppression is freed.
    pub fn set(&self, settings: Processing) {
        let mut noise = self.noise();
        let mut module = self.lock();
        let before = std::mem::replace(&mut module.settings, settings);
        if before == settings {
            return;
        }
        let mut replaced = None;
        if before.module() != settings.module() {
            replaced = std::mem::replace(&mut module.apm, apm(settings));
            module.failed = false;
        }
        drop(module);
        let strong = settings.noise_suppression == NoiseSuppression::Strong;
        let (mut suppressor_off, mut network) = (None, None);
        match &mut noise.denoiser {
            denoiser if settings.noise_suppression == NoiseSuppression::Off => {
                suppressor_off = denoiser.take();
                network = self.load.leave();
            }
            Some(denoiser) => network = denoiser.choose(strong),
            denoiser => *denoiser = suppressor(settings, &self.load),
        }
        self.tell_paused(&noise);
        drop(noise);
        drop((replaced, suppressor_off, network));
    }

    /// Processes one mono frame of 10 ms of the microphone in place: the echo canceller, the
    /// high-pass filter and the gain control of the module, then the noise suppressor.
    pub fn capture(&self, frame: &mut [i16]) {
        let mut noise = self.noise();
        let start = Instant::now();
        let Noise {
            denoiser,
            bandwidth,
            ..
        } = &mut *noise;
        // The guard of strong noise suppression follows the microphone while it runs.
        let narrow = denoiser.is_some() && bandwidth.narrow(frame);
        let mut module = self.lock();
        let Module {
            apm,
            far_end,
            failed,
            ..
        } = &mut *module;
        let guarded = narrow || *far_end > 0;
        *far_end = far_end.saturating_sub(1);
        if let Some(apm) = apm
            && let Err(error) = apm.process_stream(frame, SAMPLE_RATE as i32, 1)
            && !*failed
        {
            *failed = true;
            tracing::warn!(error = %error.message, "the audio processing of the microphone failed");
        }
        drop(module);
        if let (Some(denoiser), Ok(frame)) =
            (denoiser, <&mut [i16; FRAME_SAMPLES]>::try_from(frame))
        {
            denoiser.process(frame, guarded);
        }
        let time = noise.frame_time(start);
        if let Some(denoiser) = &mut noise.denoiser {
            denoiser.took(time);
        }
        self.tell_paused(&noise);
    }

    /// Filters a copy of the local input for the muted-speech notice, independently of
    /// the sending settings and without opening the sending gate.
    pub fn speech(&self, frame: &mut [i16; FRAME_SAMPLES]) {
        let mut module = self.speech.lock().unwrap_or_else(PoisonError::into_inner);
        let Module { apm, failed, .. } = &mut *module;
        if let Some(apm) = apm
            && let Err(error) = apm
                .set_stream_delay_ms(0)
                .and_then(|()| apm.process_stream(frame, SAMPLE_RATE as i32, 1))
        {
            if !*failed {
                tracing::warn!(error = %error.message, "the echo filter for muted speech failed");
            }
            *failed = true;
            frame.fill(0);
        }
    }

    /// Takes one frame of 10 ms of what is played, as the reference of the echo canceller.
    pub fn render(&self, frame: &mut [i16]) {
        if let Ok(mut reference) = <[i16; FRAME_SAMPLES * PLAYOUT_CHANNELS]>::try_from(&*frame) {
            let mut module = self.speech.lock().unwrap_or_else(PoisonError::into_inner);
            let Module { apm, failed, .. } = &mut *module;
            if let Some(apm) = apm
                && let Err(error) = apm.process_reverse_stream(
                    &mut reference,
                    SAMPLE_RATE as i32,
                    PLAYOUT_CHANNELS as i32,
                )
            {
                if !*failed {
                    tracing::warn!(error = %error.message, "the playback reference for muted speech failed");
                }
                *failed = true;
            }
        }
        let mut module = self.lock();
        let Module {
            apm,
            failed,
            far_end,
            settings,
            ..
        } = &mut *module;
        // Without the echo canceller the far end does not reach the microphone of the guard.
        if !settings.echo_cancellation {
            return;
        }
        if dbfs(frame) > FAR_END_DBFS {
            *far_end = FAR_END_FRAMES;
        }
        if let Some(apm) = apm
            && let Err(error) =
                apm.process_reverse_stream(frame, SAMPLE_RATE as i32, PLAYOUT_CHANNELS as i32)
            && !*failed
        {
            *failed = true;
            tracing::warn!(error = %error.message, "the audio processing of the playout failed");
        }
    }

    #[cfg(test)]
    pub(crate) fn hold_for_test(&self) -> impl Sized + '_ {
        self.lock()
    }

    #[cfg(test)]
    pub(crate) fn hold_noise_for_test(&self) -> impl Sized + '_ {
        self.noise()
    }

    #[cfg(test)]
    pub(crate) fn hold_speech_for_test(&self) -> impl Sized + '_ {
        self.speech.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn noise(&self) -> std::sync::MutexGuard<'_, Noise> {
        self.noise.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Module> {
        self.module.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::FRAME_SAMPLES;
    use crate::audio::level::dbfs;

    fn tone(frame: usize, hz: f32, amplitude: f32) -> Vec<i16> {
        (0..FRAME_SAMPLES)
            .map(|index| {
                let position = (frame * FRAME_SAMPLES + index) as f32;
                let phase = std::f32::consts::TAU * hz * position / SAMPLE_RATE as f32;
                (phase.sin() * amplitude * f32::from(i16::MAX)) as i16
            })
            .collect()
    }

    #[test]
    fn the_muted_speech_filter_keeps_local_input_with_sending_processing_off() {
        let processor = Processor::new(Processing::OFF);
        let mut loudest = -96.0_f32;
        for index in 0..200 {
            processor.render(&mut [0; FRAME_SAMPLES * PLAYOUT_CHANNELS]);
            let mut frame: [i16; FRAME_SAMPLES] = tone(index, 1700.0, 0.15).try_into().unwrap();
            processor.speech(&mut frame);
            loudest = loudest.max(dbfs(&frame));
        }
        assert!(
            !processor.speech.lock().unwrap().failed,
            "the detector failed"
        );
        assert!(loudest > -40.0, "local input was removed: {loudest}");
    }

    #[test]
    fn the_sending_echo_canceller_removes_playback_with_a_known_delay() {
        for enabled in [false, true] {
            let processor = Processor::new(Processing {
                echo_cancellation: enabled,
                noise_suppression: NoiseSuppression::Off,
                automatic_gain: false,
            });
            let mut delayed = std::collections::VecDeque::from(vec![[0i16; FRAME_SAMPLES]; 5]);
            let mut seed = 0x1234_5678u32;
            let (mut raw, mut sent) = (0.0_f64, 0.0_f64);
            for index in 0..600 {
                let mut current = [0i16; FRAME_SAMPLES];
                let mut played = [0i16; FRAME_SAMPLES * PLAYOUT_CHANNELS];
                for (sample, stereo) in current
                    .iter_mut()
                    .zip(played.as_chunks_mut::<PLAYOUT_CHANNELS>().0)
                {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *sample = (((seed >> 16) as i32 - 32_768) / 4) as i16;
                    stereo.fill(*sample);
                }
                processor.render(&mut played);
                let mut captured = delayed.pop_front().unwrap();
                delayed.push_back(current);
                for sample in &mut captured {
                    *sample /= 2;
                }
                let before = dbfs(&captured);
                let mut detection = captured;
                processor.speech(&mut detection);
                processor.capture(&mut captured);
                if index >= 400 {
                    raw += 10.0_f64.powf(f64::from(before) / 10.0);
                    sent += 10.0_f64.powf(f64::from(dbfs(&captured)) / 10.0);
                }
            }
            let change = 10.0 * (sent / raw).log10();
            eprintln!(
                "sending echo cancellation {enabled}, 50 ms delay, change {change:.2} dB, processing error {}",
                processor.lock().failed
            );
            if enabled {
                assert!(
                    change < -25.0,
                    "delayed playback remains in the sent microphone: {change:.2} dB"
                );
            } else {
                assert!(
                    change.abs() < 0.1,
                    "disabled processing changed the sent samples: {change:.2} dB"
                );
            }
        }
    }

    /// A frame of the playout does not wait while a frame of the microphone is in the noise
    /// suppressor: the network of strong noise suppression takes several milliseconds.
    #[test]
    fn the_playout_does_not_wait_for_the_noise_suppressor() {
        let processor = std::sync::Arc::new(Processor::new(Processing::default()));
        let (done, played) = std::sync::mpsc::channel();
        let held = processor.hold_noise_for_test();
        let playout = std::thread::spawn({
            let processor = processor.clone();
            move || {
                processor.render(&mut [0; FRAME_SAMPLES * PLAYOUT_CHANNELS]);
                done.send(()).unwrap();
            }
        });
        let result = played.recv_timeout(std::time::Duration::from_secs(10));
        drop(held);
        playout.join().unwrap();
        assert!(result.is_ok(), "the playout waited");
    }

    #[test]
    fn frames_pass_unchanged_while_every_part_is_off() {
        let processor = Processor::new(Processing::OFF);
        let mut frame = tone(0, 440.0, 0.25);
        let before = frame.clone();
        processor.capture(&mut frame);
        assert_eq!(frame, before);
        let mut played = vec![1000i16; FRAME_SAMPLES * PLAYOUT_CHANNELS];
        processor.render(&mut played);
        assert!(played.iter().all(|sample| *sample == 1000));
    }

    #[test]
    fn the_module_takes_frames_of_both_sides_and_keeps_a_voice_band_tone() {
        // A steady tone is noise for the noise suppressor (`denoise`), so it is off here.
        let settings = Processing {
            noise_suppression: NoiseSuppression::Off,
            ..Processing::default()
        };
        let processor = Processor::new(settings);
        let mut last = Vec::new();
        for index in 0..200 {
            let mut played = vec![0i16; FRAME_SAMPLES * PLAYOUT_CHANNELS];
            processor.render(&mut played);
            let mut frame = tone(index, 440.0, 0.25);
            processor.capture(&mut frame);
            last = frame;
        }
        // Gain control changes the level and does not remove a signal.
        assert!(dbfs(&last) > -40.0, "{}", dbfs(&last));
        assert_eq!(processor.settings(), settings);

        processor.set(Processing::OFF);
        let mut frame = tone(0, 440.0, 0.25);
        let before = frame.clone();
        processor.capture(&mut frame);
        assert_eq!(frame, before);
    }

    /// The power of one frequency in a frame (the Goertzel filter).
    fn power(frame: &[i16], hz: f32) -> f64 {
        let coefficient =
            2.0 * (std::f64::consts::TAU * f64::from(hz) / f64::from(SAMPLE_RATE)).cos();
        let (mut one, mut two) = (0.0, 0.0);
        for sample in frame {
            let next = f64::from(*sample) + coefficient * one - two;
            two = one;
            one = next;
        }
        one * one + two * two - coefficient * one * two
    }

    /// A module that works at 32 kHz inside resamples the microphone and loses everything
    /// above 16 kHz. The microphone and the pipeline are at 48 kHz (ADR 0733).
    #[test]
    fn the_module_keeps_the_microphone_above_16_khz() {
        let processor = Processor::new(Processing {
            echo_cancellation: true,
            noise_suppression: NoiseSuppression::Off,
            automatic_gain: false,
        });
        let (mut sent, mut kept) = (0.0, 0.0);
        for index in 0..300 {
            let mut played = vec![0i16; FRAME_SAMPLES * PLAYOUT_CHANNELS];
            processor.render(&mut played);
            let mut frame = tone(index, 18_000.0, 0.25);
            let before = frame.clone();
            processor.capture(&mut frame);
            if index >= 200 {
                sent += power(&before, 18_000.0);
                kept += power(&frame, 18_000.0);
            }
        }
        let change = 10.0 * (kept / sent).log10();
        assert!(
            change > -6.0,
            "the tone of 18 kHz changed by {change:.1} dB"
        );
    }
}
