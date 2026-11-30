//! The measurement of the noise suppressor of the microphone through the capture chain of the
//! client (ADR 0733): the processing module with the echo canceller, the high-pass filter and
//! the gain control, then the suppressor, frame by frame, as `Processor::capture` runs them.
//! It prints figures and checks nothing; it runs only when it is named, with the clips of
//! `tools/noise_clips.py`:
//!
//!   JUNTO_NOISE_CLIPS=<folder> cargo test -p junto-media --release --test noise_quality \
//!       -- --ignored --nocapture
//!
//! Without JUNTO_NOISE_CLIPS it prints that it was skipped and passes, so that the run of every
//! ignored test of the crate, which has no clips, does not fail.
//!
//! JUNTO_NOISE_DEEP_FILTER_MODEL can name another model archive of DeepFilterNet, which is
//! measured as one more variant.
//!
//! Each figure compares the output of a variant with the output of the same chain without a
//! suppressor, so the gain control, which runs before the suppressor, acts on the same sound
//! in both:
//! - noise: the energy left in the frames where the speech is silent, in dB;
//! - speech: the energy of the frames where the speech is active, in dB;
//! - start: the energy of the first 30 ms and of the first 50 ms of each phrase that follows
//!   at least 150 ms of silence, in dB: the median and the worst phrase;
//! - SI-SDR: the scale-invariant ratio of signal to distortion of the output against the clean
//!   speech through the same chain, over the frames where the speech is active;
//! - processor: the processor time that the thread of the suppressor used per second of sound,
//!   which leaves out the time in which the system ran something else on the processor. It is
//!   taken over a whole clip, because Windows counts the time of a thread in steps of 15.6 ms;
//! - frame: the time that passed for one frame of 10 ms, with the time in which the thread did
//!   not run: the median, the 99th of 100 and the longest one, and the frames that took longer
//!   than 10 ms, which is the time that the device gives.
//!
//! `strong_keeps_the_generated_voices` checks the guard of strong noise suppression on the voices
//! of those clips (`voice-*.wav`): the voice in fan, typing and street noise, with a far end that
//! speaks and no echo of it, and with a microphone at 8 kHz. It needs the voice of 904 speakers
//! as well (`fetch-voices.sh <voices> speakers`) for its seventeen further voices.
//!
//! The inputs: the speech at its level (-26 dBFS) and 20 dB lower, with the gain control on and
//! off, and the speech of a microphone at 16 kHz and at 8 kHz, converted to 48 kHz by the
//! resampler of the call library as the client converts it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::{Duration, Instant};

use cpu_time::ThreadTime;

use junto_media::audio::FRAME_SAMPLES;
use junto_media::audio::denoise::{DeepFilter, Denoiser, MODEL_FILE, load_model};
use junto_media::audio::processing::{NoiseSuppression, Processing, Processor};
use livekit::webrtc::native::audio_resampler::AudioResampler;

/// The gate that the client does not run, which the unit tests of the media crate run as well.
#[path = "../src/audio/denoise/gate.rs"]
mod gate;

use gate::{GATE, GateSettings, Gated};

/// The samples of a WAV file of 16-bit mono sound at 48 kHz.
fn read(path: &Path) -> Vec<i16> {
    let bytes = std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if id == b"fmt " {
            let channels = u16::from_le_bytes(bytes[at + 10..at + 12].try_into().unwrap());
            let rate = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap());
            let bits = u16::from_le_bytes(bytes[at + 22..at + 24].try_into().unwrap());
            assert_eq!(
                (channels, rate, bits),
                (1, 48_000, 16),
                "{}",
                path.display()
            );
        }
        if id == b"data" {
            return bytes[at + 8..at + 8 + size]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair))
                .collect();
        }
        at += 8 + size + size % 2;
    }
    panic!("{} has no data", path.display());
}

