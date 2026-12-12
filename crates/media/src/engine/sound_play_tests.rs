//! The frames that the pump hands to the audio source with and without a sound (ADR 0709).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use livekit::webrtc::audio_frame::AudioFrame;
use tokio::sync::mpsc;

use super::super::{FrameSink, Internal, pump};
use super::{EndedPlay, OwnPlay, PlayEnd, Step};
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

/// Tells the ends that a fence makes as the engine does: on the channel of the engine task.
fn told(sender: &mpsc::UnboundedSender<Internal>) -> impl Fn(EndedPlay) + Send + Sync + 'static {
    let sender = sender.clone();
    move |ended| {
        let _ = sender.send(Internal::PlayEnded(ended.play, ended.end));
    }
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
        let (sender, internal) = mpsc::unbounded_channel();
        let play = Arc::new(OwnPlay::new(mixer.clone(), told(&sender)));
        play.set_sendable(true);
        let sink = Sink::default();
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
        self.ended()
            .into_iter()
            .filter(|(_, end)| *end == PlayEnd::PlayedOut)
            .map(|(play, _)| play)
            .collect()
    }

    fn ended(&mut self) -> Vec<(u64, PlayEnd)> {
        let mut ended = Vec::new();
        while let Ok(message) = self.internal.try_recv() {
            if let Internal::PlayEnded(play, end) = message {
                ended.push((play, end));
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
    assert_eq!(bench.play.start(7, played.clone()), Ok(None));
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
    bench.play.start(1, played.clone()).unwrap();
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
    bench.play.start(3, played.clone()).unwrap();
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
    bench.play.start(2, played).unwrap();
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
    bench.play.start(1, first.clone()).unwrap();
    let sent = bench.send(&tone[..FRAME_SAMPLES * 2]).await;
    assert_eq!(sent, chunks(&first)[..2]);
    assert_eq!(bench.play.start(2, second.clone()), Ok(Some(1)));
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
    bench.play.start(3, short.clone()).unwrap();
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 6..FRAME_SAMPLES * 9])
        .await;
    let mut expected = chunks(&short);
    expected.push(vec![0; FRAME_SAMPLES]);
    assert_eq!(sent, expected);
    assert_eq!(bench.played_out(), [3]);
    assert_eq!(bench.play.clear(None), None);
}

/// A fence from outside the engine task ends the running sound at once and tells its end:
/// the frames after it hold nothing of the sound, also after the controls of an unmute that
/// the engine task has not taken. A sound starts again only when the engine task has taken
/// the fence, and what of the ended sound waited in the playout mix is not heard.
#[tokio::test]
async fn a_fence_ends_the_sound_at_once_and_holds_until_the_engine_takes_it() {
    let tone = voice(440.0, 0.5, 12);
    let mut bench = Bench::new(false);
    let played = sound(1_000.0, 8_000.0, FRAME_SAMPLES * 20);
    bench.play.start(4, played.clone()).unwrap();
    let sent = bench.send(&tone[..FRAME_SAMPLES * 2]).await;
    assert_eq!(sent, chunks(&played)[..2]);
    assert_eq!(bench.mixer.queues(), [(false, 2)]);

    let fences = bench.play.fence(PlayEnd::Muted);
    assert_eq!(bench.ended(), [(4, PlayEnd::Muted)]);
    assert_eq!(bench.mixer.queues(), [], "the queued sound is still heard");
    assert_eq!(bench.play.fenced(), Some(PlayEnd::Muted));
    bench.play.set_sendable(true);
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 2..FRAME_SAMPLES * 5])
        .await;
    assert!(
        sent.iter().flatten().all(|sample| *sample == 0),
        "a frame after the fence holds the sound"
    );
    assert_eq!(bench.play.clear(None), None);

    let next = sound(600.0, 8_000.0, FRAME_SAMPLES * 2);
    assert_eq!(bench.play.start(5, next.clone()), Err(PlayEnd::Muted));
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 5..FRAME_SAMPLES * 7])
        .await;
    assert!(sent.iter().flatten().all(|sample| *sample == 0));
    bench.play.take_fences(fences);
    assert_eq!(bench.play.fenced(), None);
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 7..FRAME_SAMPLES * 9])
        .await;
    assert!(
        sent.iter().flatten().all(|sample| *sample == 0),
        "a sound that a fence refused started after the fence was taken"
    );
    bench.play.start(6, next.clone()).unwrap();
    let sent = bench
        .send(&tone[FRAME_SAMPLES * 9..FRAME_SAMPLES * 11])
        .await;
    assert_eq!(sent, chunks(&next));
}

