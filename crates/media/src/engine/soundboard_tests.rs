#![allow(clippy::unwrap_used)]

use std::sync::Mutex;

use livekit::webrtc::audio_stream::native::NativeAudioStream;

use super::*;
use crate::audio::capture::{CaptureChain, CaptureLink, FrameQueue};
use crate::audio::playout::Mixer;
use crate::audio::processing::Processor;
use crate::audio::synthetic::tone_level;
use crate::audio::{Format, Processing};

const MONO: Format = Format {
    sample_rate: SAMPLE_RATE,
    channels: 1,
};

fn options() -> AudioSourceOptions {
    AudioSourceOptions {
        echo_cancellation: false,
        noise_suppression: false,
        auto_gain_control: false,
    }
}

/// A sound: a tone of `hz` at `peak`, `millis` long.
fn sound(hz: f32, peak: f32, millis: usize) -> Arc<[i16]> {
    (0..millis * SAMPLE_RATE as usize / 1000)
        .map(|index| {
            let time = index as f32 / SAMPLE_RATE as f32;
            (peak * (std::f32::consts::TAU * hz * time).sin()) as i16
        })
        .collect()
}

/// The own track without a room: its source, and a stream that reads every frame that the
/// source gives the encoder.
struct Bench {
    own: Own,
    mixer: Arc<Mixer>,
    readback: NativeAudioStream,
    commands: mpsc::UnboundedSender<Command>,
    told: mpsc::UnboundedReceiver<Command>,
    _track: LocalAudioTrack,
}

impl Bench {
    fn new() -> Self {
        let source = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
        let track =
            LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(source.clone()));
        let readback = NativeAudioStream::new(track.rtc_track(), SAMPLE_RATE as i32, 1);
        let (commands, told) = mpsc::unbounded_channel();
        Self {
            own: Own {
                track: Track::Published,
                source: Some(source),
                ..Own::default()
            },
            mixer: Mixer::shared(),
            readback,
            commands,
            told,
            _track: track,
        }
    }

    fn play(&mut self, number: u64, samples: Arc<[i16]>) -> bool {
        self.own.pending = Some(Pending::new(samples, Instant::now()));
        let ear = self.mixer.add(1.0);
        self.own.start(
            number,
            ear,
            &tokio::runtime::Handle::current(),
            self.commands.downgrade(),
        )
    }

    /// The next `millis` of what the source gives the encoder.
    async fn sent(&mut self, millis: usize) -> Vec<f32> {
        let mut samples = Vec::new();
        while samples.len() < millis * SAMPLE_RATE as usize / 1000 {
            let frame = tokio::time::timeout(Duration::from_secs(5), self.readback.next())
                .await
                .unwrap()
                .unwrap();
            samples.extend(frame.data.iter().map(|sample| f32::from(*sample) / 32768.0));
        }
        samples
    }

    /// Drops the frames that the read-back stream holds already: the frames read after this
    /// left the source from now on.
    fn drain(&mut self) {
        use futures_util::FutureExt;
        while let Some(Some(_)) = self.readback.next().now_or_never() {}
    }

    /// The ears in the mix become `count`: the work of a play that ended can hold its ear
    /// for the frame that it gives.
    async fn ears_until(&self, count: usize) {
        let started = Instant::now();
        while self.mixer.queues().len() != count {
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "{} ears",
                self.mixer.queues().len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The next 10 ms of the mix of this device, on its left channel.
    fn mixed(&self) -> Vec<f32> {
        let mut block = [0i16; BLOCK_SAMPLES];
        self.mixer.mix(&mut block);
        block
            .iter()
            .step_by(2)
            .map(|sample| f32::from(*sample) / 32768.0)
            .collect()
    }
}

#[test]
fn the_gate_opens_at_an_announce_and_closes_at_its_end_or_after_its_length_and_a_margin() {
    let (ann, ben) = (AccountId::generate(), AccountId::generate());
    let now = Instant::now();
    let mut gates = Gates::default();
    assert!(!gates.open(ann, now), "the gate starts closed");
    let first = SoundPlayId::generate();
    assert!(gates.announce(ann, first, Duration::from_secs(2), now));
    assert!(gates.open(ann, now));
    assert!(!gates.open(ben, now), "a gate is of one person");
    // The end of another play changes nothing; the end of this one closes it.
    gates.ended(ann, SoundPlayId::generate());
    assert!(gates.open(ann, now));
    gates.ended(ann, first);
    assert!(!gates.open(ann, now));

    // Without an end, the gate closes after the length and a margin of one second.
    let second = SoundPlayId::generate();
    gates.announce(ann, second, Duration::from_secs(2), now);
    assert!(gates.open(ann, now + Duration::from_millis(2_900)));
    assert!(!gates.open(ann, now + Duration::from_millis(3_000)));
    gates.expire(now + Duration::from_secs(3));
    assert!(!gates.open(ann, now));
    assert!(gates.0.contains_key(&ann), "the newest play stays");
}

#[test]
fn a_late_older_announce_after_the_end_of_a_newer_play_changes_nothing() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    let (older, newer) = (SoundPlayId::generate(), SoundPlayId::generate());
    gates.announce(ann, newer, Duration::from_secs(2), now);
    gates.ended(ann, newer);
    assert!(!gates.announce(ann, older, Duration::from_secs(2), now));
    assert!(!gates.open(ann, now));
}