/// The sound of a microphone at `rate`: converted from 48 kHz to that rate and back, each step
/// of 10 ms by the resampler of the call library.
fn through_rate(samples: &[i16], rate: u32) -> Vec<i16> {
    let mut down = AudioResampler::default();
    let mut up = AudioResampler::default();
    let device = rate as usize / 100;
    let mut output = Vec::with_capacity(samples.len());
    for frame in samples.as_chunks::<FRAME_SAMPLES>().0 {
        let low = down
            .remix_and_resample(frame, FRAME_SAMPLES as u32, 1, 48_000, 1, rate)
            .to_vec();
        let mut low = low;
        low.resize(device, 0);
        let high = up.remix_and_resample(&low, device as u32, 1, rate, 1, 48_000);
        let mut high = high.to_vec();
        high.resize(FRAME_SAMPLES, 0);
        output.extend_from_slice(&high);
    }
    output
}

fn scaled(samples: &[i16], db: f64) -> Vec<i16> {
    let gain = 10f64.powf(db / 20.0);
    samples
        .iter()
        .map(|sample| (f64::from(*sample) * gain).round() as i16)
        .collect()
}

/// The model file of strong noise suppression in the source tree.
const MODEL: &str = "../../vendor/deep_filter-0.5.7-pre/models";

/// A suppressor of the measurement: RNNoise with or without a gate, or DeepFilterNet with the
/// model file of the client or with another model archive.
#[derive(Clone, Copy)]
enum Suppressor<'a> {
    Rnnoise(Option<GateSettings>),
    DeepFilter(Option<&'a [u8]>),
}

enum Running {
    Rnnoise(Box<Denoiser>, Option<Gated>),
    DeepFilter(Box<DeepFilter>),
}

impl Running {
    fn new(suppressor: Suppressor<'_>) -> Self {
        match suppressor {
            Suppressor::Rnnoise(gate) => Self::Rnnoise(Box::default(), gate.map(Gated::new)),
            Suppressor::DeepFilter(model) => Self::DeepFilter(Box::new(
                model
                    .map_or_else(
                        || {
                            load_model(
                                &Path::new(env!("CARGO_MANIFEST_DIR"))
                                    .join(MODEL)
                                    .join(MODEL_FILE),
                            )
                        },
                        DeepFilter::with_model,
                    )
                    .unwrap(),
            )),
        }
    }

    fn delay(&self) -> usize {
        match self {
            Self::Rnnoise(network, gated) => {
                network.delay() + gated.as_ref().map_or(0, Gated::delay)
            }
            Self::DeepFilter(network) => network.delay(),
        }
    }

    fn process(&mut self, frame: &mut [i16; FRAME_SAMPLES]) {
        match self {
            Self::Rnnoise(network, gated) => {
                let voice = network.process(frame);
                if let Some(gated) = gated {
                    gated.process(frame, voice);
                }
            }
            Self::DeepFilter(network) => {
                network.process(frame);
            }
        }
    }
}

/// The times of a suppressor over a clip.
#[derive(Default)]
struct Times {
    /// The processor time of the thread.
    processor: Duration,
    /// The time that passed for each frame, in order of length.
    frames: Vec<Duration>,
}

impl std::fmt::Display for Times {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let count = self.frames.len();
        let at = |share: usize| ms(self.frames[(count * share / 100).min(count - 1)]);
        let late = self
            .frames
            .iter()
            .filter(|time| **time > Duration::from_millis(10))
            .count();
        write!(
            f,
            "processor {:>5.1} ms/s  frame {:.2} / {:.2} / {:.2} ms, {late} late",
            ms(self.processor) / (count as f64 / 100.0),
            at(50),
            at(99),
            at(100),
        )
    }
}

/// The chain of the client over a clip: the processing module, then the suppressor when one is
/// given. The output is aligned with the input. Also the times of the suppressor.
fn chain(
    samples: &[i16],
    automatic_gain: bool,
    suppressor: Option<Suppressor<'_>>,
) -> (Vec<f64>, Times) {
    let processor = Processor::new(Processing {
        echo_cancellation: true,
        noise_suppression: NoiseSuppression::Off,
        automatic_gain,
    });
    let mut running = suppressor.map(Running::new);
    let delay = running.as_ref().map_or(0, Running::delay);
    let mut frames: Vec<[i16; FRAME_SAMPLES]> = samples.as_chunks().0.to_vec();
    for frame in &mut frames {
        processor.capture(frame);
    }
    let mut times = Times::default();
    if let Some(running) = &mut running {
        times.frames.reserve(frames.len());
        let start = ThreadTime::now();
        for frame in &mut frames {
            let start = Instant::now();
            running.process(frame);
            times.frames.push(start.elapsed());
        }
        times.processor = start.elapsed();
        times.frames.sort();
    }
    let mut output: Vec<f64> = frames
        .iter()
        .flatten()
        .map(|sample| f64::from(*sample) / 32768.0)
        .collect();
    output.drain(..delay.min(output.len()));
    output.resize(samples.len() / FRAME_SAMPLES * FRAME_SAMPLES, 0.0);
    (output, times)
}