/// A stop and a replacement drop what of the sound waits in the playout mix; a sound that
/// was played out keeps it, so that its end is heard.
#[tokio::test]
async fn an_end_other_than_the_last_sample_drops_the_queued_sound() {
    let tone = voice(440.0, 0.5, 12);
    let mut bench = Bench::new(false);
    bench
        .play
        .start(1, sound(500.0, 8_000.0, FRAME_SAMPLES * 10))
        .unwrap();
    bench.send(&tone[..FRAME_SAMPLES * 2]).await;
    assert_eq!(bench.mixer.queues(), [(false, 2)]);
    assert_eq!(bench.play.clear(Some(1)), Some(1));
    assert_eq!(bench.mixer.queues(), [], "a stopped sound is still heard");

    bench
        .play
        .start(2, sound(500.0, 8_000.0, FRAME_SAMPLES * 10))
        .unwrap();
    bench
        .send(&tone[FRAME_SAMPLES * 2..FRAME_SAMPLES * 4])
        .await;
    bench
        .play
        .start(3, sound(500.0, 8_000.0, FRAME_SAMPLES * 2))
        .unwrap();
    assert_eq!(
        bench.mixer.queues(),
        [(false, 0)],
        "a replaced sound is heard"
    );
    bench
        .send(&tone[FRAME_SAMPLES * 4..FRAME_SAMPLES * 7])
        .await;
    assert_eq!(bench.played_out(), [3]);
    assert_eq!(bench.mixer.queues(), [(false, 2)]);
    bench
        .play
        .start(4, sound(500.0, 8_000.0, FRAME_SAMPLES * 2))
        .unwrap();
    assert_eq!(
        bench.mixer.queues(),
        [(false, 2), (false, 0)],
        "the end of a played out sound is not heard"
    );
}

/// The player hears a sound shorter than the amount at which a source of the mix starts,
/// down to one sample, while the mix takes each frame as it is sent.
#[tokio::test]
async fn the_player_hears_a_sound_of_one_sample_and_one_of_two_frames() {
    let tone = voice(440.0, 0.5, 6);
    let mut bench = Bench::new(false);
    let one: Arc<[i16]> = Arc::from(vec![9_000i16]);
    let two = sound(900.0, 12_000.0, FRAME_SAMPLES * 2);
    for (number, played, from) in [(1, one, 0), (2, two, 3)] {
        bench.play.start(number, played.clone()).unwrap();
        let mut heard = Vec::new();
        for frame in from..from + 3 {
            bench
                .send(&tone[FRAME_SAMPLES * frame..FRAME_SAMPLES * (frame + 1)])
                .await;
            let mut block = [0i16; BLOCK_SAMPLES];
            bench.mixer.mix(&mut block);
            heard.extend(block.iter().step_by(2).copied());
        }
        let first = heard
            .chunks(FRAME_SAMPLES)
            .position(|frame| frame.iter().any(|sample| *sample != 0))
            .unwrap_or_else(|| panic!("nothing of a sound of {} samples is heard", played.len()));
        let mut expected = vec![0; first * FRAME_SAMPLES];
        expected.extend_from_slice(&played);
        expected.resize(heard.len(), 0);
        assert_eq!(heard, expected, "a sound of {} samples", played.len());
        assert_eq!(bench.played_out(), [number]);
    }
}

