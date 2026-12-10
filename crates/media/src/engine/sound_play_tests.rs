//! The frames that the pump hands to the audio source with and without a sound (ADR 0709).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use livekit::webrtc::audio_frame::AudioFrame;
use tokio::sync::mpsc;

use super::super::{FrameSink, Internal, pump};
use super::OwnPlay;
use crate::audio::capture::{CaptureChain, CaptureLink, FrameQueue};
use crate::audio::playout::{BLOCK_SAMPLES, Mixer};
use crate::audio::processing::Processor;
use crate::audio::{FRAME_SAMPLES, Format, Processing, SAMPLE_RATE};

/// An audio source that keeps every frame that it takes.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<Vec<i16>>>>);

impl FrameSink for Sink {
    async fn take(&self, frame: &AudioFrame<'_>) -> Result<(), String> {
        self.0.lock().unwrap().push(frame.data.to_vec());
        Ok(())
    }
}

const MONO: Format = Format {
    sample_rate: SAMPLE_RATE,
    channels: 1,
};

/// A tone at the capture input: `frames` frames of mono samples at 48 kHz.
fn voice(hz: f32, amplitude: f32, frames: usize) -> Vec<f32> {
    (0..frames * FRAME_SAMPLES)
        .map(|index| {
            let time = index as f32 / SAMPLE_RATE as f32;
            amplitude * (std::f32::consts::TAU * hz * time).sin()
        })
        .collect()
}

/// A sound of a soundboard: a tone of `samples` samples at `peak`.
fn sound(hz: f32, peak: f32, samples: usize) -> Arc<[i16]> {
    (0..samples)
        .map(|index| {
            let time = index as f32 / SAMPLE_RATE as f32;
            (peak * (std::f32::consts::TAU * hz * time).sin()) as i16
        })
        .collect()
}

/// The capture chain, the pump with its audio source, and the sound of the engine.
struct Bench {
    chain: CaptureChain,
    play: Arc<OwnPlay>,
    mixer: Arc<Mixer>,
    sink: Sink,
    internal: mpsc::UnboundedReceiver<Internal>,
    pump: tokio::task::JoinHandle<()>,
}

impl Bench {
    /// The voice gate is open or closed, as the engine sets it; the sound may be sent.
    fn new(open: bool) -> Self {
        let link = Arc::new(CaptureLink::default());
        link.set_open(open);
        let (frames, taken) = mpsc::channel(1000);
        let chain = CaptureChain::new(
            link.clone(),
            Arc::new(Processor::new(Processing::OFF)),
            frames,
        );
        let mixer = Mixer::shared();
        let play = Arc::new(OwnPlay::new(mixer.clone()));
        play.set_sendable(true);
        let sink = Sink::default();
        let (sender, internal) = mpsc::unbounded_channel();
        let pump = tokio::spawn(pump(
            FrameQueue::new(link.clone(), taken),
            Arc::new(Mutex::new(Some(sink.clone()))),
            play.clone(),
            sender,
        ));
        Self {
            chain,
            play,
            mixer,
            sink,
            internal,
            pump,
        }
    }