/// The scale-invariant ratio of signal to distortion of `output` against `clean` over the
/// frames where the speech is active, in dB.
fn si_sdr(output: &[f64], clean: &[f64], marks: &Marks) -> f64 {
    let (mut dot, mut power) = (0.0, 0.0);
    for frame in &marks.active {
        let range = frame * FRAME_SAMPLES..(frame + 1) * FRAME_SAMPLES;
        for (o, c) in output[range.clone()].iter().zip(&clean[range]) {
            dot += o * c;
            power += c * c;
        }
    }
    let scale = dot / power.max(1e-20);
    let (mut target, mut error) = (0.0, 0.0);
    for frame in &marks.active {
        let range = frame * FRAME_SAMPLES..(frame + 1) * FRAME_SAMPLES;
        for (o, c) in output[range.clone()].iter().zip(&clean[range]) {
            target += (scale * c).powi(2);
            error += (o - scale * c).powi(2);
        }
    }
    db(target / error.max(1e-20))
}

fn energy(frames: &[&[f64]]) -> f64 {
    frames
        .iter()
        .flat_map(|frame| frame.iter())
        .map(|x| x * x)
        .sum::<f64>()
        .max(1e-20)
}

fn db(ratio: f64) -> f64 {
    10.0 * ratio.log10()
}

/// The frames of the clean speech: active, silent, the first frame of each phrase after at
/// least 150 ms of silence, and the first frame of each word after at least 100 ms below the
/// speech.
struct Marks {
    active: Vec<usize>,
    silent: Vec<usize>,
    starts: Vec<usize>,
    words: Vec<usize>,
}

fn marks(speech: &[i16]) -> Marks {
    let levels: Vec<f64> = speech
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .map(|frame| {
            let mean = frame
                .iter()
                .map(|sample| (f64::from(*sample) / 32768.0).powi(2))
                .sum::<f64>()
                / FRAME_SAMPLES as f64;
            10.0 * mean.max(1e-20).log10()
        })
        .collect();
    let active: Vec<usize> = (0..levels.len()).filter(|i| levels[*i] > -45.0).collect();
    let silent: Vec<usize> = (0..levels.len()).filter(|i| levels[*i] < -60.0).collect();
    let after = |quiet: usize, below: f64| -> Vec<usize> {
        (quiet..levels.len().saturating_sub(5))
            .filter(|i| {
                levels[*i] > -45.0 && levels[i - quiet..*i].iter().all(|level| *level < below)
            })
            .collect()
    };
    Marks {
        active,
        silent,
        starts: after(15, -55.0),
        words: after(10, -50.0),
    }
}

/// The figures of one variant against the chain without a suppressor: (noise, speech, start
/// 30 ms median and worst, start 50 ms median and worst, the same for the starts of words).
fn figures(output: &[f64], reference: &[f64], marks: &Marks) -> (f64, f64, [f64; 8]) {
    let frames = |signal: &'_ [f64]| -> Vec<Vec<f64>> {
        signal
            .as_chunks::<FRAME_SAMPLES>()
            .0
            .iter()
            .map(|frame| frame.to_vec())
            .collect()
    };
    let (out, base) = (frames(output), frames(reference));
    let pick = |all: &[Vec<f64>], which: &[usize]| -> f64 {
        let chosen: Vec<&[f64]> = which.iter().map(|i| all[*i].as_slice()).collect();
        energy(&chosen)
    };
    let noise = db(pick(&out, &marks.silent) / pick(&base, &marks.silent));
    let speech = db(pick(&out, &marks.active) / pick(&base, &marks.active));
    let mut start = [0.0; 8];
    for (slot, length, firsts) in [
        (0, 3, &marks.starts),
        (2, 5, &marks.starts),
        (4, 3, &marks.words),
        (6, 5, &marks.words),
    ] {
        let mut losses: Vec<f64> = firsts
            .iter()
            .map(|first| {
                let which: Vec<usize> = (*first..first + length).collect();
                db(pick(&out, &which) / pick(&base, &which))
            })
            .collect();
        losses.sort_by(f64::total_cmp);
        start[slot] = losses[losses.len() / 2];
        start[slot + 1] = losses[0];
    }
    (noise, speech, start)
}