/// An audio source that keeps each frame it takes, and takes one only with a permit.
#[derive(Clone)]
struct HeldSink {
    taken: Arc<Mutex<Vec<Vec<i16>>>>,
    entered: Arc<std::sync::atomic::AtomicUsize>,
    permits: Arc<tokio::sync::Semaphore>,
}

impl FrameSink for HeldSink {
    async fn take(&self, frame: &AudioFrame<'_>) -> Result<(), String> {
        self.entered
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|error| error.to_string())?;
        permit.forget();
        self.taken.lock().unwrap().push(frame.data.to_vec());
        Ok(())
    }
}

/// The end of a sound by its last sample is told after the audio source took the frame
/// that holds it.
#[tokio::test]
async fn the_last_sample_is_told_after_its_frame_was_taken() {
    let link = Arc::new(CaptureLink::default());
    let (frames, taken) = mpsc::channel(1000);
    let mut chain = CaptureChain::new(
        link.clone(),
        Arc::new(Processor::new(Processing::OFF)),
        frames,
    );
    let (sender, mut internal) = mpsc::unbounded_channel();
    let play = Arc::new(OwnPlay::new(Mixer::shared(), told(&sender)));
    play.set_sendable(true);
    let sink = HeldSink {
        taken: Arc::default(),
        entered: Arc::default(),
        permits: Arc::new(tokio::sync::Semaphore::new(1)),
    };
    let pump = tokio::spawn(pump(
        FrameQueue::new(link, taken),
        Arc::new(Mutex::new(Some(sink.clone()))),
        play.clone(),
        sender,
    ));
    play.start(6, sound(800.0, 8_000.0, FRAME_SAMPLES + 10))
        .unwrap();
    for frame in voice(440.0, 0.5, 2).chunks(FRAME_SAMPLES) {
        chain.deliver(frame, MONO);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while sink.entered.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        assert!(tokio::time::Instant::now() < deadline, "the pump stalled");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(sink.taken.lock().unwrap().len(), 1);
    assert!(
        internal.try_recv().is_err(),
        "the end was told before the last frame was taken"
    );
    sink.permits.add_permits(1);
    let told = tokio::time::timeout(Duration::from_secs(10), internal.recv()).await;
    assert!(matches!(
        told,
        Ok(Some(Internal::PlayEnded(6, PlayEnd::PlayedOut)))
    ));
    assert_eq!(sink.taken.lock().unwrap().len(), 2);
    pump.abort();
}

/// Waits for the end of a sound that the pump or a fence tells.
async fn told_end(internal: &mut mpsc::UnboundedReceiver<Internal>) -> (u64, PlayEnd) {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), internal.recv()).await {
            Ok(Some(Internal::PlayEnded(play, end))) => return (play, end),
            Ok(Some(_)) => {}
            other => panic!("no end was told: {}", other.is_ok()),
        }
    }
}

/// A mute that comes between the check of the fences and the start of a sound keeps the
/// sound from starting: after the unmute that follows, nothing of it is sent or heard.
#[tokio::test]
async fn a_mute_between_the_check_and_the_start_keeps_the_sound_off_after_the_unmute() {
    let tone = voice(440.0, 0.5, 4);
    let mut bench = Bench::new(false);
    bench.play.at_step(|play, step| {
        if step == Step::Start {
            play.fence(PlayEnd::Muted);
        }
    });
    let started = bench
        .play
        .start(1, sound(1_000.0, 8_000.0, FRAME_SAMPLES * 4));
    bench.play.take_fences(bench.play.fences());
    let sent = bench.send(&tone).await;
    assert!(
        sent.iter().flatten().all(|sample| *sample == 0),
        "the sound from before the mute was sent after the unmute"
    );
    assert_eq!(started, Err(PlayEnd::Muted));
    assert_eq!(
        bench.mixer.queues(),
        [],
        "the sound from before the mute is heard"
    );
}

