//! The noise suppressors of the microphone (ADR 0733). Standard: RNNoise, a recurrent
//! network, through its Rust port `nnnoiseless`. It removes steady noise and lowers short
//! noises a little. The client runs it without a gate on its probability of voice: such a
//! gate takes more typing and clicks out of the pauses, but keeps the starts of words only
//! when the sound waits 50 ms for it (`gate`, which only the tests and the measurement run).
//! Strong: DeepFilterNet 3 with its low-latency model, which removes typing, clicks and street
//! noise as well. Its model is a file of the installation that is read only while the
//! setting is on.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nnnoiseless::DenoiseState;

use super::FRAME_SAMPLES;

#[cfg(test)]
mod gate;
mod guard;
mod load;
mod pace;

pub(super) use guard::Bandwidth;
use guard::Guard;
pub(super) use load::{ModelLoad, Network};
use pace::Pace;

/// Returns the memory that the allocator keeps after a free to the system. The allocator of
/// glibc raises its thresholds for that when the large buffers of a load of the model are
/// freed, and then keeps the memory of a dropped network in the process (ADR 0733).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
mod release {
    pub(super) fn freed_memory() {
        // SAFETY: `malloc_trim` takes no pointer; it returns free memory of every arena of the
        // allocator to the system under the locks of the allocator.
        unsafe {
            libc::malloc_trim(0);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod release {
    pub(super) fn freed_memory() {}
}

/// The model file of strong noise suppression, under the name of its source.
pub const MODEL_FILE: &str = "DeepFilterNet3_ll_onnx.tar.gz";

/// The SHA-256 of that file: the client reads only the model of its own build.
const MODEL_SHA256: &str = "5998e58e8ba0e09bb76986ef97b84afa065a571ef282d4a1222f341e3251cf3a";

/// Names the model file in the place of the file of the installation, for a client that runs
/// from its build directory.
pub const MODEL_VARIABLE: &str = "JUNTO_NOISE_MODEL";

/// The model file: the one that `JUNTO_NOISE_MODEL` names, or `models/` beside the program
/// (`Contents/Resources/models/` of the bundle on macOS). Absent when there is no such file.
pub fn model_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(MODEL_VARIABLE) {
        return Some(PathBuf::from(path)).filter(|path| path.is_file());
    }
    let program = std::env::current_exe().ok()?;
    let folder = program.parent()?;
    #[cfg(target_os = "macos")]
    let folder = folder.parent()?.join("Resources");
    Some(folder.join("models").join(MODEL_FILE)).filter(|path| path.is_file())
}

/// Reads the model file, checks that it is the model of this build, and makes the network.
pub fn load_model(path: &Path) -> Result<DeepFilter, String> {
    load::read_model(path, &|| true)?.ok_or_else(|| "the load was left".to_owned())
}

/// The load of the model file at `path`, or of the one of the installation.
pub(super) fn model_load(path: Option<PathBuf>) -> ModelLoad {
    ModelLoad::new(move |wanted| {
        let path = path.clone().or_else(model_file).ok_or("no model file")?;
        load::read_model(&path, wanted)
    })
}

pub struct Denoiser {
    network: Box<DenoiseState<'static>>,
    input: [f32; FRAME_SAMPLES],
    output: [f32; FRAME_SAMPLES],
}

impl Default for Denoiser {
    fn default() -> Self {
        Self {
            network: DenoiseState::new(),
            input: [0.0; FRAME_SAMPLES],
            output: [0.0; FRAME_SAMPLES],
        }
    }
}

impl Denoiser {
    /// The delay of the sound in samples: one frame.
    pub fn delay(&self) -> usize {
        FRAME_SAMPLES
    }

    /// Processes one mono frame of 10 ms at 48 kHz in place and returns the probability of
    /// voice that the network gave for it.
    pub fn process(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> f32 {
        for (to, from) in self.input.iter_mut().zip(frame.iter()) {
            *to = f32::from(*from);
        }
        let voice = self.network.process_frame(&mut self.output, &self.input);
        for (to, from) in frame.iter_mut().zip(self.output.iter()) {
            *to = from.round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        }
        voice
    }
}

/// DeepFilterNet 3, a network that estimates gains for 32 bands and a deep filter for the
/// bins below 4.8 kHz, through the copy in `vendor/deep_filter-0.5.7-pre` on tract.
pub struct DeepFilter {
    network: deep_filter::tract::DfTract,
    input: [f32; FRAME_SAMPLES],
    output: [f32; FRAME_SAMPLES],
    failed: bool,
}

impl DeepFilter {
    /// The network of a model archive of DeepFilterNet. It reads and optimises the model,
    /// which takes as long as tens of frames.
    pub fn with_model(archive: &[u8]) -> Result<Self, String> {
        Self::with_parsed(Self::parse(archive)?)
    }

    fn parse(archive: &[u8]) -> Result<deep_filter::tract::DfParams, String> {
        deep_filter::tract::DfParams::from_bytes(archive).map_err(|error| error.to_string())
    }

    fn with_parsed(model: deep_filter::tract::DfParams) -> Result<Self, String> {
        let network = deep_filter::tract::DfTract::new(
            model,
            &deep_filter::tract::RuntimeParams::default_with_ch(1),
        )
        .map_err(|error| error.to_string())?;
        if network.hop_size != FRAME_SAMPLES {
            return Err(format!(
                "the model works in steps of {} samples",
                network.hop_size
            ));
        }
        Ok(Self {
            network,
            input: [0.0; FRAME_SAMPLES],
            output: [0.0; FRAME_SAMPLES],
            failed: false,
        })
    }

    /// The delay of the sound in samples: the window of the transform beyond one step, and the
    /// steps that the network looks ahead.
    pub fn delay(&self) -> usize {
        self.network.fft_size - self.network.hop_size
            + self.network.lookahead * self.network.hop_size
    }

    /// Processes one mono frame of 10 ms at 48 kHz in place and returns the local ratio of
    /// speech to noise that the network estimated, in dB. `None` when the network fails on the
    /// frame, which then stays unchanged.
    pub fn process(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Option<f32> {
        for (to, from) in self.input.iter_mut().zip(frame.iter()) {
            *to = f32::from(*from) / 32768.0;
        }
        match self.network.process_mono(&self.input, &mut self.output) {
            Ok(ratio) => {
                for (to, from) in frame.iter_mut().zip(self.output.iter()) {
                    *to = (from * 32768.0)
                        .round()
                        .clamp(f32::from(i16::MIN), f32::from(i16::MAX))
                        as i16;
                }
                Some(ratio)
            }
            Err(error) => {
                if !self.failed {
                    self.failed = true;
                    tracing::warn!(%error, "the noise suppressor failed on a frame");
                }
                None
            }
        }
    }
}

/// The frames that a new network processes before it is heard. Its analysis, its recurrent
/// state and its running means start empty, and until they have followed the sound it lowers
/// speech in noise by up to 1.8 dB; after 2 s by at most 0.3 dB (ADR 0733).
const WARM_UP: usize = 200;

/// The network while Strong is chosen.
struct Strong {
    network: Network,
    /// The frames that the network processed, up to the first one that is heard alone.
    frames: usize,
    pace: Pace,
    /// The frame that the network took last.
    last: [i16; FRAME_SAMPLES],
}

impl Strong {
    fn heard(&self) -> bool {
        self.frames > WARM_UP
    }

    /// The sound that the network has taken and not given yet: one frame, which it gives with
    /// the next one. The next one is not known, so the last frame backwards stands for it,
    /// which continues the sound without a step.
    fn tail(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        let mut next = self.last;
        next.reverse();
        self.network.network.process(&mut next).map(|_| next)
    }
}

/// The suppressor of a processor while noise suppression is on. RNNoise processes every frame,
/// also while the network of Strong is heard, so that it is ready when Strong is turned off.
/// Both delay the sound by one frame, and a change from one to the other fades over one frame,
/// so no sound is lost or repeated. Without a model file, or when the load fails, RNNoise is
/// heard, and also while the network is paused because the microphone did not keep up with it.
pub(super) struct Suppressor {
    standard: Box<Denoiser>,
    strong: Option<Strong>,
    /// The last sound of a network that was turned off, until the next frame fades it out.
    tail: Option<[i16; FRAME_SAMPLES]>,
    guard: Guard,
    load: ModelLoad,
}

impl Suppressor {
    pub(super) fn new(load: ModelLoad, strong: bool) -> Self {
        if strong {
            load.want();
        }
        Self {
            standard: Box::default(),
            strong: None,
            tail: None,
            guard: Guard::default(),
            load,
        }
    }

    /// Changes the strength. The sound goes on with RNNoise until a network is ready, and at
    /// once after Strong. It gives the network that Strong had, for the caller to drop outside
    /// the lock of the microphone.
    #[must_use]
    pub(super) fn choose(&mut self, strong: bool) -> Option<Network> {
        if strong {
            self.load.want();
            return None;
        }
        let waiting = self.load.leave();
        let Some(mut strong) = self.strong.take() else {
            return waiting;
        };
        if strong.heard() {
            self.tail = strong.tail();
        }
        Some(strong.network)
    }

    /// Ends a pause of the network, whatever it followed, because the person chose Strong.
    pub(super) fn resume(&mut self) {
        if let Some(strong) = &mut self.strong {
            strong.pace = Pace::default();
        }
    }

    /// Whether the network is paused because the microphone did not keep up with it.
    pub(super) fn paused(&self) -> bool {
        self.strong
            .as_ref()
            .is_some_and(|strong| strong.pace.paused())
    }

    /// Takes the time that the last frame of the microphone took. When the frames come too late
    /// the network is paused: it fades out over the next frame.
    pub(super) fn took(&mut self, time: Duration) {
        let Some(strong) = &mut self.strong else {
            return;
        };
        if let Some(behind) = strong.pace.took(time) {
            let ms = |time: Duration| time.as_secs_f64() * 1000.0;
            tracing::warn!(
                behind_ms = ms(behind.time),
                late_frames = behind.late_frames,
                longest_ms = ms(behind.longest),
                fallbacks = behind.fallbacks,
                tried_again = !behind.last,
                "the microphone did not keep up with strong noise suppression; RNNoise is used"
            );
        }
    }

    /// Whether the network of strong noise suppression is heard.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn strong(&self) -> bool {
        self.strong.as_ref().is_some_and(Strong::heard)
    }

    /// Processes one frame. While `guarded`, the network may not lower a voice far below the one
    /// of RNNoise (`Guard`).
    pub(super) fn process(&mut self, frame: &mut [i16; FRAME_SAMPLES], guarded: bool) {
        if self.strong.is_none() {
            self.strong = self.load.take().map(|network| Strong {
                network,
                frames: 0,
                pace: Pace::default(),
                last: [0; FRAME_SAMPLES],
            });
        }
        let given = *frame;
        let voice = self.standard.process(frame);
        if let Some(mut tail) = self.tail.take() {
            self.guard.process(&mut tail, frame, voice, guarded);
            fade(&tail, frame);
        }
        let Some(strong) = &mut self.strong else {
            self.guard.pass(voice);
            return;
        };
        let pauses = strong.pace.paused();
        if pauses && strong.pace.rested() {
            tracing::info!(
                fallbacks = strong.pace.fallbacks(),
                pause_seconds = pace::PAUSE / 100,
                "strong noise suppression is tried again"
            );
        }
        if pauses && !strong.heard() {
            strong.frames = 0;
            self.guard.pass(voice);
            return;
        }
        let mut output = given;
        strong.last = given;
        let processed = strong.network.network.process(&mut output).is_some();
        let fades = strong.frames == WARM_UP;
        strong.frames = (strong.frames + 1).min(WARM_UP + 1);
        if !processed || !strong.heard() {
            self.guard.pass(voice);
            return;
        }
        self.guard.process(&mut output, frame, voice, guarded);
        if pauses {
            strong.frames = 0;
            fade(&output, frame);
        } else if fades {
            let standard = *frame;
            *frame = output;
            fade(&standard, frame);
        } else {
            *frame = output;
        }
    }
}

/// Fades from the frame `from` to the frame `to`, in the place of `to`.
fn fade(from: &[i16; FRAME_SAMPLES], to: &mut [i16; FRAME_SAMPLES]) {
    for (index, (to, from)) in to.iter_mut().zip(from).enumerate() {
        let share = (index as f32 + 0.5) / FRAME_SAMPLES as f32;
        *to = (f32::from(*from) * (1.0 - share) + f32::from(*to) * share).round() as i16;
    }
}

/// The model file of strong noise suppression in the source tree.
#[cfg(test)]
pub(super) fn model_in_tree() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/deep_filter-0.5.7-pre/models")
        .join(MODEL_FILE)
}

#[cfg(test)]
mod tests {
    //! The clips of these tests are made here from a fixed seed: a voice of formant
    //! synthesis with pauses, and the noises of a call that the voice suppressor of the
    //! call library does not remove: typing, clicks of a mouse, and a fan with hum.

    use super::super::processing::{NoiseSuppression, Processing, Processor};
    use super::gate::{GATE, Gate, GateSettings, Gated};
    use super::*;

    const RATE: f64 = 48_000.0;

    /// A generator of random numbers for the clips: xorshift.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        fn normal(&mut self) -> f64 {
            let (u, v) = (self.next().max(1e-12), self.next());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    /// A two-pole resonator at `frequency` with `bandwidth`, both in Hz.
    fn resonate(signal: &[f64], frequency: f64, bandwidth: f64) -> Vec<f64> {
        let r = (-std::f64::consts::PI * bandwidth / RATE).exp();
        let theta = 2.0 * std::f64::consts::PI * frequency / RATE;
        let (a1, a2) = (-2.0 * r * theta.cos(), r * r);
        let (mut y1, mut y2) = (0.0, 0.0);
        signal
            .iter()
            .map(|x| {
                let y = x - a1 * y1 - a2 * y2;
                y2 = y1;
                y1 = y;
                y
            })
            .collect()
    }

    /// A voice: syllables of a pulse train with a moving pitch through three formants, each
    /// after an unvoiced sound of 50 ms (high-passed noise, as an "s" or an "f"), in phrases
    /// with pauses of 1.2 s, after 1 s of silence. Also the first sample of each phrase.
    fn voice(random: &mut Random, phrases: usize) -> (Vec<f64>, Vec<usize>) {
        const VOWELS: [(f64, f64, f64); 5] = [
            (730.0, 1090.0, 2440.0),
            (270.0, 2290.0, 3010.0),
            (300.0, 870.0, 2240.0),
            (530.0, 1840.0, 2480.0),
            (570.0, 840.0, 2410.0),
        ];
        let mut voice = vec![0.0; RATE as usize];
        let mut starts = Vec::new();
        for _ in 0..phrases {
            starts.push(voice.len());
            for _ in 0..(5 + (random.next() * 4.0) as usize) {
                let length = ((0.15 + random.next() * 0.1) * RATE) as usize;
                let mut phase = 0.0;
                let mut pulses = vec![0.0; length];
                for (index, pulse) in pulses.iter_mut().enumerate() {
                    let along = index as f64 / length as f64;
                    let pitch = 120.0 + 30.0 * (std::f64::consts::PI * along).sin();
                    let before = phase;
                    phase += pitch / RATE;
                    if phase.floor() > before.floor() {
                        *pulse = 1.0;
                    }
                }
                let mut source = vec![0.0; length];
                for (index, pulse) in pulses.iter().enumerate() {
                    if *pulse > 0.0 {
                        for (offset, value) in source[index..].iter_mut().take(200).enumerate() {
                            *value += (-(offset as f64) / 30.0).exp();
                        }
                    }
                }
                let (f1, f2, f3) = VOWELS[(random.next() * 5.0) as usize % 5];
                let parts = [
                    resonate(&source, f1, 80.0 + f1 / 20.0),
                    resonate(&source, f2, 80.0 + f2 / 20.0),
                    resonate(&source, f3, 80.0 + f3 / 20.0),
                ];
                let vowel: Vec<f64> = (0..length)
                    .map(|index| {
                        let envelope = (std::f64::consts::PI * index as f64 / length as f64)
                            .sin()
                            .sqrt();
                        (parts[0][index] + parts[1][index] + parts[2][index]) * envelope
                    })
                    .collect();
                // The unvoiced sound: noise above 3 kHz, 8 dB below the vowel, rising and
                // falling over 50 ms.
                let unvoiced = (0.05 * RATE) as usize;
                let alpha = 1.0 / (1.0 + 2.0 * std::f64::consts::PI * 3000.0 / RATE);
                let (mut previous_in, mut previous_out) = (0.0, 0.0);
                let level = rms(&vowel) * 10f64.powf(-8.0 / 20.0) * 2.0;
                voice.extend((0..unvoiced).map(|index| {
                    let white = random.normal();
                    let high = alpha * (previous_out + white - previous_in);
                    previous_in = white;
                    previous_out = high;
                    let envelope = (std::f64::consts::PI * index as f64 / unvoiced as f64).sin();
                    high * envelope * level
                }));
                voice.extend(vowel);
                let gap = ((0.02 + random.next() * 0.04) * RATE) as usize;
                voice.extend(std::iter::repeat_n(0.0, gap));
            }
            voice.extend(std::iter::repeat_n(0.0, (1.2 * RATE) as usize));
        }
        (voice, starts)
    }

    /// Short bursts of noise above `low` Hz with a fast attack and a decay of `decay_ms`, at
    /// `per_second` on average: a press and a release for each.
    fn bursts(
        random: &mut Random,
        length: usize,
        per_second: f64,
        decay_ms: f64,
        low: f64,
    ) -> Vec<f64> {
        let mut signal = vec![0.0; length];
        let burst = (decay_ms * 5.0 / 1000.0 * RATE) as usize;
        let mut time = 0.0;
        loop {
            time += -(random.next().max(1e-12)).ln() / per_second;
            let start = (time * RATE) as usize;
            if start + burst + 6000 >= length {
                return signal;
            }
            let release = start + ((0.06 + random.next() * 0.06) * RATE) as usize;
            let level = 0.6 + random.next() * 0.4;
            for at in [start, release] {
                // A first-order high-pass of white noise, decaying.
                let alpha = 1.0 / (1.0 + 2.0 * std::f64::consts::PI * low / RATE);
                let (mut previous_in, mut previous_out) = (0.0, 0.0);
                for index in 0..burst {
                    let white = random.normal();
                    let high = alpha * (previous_out + white - previous_in);
                    previous_in = white;
                    previous_out = high;
                    let envelope = (-(index as f64) / (decay_ms / 1000.0 * RATE)).exp();
                    signal[at + index] += high * envelope * level;
                }
            }
        }
    }

    /// A fan: low-passed noise and a hum of 100 Hz with two harmonics.
    fn fan(random: &mut Random, length: usize) -> Vec<f64> {
        let mut low = 0.0;
        (0..length)
            .map(|index| {
                low += (random.normal() - low) * 0.05;
                let t = index as f64 / RATE;
                let hum = (1..=3)
                    .map(|k| (2.0 * std::f64::consts::PI * 100.0 * k as f64 * t).sin() / k as f64)
                    .sum::<f64>();
                low * 4.0 + hum * 0.3
            })
            .collect()
    }

    fn rms(signal: &[f64]) -> f64 {
        (signal.iter().map(|x| x * x).sum::<f64>() / signal.len().max(1) as f64).sqrt()
    }

    /// The voice at -26 dBFS over its active part, the noise `snr_db` below it.
    fn mixed(voice: &[f64], noise: &[f64], snr_db: f64) -> (Vec<f64>, Vec<f64>) {
        let active: Vec<f64> = voice.iter().copied().filter(|x| x.abs() > 1e-6).collect();
        let voice_gain = 10f64.powf(-26.0 / 20.0) / rms(&active);
        let voice: Vec<f64> = voice.iter().map(|x| x * voice_gain).collect();
        let noise_gain = rms(&active) * voice_gain / rms(noise) * 10f64.powf(-snr_db / 20.0);
        let mix = voice
            .iter()
            .zip(noise)
            .map(|(v, n)| v + n * noise_gain)
            .collect();
        (voice, mix)
    }

    /// Runs a clip through the suppressor, frame by frame, and gives the output earlier by the
    /// delay of the suppressor, to align it with the input.
    fn suppressed(clip: &[f64]) -> Vec<f64> {
        suppressed_by(None, clip)
    }

    /// The same with a gate after the network.
    fn suppressed_by(gate: Option<GateSettings>, clip: &[f64]) -> Vec<f64> {
        let mut denoiser = Denoiser::default();
        let mut gated = gate.map(Gated::new);
        let delay = denoiser.delay() + gated.as_ref().map_or(0, Gated::delay);
        through(clip, delay, &mut |frame| {
            let voice = denoiser.process(frame);
            if let Some(gated) = &mut gated {
                gated.process(frame, voice);
            }
        })
    }

    /// The clip through a suppressor of `delay` samples, aligned with the clip.
    fn through(
        clip: &[f64],
        delay: usize,
        process: &mut dyn FnMut(&mut [i16; FRAME_SAMPLES]),
    ) -> Vec<f64> {
        let mut output = Vec::with_capacity(clip.len());
        for chunk in clip.as_chunks::<FRAME_SAMPLES>().0.iter() {
            let mut frame = [0i16; FRAME_SAMPLES];
            for (to, from) in frame.iter_mut().zip(chunk) {
                *to = (from * 32768.0).clamp(-32768.0, 32767.0) as i16;
            }
            process(&mut frame);
            output.extend(frame.iter().map(|sample| f64::from(*sample) / 32768.0));
        }
        output.drain(..delay);
        output
    }

    fn strongly_suppressed(clip: &[f64]) -> Vec<f64> {
        let mut network = load_model(&model_in_tree()).unwrap();
        let delay = network.delay();
        through(clip, delay, &mut |frame| {
            network.process(frame);
        })
    }

    /// The level of each frame of 10 ms in dBFS.
    fn levels(signal: &[f64]) -> Vec<f64> {
        signal
            .as_chunks::<FRAME_SAMPLES>()
            .0
            .iter()
            .map(|frame| 20.0 * rms(frame).max(1e-10).log10())
            .collect()
    }

    /// The scores of a clip: the noise left in the frames where the voice is silent, in dB
    /// relative to the input there; the level of the voice frames relative to the clean
    /// voice, in dB; and the correlation of the output with the clean voice there.
    fn scores(voice: &[f64], mix: &[f64]) -> (f64, f64, f64) {
        scores_of(&suppressed(mix), voice, mix)
    }

    /// What is left of the noise in the pauses, the change of the level of the voice, both in
    /// dB, and the correlation of the output with the voice where it speaks.
    fn scores_of(output: &[f64], voice: &[f64], mix: &[f64]) -> (f64, f64, f64) {
        let frames = levels(voice);
        let pick = |signal: &[f64], keep: &dyn Fn(f64) -> bool| -> Vec<f64> {
            signal
                .as_chunks::<FRAME_SAMPLES>()
                .0
                .iter()
                .zip(&frames)
                .filter(|(_, level)| keep(**level))
                .flat_map(|(frame, _)| frame.iter().copied())
                .collect()
        };
        let silent = |level: f64| level < -60.0;
        let active = |level: f64| level > -45.0;
        let left = 20.0 * (rms(&pick(output, &silent)) / rms(&pick(mix, &silent))).log10();
        let (out_voice, clean) = (pick(output, &active), pick(voice, &active));
        let level = 20.0 * (rms(&out_voice) / rms(&clean)).log10();
        let dot: f64 = out_voice.iter().zip(&clean).map(|(a, b)| a * b).sum();
        let correlation = dot / (rms(&out_voice) * rms(&clean) * clean.len() as f64);
        (left, level, correlation)
    }

    /// The suppressor of the client lowers the steady fan by 15 dB or more, and typing and
    /// clicks a little, by 3 dB or more (5.2 and 6.6 dB on these clips), and keeps the voice.
    #[test]
    fn the_noises_of_a_call_fall_and_the_voice_stays() {
        let mut random = Random(0x5eed_1234_abcd_0001);
        let (voice, _) = voice(&mut random, 3);
        let length = voice.len();
        let clips = [
            (
                "typing",
                bursts(&mut random, length, 7.0, 4.0, 800.0),
                10.0,
                -3.0,
            ),
            (
                "clicks",
                bursts(&mut random, length, 1.5, 1.5, 200.0),
                15.0,
                -3.0,
            ),
            ("fan", fan(&mut random, length), 10.0, -15.0),
        ];
        for (name, noise, snr_db, at_most) in clips {
            let (clean, mix) = mixed(&voice, &noise, snr_db);
            let (left, level, correlation) = scores(&clean, &mix);
            assert!(
                left <= at_most,
                "{name}: the noise fell by {left:.1} dB only"
            );
            assert!(
                level.abs() <= 3.0,
                "{name}: the voice changed by {level:.1} dB"
            );
            assert!(
                correlation >= 0.8,
                "{name}: the voice kept a correlation of {correlation:.2}"
            );
        }
        // The voice alone keeps its level.
        let (clean, _) = mixed(&voice, &vec![1e-9; length], 60.0);
        let (_, level, correlation) = scores(&clean, &clean);
        assert!(level.abs() <= 2.0, "the voice changed by {level:.1} dB");
        assert!(
            correlation >= 0.85,
            "the voice kept a correlation of {correlation:.2}"
        );
    }

    /// The strong suppressor lowers typing by 15 dB or more, clicks by 10 dB and the fan by
    /// 15 dB, and keeps the voice.
    #[test]
    fn the_strong_suppressor_removes_typing_and_clicks_and_keeps_the_voice() {
        let mut random = Random(0x5eed_1234_abcd_0001);
        let (voice, _) = voice(&mut random, 3);
        let length = voice.len();
        let clips = [
            (
                "typing",
                bursts(&mut random, length, 7.0, 4.0, 800.0),
                10.0,
                -15.0,
            ),
            (
                "clicks",
                bursts(&mut random, length, 1.5, 1.5, 200.0),
                15.0,
                -10.0,
            ),
            ("fan", fan(&mut random, length), 10.0, -15.0),
        ];
        for (name, noise, snr_db, at_most) in clips {
            let (clean, mix) = mixed(&voice, &noise, snr_db);
            let (left, level, correlation) = scores_of(&strongly_suppressed(&mix), &clean, &mix);
            assert!(
                left <= at_most,
                "{name}: the noise fell by {left:.1} dB only"
            );
            assert!(
                level.abs() <= 3.0,
                "{name}: the voice changed by {level:.1} dB"
            );
            assert!(
                correlation >= 0.8,
                "{name}: the voice kept a correlation of {correlation:.2}"
            );
        }
    }

    /// The first 30 ms of the vowel of each phrase, after its unvoiced sound. The network
    /// removes the unvoiced sound of this voice, high-passed noise, at the start of a phrase as
    /// noise; it keeps the starts of the phrases of recorded speech (ADR 0733).
    #[test]
    fn the_strong_suppressor_keeps_the_first_30_ms_of_the_vowel_of_each_phrase() {
        let mut random = Random(0x5eed_1234_abcd_0002);
        let (voice, starts) = voice(&mut random, 6);
        for (name, scale_db) in [("speech", 0.0), ("speech 20 dB lower", -20.0)] {
            let (clean, _) = mixed(&voice, &vec![1e-9; voice.len()], 60.0);
            let clean: Vec<f64> = clean
                .iter()
                .map(|x| x * 10f64.powf(scale_db / 20.0))
                .collect();
            let output = strongly_suppressed(&clean);
            for first in &starts {
                let vowel = first + (0.05 * RATE) as usize;
                let span = vowel..vowel + 3 * FRAME_SAMPLES;
                let change = 20.0 * (rms(&output[span.clone()]) / rms(&clean[span])).log10();
                assert!(
                    change >= -3.0,
                    "{name}: the first 30 ms of the vowel at {:.2} s changed by {change:.1} dB",
                    vowel as f64 / RATE
                );
            }
        }
    }

    #[test]
    fn strong_suppression_runs_rnnoise_until_its_model_is_loaded_and_then_the_network() {
        let mut suppressor = Suppressor::new(model_load(Some(model_in_tree())), true);
        let mut random = Random(0x5eed_1234_abcd_0003);
        let started = std::time::Instant::now();
        let mut frames = 0;
        while !suppressor.strong() {
            let mut frame = [0i16; FRAME_SAMPLES];
            for sample in &mut frame {
                *sample = (random.normal() * 1000.0) as i16;
            }
            let noise = frame;
            suppressor.process(&mut frame, false);
            if frames == 0 {
                assert_ne!(frame, noise, "the first frame passed without RNNoise");
            }
            frames += 1;
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "the model was not loaded after {frames} frames"
            );
        }
    }

    #[test]
    fn strong_suppression_without_its_model_file_runs_rnnoise() {
        let load = ModelLoad::new(|_| Err("no model file".to_owned()));
        let mut suppressor = Suppressor::new(load, true);
        let mut random = Random(0x5eed_1234_abcd_0004);
        for _ in 0..50 {
            let mut frame = [0i16; FRAME_SAMPLES];
            for sample in &mut frame {
                *sample = (random.normal() * 1000.0) as i16;
            }
            let noise = frame;
            suppressor.process(&mut frame, false);
            assert_ne!(frame, noise, "a frame passed without RNNoise");
        }
        assert!(!suppressor.strong());
    }

    /// The power of what is missing from `output` or added to it against a fade from `from` to
    /// `to`, relative to the power of the louder of them, in dB.
    fn error_of_fade(
        output: &[i16; FRAME_SAMPLES],
        from: &[i16; FRAME_SAMPLES],
        to: &[i16; FRAME_SAMPLES],
    ) -> f64 {
        let power = |frame: &mut dyn Iterator<Item = f64>| frame.map(|x| x * x).sum::<f64>();
        let sound = power(&mut from.iter().map(|x| f64::from(*x)))
            .max(power(&mut to.iter().map(|x| f64::from(*x))));
        let error = power(&mut output.iter().zip(from.iter().zip(to)).enumerate().map(
            |(index, (output, (from, to)))| {
                let share = (index as f64 + 0.5) / FRAME_SAMPLES as f64;
                f64::from(*output) - f64::from(*from) * (1.0 - share) - f64::from(*to) * share
            },
        ));
        10.0 * ((error + 1.0) / (sound + 1.0)).log10()
    }

    /// The voice with a fan 20 dB below it, in frames, as the microphone gives it, and the level
    /// of the voice alone in each frame in dBFS.
    fn voice_frames(seed: u64) -> (Vec<[i16; FRAME_SAMPLES]>, Vec<f64>) {
        let mut random = Random(seed);
        let (voice, _) = voice(&mut random, 8);
        let noise = fan(&mut random, voice.len());
        let (clean, mix) = mixed(&voice, &noise, 20.0);
        let frames = mix
            .as_chunks::<FRAME_SAMPLES>()
            .0
            .iter()
            .map(|chunk| chunk.map(|x| (x * 32768.0) as i16))
            .collect();
        (frames, levels(&clean))
    }

    /// The frames as the suppressor gets them after the echo canceller.
    fn captured(frames: &[[i16; FRAME_SAMPLES]]) -> Vec<[i16; FRAME_SAMPLES]> {
        let processor = Processor::new(echo_canceller(NoiseSuppression::Off));
        frames
            .iter()
            .map(|frame| {
                let mut frame = *frame;
                processor.capture(&mut frame);
                frame
            })
            .collect()
    }

    /// The echo canceller runs in each test of the changes, because the module of the call
    /// library then exists with every strength. The gain control, which changes the sound of
    /// the voice of these tests much, does not.
    fn echo_canceller(noise_suppression: NoiseSuppression) -> Processing {
        Processing {
            echo_cancellation: true,
            noise_suppression,
            automatic_gain: false,
        }
    }

    /// Both suppressors run beside the processor whose strength changes, the network from the
    /// frame in which the processor takes its own. The sound of the processor is the one of
    /// RNNoise before and after Strong, also while the model is loaded and the network warms up,
    /// the one of the network during Strong, and in the frame of a change a fade from one to the
    /// other. So no sound is missing or repeated.
    #[test]
    fn a_change_of_the_strength_keeps_the_sound_of_the_microphone() {
        let (frames, _) = voice_frames(0x5eed_1234_abcd_0006);
        let input = captured(&frames);
        let mut errors = Vec::new();
        for shift in [0, 9, 25, 48] {
            let (chosen, loaded) = (20 + shift, 45 + shift);
            let heard = loaded + WARM_UP;
            // Strong is turned off after a frame in which the network gives the voice, or for
            // the first shift after one in which it gives silence.
            let mut left = usize::MAX;
            let mut level = 0.0;
            let (finish, finished) = std::sync::mpsc::channel::<()>();
            let finished = std::sync::Mutex::new(finished);
            let load = ModelLoad::new(move |_| {
                finished
                    .lock()
                    .unwrap()
                    .recv()
                    .map_err(|error| error.to_string())?;
                load_model(&model_in_tree()).map(Some)
            });
            let changing = Processor::with_load(echo_canceller(NoiseSuppression::Standard), load);
            changing.set_frame_time_for_test(Duration::ZERO);
            let mut rnnoise = Denoiser::default();
            let mut network: Option<DeepFilter> = None;
            for (index, frame) in frames.iter().enumerate() {
                if index == left.saturating_add(50) {
                    break;
                }
                if index == chosen {
                    changing.set(echo_canceller(NoiseSuppression::Strong));
                }
                if index == loaded {
                    finish.send(()).unwrap();
                    let started = std::time::Instant::now();
                    while !changing.strong_noise_suppression_waits() {
                        assert!(started.elapsed() < std::time::Duration::from_secs(60));
                        std::thread::yield_now();
                    }
                    network = Some(load_model(&model_in_tree()).unwrap());
                }
                if left == usize::MAX
                    && index > heard + 30 + 3 * shift
                    && (level > -35.0) == (shift > 0)
                {
                    left = index;
                    changing.set(echo_canceller(NoiseSuppression::Standard));
                }
                let mut output = *frame;
                changing.capture(&mut output);
                let mut standard = input[index];
                rnnoise.process(&mut standard);
                let mut strong = input[index];
                if let Some(network) = &mut network {
                    network.process(&mut strong).unwrap();
                }
                level = 20.0 * (rms(&strong.map(f64::from)).max(1e-6) / 32768.0).log10();
                if index == left {
                    errors.push(error_of_fade(&output, &strong, &standard));
                    continue;
                }
                let expected = if index == heard {
                    let mut faded = strong;
                    fade(&standard, &mut faded);
                    faded
                } else if index > heard && index < left {
                    strong
                } else {
                    standard
                };
                assert!(
                    output == expected,
                    "shift {shift}: the sound of frame {index} is another one (chosen {chosen}, loaded {loaded}, heard {heard}, left {left})"
                );
            }
            assert!(
                left < usize::MAX,
                "shift {shift}: Strong was not turned off"
            );
        }
        println!("the frame of the change off: {errors:.1?} dB");
        // The network is given the last frame backwards in the place of the next one, which it
        // would have had.
        assert!(
            errors.iter().all(|error| *error < -20.0),
            "the frame of the change off: {errors:.1?} dB"
        );
    }

    /// A microphone that does not keep up with the network: RNNoise is heard after a fade, the
    /// network does not run for 30 s, and then it is heard again after its warm-up. No sound is
    /// missing or repeated.
    #[test]
    fn a_network_that_is_too_slow_pauses_and_is_tried_again_without_a_break_of_the_sound() {
        let (frames, _) = voice_frames(0x5eed_1234_abcd_0006);
        let load = ModelLoad::new(|_| load_model(&model_in_tree()).map(Some));
        let processor = Processor::with_load(echo_canceller(NoiseSuppression::Strong), load);
        processor.set_frame_time_for_test(Duration::ZERO);
        let started = std::time::Instant::now();
        while !processor.strong_noise_suppression_waits() {
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::yield_now();
        }
        let module = Processor::new(echo_canceller(NoiseSuppression::Off));
        let mut network = load_model(&model_in_tree()).unwrap();
        let mut rnnoise = Denoiser::default();
        // The network is late in these two frames, and fades out over the next one.
        let late = 300..302;
        let fades_out = late.end;
        let again = fades_out + pace::PAUSE;
        let heard_again = again + WARM_UP;
        for (index, frame) in frames.iter().cycle().take(heard_again + 100).enumerate() {
            let time = if late.contains(&index) { 70 } else { 9 };
            processor.set_frame_time_for_test(Duration::from_millis(time));
            let mut output = *frame;
            processor.capture(&mut output);
            let mut input = *frame;
            module.capture(&mut input);
            let mut standard = input;
            rnnoise.process(&mut standard);
            let mut strong = input;
            if index <= fades_out || index >= again {
                network.process(&mut strong).unwrap();
            }
            let mut expected = standard;
            if index == fades_out {
                fade(&strong, &mut expected);
            } else if index == WARM_UP || index == heard_again {
                expected = strong;
                fade(&standard, &mut expected);
            } else if (index > WARM_UP && index < fades_out) || index > heard_again {
                expected = strong;
            }
            assert!(
                output == expected,
                "the sound of frame {index} is another one"
            );
            assert_eq!(
                processor.strong_noise_suppression_paused(),
                (late.end - 1..again - 1).contains(&index),
                "the pause at frame {index}"
            );
        }
    }

    /// The pause lasts over changes of other settings, and ends when the person chooses Strong
    /// again or another strength.
    #[test]
    fn a_pause_of_the_network_ends_when_the_person_chooses_a_strength() {
        let processor =
            Processor::with_model_file(echo_canceller(NoiseSuppression::Strong), model_in_tree());
        let fall_back = || {
            processor.set_frame_time_for_test(Duration::from_millis(70));
            let started = std::time::Instant::now();
            while !processor.strong_noise_suppression_paused() {
                processor.capture(&mut [1000; FRAME_SAMPLES]);
                assert!(started.elapsed() < Duration::from_secs(60));
            }
            processor.set_frame_time_for_test(Duration::ZERO);
            processor.capture(&mut [1000; FRAME_SAMPLES]);
            assert!(!processor.strong_noise_suppression_runs());
        };
        let heard = || {
            (0..WARM_UP + 1).any(|_| {
                processor.capture(&mut [1000; FRAME_SAMPLES]);
                processor.strong_noise_suppression_runs()
            })
        };
        // The third pause does not end by itself; the person ends it.
        for fallback in 1..=3 {
            fall_back();
            for _ in 0..pace::PAUSE - 2 {
                processor.capture(&mut [1000; FRAME_SAMPLES]);
            }
            assert!(processor.strong_noise_suppression_paused());
            processor.capture(&mut [1000; FRAME_SAMPLES]);
            processor.capture(&mut [1000; FRAME_SAMPLES]);
            assert_eq!(processor.strong_noise_suppression_paused(), fallback == 3);
        }
        let gain = Processing {
            automatic_gain: true,
            ..echo_canceller(NoiseSuppression::Strong)
        };
        processor.set(gain);
        assert!(processor.strong_noise_suppression_paused());
        processor.resume_strong_noise_suppression();
        assert!(!processor.strong_noise_suppression_paused());
        assert!(heard(), "the network is not heard after the choice");
        // It has the three fallbacks again.
        fall_back();
        for _ in 0..pace::PAUSE {
            processor.capture(&mut [1000; FRAME_SAMPLES]);
        }
        assert!(!processor.strong_noise_suppression_paused());
        fall_back();
        processor.set(Processing {
            noise_suppression: NoiseSuppression::Standard,
            ..gain
        });
        assert!(!processor.strong_noise_suppression_paused());
    }

    /// A change of echo cancellation or of the gain control keeps the network that is heard.
    #[test]
    fn a_change_of_another_setting_keeps_the_network() {
        let processor =
            Processor::with_model_file(echo_canceller(NoiseSuppression::Strong), model_in_tree());
        let started = std::time::Instant::now();
        while !processor.strong_noise_suppression_runs() {
            processor.capture(&mut [1000; FRAME_SAMPLES]);
            assert!(started.elapsed() < std::time::Duration::from_secs(60));
        }
        processor.set(Processing {
            echo_cancellation: false,
            automatic_gain: true,
            ..echo_canceller(NoiseSuppression::Strong)
        });
        assert!(processor.strong_noise_suppression_runs());
        assert!(!processor.strong_noise_suppression_loads());
    }

    /// The level of the voice in the first second after the warm-up of a network, against a
    /// network that has run since the start. Without a warm-up it is 1.2 dB lower.
    #[test]
    fn a_network_keeps_the_voice_after_its_warm_up_as_one_that_always_ran() {
        let (frames, spoken) = voice_frames(0x5eed_1234_abcd_0006);
        let energy =
            |frame: &[i16; FRAME_SAMPLES]| frame.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
        let mut always = load_model(&model_in_tree()).unwrap();
        let always: Vec<f64> = frames
            .iter()
            .map(|frame| {
                let mut frame = *frame;
                always.process(&mut frame).unwrap();
                energy(&frame)
            })
            .collect();
        // The energy of the voice from the new networks and from the one that always ran.
        let (mut late, mut reference) = (0.0, 0.0);
        for start in (400..1000).step_by(100) {
            let mut network = load_model(&model_in_tree()).unwrap();
            for index in start..start + WARM_UP + 100 {
                let mut frame = frames[index];
                network.process(&mut frame).unwrap();
                // The output is one frame behind the voice.
                if index >= start + WARM_UP && spoken[index - 1] > -45.0 {
                    late += energy(&frame);
                    reference += always[index];
                }
            }
        }
        let level = 10.0 * (late / reference).log10();
        println!("the voice after the warm-up: {level:.2} dB");
        assert!(
            level.abs() < 0.5,
            "the voice after the warm-up changed by {level:.2} dB"
        );
    }

    /// The gate keeps the first 30 ms of each phrase of the network: an unvoiced start, whose
    /// probability of voice rises over several frames, comes out of the gate at the level at
    /// which it comes out of the network alone (ADR 0733). The network itself lowers the
    /// unvoiced sound of this voice, which is noise to it; the speech of a person loses at most
    /// 3 dB there (the measurement of ADR 0733).
    #[test]
    fn the_gate_keeps_the_first_30_ms_of_each_phrase() {
        let gated = |clip: &[f64]| suppressed_by(Some(GATE), clip);
        let mut random = Random(0x5eed_1234_abcd_0002);
        let (voice, starts) = voice(&mut random, 6);
        for (name, scale_db) in [("speech", 0.0), ("speech 20 dB lower", -20.0)] {
            let (clean, _) = mixed(&voice, &vec![1e-9; voice.len()], 60.0);
            let clean: Vec<f64> = clean
                .iter()
                .map(|x| x * 10f64.powf(scale_db / 20.0))
                .collect();
            let network = suppressed(&clean);
            let output = gated(&clean);
            for first in &starts {
                let span = *first..first + 3 * FRAME_SAMPLES;
                let change = 20.0 * (rms(&output[span.clone()]) / rms(&network[span])).log10();
                assert!(
                    change >= -1.0,
                    "{name}: the gate changed the first 30 ms of the phrase at {:.2} s by {change:.1} dB",
                    *first as f64 / RATE
                );
            }
        }
    }

    /// The gate alone, without the network: a probability of voice that crosses the threshold
    /// only 40 ms after the start of a word opens the gate in the frame before the word, so the
    /// word starts at the full gain.
    #[test]
    fn a_late_probability_at_a_word_start_opens_the_gate_before_the_word() {
        let mut gate = Gate::new(GATE);
        let pause = 60;
        let rising = [0.05, 0.1, 0.2, 0.4, 0.65, 0.8, 0.9, 0.9, 0.9, 0.9];
        let probabilities: Vec<f32> = std::iter::repeat_n(0.0, pause).chain(rising).collect();
        // The gain of each frame, as it leaves the lookahead: frame k at call k + lookahead.
        let gains: Vec<(f32, f32)> = probabilities
            .iter()
            .map(|voice| gate.next(*voice))
            .skip(GATE.lookahead_frames)
            .collect();
        let before_word = gains[pause - 2];
        assert!(
            before_word.0 < 0.2,
            "the gate was open in the pause: {before_word:?}"
        );
        for (offset, (start, end)) in gains[pause..].iter().enumerate() {
            assert!(
                *start >= 0.999 && *end >= 0.999,
                "frame {offset} of the word has the gain {start:.3} to {end:.3}"
            );
        }
    }

    /// The gate closes in a pause: without voice its gain reaches the closed gain, and noise
    /// in the pause is lowered by it.
    #[test]
    fn the_gate_closes_in_a_pause() {
        let mut gate = Gate::new(GATE);
        let mut gain = (1.0, 1.0);
        for _ in 0..100 {
            gain = gate.next(0.9);
        }
        assert_eq!(gain, (1.0, 1.0));
        for _ in 0..200 {
            gain = gate.next(0.1);
        }
        assert!(
            gain.1 <= GATE.closed * 1.1,
            "the gate stays at {:.3}",
            gain.1
        );
        // One frame of voice in a pause opens the gate for the frames of the lookahead before
        // it, the frame itself and the hangover after it, and then the gate closes again.
        assert_eq!(gate.next(0.9), (gain.1, 1.0));
        for _ in 0..GATE.lookahead_frames + GATE.hangover_frames - 1 {
            assert_eq!(gate.next(0.1), (1.0, 1.0));
        }
        assert!(
            gate.next(0.1).1 < 1.0,
            "the gate stays open after the hangover"
        );
    }

    /// The voice of the tests as a microphone at `rate` gives it, through the resampler of the
    /// call library as the client uses it.
    fn at_rate(frames: &[[i16; FRAME_SAMPLES]], rate: u32) -> Vec<[i16; FRAME_SAMPLES]> {
        use livekit::webrtc::native::audio_resampler::AudioResampler;
        let (mut down, mut up) = (AudioResampler::default(), AudioResampler::default());
        frames
            .iter()
            .map(|frame| {
                let low = down
                    .remix_and_resample(frame, FRAME_SAMPLES as u32, 1, 48_000, 1, rate)
                    .to_vec();
                let mut high = [0; FRAME_SAMPLES];
                let given = up.remix_and_resample(&low, rate / 100, 1, rate, 1, 48_000);
                for (to, from) in high.iter_mut().zip(given) {
                    *to = *from;
                }
                high
            })
            .collect()
    }

    /// Plays a far end of one voice to the processor, frame by frame.
    fn far_end(frames: usize) -> Vec<Vec<i16>> {
        let (sound, _) = voice_frames(0x5eed_1234_abcd_0009);
        (0..frames)
            .map(|index| {
                sound[index % sound.len()]
                    .iter()
                    .flat_map(|x| [*x, *x])
                    .collect()
            })
            .collect()
    }

    /// The share of the frames of the voice, in percent, that RNNoise keeps and that are lowered
    /// by more than 15 dB against RNNoise: by the network alone, and by the processor.
    fn muted(
        microphone: &[[i16; FRAME_SAMPLES]],
        spoken: &[f64],
        far: Option<&[Vec<i16>]>,
    ) -> (f64, f64) {
        let settings = |noise_suppression| Processing {
            echo_cancellation: true,
            noise_suppression,
            automatic_gain: true,
        };
        let load = ModelLoad::new(|_| load_model(&model_in_tree()).map(Some));
        let guarded = Processor::with_load(settings(NoiseSuppression::Strong), load);
        guarded.set_frame_time_for_test(Duration::ZERO);
        let started = std::time::Instant::now();
        while !guarded.strong_noise_suppression_waits() {
            assert!(started.elapsed() < std::time::Duration::from_secs(60));
            std::thread::yield_now();
        }
        let module = Processor::new(settings(NoiseSuppression::Off));
        let mut network = load_model(&model_in_tree()).unwrap();
        let mut rnnoise = Denoiser::default();
        let level = |frame: &[i16; FRAME_SAMPLES]| {
            20.0 * (rms(&frame.map(f64::from)).max(1e-3) / 32768.0).log10()
        };
        let (mut kept, mut alone, mut processed) = (0.0, 0.0, 0.0);
        for (index, frame) in microphone.iter().enumerate() {
            if let Some(far) = far {
                guarded.render(&mut far[index].clone());
                module.render(&mut far[index].clone());
            }
            let (mut output, mut strong) = (*frame, *frame);
            guarded.capture(&mut output);
            module.capture(&mut strong);
            let mut standard = strong;
            network.process(&mut strong).unwrap();
            rnnoise.process(&mut standard);
            // The outputs are one frame behind the voice.
            if index <= WARM_UP || spoken[index - 1] < -45.0 || level(&standard) < -45.0 {
                continue;
            }
            let lowered = |out: &[i16; FRAME_SAMPLES]| {
                f64::from(u8::from(level(&standard) - level(out) > 15.0))
            };
            kept += 1.0;
            alone += lowered(&strong);
            processed += lowered(&output);
        }
        (100.0 * alone / kept, 100.0 * processed / kept)
    }

    /// The cases in which the network alone mutes speech (ADR 0733): a narrow microphone, and a
    /// far end that speaks.
    #[test]
    fn the_guard_keeps_the_voice_that_rnnoise_keeps() {
        let (frames, spoken) = voice_frames(0x5eed_1234_abcd_0007);
        let far = far_end(frames.len());
        let narrow = at_rate(&frames, 8_000);
        for (name, microphone, far) in [
            ("narrow microphone", &narrow, None),
            ("far end", &frames, Some(&far[..])),
            ("narrow microphone and far end", &narrow, Some(&far[..])),
        ] {
            let (alone, processed) = muted(microphone, &spoken, far);
            println!("{name}: muted by the network {alone:.1}%, by the processor {processed:.1}%");
            // The network alone lowers these frames, so the test is one of the guard.
            assert!(
                alone > 10.0,
                "{name}: the network lowered {alone:.1}% of the voice"
            );
            assert!(
                processed < 5.0,
                "{name}: {processed:.1}% of the voice was lowered by more than 15 dB"
            );
        }
    }

    /// The guard also holds the last sound of a network that is turned off while it lowers a
    /// voice: the sound before the fade to RNNoise is not the one of the network alone.
    #[test]
    fn the_guard_keeps_the_voice_while_strong_is_turned_off() {
        let (frames, _) = voice_frames(0x5eed_1234_abcd_0007);
        let module = Processor::new(Processing {
            automatic_gain: true,
            ..echo_canceller(NoiseSuppression::Off)
        });
        let load = ModelLoad::new(|_| load_model(&model_in_tree()).map(Some));
        let mut suppressor = Suppressor::new(load, true);
        let started = std::time::Instant::now();
        while !suppressor.load.waits() {
            assert!(started.elapsed() < std::time::Duration::from_secs(60));
            std::thread::yield_now();
        }
        let mut network = load_model(&model_in_tree()).unwrap();
        let mut rnnoise = Denoiser::default();
        let mut lowered = 0;
        for frame in at_rate(&frames, 8_000) {
            let mut given = frame;
            module.capture(&mut given);
            let (mut output, mut strong, mut standard) = (given, given, given);
            if lowered == 3 {
                drop(suppressor.choose(false));
            }
            suppressor.process(&mut output, true);
            network.process(&mut strong).unwrap();
            let voice = rnnoise.process(&mut standard);
            // Against RNNoise over the first 2 ms of the frame, in which it fades in.
            let level = |frame: &[i16; FRAME_SAMPLES]| {
                let part = |frame: &[i16; FRAME_SAMPLES]| {
                    rms(&frame[..FRAME_SAMPLES / 5]
                        .iter()
                        .map(|x| f64::from(*x))
                        .collect::<Vec<_>>())
                };
                20.0 * (part(frame).max(1e-3) / part(&standard).max(1e-3)).log10()
            };
            if lowered == 3 {
                assert!(!suppressor.strong());
                println!(
                    "{:.1} dB, the network {:.1} dB",
                    level(&output),
                    level(&strong)
                );
                assert!(level(&output) > -14.0, "{:.1} dB", level(&output));
                return;
            }
            // Frames of the voice that the network lowers far below the floor of the guard.
            lowered = if suppressor.strong()
                && voice > 0.9
                && 20.0 * rms(&standard.map(f64::from)).log10() > 45.0
                && rms(&strong.map(f64::from)) < rms(&standard.map(f64::from)) / 16.0
            {
                lowered + 1
            } else {
                0
            };
        }
        panic!("the network lowered no voice");
    }

    /// A microphone counts as narrow until it has shown sound above the 8 kHz of a telephone
    /// headset, and again when none came for 5 s.
    #[test]
    fn the_bandwidth_of_the_microphone_is_known_from_its_sound() {
        let (frames, _) = voice_frames(0x5eed_1234_abcd_0007);
        let narrow = |frames: &[[i16; FRAME_SAMPLES]], bandwidth: &mut Bandwidth| -> Vec<bool> {
            frames.iter().map(|frame| bandwidth.narrow(frame)).collect()
        };
        for rate in [48_000, 16_000] {
            let sound = at_rate(&frames, rate);
            let found = narrow(&sound, &mut Bandwidth::default());
            assert!(
                found.iter().skip(100).all(|narrow| !narrow),
                "a microphone at {rate} Hz counts as narrow"
            );
        }
        let telephone = at_rate(&frames, 8_000);
        assert!(
            narrow(&telephone, &mut Bandwidth::default())
                .iter()
                .all(|narrow| *narrow),
            "a microphone at 8000 Hz counts as wide"
        );
        let mut bandwidth = Bandwidth::default();
        narrow(&frames[..200], &mut bandwidth);
        let after = narrow(&telephone[..600], &mut bandwidth);
        assert!(!after[300] && after[599]);
    }
}