/// The variants that the measurement compares: the suppressor of the client, which is the
/// network alone; the first gate of the client (a threshold of 0.8, 80 ms of hangover, -25 dB);
/// a gate with a lower threshold, a longer hangover and a smaller attenuation; the gate with
/// 50 ms of lookahead that keeps the starts of words; DeepFilterNet 3 with its low-latency
/// model, the strong suppressor of the client; and DeepFilterNet with the model archive that
/// JUNTO_NOISE_DEEP_FILTER_MODEL names, when it names one (the standard model of DeepFilterNet 3
/// was measured in this way).
fn variants(model: Option<&[u8]>) -> Vec<(String, Suppressor<'_>)> {
    let gate = |voice: f32, hangover: usize, closed_db: f32, lookahead: usize| GateSettings {
        voice,
        hangover_frames: hangover,
        closed: 10f32.powf(closed_db / 20.0),
        closing: 0.05,
        lookahead_frames: lookahead,
    };
    let mut variants = vec![
        (
            "RNNoise alone, the suppressor of the client".to_owned(),
            Suppressor::Rnnoise(None),
        ),
        (
            "RNNoise, the first gate: 0.8, 80 ms, -25 dB".to_owned(),
            Suppressor::Rnnoise(Some(gate(0.8, 8, -25.0, 0))),
        ),
        (
            "RNNoise, a gate of 0.3, 200 ms, -12 dB".to_owned(),
            Suppressor::Rnnoise(Some(gate(0.3, 20, -12.0, 0))),
        ),
        (
            "RNNoise, the gate of `GATE`: 0.6, 80 ms, -25 dB, 50 ms lookahead".to_owned(),
            Suppressor::Rnnoise(Some(GATE)),
        ),
        (
            "DeepFilterNet 3 low latency, the strong suppressor of the client".to_owned(),
            Suppressor::DeepFilter(None),
        ),
    ];
    if let Some(model) = model {
        variants.push((
            "DeepFilterNet with the model of JUNTO_NOISE_DEEP_FILTER_MODEL".to_owned(),
            Suppressor::DeepFilter(Some(model)),
        ));
    }
    variants
}