    /// Delivers `samples` at the capture input and returns the frames that the audio source
    /// took for them.
    async fn send(&mut self, samples: &[f32]) -> Vec<Vec<i16>> {
        let before = self.sink.0.lock().unwrap().len();
        let wanted = before + samples.len() / FRAME_SAMPLES;
        for frame in samples.chunks(FRAME_SAMPLES) {
            self.chain.deliver(frame, MONO);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.sink.0.lock().unwrap().len() < wanted {
            assert!(tokio::time::Instant::now() < deadline, "the pump stalled");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.sink.0.lock().unwrap()[before..].to_vec()
    }

    fn played_out(&mut self) -> Vec<u64> {
        let mut ended = Vec::new();
        while let Ok(message) = self.internal.try_recv() {
            if let Internal::PlayedOut(play) = message {
                ended.push(play);
            }
        }
        ended
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

/// The frames that today's pump hands for `samples`: those of the frame queue, unchanged.
async fn reference(open: bool, samples: &[f32]) -> Vec<Vec<i16>> {
    let link = Arc::new(CaptureLink::default());
    link.set_open(open);
    let (frames, taken) = mpsc::channel(1000);
    let mut chain = CaptureChain::new(
        link.clone(),
        Arc::new(Processor::new(Processing::OFF)),
        frames,
    );
    for frame in samples.chunks(FRAME_SAMPLES) {
        chain.deliver(frame, MONO);
    }
    let mut queue = FrameQueue::new(link, taken);
    let mut handed = Vec::new();
    for _ in 0..samples.len() / FRAME_SAMPLES {
        handed.push(queue.next().await.unwrap());
    }
    handed
}

fn chunks(samples: &[i16]) -> Vec<Vec<i16>> {
    samples
        .chunks(FRAME_SAMPLES)
        .map(|part| {
            let mut frame = part.to_vec();
            frame.resize(FRAME_SAMPLES, 0);
            frame
        })
        .collect()
}

/// Push-to-talk keeps the voice gate closed: the frames carry the sound alone, sample for
/// sample, and not the tone at the capture input. The sound ends at its last sample.
#[tokio::test]
async fn with_the_gate_closed_by_push_to_talk_the_frames_are_the_sound_exactly() {
    let mut bench = Bench::new(false);
    let tone = voice(440.0, 0.5, 12);
    assert!(
        bench
            .send(&tone[..FRAME_SAMPLES * 2])
            .await
            .iter()
            .flatten()
            .all(|sample| *sample == 0)
    );
    let played = sound(1_000.0, 8_000.0, FRAME_SAMPLES * 7 + 100);
    assert_eq!(bench.play.start(7, played.clone()), None);
    let sent = bench.send(&tone[FRAME_SAMPLES * 2..]).await;
    let mut expected = chunks(&played);
    expected.resize(10, vec![0; FRAME_SAMPLES]);
    assert_eq!(sent, expected);
    assert_eq!(bench.played_out(), [7]);
}

/// Without a sound the frames are those of the frame queue, byte for byte, whether a sound
/// may be sent or not.
#[tokio::test]
async fn without_a_sound_the_frames_are_those_of_today() {
    let tone = voice(440.0, 0.5, 10);
    for open in [true, false] {
        for sendable in [true, false] {
            let mut bench = Bench::new(open);
            bench.play.set_sendable(sendable);
            assert_eq!(bench.send(&tone).await, reference(open, &tone).await);
        }
    }
}

/// With the voice gate open the frames are the voice plus the sound, saturated at full scale.
#[tokio::test]
async fn with_the_gate_open_the_frames_are_the_saturated_sum() {
    let tone = voice(440.0, 0.9, 10);
    let voiced = reference(true, &tone).await;
    let played = sound(1_000.0, 30_000.0, FRAME_SAMPLES * 10);
    let mut bench = Bench::new(true);
    bench.play.start(1, played.clone());
    let sent = bench.send(&tone).await;
    let mut saturated = 0;
    for ((sent, voice), sound) in sent.iter().zip(&voiced).zip(chunks(&played)) {
        for ((sent, voice), sound) in sent.iter().zip(voice).zip(&sound) {
            let sum = i32::from(*voice) + i32::from(*sound);
            if sum > i32::from(i16::MAX) || sum < i32::from(i16::MIN) {
                saturated += 1;
            }
            assert_eq!(
                i32::from(*sent),
                sum.clamp(i16::MIN.into(), i16::MAX.into())
            );
        }
    }
    assert!(saturated > 100, "{saturated} samples saturated");
}

/// While the sound may not be sent nothing of it is added and it does not advance.
#[tokio::test]
async fn a_sound_that_may_not_be_sent_adds_nothing() {
    let tone = voice(440.0, 0.5, 6);
    let mut bench = Bench::new(false);
    let played = sound(1_000.0, 8_000.0, FRAME_SAMPLES * 4);
    bench.play.start(3, played.clone());
    bench.play.set_sendable(false);
    let sent = bench.send(&tone[..FRAME_SAMPLES * 2]).await;
    assert!(sent.iter().flatten().all(|sample| *sample == 0));
    bench.play.set_sendable(true);
    let sent = bench.send(&tone[FRAME_SAMPLES * 2..]).await;
    assert_eq!(sent, chunks(&played));
}

/// The playout mix gets each sent frame of the sound on both channels, in the order in which
/// it was sent; with the sound off the mix gives zeros.
#[tokio::test]
async fn the_player_hears_what_is_sent_on_both_channels() {
    let tone = voice(440.0, 0.5, 8);
    let mut bench = Bench::new(false);
    let played = sound(700.0, 12_000.0, FRAME_SAMPLES * 8);
    bench.play.start(2, played);
    let sent = bench.send(&tone[..FRAME_SAMPLES * 4]).await;
    for frame in &sent {
        let mut block = [0i16; BLOCK_SAMPLES];
        bench.mixer.mix(&mut block);
        let left: Vec<i16> = block.iter().step_by(2).copied().collect();
        let right: Vec<i16> = block.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(&left, frame);
        assert_eq!(&right, frame);
    }
    bench.mixer.set_sound_off(true);
    let sent = bench.send(&tone[FRAME_SAMPLES * 4..]).await;
    assert!(sent.iter().flatten().any(|sample| *sample != 0));
    for _ in &sent {
        let mut block = [1i16; BLOCK_SAMPLES];
        bench.mixer.mix(&mut block);
        assert!(block.iter().all(|sample| *sample == 0));
    }
}

/// A new sound replaces the running one from its first sample; a stop ends it; a stop of
/// another sound changes nothing; a sound ends at its last sample.
#[tokio::test]
async fn a_new_sound_replaces_the_running_one_and_a_stop_ends_it() {
    let tone = voice(440.0, 0.5, 12);
    let mut bench = Bench::new(false);
    let first = sound(500.0, 8_000.0, FRAME_SAMPLES * 6);
    let second = sound(900.0, 8_000.0, FRAME_SAMPLES * 6);
    bench.play.start(1, first.clone());
    let sent = bench.send(&tone[..FRAME_SAMPLES * 2]).await;
    assert_eq!(sent, chunks(&first)[..2]);
    assert_eq!(bench.play.start(2, second.clone()), Some(1));
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 2..FRAME_SAMPLES * 4])
        .await;
    assert_eq!(sent, chunks(&second)[..2]);
    assert_eq!(bench.play.clear(Some(1)), None);
    assert_eq!(bench.play.clear(Some(2)), Some(2));
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 4..FRAME_SAMPLES * 6])
        .await;
    assert!(sent.iter().flatten().all(|sample| *sample == 0));
    assert_eq!(bench.played_out(), [0u64; 0]);

    let short = sound(300.0, 8_000.0, FRAME_SAMPLES + 1);
    bench.play.start(3, short.clone());
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 6..FRAME_SAMPLES * 9])
        .await;
    let mut expected = chunks(&short);
    expected.push(vec![0; FRAME_SAMPLES]);
    assert_eq!(sent, expected);
    assert_eq!(bench.played_out(), [3]);
    assert_eq!(bench.play.clear(None), None);
}