#[test]
fn an_identical_announce_after_the_gate_expired_changes_nothing() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    let play = SoundPlayId::generate();
    gates.announce(ann, play, Duration::from_secs(1), now);
    let later = now + Duration::from_millis(2_100);
    gates.expire(later);
    assert!(!gates.announce(ann, play, Duration::from_secs(1), later));
    assert!(!gates.open(ann, later));
}

#[test]
fn an_identical_announce_while_the_gate_is_open_does_not_extend_it() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    let play = SoundPlayId::generate();
    gates.announce(ann, play, Duration::from_secs(1), now);
    let again = now + Duration::from_millis(1_500);
    assert!(!gates.announce(ann, play, Duration::from_secs(1), again));
    assert!(gates.open(ann, now + Duration::from_millis(1_900)));
    assert!(!gates.open(ann, now + Duration::from_millis(2_100)));
}

#[test]
fn a_newer_play_replaces_an_older_one_and_an_older_one_changes_nothing() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    let (older, newer) = (SoundPlayId::generate(), SoundPlayId::generate());
    assert!(older < newer);
    gates.announce(ann, older, Duration::from_secs(1), now);
    assert!(gates.announce(ann, newer, Duration::from_secs(5), now));
    // The end of the older play does not close the gate of the newer one.
    gates.ended(ann, older);
    assert!(gates.open(ann, now + Duration::from_secs(4)));
    // An older play that is told late does not replace the newer one.
    assert!(!gates.announce(ann, older, Duration::from_secs(1), now));
    assert!(gates.open(ann, now + Duration::from_secs(4)));
    gates.ended(ann, newer);
    assert!(!gates.open(ann, now));
}

#[test]
fn the_gain_is_the_volume_and_nothing_while_the_person_is_muted_or_the_gate_is_closed() {
    assert_eq!(gain(0.6, false, true), 0.6);
    assert_eq!(gain(1.0, false, true), 1.0);
    assert_eq!(gain(1.8, false, true), 1.0, "never above 100 %");
    assert_eq!(gain(-1.0, false, true), 0.0);
    assert_eq!(gain(0.6, true, true), 0.0);
    assert_eq!(gain(0.6, false, false), 0.0);

    let ann = AccountId::generate();
    let (commands, _taken) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let now = Instant::now();
    assert_eq!(state.gain_of(ann, now), 0.0, "the gate starts closed");
    state
        .gates
        .announce(ann, SoundPlayId::generate(), Duration::from_secs(1), now);
    assert_eq!(state.gain_of(ann, now), 1.0);
    state.volume = 0.25;
    assert_eq!(state.gain_of(ann, now), 0.25);
    state.muted.insert(ann);
    assert_eq!(state.gain_of(ann, now), 0.0);
}