#[test]
#[ignore = "a measurement: run it by name with JUNTO_NOISE_CLIPS"]
fn the_suppressor_through_the_capture_chain() {
    let Some(folder) = std::env::var_os("JUNTO_NOISE_CLIPS") else {
        println!("skipped: JUNTO_NOISE_CLIPS names no folder of the clips of tools/noise_clips.py");
        return;
    };
    let folder = Path::new(&folder);
    let speech = read(&folder.join("speech.wav"));
    let marks = marks(&speech);
    println!(
        "{} frames, {} active, {} silent, {} phrase starts, {} word starts",
        speech.len() / FRAME_SAMPLES,
        marks.active.len(),
        marks.silent.len(),
        marks.starts.len(),
        marks.words.len()
    );
    let inputs: Vec<(&str, Vec<i16>, bool)> = vec![
        ("speech, gain control on", speech.clone(), true),
        (
            "speech -20 dB, gain control on",
            scaled(&speech, -20.0),
            true,
        ),
        ("speech, gain control off", speech.clone(), false),
        (
            "speech -20 dB, gain control off",
            scaled(&speech, -20.0),
            false,
        ),
        (
            "speech of a 16 kHz microphone",
            through_rate(&speech, 16_000),
            true,
        ),
        (
            "speech of an 8 kHz microphone",
            through_rate(&speech, 8_000),
            true,
        ),
    ];
    let noises: Vec<(String, Vec<i16>)> = ["typing", "clicks", "fan", "street", "voice"]
        .iter()
        .map(|name| {
            (
                name.to_string(),
                read(&folder.join(format!("mix-{name}.wav"))),
            )
        })
        .collect();
    let model =
        std::env::var_os("JUNTO_NOISE_DEEP_FILTER_MODEL").map(|path| std::fs::read(&path).unwrap());
    for (name, suppressor) in variants(model.as_deref()) {
        let start = Instant::now();
        let delay = Running::new(suppressor).delay();
        println!(
            "\n{name}: {} ms of delay, {:.0} ms to start",
            delay / (FRAME_SAMPLES / 10),
            start.elapsed().as_secs_f64() * 1000.0
        );
        let (clean, _) = chain(&speech, true, None);
        for (input, samples, gain) in &inputs {
            let (reference, _) = chain(samples, *gain, None);
            let (output, times) = chain(samples, *gain, Some(suppressor));
            let (_, level, start) = figures(&output, &reference, &marks);
            println!(
                "  {input:<34} speech {level:>5.1} dB  SI-SDR {:>5.1} dB  phrases 30 ms {:>5.1} / {:>5.1}  50 ms {:>5.1} / {:>5.1}  words 30 ms {:>5.1} / {:>5.1}  50 ms {:>5.1} / {:>5.1}  {times}",
                si_sdr(&output, &reference, &marks),
                start[0],
                start[1],
                start[2],
                start[3],
                start[4],
                start[5],
                start[6],
                start[7]
            );
        }
        for (noise, samples) in &noises {
            let (reference, _) = chain(samples, true, None);
            let (output, times) = chain(samples, true, Some(suppressor));
            let (left, level, start) = figures(&output, &reference, &marks);
            println!(
                "  {noise:<34} noise {left:>5.1} dB  speech {level:>5.1} dB  SI-SDR {:>5.1} dB (without {:>5.1})  words 50 ms {:>5.1} / {:>5.1}  {times}",
                si_sdr(&output, &clean, &marks),
                si_sdr(&reference, &clean, &marks),
                start[6],
                start[7]
            );
        }
    }
}

/// The share of the frames of the voice, in percent, that are lowered by more than 15 dB against
/// RNNoise, which keeps them, of the frames that the processing module kept: by the network alone
/// and by the processor of the client. Also the energy of the pauses without a suppressor, with
/// the network alone and with the processor.
#[derive(Default)]
struct Muted {
    kept: usize,
    alone: usize,
    processed: usize,
    pauses: [f64; 3],
}

impl Muted {
    fn percent(&self, count: usize) -> f64 {
        100.0 * count as f64 / self.kept.max(1) as f64
    }
}

fn muted(clean: &[i16], microphone: &[i16], far: Option<&[i16]>) -> Muted {
    let settings = |noise_suppression| Processing {
        echo_cancellation: true,
        noise_suppression,
        automatic_gain: true,
    };
    let guarded = Processor::with_model_file(
        settings(NoiseSuppression::Strong),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(MODEL)
            .join(MODEL_FILE),
    );
    let started = Instant::now();
    while !guarded.strong_noise_suppression_waits() {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::yield_now();
    }
    let module = Processor::new(settings(NoiseSuppression::Off));
    let mut network = load_model(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(MODEL)
            .join(MODEL_FILE),
    )
    .unwrap();
    let mut rnnoise = Denoiser::default();
    let level = |frame: &[i16]| {
        10.0 * (frame.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>()
            / frame.len() as f64
            / 32768f64.powi(2))
        .max(1e-12)
        .log10()
    };
    let mut result = Muted::default();
    let mut before = [0i16; FRAME_SAMPLES];
    for (index, (frame, clean)) in microphone
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .zip(clean.as_chunks::<FRAME_SAMPLES>().0)
        .enumerate()
    {
        if let Some(far) = far {
            let at = index * FRAME_SAMPLES % (far.len() - FRAME_SAMPLES);
            let mut played: Vec<i16> = far[at..at + FRAME_SAMPLES]
                .iter()
                .flat_map(|x| [*x, *x])
                .collect();
            guarded.render(&mut played.clone());
            module.render(&mut played);
        }
        let (mut output, mut strong) = (*frame, *frame);
        guarded.capture(&mut output);
        module.capture(&mut strong);
        let mut standard = strong;
        let given = strong;
        network.process(&mut strong).unwrap();
        rnnoise.process(&mut standard);
        // The outputs are one frame behind the voice, which has to be heard in the frame before
        // and kept by RNNoise.
        let spoken = level(&before) > -40.0;
        let silent = level(&before) < -60.0 && level(clean) < -60.0;
        before = *clean;
        if index > 200 && silent {
            let energy = |frame: &[i16]| frame.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
            for (sum, frame) in result.pauses.iter_mut().zip([&given, &strong, &output]) {
                *sum += energy(frame);
            }
        }
        if index <= 200 || !spoken || level(&standard) < -45.0 {
            continue;
        }
        result.kept += 1;
        result.alone += usize::from(level(&standard) - level(&strong) > 15.0);
        result.processed += usize::from(level(&standard) - level(&output) > 15.0);
    }
    result
}