/// A mute between the mix of a frame and its handoff takes the sound out of that frame. On
/// the last frame of a sound the end is the mute, not the last sample.
#[tokio::test]
async fn a_mute_between_the_mix_and_the_handoff_takes_the_sound_out_of_the_frame() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let tone = voice(440.0, 0.5, 2);
    for frames in [2, 4] {
        let mut bench = Bench::new(false);
        let played = sound(1_000.0, 8_000.0, FRAME_SAMPLES * frames);
        bench.play.start(1, played.clone()).unwrap();
        let sent = bench.send(&tone[..FRAME_SAMPLES]).await;
        assert_eq!(sent, chunks(&played)[..1]);
        let once = Arc::new(AtomicBool::new(false));
        bench.play.at_step(move |play, step| {
            if step == Step::Mixed && !once.swap(true, Ordering::SeqCst) {
                play.fence(PlayEnd::Muted);
            }
        });
        let sent = bench.send(&tone[FRAME_SAMPLES..]).await;
        assert!(
            sent.iter().flatten().all(|sample| *sample == 0),
            "a frame of a sound of {frames} frames that was mixed before the mute was sent \
             with the sound"
        );
        assert_eq!(told_end(&mut bench.internal).await, (1, PlayEnd::Muted));
        assert_eq!(
            bench.mixer.queues(),
            [],
            "the sound is heard after the mute"
        );
    }
}

/// An audio source that takes no frame.
#[derive(Clone)]
struct RefusingSink;

impl FrameSink for RefusingSink {
    async fn take(&self, _frame: &AudioFrame<'_>) -> Result<(), String> {
        Err("refused".to_owned())
    }
}

/// A sound whose last frame the audio source did not take ends as failed, not as played out.
#[tokio::test]
async fn a_last_frame_that_the_source_does_not_take_ends_the_sound_as_failed() {
    let link = Arc::new(CaptureLink::default());
    let (frames, taken) = mpsc::channel(1000);
    let mut chain = CaptureChain::new(
        link.clone(),
        Arc::new(Processor::new(Processing::OFF)),
        frames,
    );
    let (sender, mut internal) = mpsc::unbounded_channel();
    let play = Arc::new(OwnPlay::new(Mixer::shared(), told(&sender)));
    play.set_sendable(true);
    let pump = tokio::spawn(pump(
        FrameQueue::new(link, taken),
        Arc::new(Mutex::new(Some(RefusingSink))),
        play.clone(),
        sender,
    ));
    play.start(2, sound(800.0, 8_000.0, FRAME_SAMPLES)).unwrap();
    chain.deliver(&voice(440.0, 0.5, 1), MONO);
    assert_eq!(told_end(&mut internal).await, (2, PlayEnd::Failed));
    pump.abort();
}

/// The end of a sound that was played out is heard to its last frame also when the sounds
/// after it are cut: the second sound is replaced by a third while it runs.
#[tokio::test]
async fn a_played_out_sound_is_heard_to_its_end_when_later_sounds_are_cut() {
    let tone = voice(440.0, 0.5, 6);
    let mut bench = Bench::new(false);
    bench
        .play
        .start(1, sound(500.0, 8_000.0, FRAME_SAMPLES * 2))
        .unwrap();
    bench.send(&tone[..FRAME_SAMPLES * 3]).await;
    assert_eq!(bench.played_out(), [1]);
    assert_eq!(bench.mixer.queues(), [(false, 2)]);
    bench
        .play
        .start(2, sound(500.0, 8_000.0, FRAME_SAMPLES * 10))
        .unwrap();
    bench
        .send(&tone[FRAME_SAMPLES * 3..FRAME_SAMPLES * 4])
        .await;
    assert_eq!(
        bench
            .play
            .start(3, sound(500.0, 8_000.0, FRAME_SAMPLES * 10)),
        Ok(Some(2))
    );
    assert_eq!(
        bench.mixer.queues(),
        [(false, 2), (false, 0)],
        "the end of the played out sound was cut"
    );
    for _ in 0..2 {
        let mut block = [0i16; BLOCK_SAMPLES];
        bench.mixer.mix(&mut block);
        assert!(block.iter().any(|sample| *sample != 0));
    }
    bench
        .play
        .start(4, sound(500.0, 8_000.0, FRAME_SAMPLES))
        .unwrap();
    assert_eq!(bench.mixer.queues(), [(false, 0)]);
}