#[tokio::test]
async fn one_soundboard_track_per_person_is_received() {
    let (ann, ben) = (AccountId::generate(), AccountId::generate());
    let (first, second) = (
        TrackSid::try_from("TR_first".to_owned()).unwrap(),
        TrackSid::try_from("TR_second".to_owned()).unwrap(),
    );
    let (commands, _taken) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let mixer = Mixer::shared();
    assert!(!state.second_track(ann, &first));
    state.received.insert(
        ann,
        Received {
            sid: first.clone(),
            source: Arc::new(mixer.add(0.0)),
            task: tokio::spawn(async {}),
            gain: 0.0,
        },
    );
    assert!(state.second_track(ann, &second));
    assert!(!state.second_track(ann, &first), "the same track again");
    assert!(!state.second_track(ben, &second));
    // Another track does not take the place of the received one.
    state.drop_received(&second);
    assert!(state.received.contains_key(&ann));
    state.drop_received(&first);
    assert!(state.received.is_empty());
    assert!(mixer.queues().is_empty(), "the track left the mix");
}

#[test]
fn the_guard_of_the_soundboard_arm_takes_only_the_source_unknown() {
    for source in [
        TrackSource::Microphone,
        TrackSource::ScreenshareAudio,
        TrackSource::Camera,
        TrackSource::Screenshare,
    ] {
        assert!(!takes(source), "{source:?}");
    }
    assert!(takes(TrackSource::Unknown));
}

#[test]
fn the_track_waits_while_a_picture_publication_is_under_way() {
    let starting = CameraState::Starting;
    let running = CameraState::Running;
    assert!(picture_under_way(Some(&starting), false, &[], false, false));
    // A camera that is held publishes nothing, and no camera is no camera.
    assert!(!picture_under_way(Some(&starting), true, &[], false, false));
    assert!(!picture_under_way(Some(&running), false, &[], false, false));
    assert!(!picture_under_way(None, false, &[], false, false));
    assert!(picture_under_way(
        None,
        false,
        &[ShareState::Starting],
        false,
        false
    ));
    assert!(picture_under_way(None, false, &[], true, false));
    // The picture track of a share that ended while its publication had no answer.
    assert!(picture_under_way(None, false, &[], false, true));

    use Connection::{Connected, Connecting, Lost, Reconnecting};
    assert_eq!(next_step(Connected, true, true, true), Step::Wait);
    assert_eq!(next_step(Connected, true, false, true), Step::Publish);
    // The call library connects anew: a publication would wait in its lock.
    assert_eq!(next_step(Reconnecting, true, false, true), Step::Wait);
    assert_eq!(next_step(Connecting, false, false, true), Step::Wait);
    assert_eq!(next_step(Reconnecting, false, false, true), Step::Wait);
    assert_eq!(
        next_step(Lost(super::super::Lost::Failed), false, false, true),
        Step::Nothing
    );
    // The media server does not let the person send the source.
    assert_eq!(next_step(Connected, true, false, false), Step::Nothing);
}

#[test]
fn the_soundboard_track_is_muted_before_its_publication() {
    let source = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    assert!(own_track(&source).is_muted());
}

#[test]
fn a_lost_publication_is_published_again_only_while_the_connection_holds() {
    use Connection::{Connected, Connecting, Reconnecting};
    assert!(publication_lost(Track::Published, Connected, false));
    assert!(!publication_lost(Track::Published, Connected, true));
    // The call library publishes every track again before it is connected again.
    assert!(!publication_lost(Track::Published, Reconnecting, false));
    assert!(!publication_lost(Track::Published, Connecting, false));
    for track in [Track::None, Track::Waiting, Track::Publishing] {
        assert!(!publication_lost(track, Connected, false), "{track:?}");
    }
}

#[test]
fn the_mute_state_is_applied_again_until_the_publication_is_back_for_at_most_ten_seconds() {
    let since = Instant::now();
    assert!(mute_again(Track::Published, false, since, since));
    assert!(mute_again(
        Track::Published,
        false,
        since,
        since + Duration::from_millis(9_900)
    ));
    assert!(!mute_again(
        Track::Published,
        false,
        since,
        since + MUTE_LIMIT
    ));
    assert!(!mute_again(Track::Published, true, since, since));
    for track in [Track::None, Track::Waiting, Track::Publishing] {
        assert!(!mute_again(track, false, since, since), "{track:?}");
    }
}