/// Speech of the voices in the cases in which the network mutes a voice that RNNoise keeps
/// (ADR 0733). The bounds are above what the guard leaves and below what the network takes.
#[test]
#[ignore = "a measurement: run it by name with JUNTO_NOISE_CLIPS"]
fn strong_keeps_the_generated_voices() {
    let Some(folder) = std::env::var_os("JUNTO_NOISE_CLIPS") else {
        println!("skipped: JUNTO_NOISE_CLIPS names no folder of the clips of tools/noise_clips.py");
        return;
    };
    let folder = Path::new(&folder);
    let noise = |name: &str| read(&folder.join(format!("noise-{name}.wav")));
    let far = noise("voice");
    let mut voices: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("voice-") && name.ends_with(".wav")
        })
        .collect();
    voices.sort();
    assert_eq!(
        voices.len(),
        21,
        "the clips are those of the voice of 904 speakers as well"
    );
    // The noise, its level against the one of the clip (10 dB below the voice), the rate of the
    // microphone, whether a far end speaks, and the largest share that the processor may mute.
    let cases: [(&str, f64, u32, bool, f64); 7] = [
        ("fan", -10.0, 8_000, false, 0.8),
        ("fan", 0.0, 8_000, false, 1.0),
        ("typing", 0.0, 8_000, false, 3.0),
        ("fan", 0.0, 48_000, true, 3.5),
        ("typing", 0.0, 48_000, true, 3.0),
        ("street", 0.0, 48_000, true, 2.5),
        ("fan", -10.0, 8_000, true, 2.2),
    ];
    for (name, relative, rate, speaks, bound) in cases {
        let noise = scaled(&noise(name), relative);
        let (mut total, mut worst) = (Muted::default(), 0.0_f64);
        for path in &voices {
            let clean = read(path);
            let mix: Vec<i16> = clean
                .iter()
                .zip(noise.iter().cycle())
                .map(|(a, b)| a.saturating_add(*b))
                .collect();
            let mix = if rate == 48_000 {
                mix
            } else {
                through_rate(&mix, rate)
            };
            let muted = muted(&clean, &mix, speaks.then_some(&far[..]));
            worst = worst.max(muted.percent(muted.processed));
            total.kept += muted.kept;
            total.alone += muted.alone;
            total.processed += muted.processed;
            for (sum, pauses) in total.pauses.iter_mut().zip(muted.pauses) {
                *sum += pauses;
            }
        }
        let far = if speaks {
            "far end speaks"
        } else {
            "far end silent"
        };
        println!(
            "{name:<7} {relative:>5.1} dB, {rate:>5} Hz, {far}: by the network {:.2}%, by the processor {:.2}% (worst voice {worst:.1}%) of {} frames; pauses {:.1} and {:.1} dB",
            total.percent(total.alone),
            total.percent(total.processed),
            total.kept,
            db(total.pauses[1] / total.pauses[0].max(1e-9)),
            db(total.pauses[2] / total.pauses[0].max(1e-9))
        );
        let share = total.percent(total.processed);
        assert!(
            share < bound,
            "{name} at {rate} Hz, {far}: {share:.2}% of the voice was lowered by more than 15 dB"
        );
    }
}