/// An audio source that keeps each frame that it takes, and whether the fence of the test had
/// returned when it took it.
#[derive(Clone, Default)]
struct FencedSink {
    fenced: Arc<std::sync::atomic::AtomicBool>,
    taken: Arc<Mutex<Vec<TakenFrame>>>,
}

/// A frame that the audio source took, and whether the fence had returned then.
type TakenFrame = (Vec<i16>, bool);

impl FrameSink for FencedSink {
    async fn take(&self, frame: &AudioFrame<'_>) -> Result<(), String> {
        let fenced = self.fenced.load(std::sync::atomic::Ordering::SeqCst);
        self.taken
            .lock()
            .unwrap()
            .push((frame.data.to_vec(), fenced));
        Ok(())
    }
}

/// A mute on another thread after the frame of a sound and its end were decided, before the
/// audio source took the frame: once the fence has returned, no frame with the sound is
/// taken, and a sound whose last frame was not taken with it ends by the mute, never as
/// played out.
#[tokio::test]
async fn a_mute_after_the_handoff_and_before_the_source_takes_the_frame_keeps_the_sound_out() {
    use std::sync::atomic::{AtomicBool, Ordering};

    for frames in [1, 3] {
        let link = Arc::new(CaptureLink::default());
        let (queue, taken) = mpsc::channel(1000);
        let mut chain = CaptureChain::new(
            link.clone(),
            Arc::new(Processor::new(Processing::OFF)),
            queue,
        );
        let (sender, mut internal) = mpsc::unbounded_channel();
        let play = Arc::new(OwnPlay::new(Mixer::shared(), told(&sender)));
        play.set_sendable(true);
        let sink = FencedSink::default();
        let fenced = sink.fenced.clone();
        let fencing = play.clone();
        let once = AtomicBool::new(false);
        play.at_step(move |_, step| {
            if step != Step::Handing || once.swap(true, Ordering::SeqCst) {
                return;
            }
            let (play, fenced) = (fencing.clone(), fenced.clone());
            let (returned, waited) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                play.fence(PlayEnd::Muted);
                fenced.store(true, Ordering::SeqCst);
                let _ = returned.send(());
            });
            let _ = waited.recv_timeout(Duration::from_millis(200));
        });
        let pump = tokio::spawn(pump(
            FrameQueue::new(link, taken),
            Arc::new(Mutex::new(Some(sink.clone()))),
            play.clone(),
            sender,
        ));
        play.start(1, sound(1_000.0, 8_000.0, FRAME_SAMPLES * frames))
            .unwrap();
        for frame in vec![0.0f32; FRAME_SAMPLES * (frames + 1)].chunks(FRAME_SAMPLES) {
            chain.deliver(frame, MONO);
        }
        let end = told_end(&mut internal).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while sink.taken.lock().unwrap().len() < frames + 1 {
            assert!(tokio::time::Instant::now() < deadline, "the pump stalled");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let taken = sink.taken.lock().unwrap().clone();
        assert!(
            taken
                .iter()
                .all(|(frame, fenced)| !(*fenced && frame.iter().any(|sample| *sample != 0))),
            "a frame with the sound of {frames} frames was taken after the fence returned"
        );
        let last_sent = taken
            .get(frames - 1)
            .is_some_and(|(frame, fenced)| !fenced && frame.iter().any(|sample| *sample != 0));
        if !last_sent {
            assert_eq!(
                end,
                (1, PlayEnd::Muted),
                "a fenced sound of {frames} frames"
            );
        }
        pump.abort();
    }
}