#[test]
fn a_waiting_play_is_dropped_after_its_length_and_the_margin() {
    let asked = Instant::now();
    let mut own = Own {
        pending: Some(Pending::new(sound(1_000.0, 1_000.0, 2_000), asked)),
        ..Own::default()
    };
    own.drop_spent(asked + Duration::from_millis(2_900));
    assert!(own.pending.is_some());
    own.drop_spent(asked + Duration::from_millis(3_100));
    assert!(own.pending.is_none());
}

#[test]
fn the_wait_for_a_publication_ends_after_thirty_seconds_or_when_nothing_waits() {
    let since = Instant::now();
    let later = since + Duration::from_secs(29);
    assert!(wait_goes_on(later, since, true, false));
    assert!(wait_goes_on(later, since, false, true));
    assert!(!wait_goes_on(later, since, false, false));
    assert!(!wait_goes_on(since + WAIT_LIMIT, since, true, true));
}

#[tokio::test]
async fn a_stop_drops_a_waiting_play() {
    let mut own = Own {
        track: Track::Waiting,
        pending: Some(Pending::new(sound(1_000.0, 1_000.0, 100), Instant::now())),
        ..Own::default()
    };
    own.stop(&tokio::runtime::Handle::current());
    assert!(own.pending.is_none());
    assert!(!wait_goes_on(
        Instant::now(),
        Instant::now(),
        own.prepared,
        false
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_play_replaces_the_running_one_in_the_track_and_in_the_ear() {
    let mut bench = Bench::new();
    assert!(bench.play(1, sound(1_000.0, 12_000.0, 3_000)));
    assert!(!bench.own.muted);
    let sent = bench.sent(300).await;
    assert!(tone_level(&sent[4_800..], SAMPLE_RATE, 1_000.0) > -20.0);

    bench.drain();
    assert!(bench.play(2, sound(3_000.0, 12_000.0, 3_000)));
    // What the source held of the first play went with the clear.
    bench.sent(20).await;
    let sent = bench.sent(400).await;
    bench.ears_until(1).await;
    assert!(
        tone_level(&sent, SAMPLE_RATE, 1_000.0) < -55.0,
        "{}",
        tone_level(&sent, SAMPLE_RATE, 1_000.0)
    );
    assert!(tone_level(&sent, SAMPLE_RATE, 3_000.0) > -20.0);
    let mut ear = Vec::new();
    for _ in 0..8 {
        ear.extend(bench.mixed());
    }
    assert!(tone_level(&ear[960..], SAMPLE_RATE, 3_000.0) > -20.0);
    assert!(tone_level(&ear, SAMPLE_RATE, 1_000.0) < -55.0);
    assert!(!bench.own.muted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_empties_the_source_and_mutes() {
    let mut bench = Bench::new();
    bench.play(1, sound(1_000.0, 12_000.0, 3_000));
    let sent = bench.sent(200).await;
    assert!(tone_level(&sent[4_800..], SAMPLE_RATE, 1_000.0) > -20.0);
    bench.drain();
    bench.own.stop(&tokio::runtime::Handle::current());
    assert!(bench.own.muted);
    assert!(bench.own.play.is_none() && bench.own.pending.is_none());
    bench.sent(20).await;
    let sent = bench.sent(300).await;
    bench.ears_until(0).await;
    assert!(
        sent.iter().all(|sample| *sample == 0.0),
        "the source still gave the sound"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_play_ends_with_silence_and_then_mutes_the_track() {
    let mut bench = Bench::new();
    bench.play(4, sound(1_000.0, 12_000.0, 25));
    let sent = bench.sent(300).await;
    let first = sent
        .iter()
        .position(|sample| *sample != 0.0)
        .unwrap_or(sent.len());
    let last = sent.iter().rposition(|sample| *sample != 0.0).unwrap_or(0);
    assert!(last > first && last - first < 1_300, "{first} {last}");
    let told = tokio::time::timeout(Duration::from_secs(5), bench.told.recv())
        .await
        .unwrap();
    let Some(Command::Soundboard(Message::Played(number))) = told else {
        panic!("no end of the play was told");
    };
    assert_eq!(number, 4);
}

/// A tone at the capture input: `frames` frames of mono samples at 48 kHz.
fn voice(hz: f32, amplitude: f32, frames: usize) -> Vec<f32> {
    (0..frames * FRAME_SAMPLES)
        .map(|index| {
            let time = index as f32 / SAMPLE_RATE as f32;
            amplitude * (std::f32::consts::TAU * hz * time).sin()
        })
        .collect()
}

/// The frames of the frame queue for `samples`, as the engine of `main` hands them.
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

/// The frames that the microphone track gets from the pump of the engine are those of the
/// frame queue, byte for byte, for both states of the microphone gate, also while a sound
/// plays into the soundboard track and the ear of the same mix.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_microphone_frames_are_those_of_the_frame_queue_with_and_without_a_sound() {
    let tone = voice(440.0, 0.5, 40);
    for open in [true, false] {
        for playing in [false, true] {
            let mut bench = Bench::new();
            if playing {
                bench.play(1, sound(1_000.0, 20_000.0, 2_000));
            }
            let link = Arc::new(CaptureLink::default());
            link.set_open(open);
            let (frames, taken) = mpsc::channel(1000);
            let mut chain = CaptureChain::new(
                link.clone(),
                Arc::new(Processor::new(Processing::OFF)),
                frames,
            );
            let microphone = NativeAudioSource::new(options(), SAMPLE_RATE, 1, 0);
            let track = LocalAudioTrack::create_audio_track(
                "microphone",
                RtcAudioSource::Native(microphone.clone()),
            );
            let mut readback = NativeAudioStream::new(track.rtc_track(), SAMPLE_RATE as i32, 1);
            let pump = tokio::spawn(super::super::pump(
                FrameQueue::new(link.clone(), taken),
                Arc::new(Mutex::new(Some(microphone))),
            ));
            let mut sent = Vec::new();
            for frame in tone.chunks(FRAME_SAMPLES) {
                chain.deliver(frame, MONO);
                let frame = tokio::time::timeout(Duration::from_secs(5), readback.next())
                    .await
                    .unwrap_or_else(|_| {
                        panic!("open {open}, playing {playing}: {} frames", sent.len())
                    })
                    .unwrap();
                sent.push(frame.data.to_vec());
            }
            pump.abort();
            assert_eq!(
                sent,
                reference(open, &tone).await,
                "open {open}, playing {playing}"
            );
            if playing {
                let played = bench.sent(200).await;
                assert!(tone_level(&played, SAMPLE_RATE, 1_000.0) > -20.0);
            }
        }
    }
}

/// The mix of this device, block by block at the pace of a device, for `millis`.
async fn mix_for(mixer: &Mixer, millis: usize) -> Vec<f32> {
    let mut mixed = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    for _ in 0..millis / 10 {
        tick.tick().await;
        let mut block = [0i16; BLOCK_SAMPLES];
        mixer.mix(&mut block);
        mixed.extend(
            block
                .iter()
                .step_by(2)
                .map(|sample| f32::from(*sample) / 32768.0),
        );
    }
    mixed
}

fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0, |peak, sample| sample.abs().max(peak))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clip_of_one_frame_reaches_the_own_ear() {
    let mut bench = Bench::new();
    assert!(bench.play(1, sound(1_000.0, 12_000.0, 10)));
    let mixed = mix_for(&bench.mixer, 500).await;
    assert!(peak(&mixed) > 0.2, "{}", peak(&mixed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clip_of_one_frame_reaches_the_ear_of_a_listen() {
    let mixer = Mixer::shared();
    let (commands, _told) = mpsc::unbounded_channel();
    let _listening = start_listen(
        1,
        mixer.add(1.0),
        sound(1_000.0, 12_000.0, 10),
        &tokio::runtime::Handle::current(),
        commands.downgrade(),
    );
    let mixed = mix_for(&mixer, 500).await;
    assert!(peak(&mixed) > 0.2, "{}", peak(&mixed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listen_leaves_the_mix_at_its_end() {
    let mixer = Mixer::shared();
    let (commands, mut told) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    state.listen = Some(start_listen(
        7,
        mixer.add(1.0),
        sound(1_000.0, 12_000.0, 100),
        &tokio::runtime::Handle::current(),
        commands.downgrade(),
    ));
    let message = tokio::time::timeout(Duration::from_secs(3), told.recv())
        .await
        .expect("the end of the listen was told");
    let Some(Command::Soundboard(Message::Listened(number))) = message else {
        panic!("another message");
    };
    assert_eq!(number, 7);
    state.listened(6);
    assert!(state.listen.is_some(), "the end of another listen");
    state.listened(number);
    assert!(state.listen.is_none());
    assert!(mixer.queues().is_empty(), "the ear left the mix");
}

/// The new play waits for the end of the work of the old one before it clears the source, so
/// no frame of the old sound reaches the track after the replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_replacement_the_source_holds_no_frame_of_the_old_sound() {
    let mut bench = Bench::new();
    for round in 0..5u64 {
        let (old, new) = if round % 2 == 0 {
            (1_000.0, 3_000.0)
        } else {
            (3_000.0, 1_000.0)
        };
        if round == 0 {
            bench.play(1, sound(old, 12_000.0, 3_000));
        }
        bench.sent(150).await;
        bench.drain();
        assert!(bench.play(round + 2, sound(new, 12_000.0, 3_000)));
        bench.sent(20).await;
        let sent = bench.sent(300).await;
        let level = tone_level(&sent, SAMPLE_RATE, old);
        assert!(level < -55.0, "round {round}: {level}");
        assert!(tone_level(&sent, SAMPLE_RATE, new) > -20.0);
    }
}

#[test]
fn a_volume_that_is_no_number_reaches_no_mix() {
    assert_eq!(volume_of(f32::NAN), 0.0);
    assert_eq!(volume_of(f32::INFINITY), 0.0);
    assert_eq!(volume_of(f32::NEG_INFINITY), 0.0);
    assert_eq!(volume_of(0.4), 0.4);
    assert_eq!(gain(f32::NAN, false, true), 0.0);
}

#[test]
fn the_longest_length_panics_nothing() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    assert!(!gates.announce(ann, SoundPlayId::generate(), Duration::MAX, now));
    assert!(!gates.open(ann, now));
    let pending = Pending::new(sound(1_000.0, 1_000.0, 10), now);
    assert!(pending.latest > now);
}

/// An engine whose connection fails: its actor takes the soundboard commands.
fn unjoined_engine() -> Engine {
    Engine::start(
        &tokio::runtime::Handle::current(),
        super::super::EngineOptions {
            camera: Arc::new(crate::camera::synthetic::SyntheticCamera::new()),
            host: Arc::new(crate::audio::synthetic::SyntheticHost::with_tone(440.0)),
            permission: Arc::new(crate::permission::FixedPermission::allowed()),
            capture: Arc::new(crate::share::synthetic::SyntheticCapture::new()),
        },
        super::super::MediaJoin {
            url: "ws://127.0.0.1:1".into(),
            token: junto_client_core::protocol::secret::CallToken::new("unused"),
            shares: 1,
        },
        super::super::VoiceConfig::default(),
        super::super::Controls::default(),
        HashMap::new(),
        super::super::Watching::default(),
    )
}

/// A gate that opened at an announce through the engine is closed after the length and the
/// margin with no other command: the engine tells itself when the gate is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_gate_is_closed_after_the_length_and_the_margin() {
    let engine = unjoined_engine();
    let ann = AccountId::generate();
    let started = Instant::now();
    engine.soundboard(Soundboard::Announce {
        person: ann,
        play: SoundPlayId::generate(),
        length: Duration::from_millis(100),
    });
    assert_eq!(engine.soundboard_check().await.unwrap().unclosed, [ann]);
    while !engine.soundboard_check().await.unwrap().unclosed.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the gate was not closed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(started.elapsed() >= Duration::from_millis(1_100));
    engine.close().await;
}

fn sid(text: &str) -> TrackSid {
    TrackSid::try_from(text.to_owned()).unwrap()
}

/// The call library starts a full new connection and takes the own publication out to
/// publish it again while the engine still holds the connection as connected.
#[test]
fn a_new_connection_of_the_room_is_no_lost_publication_and_no_first_publication() {
    use Connection::{Connected, Connecting, Reconnecting};
    let restarting = connection_now(Connected, Some(ConnectionState::Reconnecting));
    assert!(!publication_lost(Track::Published, restarting, false));
    assert_eq!(next_step(restarting, true, false, true), Step::Wait);
    assert_eq!(
        connection_now(Connected, Some(ConnectionState::Disconnected)),
        Reconnecting
    );
    assert_eq!(connection_now(Connected, None), Reconnecting);
    assert_eq!(
        connection_now(Reconnecting, Some(ConnectionState::Connected)),
        Reconnecting
    );
    assert_eq!(
        connection_now(Connecting, Some(ConnectionState::Connected)),
        Connecting
    );
    let held = connection_now(Connected, Some(ConnectionState::Connected));
    assert!(publication_lost(Track::Published, held, false));
    assert_eq!(next_step(held, true, false, true), Step::Publish);
}

#[test]
fn after_a_publication_every_other_soundboard_publication_is_withdrawn() {
    let new = sid("TR_new");
    let publications = [
        (sid("TR_microphone"), "microphone".to_owned()),
        (sid("TR_old"), TRACK_NAME.to_owned()),
        (new.clone(), TRACK_NAME.to_owned()),
        (sid("TR_other"), TRACK_NAME.to_owned()),
    ];
    assert_eq!(
        strays(publications.clone(), &new),
        [sid("TR_old"), sid("TR_other")]
    );
    assert!(strays(publications[..1].to_vec(), &new).is_empty());
    assert!(strays([(new.clone(), TRACK_NAME.to_owned())], &new).is_empty());
}

#[test]
fn a_mute_is_settled_only_on_the_track_that_was_muted_and_is_in_the_map_now() {
    let (first, second) = (sid("TR_first"), sid("TR_second"));
    let with = |sid: &TrackSid, muted: bool| Seen {
        track: Some((sid.clone(), muted)),
    };
    let before = with(&first, false);
    assert!(mute_settled(&before, Some(&with(&first, true)), true));
    assert!(!mute_settled(&before, Some(&with(&first, false)), true));
    assert!(!mute_settled(&before, None, true));
    // The call library took the track from the publication between the lookup and the mute.
    let detached = Seen { track: None };
    assert!(!mute_settled(&before, Some(&detached), true));
    // Another publication with another track is in the map now.
    assert!(!mute_settled(&before, Some(&with(&second, true)), true));
    // The publication had no track when it was looked up.
    assert!(!mute_settled(&detached, Some(&with(&first, true)), true));
    assert!(!mute_settled(&detached, Some(&detached), true));
}

/// A point at which a task of a play holds its thread, inside a poll, until the test opens it.
#[derive(Default)]
pub(super) struct Hook {
    reached: tokio::sync::Notify,
    open: Mutex<bool>,
    opened: std::sync::Condvar,
}

impl Hook {
    pub(super) fn hold(&self) {
        self.reached.notify_one();
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }

    async fn reached_within(&self, limit: Duration) -> bool {
        tokio::time::timeout(limit, self.reached.notified())
            .await
            .is_ok()
    }
}

/// Commands in a row with no wait between them, while the task of the first play is in a
/// poll: from the clear of the newest play on, the source and the ear give nothing of an
/// earlier sound. The task of the first play goes on once the newest play has emptied the
/// source, or after half a second when the newest play waits for it.
async fn after_commands_in_a_row(between: impl FnOnce(&mut Bench)) {
    let mut bench = Bench::new();
    let (in_poll, cleared) = (Arc::new(Hook::default()), Arc::new(Hook::default()));
    bench.own.in_poll = Some(in_poll.clone());
    assert!(bench.play(1, sound(1_000.0, 12_000.0, 400)));
    assert!(in_poll.reached_within(Duration::from_secs(5)).await);
    between(&mut bench);
    bench.own.cleared = Some(cleared.clone());
    assert!(bench.play(3, sound(3_000.0, 12_000.0, 6_000)));
    if !cleared.reached_within(Duration::from_millis(500)).await {
        in_poll.open();
        assert!(cleared.reached_within(Duration::from_secs(5)).await);
    }
    bench.drain();
    in_poll.open();
    let mut sent = bench.sent(150).await;
    cleared.open();
    sent.extend(bench.sent(1_000).await);
    for old in [1_000.0, 2_000.0] {
        let level = loudest_frame(&sent, old);
        assert!(level < -40.0, "{old} Hz after the newest clear: {level}");
    }
    assert!(tone_level(&sent, SAMPLE_RATE, 3_000.0) > -20.0);
    bench.ears_until(1).await;
    let mut ear = Vec::new();
    for _ in 0..8 {
        ear.extend(bench.mixed());
    }
    for old in [1_000.0, 2_000.0] {
        let level = loudest_frame(&ear, old);
        assert!(level < -40.0, "{old} Hz in the ear: {level}");
    }
    assert!(tone_level(&ear[960..], SAMPLE_RATE, 3_000.0) > -20.0);
}

/// The level of a tone in the frame of 10 ms where it is loudest: the window of a level over
/// a longer span hides a frame at its edge.
fn loudest_frame(samples: &[f32], hz: f32) -> f32 {
    samples
        .as_chunks::<FRAME_SAMPLES>()
        .0
        .iter()
        .map(|frame| tone_level(frame, SAMPLE_RATE, hz))
        .fold(-200.0, f32::max)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn play_play_play_leaves_nothing_of_the_earlier_sounds() {
    after_commands_in_a_row(|bench| {
        assert!(bench.play(2, sound(2_000.0, 12_000.0, 6_000)));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn play_stop_play_leaves_nothing_of_the_earlier_sound() {
    after_commands_in_a_row(|bench| bench.own.stop(&tokio::runtime::Handle::current())).await;
}

/// The task of a play is held after its clear until past the deadline of the play: no frame
/// reaches the source or the ear, and the end of the play is told, so the track is muted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_play_whose_task_waits_past_its_deadline_gives_no_frame() {
    let mut bench = Bench::new();
    let cleared = Arc::new(Hook::default());
    bench.own.cleared = Some(cleared.clone());
    let pending = Pending::new(sound(1_000.0, 12_000.0, 10), Instant::now());
    let latest = pending.latest;
    bench.own.pending = Some(pending);
    assert!(bench.own.start(
        6,
        bench.mixer.add(1.0),
        &tokio::runtime::Handle::current(),
        bench.commands.downgrade(),
    ));
    assert!(cleared.reached_within(Duration::from_secs(5)).await);
    tokio::time::sleep_until(latest + Duration::from_millis(20)).await;
    bench.drain();
    cleared.open();
    let sent = bench.sent(300).await;
    assert!(
        sent.iter().all(|sample| *sample == 0.0),
        "a frame reached the source"
    );
    let mut ear = Vec::new();
    for _ in 0..30 {
        ear.extend(bench.mixed());
    }
    assert!(
        ear.iter().all(|sample| *sample == 0.0),
        "a frame reached the ear"
    );
    let told = tokio::time::timeout(Duration::from_secs(5), bench.told.recv())
        .await
        .unwrap();
    let Some(Command::Soundboard(Message::Played(number))) = told else {
        panic!("the dropped play was not told");
    };
    assert_eq!(number, 6);
}

#[test]
fn a_publication_started_in_the_wait_for_it_ends_with_the_wait() {
    let since = Instant::now();
    assert_eq!(publish_limit(since, None), PUBLISH_LIMIT);
    assert_eq!(
        publish_limit(since + Duration::from_secs(5), Some(since)),
        PUBLISH_LIMIT
    );
    let late = since + Duration::from_millis(29_500);
    assert_eq!(late + publish_limit(late, Some(since)), since + WAIT_LIMIT);
    assert_eq!(
        publish_limit(since + Duration::from_secs(31), Some(since)),
        Duration::ZERO
    );
}

/// An announce longer than the longest sound of the protocol keeps its gate and its timer
/// only for that sound and the margin.
#[tokio::test(start_paused = true)]
async fn an_announce_longer_than_the_protocol_allows_is_cut_to_its_longest_sound() {
    let ann = AccountId::generate();
    let (commands, mut told) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let started = Instant::now();
    state.announce(ann, SoundPlayId::generate(), Duration::from_secs(3_600));
    assert_eq!(
        state.gates.0[&ann].1,
        Some(started + LONGEST_SOUND + GATE_MARGIN)
    );
    let Some(Command::Soundboard(Message::GateDue)) = told.recv().await else {
        panic!("another message");
    };
    assert_eq!(started.elapsed(), LONGEST_SOUND + GATE_MARGIN);
}
