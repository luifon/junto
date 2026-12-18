#![allow(clippy::unwrap_used)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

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

/// A sound whose every sample is `value`: each frame of it names its play.
fn constant(value: i16, millis: usize) -> Arc<[i16]> {
    vec![value; millis * SAMPLE_RATE as usize / 1000].into()
}

/// A window in which a stopped or expired play must give nothing: two native ticks of 10 ms
/// and the bound of two ticks of the own track in which a play is ended.
const QUIET: Duration = Duration::from_millis(220);
/// The lead-in that a sender sends before a sound.
const LEAD_IN: Duration = Duration::from_millis(120);

/// What a test source was given, in order: the first sample of each frame, and each clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    Frame(i16),
    Clear,
    /// The mute state of a running play was applied.
    Unmute,
    /// The source refused a frame: the completion of an earlier capture was outstanding.
    Refused,
    Completed,
}

/// A capture that waits, after the frame reached the source, until the test opens it.
struct Gate {
    reached: tokio::sync::Notify,
    open: tokio::sync::Semaphore,
}

impl Gate {
    async fn reached_within(&self, limit: Duration) -> bool {
        tokio::time::timeout(limit, self.reached.notified())
            .await
            .is_ok()
    }

    fn open(&self) {
        self.open.add_permits(1);
    }
}

/// A clear that holds the thread of the player until the test opens it.
#[derive(Default)]
struct Latch {
    reached: tokio::sync::Notify,
    open: Mutex<bool>,
    opened: std::sync::Condvar,
}

/// Opens the latch when it is dropped, so that a failing test does not leave the player
/// held in a clear.
struct Opens(Arc<Latch>);

impl Drop for Opens {
    fn drop(&mut self) {
        self.0.open();
    }
}

impl Latch {
    fn hold(&self) {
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
}

#[derive(Default)]
struct Record {
    heard: Mutex<Vec<Heard>>,
    hold: Mutex<Option<Arc<Gate>>>,
    hold_clear: Mutex<Option<Arc<Latch>>>,
    never: AtomicBool,
    /// The next capture is taken, and its completion waits until the test gives it.
    hold_completion: Mutex<Option<Arc<Gate>>>,
    /// The completion of a capture is outstanding: the source refuses every capture.
    slot: Mutex<Option<Arc<Gate>>>,
    /// The captures that were started.
    started: AtomicUsize,
    /// The clone of this count from now takes this long.
    slow_clone: Mutex<Option<(usize, Duration)>>,
    /// The next capture is taken, and completes at this time.
    complete_at: Mutex<Option<Instant>>,
}

/// A source of a test: it records what it is given, takes a frame every 10 ms, and can hold a
/// capture or a clear, or never complete a capture. Over a native source it gives that source
/// each frame first.
struct Probe {
    native: Option<NativeAudioSource>,
    record: Arc<Record>,
}

impl Clone for Probe {
    fn clone(&self) -> Self {
        let pause = {
            let mut slow = self.record.slow_clone.lock().unwrap();
            match slow.as_mut() {
                Some((1, pause)) => {
                    let pause = *pause;
                    *slow = None;
                    Some(pause)
                }
                Some((count, _)) => {
                    *count -= 1;
                    None
                }
                None => None,
            }
        };
        if let Some(pause) = pause {
            std::thread::sleep(pause);
        }
        Self {
            native: self.native.clone(),
            record: self.record.clone(),
        }
    }
}

impl Probe {
    fn new() -> Self {
        Self {
            native: None,
            record: Arc::default(),
        }
    }

    fn over(native: NativeAudioSource) -> Self {
        Self {
            native: Some(native),
            record: Arc::default(),
        }
    }

    fn heard(&self) -> Vec<Heard> {
        self.record.heard.lock().unwrap().clone()
    }

    fn hold_next(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: tokio::sync::Notify::new(),
            open: tokio::sync::Semaphore::new(0),
        });
        *self.record.hold.lock().unwrap() = Some(gate.clone());
        gate
    }

    fn hold_next_clear(&self) -> Arc<Latch> {
        let latch = Arc::new(Latch::default());
        *self.record.hold_clear.lock().unwrap() = Some(latch.clone());
        latch
    }

    fn hold_next_completion(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: tokio::sync::Notify::new(),
            open: tokio::sync::Semaphore::new(0),
        });
        *self.record.hold_completion.lock().unwrap() = Some(gate.clone());
        gate
    }

    /// The outstanding completion arrives, whether its capture still waits for it or not.
    fn complete(&self) {
        let gate = self.record.slot.lock().unwrap().take();
        if let Some(gate) = gate {
            self.record.heard.lock().unwrap().push(Heard::Completed);
            gate.open();
        }
    }

    fn never_complete(&self) {
        self.record.never.store(true, Ordering::SeqCst);
    }

    fn slow_clone(&self, count: usize, pause: Duration) {
        *self.record.slow_clone.lock().unwrap() = Some((count, pause));
    }

    fn complete_at(&self, at: Instant) {
        *self.record.complete_at.lock().unwrap() = Some(at);
    }

    async fn until(&self, what: &str, holds: impl Fn(&[Heard]) -> bool) {
        let started = Instant::now();
        while !holds(&self.heard()) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{what}: {:?}",
                self.heard()
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

impl Sink for Probe {
    fn give(&self, frame: [i16; FRAME_SAMPLES]) -> impl Future<Output = bool> + Send + 'static {
        self.record.started.fetch_add(1, Ordering::SeqCst);
        let probe = self.clone();
        async move { probe.take(&frame).await }
    }

    fn clear(&self) {
        let latch = self.record.hold_clear.lock().unwrap().take();
        if let Some(latch) = latch {
            latch.hold();
        }
        if let Some(native) = &self.native {
            native.clear_buffer();
        }
        self.record.heard.lock().unwrap().push(Heard::Clear);
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.record, &other.record)
    }
}

impl Probe {
    async fn take(&self, frame: &[i16; FRAME_SAMPLES]) -> bool {
        if self.record.never.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.record.slot.lock().unwrap().is_some() {
            self.record.heard.lock().unwrap().push(Heard::Refused);
            return false;
        }
        match &self.native {
            Some(native) => {
                if !capture(native, frame).await {
                    return false;
                }
            }
            None => tokio::time::sleep(Duration::from_millis(10)).await,
        }
        let at = self.record.complete_at.lock().unwrap().take();
        if let Some(at) = at {
            self.record
                .heard
                .lock()
                .unwrap()
                .push(Heard::Frame(frame[0]));
            tokio::time::sleep_until(at).await;
            return true;
        }
        let held = self.record.hold_completion.lock().unwrap().take();
        if let Some(gate) = held {
            *self.record.slot.lock().unwrap() = Some(gate.clone());
            self.record
                .heard
                .lock()
                .unwrap()
                .push(Heard::Frame(frame[0]));
            gate.reached.notify_one();
            let _ = gate.open.acquire().await;
            return true;
        }
        let gate = self.record.hold.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.reached.notify_one();
            let _ = gate.open.acquire().await;
        }
        self.record
            .heard
            .lock()
            .unwrap()
            .push(Heard::Frame(frame[0]));
        true
    }
}

/// The own track of a test, published, on a source of a test, with its player.
struct Probed {
    own: Own<Probe>,
    told: mpsc::UnboundedReceiver<Command>,
    _commands: mpsc::UnboundedSender<Command>,
    mixer: Arc<Mixer>,
}

impl Probed {
    fn new(probe: &Probe, native: NativeAudioSource) -> Self {
        let track = LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(native));
        let (commands, told) = mpsc::unbounded_channel();
        let mut own = Own::new(&tokio::runtime::Handle::current(), commands.downgrade());
        let id = track.rtc_track().id();
        own.track = Track::Published {
            track,
            source: probe.clone(),
            id,
        };
        Self {
            own,
            told,
            _commands: commands,
            mixer: Mixer::shared(),
        }
    }

    fn of(probe: &Probe) -> Self {
        Self::new(
            probe,
            NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS),
        )
    }

    /// Plays a sound asked for now, as the actor does: returns the number of its order.
    fn play(&mut self, samples: Arc<[i16]>) -> u64 {
        let now = Instant::now();
        assert!(self.own.play_asked(Pending::new(samples, now), now));
        assert!(self.own.start(self.mixer.add(1.0), now, |_| {}));
        self.own.number
    }

    /// The number of the next end of a play that the player tells.
    async fn played(&mut self) -> u64 {
        let told = tokio::time::timeout(Duration::from_secs(5), self.told.recv())
            .await
            .unwrap();
        let Some(Command::Soundboard(Message::Played(number))) = told else {
            panic!("no end of a play was told");
        };
        number
    }
}

/// The own track without a room: its player, its source, and a stream that reads every frame
/// that the source gives the encoder.
struct Bench {
    probed: Probed,
    probe: Probe,
    readback: NativeAudioStream,
}

impl Bench {
    fn new() -> Self {
        let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
        let reader =
            LocalAudioTrack::create_audio_track("readback", RtcAudioSource::Native(native.clone()));
        let readback = NativeAudioStream::new(reader.rtc_track(), SAMPLE_RATE as i32, 1);
        let probe = Probe::over(native.clone());
        Self {
            probed: Probed::new(&probe, native),
            probe,
            readback,
        }
    }

    fn own(&mut self) -> &mut Own<Probe> {
        &mut self.probed.own
    }

    fn play(&mut self, samples: Arc<[i16]>) -> u64 {
        self.probed.play(samples)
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

    /// The player has emptied the source `count` times.
    async fn cleared(&self, count: usize) {
        self.probe
            .until("the clear", |heard| {
                heard.iter().filter(|heard| **heard == Heard::Clear).count() >= count
            })
            .await;
    }

    /// The ears in the mix become `count`.
    async fn ears_until(&self, count: usize) {
        let mixer = &self.probed.mixer;
        let started = Instant::now();
        while mixer.queues().len() != count {
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "{} ears",
                mixer.queues().len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The next 10 ms of the mix of this device, on its left channel.
    fn mixed(&self) -> Vec<f32> {
        let mut block = [0i16; BLOCK_SAMPLES];
        self.probed.mixer.mix(&mut block);
        block
            .iter()
            .step_by(2)
            .map(|sample| f32::from(*sample) / 32768.0)
            .collect()
    }
}

#[test]
fn the_gate_opens_at_an_announce_and_closes_a_margin_after_its_end_or_after_the_lead_in_its_length_and_a_margin()
 {
    let (ann, ben) = (AccountId::generate(), AccountId::generate());
    let now = Instant::now();
    let mut gates = Gates::default();
    assert!(!gates.open(ann, now), "the gate starts closed");
    let first = SoundPlayId::generate();
    assert!(gates.announce(ann, first, Duration::from_secs(2), now));
    assert!(gates.open(ann, now));
    assert!(!gates.open(ben, now), "a gate is of one person");
    // The end of another play changes nothing; the end of this one closes it after the
    // margin, so that the held end of the sound is heard.
    assert!(!gates.ended(ann, SoundPlayId::generate(), now));
    assert!(gates.open(ann, now + Duration::from_millis(2_900)));
    assert!(gates.ended(ann, first, now));
    assert!(gates.open(ann, now + GATE_MARGIN - Duration::from_millis(1)));
    assert!(!gates.open(ann, now + GATE_MARGIN));
    // An end after the close changes nothing.
    gates.expire(now + GATE_MARGIN);
    assert!(!gates.ended(ann, first, now + GATE_MARGIN));
    assert!(!gates.open(ann, now + GATE_MARGIN));

    // An end never moves the close later than the length and the margin.
    let short = SoundPlayId::generate();
    gates.announce(ann, short, Duration::from_millis(200), now);
    assert!(
        !gates.ended(ann, short, now + Duration::from_millis(500)),
        "the close did not change"
    );
    assert_eq!(
        gates.grant(ann, now).map(|(play, ended, _)| (play, ended)),
        Some((short, true))
    );
    assert!(gates.open(ann, now + Duration::from_millis(1_319)));
    assert!(!gates.open(ann, now + Duration::from_millis(1_320)));

    // Without an end, the gate closes after the lead-in of 120 ms, the length and a margin of
    // one second.
    let second = SoundPlayId::generate();
    gates.announce(ann, second, Duration::from_secs(2), now);
    assert!(gates.open(ann, now + Duration::from_millis(3_119)));
    assert!(!gates.open(ann, now + Duration::from_millis(3_120)));
    gates.expire(now + Duration::from_millis(3_120));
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
    gates.ended(ann, newer, now);
    assert!(!gates.announce(ann, older, Duration::from_secs(2), now));
    assert!(!gates.open(ann, now + GATE_MARGIN));
}

#[test]
fn an_identical_announce_after_the_gate_expired_changes_nothing() {
    let ann = AccountId::generate();
    let now = Instant::now();
    let mut gates = Gates::default();
    let play = SoundPlayId::generate();
    gates.announce(ann, play, Duration::from_secs(1), now);
    let later = now + Duration::from_millis(2_120);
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
    assert!(gates.open(ann, now + Duration::from_millis(2_100)));
    assert!(!gates.open(ann, now + Duration::from_millis(2_120)));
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
    assert!(!gates.ended(ann, older, now));
    assert!(gates.open(ann, now + Duration::from_secs(4)));
    // An older play that is told late does not replace the newer one.
    assert!(!gates.announce(ann, older, Duration::from_secs(1), now));
    assert!(gates.open(ann, now + Duration::from_secs(4)));
    gates.ended(ann, newer, now);
    assert!(!gates.open(ann, now + GATE_MARGIN));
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

#[test]
fn the_receive_plan_follows_the_room_and_not_the_event() {
    let (first, second) = (sid("TR_first"), sid("TR_second"));
    let one = |sid: &TrackSid| vec![sid.clone()];
    let plan = |drop: &[&TrackSid], build: &[&TrackSid]| Plan {
        drop: drop.iter().map(|sid| (*sid).clone()).collect(),
        build: build.iter().map(|sid| (*sid).clone()).collect(),
    };
    assert_eq!(
        receive_plan(&[], &[], Some(&first)),
        Plan::default(),
        "an event of a track that the room does not hold"
    );
    assert_eq!(
        receive_plan(&one(&second), &one(&second), Some(&first)),
        Plan::default(),
        "an event of a track that the room does not hold, beside a received one"
    );
    assert_eq!(
        receive_plan(&one(&first), &[], Some(&first)),
        plan(&[], &[&first])
    );
    assert_eq!(
        receive_plan(&one(&first), &one(&first), Some(&first)),
        plan(&[&first], &[&first]),
        "the track of the event is received anew"
    );
    assert_eq!(
        receive_plan(
            &[first.clone(), second.clone()],
            &one(&first),
            Some(&second)
        ),
        plan(&[], &[&second]),
        "a second track of the person"
    );
    assert_eq!(
        receive_plan(&one(&second), &one(&first), None),
        plan(&[&first], &[&second]),
        "an announce after events that did not come"
    );
    assert_eq!(
        receive_plan(
            &[first.clone(), second.clone()],
            &[second.clone(), first.clone()],
            None
        ),
        Plan::default(),
        "an announce with every track of the room received"
    );
}

#[test]
fn a_change_of_a_mute_state_reads_the_publication_only_for_a_person_with_two_received_tracks() {
    let (ann, ben) = (AccountId::generate(), AccountId::generate());
    for (what, people, read) in [
        ("no received track", vec![], false),
        ("one received track", vec![ann], false),
        (
            "one received track of each of two people",
            vec![ann, ben],
            false,
        ),
        (
            "two received tracks of one person",
            vec![ann, ben, ann],
            true,
        ),
    ] {
        let reads = AtomicUsize::new(0);
        let ranked = ranked_on_mute(people.iter().copied(), || {
            reads.fetch_add(1, Ordering::Relaxed);
            Some(ann)
        });
        assert_eq!(reads.load(Ordering::Relaxed), usize::from(read), "{what}");
        assert_eq!(ranked, read.then_some(ann), "{what}");
    }
}

#[test]
fn the_newest_track_of_a_person_is_the_played_one() {
    let (first, second) = (sid("TR_first"), sid("TR_second"));
    let rank = |joined: i64, identity: &str, arrival: Arrival| {
        (joined, identity.to_owned(), true, arrival)
    };
    for (what, of_first, of_second) in [
        (
            "a later join time wins over a later arrival",
            rank(2, "ann:0", Arrival::Told(1)),
            rank(1, "ann:f", Arrival::Told(2)),
        ),
        (
            "with equal join times the greater identity wins",
            rank(1, "ann:f", Arrival::Told(1)),
            rank(1, "ann:0", Arrival::Told(2)),
        ),
        (
            "within one seat the later arrival wins",
            rank(1, "ann:0", Arrival::Told(2)),
            rank(1, "ann:0", Arrival::Told(1)),
        ),
        (
            "within one seat a numbered track wins over a track without a number",
            rank(1, "ann:0", Arrival::Told(2)),
            rank(1, "ann:0", Arrival::Seen),
        ),
        (
            "a later join time wins over a track without a number",
            rank(2, "ann:0", Arrival::Told(1)),
            rank(1, "ann:f", Arrival::Seen),
        ),
    ] {
        assert_eq!(
            played([(&first, &of_first), (&second, &of_second)]),
            Some(&first),
            "{what}"
        );
        assert_eq!(
            played([(&second, &of_second), (&first, &of_first)]),
            Some(&first),
            "{what}, in the other order"
        );
    }
    let seen = rank(1, "ann:0", Arrival::Seen);
    for pairs in [
        [(&first, &seen), (&second, &seen)],
        [(&second, &seen), (&first, &seen)],
    ] {
        assert_eq!(
            played(pairs),
            Some(&second),
            "of two tracks without a number the greater identifier"
        );
    }
    let only = rank(1, "ann:0", Arrival::Told(1));
    assert_eq!(played([(&second, &only)]), Some(&second));
    assert_eq!(played([]), None);
}

#[test]
fn a_track_is_numbered_by_its_own_subscription_event() {
    let (event, other) = (sid("TR_event"), sid("TR_other"));
    let built = |sids: &[&TrackSid]| Plan {
        drop: Vec::new(),
        build: sids.iter().map(|sid| (*sid).clone()).collect(),
    };
    let renewed = Plan {
        drop: vec![event.clone()],
        build: vec![event.clone()],
    };
    let dropped = |arrival: Arrival| HashMap::from([(event.clone(), arrival)]);
    let none = HashMap::new();
    let only = |sid: &TrackSid, arrival: Arrival| HashMap::from([(sid.clone(), arrival)]);
    assert_eq!(
        arrivals(&renewed, Some(&event), &dropped(Arrival::Told(2)), 7),
        (only(&event, Arrival::Told(2)), 7),
        "the event of a numbered track keeps its number"
    );
    assert_eq!(
        arrivals(&renewed, Some(&event), &dropped(Arrival::Seen), 7),
        (only(&event, Arrival::Told(8)), 8),
        "the event of a track received before it numbers it"
    );
    assert_eq!(
        arrivals(&built(&[&event]), Some(&event), &none, 7),
        (only(&event, Arrival::Told(8)), 8),
        "the event of a track that is not received numbers it"
    );
    assert_eq!(
        arrivals(&built(&[&event, &other]), Some(&event), &none, 7),
        (
            HashMap::from([
                (event.clone(), Arrival::Told(8)),
                (other.clone(), Arrival::Seen)
            ]),
            8
        ),
        "another track of the room waits for its own event"
    );
    assert_eq!(
        arrivals(&built(&[&event, &other]), None, &none, 7),
        (
            HashMap::from([
                (event.clone(), Arrival::Seen),
                (other.clone(), Arrival::Seen)
            ]),
            7
        ),
        "an announce numbers no track"
    );
    assert_eq!(
        arrivals(&Plan::default(), Some(&event), &none, 7),
        (HashMap::new(), 7),
        "an event of a track that the room does not hold"
    );
}

/// The tracks of one seat that this device receives, by the rule of the engine: each settle
/// takes the plan of the room and the event, and the arrivals of the plan.
#[derive(Default)]
struct Seat {
    held: HashMap<TrackSid, Arrival>,
    counter: u64,
}

impl Seat {
    fn settle(&mut self, room: &[TrackSid], event: Option<&TrackSid>) -> Plan {
        let held: Vec<TrackSid> = self.held.keys().cloned().collect();
        let plan = receive_plan(room, &held, event);
        let mut dropped = HashMap::new();
        for sid in &plan.drop {
            if let Some(arrival) = self.held.remove(sid) {
                dropped.insert(sid.clone(), arrival);
            }
        }
        let (given, counter) = arrivals(&plan, event, &dropped, self.counter);
        self.counter = counter;
        self.held.extend(given);
        plan
    }

    /// An unsubscribe or unpublish event of a track, as `drop_received` handles it.
    fn drop(&mut self, sid: &TrackSid) {
        self.held.remove(sid);
    }

    fn played(&self) -> Option<TrackSid> {
        let ranks: Vec<(TrackSid, Rank)> = self
            .held
            .iter()
            .map(|(sid, arrival)| (sid.clone(), (1, "ann:0".to_owned(), true, *arrival)))
            .collect();
        played(ranks.iter().map(|(sid, rank)| (sid, rank))).cloned()
    }
}

/// The event of a stale track, its end while the room still holds it, then the current event.
fn a_stale_track_numbered_and_dropped_before_the_current_event(
    old: &TrackSid,
    new: &TrackSid,
    room: &[TrackSid],
) {
    let order = format!("stale {old}, current {new}");
    let mut seat = Seat::default();
    seat.settle(room, Some(old));
    assert_eq!(
        seat.played().as_ref(),
        Some(old),
        "step 1, {order}: the numbered track plays at its event"
    );
    seat.drop(old);
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 1, {order}: the drop"
    );
    seat.settle(room, Some(new));
    assert_eq!(
        seat.held,
        HashMap::from([
            (new.clone(), Arrival::Told(2)),
            (old.clone(), Arrival::Seen)
        ]),
        "step 1, {order}: the stale track is received again without a number"
    );
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 1, {order}: at the event of the current track"
    );
    assert_eq!(seat.settle(room, None), Plan::default(), "step 1, {order}");
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 1, {order}: after an announce"
    );
}

/// A stale track in the room whose event never comes.
fn a_stale_track_without_an_event(old: &TrackSid, new: &TrackSid, room: &[TrackSid]) {
    let order = format!("stale {old}, current {new}");
    let mut seat = Seat::default();
    seat.settle(room, Some(new));
    assert_eq!(
        seat.held,
        HashMap::from([
            (new.clone(), Arrival::Told(1)),
            (old.clone(), Arrival::Seen)
        ]),
        "step 2, {order}"
    );
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 2, {order}: the stale track has no event"
    );
    assert_eq!(seat.settle(room, None), Plan::default(), "step 2, {order}");
}

/// A stale track whose event never comes, and an announce before the current event.
fn a_stale_track_without_an_event_after_an_announce(
    old: &TrackSid,
    new: &TrackSid,
    room: &[TrackSid],
) {
    let order = format!("stale {old}, current {new}");
    let mut seat = Seat::default();
    seat.settle(room, None);
    assert_eq!(
        seat.held,
        HashMap::from([(old.clone(), Arrival::Seen), (new.clone(), Arrival::Seen)]),
        "step 3, {order}: an announce before any event"
    );
    assert_eq!(
        seat.played().as_ref(),
        Some(old.max(new)),
        "step 3, {order}: the greater identifier"
    );
    seat.settle(room, Some(new));
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 3, {order}: at the event of the current track"
    );
}

/// The end of the stale track after both events while the room still holds it, then an
/// announce.
fn a_stale_track_dropped_after_both_events(old: &TrackSid, new: &TrackSid, room: &[TrackSid]) {
    let order = format!("stale {old}, current {new}");
    let mut seat = Seat::default();
    seat.settle(room, Some(old));
    seat.settle(room, Some(new));
    assert_eq!(seat.played().as_ref(), Some(new), "step 4, {order}");
    seat.drop(old);
    assert_eq!(
        seat.settle(room, None),
        Plan {
            drop: Vec::new(),
            build: vec![old.clone()]
        },
        "step 4, {order}: an announce receives the dropped track again"
    );
    assert_eq!(seat.held.get(old), Some(&Arrival::Seen), "step 4, {order}");
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 4, {order}: after the drop of the stale track and an announce"
    );
}

/// The stale event after the current one, then its end and an announce.
fn the_stale_event_last_with_its_end(old: &TrackSid, new: &TrackSid, room: &[TrackSid]) {
    let order = format!("stale {old}, current {new}");
    let mut seat = Seat::default();
    seat.settle(room, Some(new));
    seat.settle(room, Some(old));
    assert_eq!(
        seat.played().as_ref(),
        Some(old),
        "step 5, {order}: the stale event last"
    );
    seat.drop(old);
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 5, {order}: the drop"
    );
    seat.settle(room, None);
    assert_eq!(seat.held.get(old), Some(&Arrival::Seen), "step 5, {order}");
    assert_eq!(
        seat.played().as_ref(),
        Some(new),
        "step 5, {order}: after the drop of the stale track and an announce"
    );
}

#[test]
fn the_track_whose_subscription_is_handled_last_is_the_played_one() {
    let (a, b) = (sid("TR_a"), sid("TR_b"));
    let room = [a.clone(), b.clone()];
    let steps: [fn(&TrackSid, &TrackSid, &[TrackSid]); 5] = [
        a_stale_track_numbered_and_dropped_before_the_current_event,
        a_stale_track_without_an_event,
        a_stale_track_without_an_event_after_an_announce,
        a_stale_track_dropped_after_both_events,
        the_stale_event_last_with_its_end,
    ];
    for step in steps {
        for (old, new) in [(&a, &b), (&b, &a)] {
            step(old, new, &room);
        }
    }

    let mut seat = Seat::default();
    seat.settle(&room, Some(&b));
    seat.settle(&room, Some(&a));
    assert_eq!(
        seat.held,
        HashMap::from([(a.clone(), Arrival::Told(2)), (b.clone(), Arrival::Told(1))]),
        "step 6: both numbered"
    );
    seat.settle(&room, Some(&b));
    assert_eq!(
        seat.held,
        HashMap::from([(a.clone(), Arrival::Told(2)), (b.clone(), Arrival::Told(1))]),
        "step 6: a second event of TR_b keeps its number"
    );
    assert_eq!(seat.played(), Some(a), "step 6");
}

#[test]
fn a_release_by_identifier_takes_the_first_held_entry_only() {
    let mut held = vec![("TR_a", 1), ("TR_b", 2), ("TR_a", 3)];
    assert_eq!(
        release_first(&mut held, |(sid, _)| *sid == "TR_a"),
        [("TR_a", 1)]
    );
    assert_eq!(held, [("TR_b", 2), ("TR_a", 3)]);
    assert_eq!(release_first(&mut held, |(sid, _)| *sid == "TR_c"), []);
    assert_eq!(held, [("TR_b", 2), ("TR_a", 3)]);
}

fn received(person: AccountId, rank: Rank, mixer: &Arc<Mixer>) -> Received {
    let (joined, identity, unmuted, arrival) = rank;
    Received {
        person,
        joined,
        identity,
        arrival,
        muted: MuteOf::Fixed(unmuted),
        source: Arc::new(mixer.add(0.0)),
        task: tokio::spawn(async {}),
        gain: 0.0,
        grant: Granting::new(Instant::now()),
    }
}

/// Each source holds the blocks at which a track starts, every sample of which is its value:
/// the first sample of the mix is the sum of each value times its gain.
fn mix_of(mixer: &Mixer, state: &State, values: &[(&TrackSid, i16)]) -> i16 {
    for (sid, value) in values {
        for _ in 0..3 {
            state.received[*sid].source.push(&[*value; BLOCK_SAMPLES]);
        }
    }
    let mut block = [0i16; BLOCK_SAMPLES];
    mixer.mix(&mut block);
    block[0]
}

#[tokio::test]
async fn one_track_of_a_person_has_its_gain_and_the_others_none() {
    let (ann, ben) = (AccountId::generate(), AccountId::generate());
    let (commands, _taken) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    state.volume = 0.6;
    let now = Instant::now();
    for person in [ann, ben] {
        state.gates.announce(
            person,
            SoundPlayId::generate(),
            Duration::from_secs(10),
            now,
        );
    }
    let mixer = Mixer::shared();
    let (older, newer, other) = (sid("TR_older"), sid("TR_newer"), sid("TR_other"));
    state.received.insert(
        older.clone(),
        received(ann, (5, "ann:0".to_owned(), true, Arrival::Told(1)), &mixer),
    );
    state.received.insert(
        newer.clone(),
        received(ann, (7, "ann:f".to_owned(), true, Arrival::Told(2)), &mixer),
    );
    state.received.insert(
        other.clone(),
        received(ben, (6, "ben:0".to_owned(), true, Arrival::Told(3)), &mixer),
    );
    state.sync_gains();
    let gains = |state: &State| {
        [&older, &newer, &other].map(|sid| state.received.get(sid).map(|held| held.gain))
    };
    assert_eq!(gains(&state), [Some(0.0), Some(0.6), Some(0.6)]);
    assert_eq!(
        mix_of(
            &mixer,
            &state,
            &[(&older, 1_000), (&newer, 100), (&other, 10)]
        ),
        66,
        "the mix takes the newer track of Ann and the track of Ben"
    );
    state.drop_received(&newer);
    assert_eq!(gains(&state), [Some(0.6), None, Some(0.6)]);
    let mut block = [0i16; BLOCK_SAMPLES];
    mixer.mix(&mut block);
    assert_eq!(block[0], 606, "the older track of Ann plays at once");
}

#[tokio::test]
async fn a_dropped_track_leaves_the_mix_at_once_while_its_task_still_holds_its_stream() {
    let ann = AccountId::generate();
    let (commands, _taken) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let mixer = Mixer::shared();
    let source = Arc::new(mixer.add(0.0));
    let grant = Granting::new(Instant::now());
    let task = tokio::spawn(carry(
        futures_util::stream::pending::<AudioFrame<'static>>(),
        Arc::downgrade(&source),
        grant.shared.clone(),
        Instant::now,
    ));
    let first = sid("TR_first");
    state.received.insert(
        first.clone(),
        Received {
            person: ann,
            joined: 1,
            identity: "ann:0".to_owned(),
            arrival: Arrival::Told(1),
            muted: MuteOf::Fixed(true),
            source,
            task,
            gain: 0.0,
            grant,
        },
    );
    tokio::task::yield_now().await;
    assert_eq!(mixer.queues().len(), 1);
    state.drop_received(&first);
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
fn the_mute_state_is_applied_again_until_the_publication_is_back_for_at_most_ten_seconds() {
    let since = Instant::now();
    let until = since + MUTE_LIMIT;
    assert!(mute_again(true, false, until, since));
    assert!(mute_again(
        true,
        false,
        until,
        since + Duration::from_millis(9_900)
    ));
    assert!(!mute_again(true, false, until, until));
    assert!(!mute_again(true, true, until, since));
    assert!(!mute_again(false, false, until, since), "no publication");
}

#[tokio::test]
async fn a_waiting_play_is_dropped_after_its_length_and_the_margin() {
    let asked = Instant::now();
    let (commands, _told) = mpsc::unbounded_channel();
    let mut own: Own<Probe> = Own::new(&tokio::runtime::Handle::current(), commands.downgrade());
    own.pending = Some(Pending::new(sound(1_000.0, 1_000.0, 2_000), asked));
    own.drop_spent(asked + Duration::from_millis(2_900));
    assert!(own.pending.is_some());
    own.drop_spent(asked + Duration::from_millis(3_100));
    assert!(own.pending.is_none());
}

#[test]
fn the_wait_for_a_publication_ends_after_thirty_seconds_or_when_nothing_waits() {
    let since = Instant::now();
    let until = since + WAIT_LIMIT;
    let later = since + Duration::from_secs(29);
    assert!(wait_goes_on(later, Some(until), true, false));
    assert!(wait_goes_on(later, Some(until), false, true));
    assert!(!wait_goes_on(later, Some(until), false, false));
    assert!(!wait_goes_on(until, Some(until), true, true));
    assert!(wait_goes_on(since, None, true, false), "no wait before");
}

#[tokio::test]
async fn a_stop_drops_a_waiting_play() {
    let (commands, _told) = mpsc::unbounded_channel();
    let mut own: Own<Probe> = Own::new(&tokio::runtime::Handle::current(), commands.downgrade());
    let until = Instant::now() + WAIT_LIMIT;
    own.track = Track::Waiting { until };
    own.pending = Some(Pending::new(sound(1_000.0, 1_000.0, 100), Instant::now()));
    own.stop();
    assert!(own.pending.is_none());
    assert!(!wait_goes_on(
        Instant::now(),
        Some(until),
        own.prepared,
        false
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_play_replaces_the_running_one_in_the_track_and_in_the_ear() {
    let mut bench = Bench::new();
    bench.play(sound(1_000.0, 12_000.0, 3_000));
    assert!(!bench.own().muted());
    let sent = bench.sent(300).await;
    assert!(tone_level(&sent[4_800..], SAMPLE_RATE, 1_000.0) > -20.0);

    bench.play(sound(3_000.0, 12_000.0, 3_000));
    // What the source held of the first play went with the clear.
    bench.cleared(1).await;
    bench.drain();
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
    assert!(!bench.own().muted());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_empties_the_source_and_mutes() {
    let mut bench = Bench::new();
    bench.play(sound(1_000.0, 12_000.0, 3_000));
    let sent = bench.sent(200).await;
    assert!(tone_level(&sent[4_800..], SAMPLE_RATE, 1_000.0) > -20.0);
    bench.own().stop();
    assert!(bench.own().muted());
    assert!(bench.own().play.is_none() && bench.own().pending.is_none());
    bench.cleared(1).await;
    bench.drain();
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
    let number = bench.play(sound(1_000.0, 12_000.0, 25));
    let sent = bench.sent(300).await;
    let first = sent
        .iter()
        .position(|sample| *sample != 0.0)
        .unwrap_or(sent.len());
    let last = sent.iter().rposition(|sample| *sample != 0.0).unwrap_or(0);
    assert!(last > first && last - first < 1_300, "{first} {last}");
    assert_eq!(bench.probed.played().await, number);
    assert!(bench.own().played(number));
    assert!(bench.own().muted());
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
                bench.play(sound(1_000.0, 20_000.0, 2_000));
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

/// The source gets 12 frames of zeros, the sound and the 20 frames of the tail; the own ear
/// gets the sound from the first frame, in the same steps.
#[test]
fn the_source_gets_the_lead_in_and_the_own_ear_the_sound_from_the_first_frame() {
    let samples: Vec<i16> = (1..=3)
        .flat_map(|value| std::iter::repeat_n(value, FRAME_SAMPLES))
        .chain([4; 7])
        .collect();
    let (ear, source): (Vec<_>, Vec<_>) = with_lead_in(&samples).unzip();
    let mut last = [0i16; FRAME_SAMPLES];
    last[..7].fill(4);
    let sound = [
        [1; FRAME_SAMPLES],
        [2; FRAME_SAMPLES],
        [3; FRAME_SAMPLES],
        last,
    ];
    let zeros = |count| vec![[0i16; FRAME_SAMPLES]; count];
    let expected_source = [zeros(12), sound.to_vec(), zeros(20)].concat();
    let expected_ear = [sound.to_vec(), zeros(20), zeros(12)].concat();
    assert_eq!(source, expected_source);
    assert_eq!(ear, expected_ear);
    assert_eq!((LEAD_FRAMES, TAIL_FRAMES), (12, 20));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clip_of_one_frame_reaches_the_own_ear() {
    let mut bench = Bench::new();
    bench.play(sound(1_000.0, 12_000.0, 10));
    let mixed = mix_for(&bench.probed.mixer, 500).await;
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

/// The player empties the source at the start of the new play, after the last frame of the
/// old one, so no frame of the old sound reaches the track after the replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_replacement_the_source_holds_no_frame_of_the_old_sound() {
    let mut bench = Bench::new();
    for round in 0..5usize {
        let (old, new) = if round % 2 == 0 {
            (1_000.0, 3_000.0)
        } else {
            (3_000.0, 1_000.0)
        };
        if round == 0 {
            bench.play(sound(old, 12_000.0, 3_000));
        }
        bench.sent(150).await;
        bench.play(sound(new, 12_000.0, 3_000));
        bench.cleared(round + 1).await;
        bench.drain();
        bench.sent(20).await;
        let sent = bench.sent(300).await;
        let level = tone_level(&sent, SAMPLE_RATE, old);
        assert!(level < -55.0, "round {round}: {level}");
        assert!(tone_level(&sent, SAMPLE_RATE, new) > -20.0);
    }
}

/// The call library starts a full new connection and takes the own publication out to
/// publish it again while the engine still holds the connection as connected.
#[test]
fn a_new_connection_of_the_room_is_no_lost_publication_and_no_first_publication() {
    use Connection::{Connected, Connecting, Reconnecting};
    let (old, new) = (sid("TR_old"), sid("TR_new"));
    let restarting = connection_now(Connected, Some(ConnectionState::Reconnecting));
    assert_eq!(next_step(restarting, true, false, true), Step::Wait);
    // A restart over the first or the second read of the room, or between them.
    assert!(!lost(
        &old,
        ConnectionState::Reconnecting,
        false,
        ConnectionState::Connected,
        &new,
        Connected
    ));
    assert!(!lost(
        &old,
        ConnectionState::Connected,
        false,
        ConnectionState::Reconnecting,
        &old,
        Connected
    ));
    assert!(!lost(
        &old,
        ConnectionState::Connected,
        false,
        ConnectionState::Connected,
        &new,
        Connected
    ));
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
    assert!(lost(
        &old,
        ConnectionState::Connected,
        false,
        ConnectionState::Connected,
        &old,
        held
    ));
    assert_eq!(next_step(held, true, false, true), Step::Publish);
}

#[test]
fn a_lost_publication_is_published_again_only_while_the_connection_holds() {
    use Connection::{Connected, Connecting, Reconnecting};
    let sid = sid("TR_own");
    let read = |present: bool, engine: Connection| {
        lost(
            &sid,
            ConnectionState::Connected,
            present,
            ConnectionState::Connected,
            &sid,
            engine,
        )
    };
    assert!(read(false, Connected));
    assert!(!read(true, Connected));
    // The call library publishes every track again before it is connected again.
    assert!(!read(false, Reconnecting));
    assert!(!read(false, Connecting));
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

/// A gate that opened at an announce through the engine is closed after the lead-in, the
/// length and the margin with no other command: the engine tells itself when the gate is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_gate_is_closed_after_the_lead_in_the_length_and_the_margin() {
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
    assert!(started.elapsed() >= Duration::from_millis(1_220));
    engine.close().await;
}

fn sid(text: &str) -> TrackSid {
    TrackSid::try_from(text.to_owned()).unwrap()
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

/// Commands in a row with no wait between them, while a capture of the first play waits:
/// from the clear of the newest play on, the source and the ear give nothing of an earlier
/// sound.
async fn after_commands_in_a_row(between: impl FnOnce(&mut Bench)) {
    let mut bench = Bench::new();
    let held = bench.probe.hold_next();
    bench.play(sound(1_000.0, 12_000.0, 400));
    assert!(held.reached_within(Duration::from_secs(5)).await);
    between(&mut bench);
    bench.play(sound(3_000.0, 12_000.0, 6_000));
    // While the capture waits the source sends what it was given before the newest play.
    tokio::time::sleep(Duration::from_millis(200)).await;
    bench.drain();
    held.open();
    let sent = bench.sent(1_150).await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn play_play_play_leaves_nothing_of_the_earlier_sounds() {
    after_commands_in_a_row(|bench| {
        bench.play(sound(2_000.0, 12_000.0, 6_000));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn play_stop_play_leaves_nothing_of_the_earlier_sound() {
    after_commands_in_a_row(|bench| bench.own().stop()).await;
}

/// The player is held in the clear of a new play until past the deadline of that play: no
/// frame reaches the source or the ear, and the end of the play is told, so the track is
/// muted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_play_whose_task_waits_past_its_deadline_gives_no_frame() {
    let mut bench = Bench::new();
    bench.play(sound(1_000.0, 12_000.0, 3_000));
    bench
        .probe
        .until("a frame of the first play", |heard| !heard.is_empty())
        .await;
    let latch = bench.probe.hold_next_clear();
    let _opens = Opens(latch.clone());
    let pending = Pending::new(sound(1_000.0, 12_000.0, 10), Instant::now());
    let latest = pending.latest;
    let probed = &mut bench.probed;
    assert!(probed.own.play_asked(pending, Instant::now()));
    assert!(
        probed
            .own
            .start(probed.mixer.add(1.0), Instant::now(), |_| {})
    );
    let number = probed.own.number;
    tokio::time::timeout(Duration::from_secs(5), latch.reached.notified())
        .await
        .unwrap();
    tokio::time::sleep_until(latest + Duration::from_millis(20)).await;
    bench.drain();
    latch.open();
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
    assert_eq!(bench.probed.played().await, number);
}

#[test]
fn a_publication_started_in_the_wait_for_it_ends_with_the_wait() {
    let since = Instant::now();
    let until = since + WAIT_LIMIT;
    assert_eq!(publish_until(since, None), since + PUBLISH_LIMIT);
    let early = since + Duration::from_secs(5);
    assert_eq!(publish_until(early, Some(until)), early + PUBLISH_LIMIT);
    let late = since + Duration::from_millis(29_500);
    assert_eq!(publish_until(late, Some(until)), until);
    assert_eq!(
        publish_until(since + Duration::from_secs(31), Some(until)),
        until,
        "an end that has passed stays"
    );
}

/// An announce longer than the longest sound of the protocol keeps its gate and its timer
/// only for the lead-in, that sound and the margin.
#[tokio::test(start_paused = true)]
async fn an_announce_longer_than_the_protocol_allows_is_cut_to_its_longest_sound() {
    let ann = AccountId::generate();
    let (commands, mut told) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let started = Instant::now();
    state.announce(ann, SoundPlayId::generate(), Duration::from_secs(3_600));
    assert_eq!(
        state.gates.0[&ann].until,
        Some(started + LEAD_IN + LONGEST_SOUND + GATE_MARGIN)
    );
    let Some(Command::Soundboard(Message::GateDue)) = told.recv().await else {
        panic!("another message");
    };
    assert_eq!(started.elapsed(), LEAD_IN + LONGEST_SOUND + GATE_MARGIN);
}

/// The gate of an announce is open until the lead-in, the length and the margin have passed,
/// the length cut to the longest sound, and the timer of its close comes then and closes it.
#[tokio::test(start_paused = true)]
async fn the_timer_of_an_announce_closes_the_gate_after_the_lead_in_the_length_and_the_margin() {
    for (length, kept) in [
        (Duration::from_secs(2), Duration::from_secs(2)),
        (Duration::from_secs(3_600), LONGEST_SOUND),
    ] {
        let ann = AccountId::generate();
        let (commands, mut told) = mpsc::unbounded_channel();
        let mut state = State::new(commands.downgrade());
        let started = Instant::now();
        state.announce(ann, SoundPlayId::generate(), length);
        let after = |millis| started + kept + GATE_MARGIN + Duration::from_millis(millis);
        assert!(state.gates.open(ann, after(119)), "{length:?}");
        assert!(!state.gates.open(ann, after(120)), "{length:?}");
        assert_eq!(state.gates.unclosed(), [ann]);
        let Some(Command::Soundboard(Message::GateDue)) = told.recv().await else {
            panic!("another message");
        };
        assert_eq!(Instant::now(), after(120), "{length:?}");
        state.gate_due();
        assert!(state.gates.unclosed().is_empty(), "{length:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_clear_of_a_newer_order_follows_the_last_frame_of_the_earlier_play() {
    for stop in [false, true] {
        let probe = Probe::new();
        let mut probed = Probed::of(&probe);
        let held = probe.hold_next();
        probed.play(constant(1_000, 2_000));
        assert!(held.reached_within(Duration::from_secs(5)).await);
        let newer = if stop {
            probed.own.stop();
            None
        } else {
            Some(probed.play(constant(2_000, 50)))
        };
        held.open();
        let heard = match newer {
            Some(number) => {
                assert_eq!(probed.played().await, number);
                probe.heard()
            }
            None => {
                probe.until("the clear", |heard| heard.len() >= 2).await;
                tokio::time::sleep(QUIET).await;
                probe.heard()
            }
        };
        assert_eq!(heard[..2], [Heard::Frame(0), Heard::Clear], "{heard:?}");
        let after = &heard[2..];
        if stop {
            assert!(after.is_empty(), "a frame after the stop: {after:?}");
        } else {
            assert!(after.contains(&Heard::Frame(2_000)), "{after:?}");
            assert!(
                after
                    .iter()
                    .all(|heard| matches!(heard, Heard::Frame(2_000 | 0))),
                "{after:?}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_play_past_its_deadline_ends_the_running_play_as_a_stop() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.play(constant(1_000, 5_000));
    probe
        .until("a frame of the running play", |heard| !heard.is_empty())
        .await;
    let now = Instant::now();
    let asked = now.checked_sub(Duration::from_secs(10)).unwrap();
    let own = &mut probed.own;
    assert!(!own.play_asked(Pending::new(constant(2_000, 100), asked), now));
    assert!(own.play.is_none() && own.pending.is_none());
    assert!(own.muted());
    assert!(matches!(own.orders.borrow().job, Job::Stop));
    probe
        .until("the clear", |heard| heard.contains(&Heard::Clear))
        .await;
    tokio::time::sleep(QUIET).await;
    let heard = probe.heard();
    let clear = heard.iter().position(|heard| *heard == Heard::Clear);
    assert_eq!(clear, Some(heard.len() - 1), "{heard:?}");
    assert!(!heard.contains(&Heard::Frame(2_000)));
}

#[tokio::test(start_paused = true)]
async fn a_publication_ends_at_its_time_and_is_not_made_after_it() {
    let now = Instant::now();
    assert_eq!(
        publish_until(now, Some(now + Duration::from_secs(3))),
        now + Duration::from_secs(3),
        "a wait that ends sooner than ten seconds"
    );
    assert_eq!(
        publish_until(now, Some(now + Duration::from_secs(25))),
        now + PUBLISH_LIMIT,
        "a wait that ends later"
    );
    let made = AtomicUsize::new(0);
    let late = publish_by(now, || {
        made.fetch_add(1, Ordering::SeqCst);
        async { Ok::<(), String>(()) }
    })
    .await;
    assert!(late.is_err());
    assert_eq!(made.load(Ordering::SeqCst), 0, "the publication was made");
    let at_end = now + Duration::from_secs(1);
    let same_poll = publish_by(at_end, || async move {
        tokio::time::sleep_until(at_end).await;
        Ok::<(), String>(())
    })
    .await;
    assert!(
        same_poll.is_ok(),
        "an answer in the poll of its end is kept"
    );
    let until = Instant::now() + Duration::from_secs(2);
    let slow = publish_by(until, || async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        Ok::<(), String>(())
    })
    .await;
    assert!(slow.is_err());
    assert_eq!(Instant::now(), until);
}

#[tokio::test(start_paused = true)]
async fn a_capture_that_never_completes_ends_its_play_within_the_capture_limit() {
    let stalled = Probe::new();
    stalled.never_complete();
    let mut probed = Probed::of(&stalled);
    let started = Instant::now();
    let number = probed.play(constant(1_000, 5_000));
    assert_eq!(probed.played().await, number);
    assert!(
        started.elapsed() <= CAPTURE_LIMIT,
        "{:?}",
        started.elapsed()
    );
    assert!(probed.own.played(number));

    let sounding = Probe::new();
    if let Track::Published { source, .. } = &mut probed.own.track {
        *source = sounding.clone();
    }
    let number = probed.play(constant(2_000, 50));
    assert_eq!(probed.played().await, number);
    assert!(sounding.heard().contains(&Heard::Frame(2_000)));
    assert!(probed.own.played(number));

    let pending = Pending::new(constant(3_000, 50), Instant::now());
    let deadline = pending.latest;
    stalled.never_complete();
    if let Track::Published { source, .. } = &mut probed.own.track {
        *source = stalled.clone();
    }
    let own = &mut probed.own;
    assert!(own.play_asked(pending, Instant::now()));
    assert!(own.start(probed.mixer.add(1.0), Instant::now(), |_| {}));
    assert!(!own.overdue(deadline));
    assert!(!own.overdue(deadline + WAIT));
    assert!(own.overdue(deadline + WAIT + Duration::from_millis(1)));
    own.stop();
    assert!(own.muted() && own.play.is_none());
    assert!(matches!(own.orders.borrow().job, Job::Stop));
}

#[tokio::test]
async fn a_thousand_plays_in_a_row_during_a_capture_leave_one_order_one_end_and_arm_one_tick() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let held = probe.hold_next();
    probed.play(constant(-1, 30));
    assert!(held.reached_within(Duration::from_secs(5)).await);
    let mut armed = 0;
    for index in 1..=1_000i16 {
        probed.play(constant(index, 30));
        if probed.own.arm(Instant::now()).is_some() {
            armed += 1;
        }
    }
    assert_eq!(armed, 1, "one tick at a time");
    held.open();
    let last = probed.own.number;
    assert_eq!(probed.played().await, last);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(probed.told.try_recv().is_err(), "a second end was told");
    assert!(probed.own.played(last));
    let heard = probe.heard();
    assert!(heard.contains(&Heard::Frame(1_000)), "{heard:?}");
    assert_eq!(heard[..2], [Heard::Frame(0), Heard::Clear], "{heard:?}");
    assert!(
        heard[2..]
            .iter()
            .all(|heard| matches!(heard, Heard::Frame(1_000 | 0))),
        "{heard:?}"
    );
    probed.own.ticked(Instant::now());
    assert!(
        probed.own.arm(Instant::now()).is_none(),
        "nothing is open after the end"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_is_made_by_a_prepare_or_a_play_only_and_outlives_a_connection() {
    let (commands, _told) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    assert!(state.own.is_none());
    state.end_connection();
    assert!(state.own.is_none());
    let own = state.own_or_new(&tokio::runtime::Handle::current());
    own.prepared = true;
    assert_eq!(own.number, 0);
    state.end_connection();
    let own = state.own.as_ref().unwrap();
    assert_eq!(own.number, 1, "the same player got one stop");
    assert!(!own.prepared);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(own.orders.receiver_count(), 1, "the player runs");

    let person = AccountId::generate();
    let play = SoundPlayId::generate();
    for made in [
        Soundboard::Prepare,
        Soundboard::Play(constant(1, 10), Instant::now()),
    ] {
        let engine = unjoined_engine();
        for command in [
            Soundboard::Stop,
            Soundboard::Listen(constant(1, 10)),
            Soundboard::Volume(0.5),
            Soundboard::MutePerson(person, true),
            Soundboard::Announce {
                person,
                play,
                length: Duration::from_millis(100),
            },
            Soundboard::Ended { person, play },
        ] {
            engine.soundboard(command);
        }
        assert_eq!(engine.soundboard_check().await.unwrap().player, None);
        engine.soundboard(made);
        assert!(engine.soundboard_check().await.unwrap().player.is_some());
        engine.close().await;
    }
}

#[test]
fn the_own_publication_is_the_one_of_the_own_track_object() {
    let entry = |text: &str, name: &str, track: Option<&str>| {
        ((sid(text), name.to_owned()), track.map(str::to_owned))
    };
    let publications = vec![
        entry("TR_microphone", "microphone", Some("microphone-track")),
        entry("TR_other", TRACK_NAME, Some("another-track")),
        entry("TR_detached", TRACK_NAME, None),
        entry("TR_new", TRACK_NAME, Some("own-track")),
    ];
    // The call library published the own track object again under a new identifier.
    assert_eq!(
        ours(publications.clone(), "own-track"),
        Some((sid("TR_new"), TRACK_NAME.to_owned()))
    );
    assert_eq!(ours(publications[..3].to_vec(), "own-track"), None);
}

#[test]
fn a_publication_is_lost_only_when_the_bracketed_read_finds_it_absent() {
    let (old, new) = (sid("TR_old"), sid("TR_new"));
    let states = [
        ConnectionState::Connected,
        ConnectionState::Reconnecting,
        ConnectionState::Disconnected,
    ];
    for before in states {
        for after in states {
            for present in [false, true] {
                for sid_after in [&old, &new] {
                    let found = lost(
                        &old,
                        before,
                        present,
                        after,
                        sid_after,
                        Connection::Connected,
                    );
                    let expected = !present
                        && before == ConnectionState::Connected
                        && after == ConnectionState::Connected
                        && *sid_after == old;
                    assert_eq!(
                        found, expected,
                        "{before:?} {present} {after:?} {sid_after}"
                    );
                }
            }
        }
    }
    for engine in [Connection::Connecting, Connection::Reconnecting] {
        let held = ConnectionState::Connected;
        assert!(!lost(&old, held, false, held, &old, engine));
    }
}

fn unmuted(own: &Own<Probe>) -> &LocalAudioTrack {
    let kept = own.kept.as_ref().unwrap();
    kept.track.unmute();
    &kept.track
}

#[tokio::test]
async fn a_loss_keeps_the_track_object_and_mutes_it() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    unmuted(&probed.own);
    probed.own.lost_publication();
    assert!(matches!(probed.own.track, Track::None));
    let kept = probed.own.kept.as_ref().unwrap();
    assert_eq!(kept.id, id);
    assert_eq!(kept.track.rtc_track().id(), id);
    assert!(kept.track.is_muted());
}

#[tokio::test]
async fn the_end_of_a_connection_drops_the_kept_track_object_and_calls_nothing_on_it() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let track = unmuted(&probed.own).clone();
    probed.own.reset();
    assert!(probed.own.kept.is_none());
    assert!(!track.is_muted());
}

#[tokio::test]
async fn a_kept_track_object_in_the_map_is_taken_with_no_request() {
    assert_eq!(object_step(true, true), Object::Take);
    assert_eq!(object_step(true, false), Object::Again);
    assert_eq!(object_step(false, false), Object::First);
    assert_eq!(object_step(false, true), Object::First);
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    probed.own.lost_publication();
    probed.own.prepared = true;
    let attempt = probed.own.attempt;
    probed.own.take_kept();
    assert_eq!(probed.own.track_id(), Some(id.as_str()));
    assert!(!probed.own.prepared);
    assert_eq!(probed.own.attempt, attempt);
}

#[tokio::test]
async fn the_request_after_a_loss_carries_the_kept_track_object_muted() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    unmuted(&probed.own);
    probed.own.lost_publication();
    probed.own.kept.as_ref().unwrap().track.unmute();
    let (_, track) = probed
        .own
        .object(|| panic!("a second track object was made"));
    assert_eq!(track.rtc_track().id(), id);
    assert!(track.is_muted());
}

#[tokio::test]
async fn an_error_after_a_loss_keeps_the_track_object() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    probed.own.lost_publication();
    let kept = probed.own.kept.as_ref().unwrap();
    probed.own.track = Track::Publishing {
        attempt: 1,
        track: kept.track.clone(),
        source: kept.source.clone(),
        until: later(Instant::now(), PUBLISH_LIMIT),
    };
    probed.own.end_wait();
    assert_eq!(
        probed.own.kept.as_ref().map(|kept| kept.id.as_str()),
        Some(id.as_str())
    );
}

#[tokio::test]
async fn before_the_first_answer_every_attempt_has_a_track_object_of_its_own() {
    let (commands, _told) = mpsc::unbounded_channel();
    let mut own: Own<Probe> = Own::new(&tokio::runtime::Handle::current(), commands.downgrade());
    let make = || {
        let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
        let track = own_track(&native);
        (Probe::over(native), track)
    };
    let (source, first) = own.object(make);
    let (_, second) = own.object(make);
    assert_ne!(first.rtc_track().id(), second.rtc_track().id());
    own.track = Track::Publishing {
        attempt: 1,
        track: first.clone(),
        source: source.clone(),
        until: later(Instant::now(), PUBLISH_LIMIT),
    };
    own.keep();
    assert!(
        own.kept.is_none(),
        "an attempt without an answer is not kept"
    );
    let id = first.rtc_track().id();
    own.track = Track::Published {
        track: first,
        source,
        id: id.clone(),
    };
    own.keep();
    let (source, track) = own.object(make);
    own.track = Track::Published {
        id: track.rtc_track().id(),
        track,
        source,
    };
    own.keep();
    assert_eq!(
        own.kept.as_ref().map(|kept| kept.id.as_str()),
        Some(id.as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_track_is_unmuted_before_the_first_frame_of_a_play_after_a_muted_end() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let number = probed.play(constant(1_000, 10));
    assert_eq!(probed.played().await, number);
    assert!(probed.own.played(number));
    assert!(probed.own.muted());
    let now = Instant::now();
    assert!(
        probed
            .own
            .play_asked(Pending::new(constant(2_000, 10), now), now)
    );
    let record = probe.record.clone();
    assert!(probed.own.start(probed.mixer.add(1.0), now, |own| {
        assert!(!own.muted());
        std::thread::sleep(Duration::from_millis(50));
        record.heard.lock().unwrap().push(Heard::Unmute);
    }));
    probe
        .until("a frame of the second play", |heard| {
            heard.contains(&Heard::Frame(2_000))
        })
        .await;
    let heard = probe.heard();
    let unmute = heard.iter().position(|heard| *heard == Heard::Unmute);
    let first = heard.iter().position(|heard| *heard == Heard::Frame(2_000));
    assert!(unmute < first, "{heard:?}");
}

#[tokio::test(start_paused = true)]
async fn a_play_on_the_same_source_waits_for_the_completion_of_a_capture_that_timed_out() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let held = probe.hold_next_completion();
    let first = probed.play(constant(1_000, 2_000));
    assert!(held.reached_within(Duration::from_secs(5)).await);
    assert_eq!(probed.played().await, first);
    assert!(probed.own.played(first));
    let second = probed.play(constant(2_000, 50));
    tokio::time::sleep(Duration::from_millis(300)).await;
    probe.complete();
    assert_eq!(probed.played().await, second);
    let heard = probe.heard();
    assert!(!heard.contains(&Heard::Refused), "{heard:?}");
    let completed = heard.iter().position(|heard| *heard == Heard::Completed);
    let given = heard.iter().position(|heard| *heard == Heard::Frame(2_000));
    assert!(completed.is_some() && completed < given, "{heard:?}");
}

#[tokio::test(start_paused = true)]
async fn a_play_whose_source_never_frees_its_slot_ends_as_a_stall_with_nothing_in_the_ear() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let held = probe.hold_next_completion();
    let first = probed.play(constant(1_000, 2_000));
    assert!(held.reached_within(Duration::from_secs(5)).await);
    assert_eq!(probed.played().await, first);
    assert!(probed.own.played(first));
    let started = Instant::now();
    let second = probed.play(constant(2_000, 3_000));
    assert_eq!(probed.played().await, second);
    assert!(
        started.elapsed() <= CAPTURE_LIMIT,
        "{:?}",
        started.elapsed()
    );
    let heard = probe.heard();
    assert!(!heard.contains(&Heard::Frame(2_000)), "{heard:?}");
    assert!(!heard.contains(&Heard::Refused), "{heard:?}");
    assert_eq!(heard.last(), Some(&Heard::Clear), "{heard:?}");
    let mut ear = Vec::new();
    for _ in 0..10 {
        let mut block = [0i16; BLOCK_SAMPLES];
        probed.mixer.mix(&mut block);
        ear.extend(block);
    }
    assert!(
        ear.iter().all(|sample| *sample == 0),
        "a frame reached the ear"
    );
    assert!(probed.own.played(second));
}

#[tokio::test]
async fn a_late_tick_does_not_move_the_ticks_after_it() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.play(constant(1_000, 3_000));
    let now = Instant::now();
    let first = probed.own.arm(now).unwrap();
    assert_eq!(first, now + WAIT);
    assert_eq!(probed.own.arm(now), None, "one tick at a time");
    probed.own.ticked(first);
    let late = first + Duration::from_millis(30);
    assert_eq!(probed.own.arm(late), Some(first + WAIT));
    probed.own.ticked(first + WAIT);
    let very_late = first + WAIT * 3;
    assert_eq!(probed.own.arm(very_late), Some(very_late));
    probed.own.ticked(very_late);
    probed.own.stop();
    assert_eq!(probed.own.arm(very_late), None, "nothing is open");
    probed.play(constant(1_000, 3_000));
    let again = very_late + Duration::from_secs(5);
    assert_eq!(
        probed.own.arm(again),
        Some(again + WAIT),
        "a new run of ticks"
    );
}

#[tokio::test(start_paused = true)]
async fn the_tick_of_the_actor_ends_a_play_whose_end_never_comes() {
    let engine = unjoined_engine();
    let deadline = Instant::now() + Duration::from_millis(500);
    let ear = engine.soundboard_unended(deadline).await.unwrap();
    assert!(ear.upgrade().is_some());
    let check = engine.soundboard_check().await.unwrap();
    assert!(check.playing);
    let number = check.player.unwrap();
    let poll = Duration::from_millis(5);
    loop {
        let check = engine.soundboard_check().await.unwrap();
        let seen = Instant::now();
        if !check.playing {
            assert_eq!(check.player, Some(number + 1), "a stop order");
            assert!(seen > deadline + WAIT, "{:?}", seen - deadline);
            assert!(
                seen <= deadline + WAIT * 2 + poll,
                "the stop was seen {:?} after the deadline",
                seen - deadline
            );
            break;
        }
        assert!(seen <= deadline + WAIT * 2, "the tick did not end the play");
        tokio::time::sleep(poll).await;
    }
    assert!(ear.upgrade().is_none(), "the ear was dropped");
    engine.close().await;
}

#[tokio::test]
async fn no_mute_state_is_given_after_the_end_of_its_retries() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let now = Instant::now();
    let until = now + MUTE_LIMIT;
    probed.own.mute_until = Some(until);
    let mut given = 0;
    probed.own.retry_mute(now, |_| {
        given += 1;
        false
    });
    assert_eq!(given, 1);
    assert_eq!(probed.own.mute_until, Some(until));
    probed.own.retry_mute(until, |_| {
        given += 1;
        false
    });
    assert_eq!(given, 1, "a mute state was given after the end");
    assert_eq!(probed.own.mute_until, None);
}

#[tokio::test]
async fn a_prepare_during_an_attempt_is_answered_by_its_success() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let own = &mut probed.own;
    let Track::Published { track, source, .. } = std::mem::replace(&mut own.track, Track::None)
    else {
        panic!("published");
    };
    own.prepared = true;
    own.attempt += 1;
    own.track = Track::Publishing {
        attempt: own.attempt,
        track,
        source,
        until: later(Instant::now(), PUBLISH_LIMIT),
    };
    own.prepared = false;
    own.prepared = true;
    own.answered();
    assert!(own.published());
    own.lost_publication();
    let asked = Instant::now();
    assert!(own.play_asked(Pending::new(constant(1_000, 10), asked), asked));
    let until = asked + WAIT_LIMIT;
    let expired = asked + GATE_MARGIN + Duration::from_millis(100);
    own.drop_spent(expired);
    assert!(
        !wait_goes_on(expired, Some(until), own.prepared, own.pending.is_some()),
        "a new publication for a prepare that was answered"
    );
}

#[tokio::test]
async fn an_attempt_read_at_the_end_of_its_wait_makes_no_source_and_no_track() {
    let (commands, _told) = mpsc::unbounded_channel();
    let mut own: Own<Probe> = Own::new(&tokio::runtime::Handle::current(), commands.downgrade());
    let until = Instant::now() + WAIT_LIMIT;
    own.track = Track::Waiting { until };
    own.prepared = true;
    let made = own.attempt_by(until, until, || panic!("a source was made"));
    assert!(made.is_none());
    assert_eq!(own.attempt, 0);
    assert!(matches!(own.track, Track::None));
    let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    own.prepared = true;
    let before = until - Duration::from_millis(1);
    let made = own.attempt_by(until, before, || {
        let track = own_track(&native);
        (Probe::over(native.clone()), track)
    });
    assert_eq!(made.map(|(attempt, _)| attempt), Some(1));
    assert!(matches!(own.track, Track::Publishing { attempt: 1, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_the_end_of_a_play_only_its_owner_holds_the_clip() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let clip = constant(1_000, 30);
    let number = probed.play(clip.clone());
    assert_eq!(probed.played().await, number);
    assert!(probed.own.played(number));
    let started = Instant::now();
    while Arc::strong_count(&clip) != 1 {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{} holders of the clip",
            Arc::strong_count(&clip)
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let heard = probe.heard();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(probe.heard(), heard, "the player acted after the end");
}

/// A play of this clip whose deadline is `deadline`, started now.
fn play_until(probed: &mut Probed, clip: Arc<[i16]>, deadline: Instant) -> u64 {
    let now = Instant::now();
    let pending = Pending::new(
        clip.clone(),
        deadline - (sound_length(clip.len()) + GATE_MARGIN),
    );
    assert_eq!(pending.latest, deadline);
    assert!(probed.own.play_asked(pending, now));
    assert!(probed.own.start(probed.mixer.add(1.0), now, |_| {}));
    probed.own.number
}

#[tokio::test(start_paused = true)]
async fn no_capture_starts_at_the_deadline_of_its_play() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let number = play_until(&mut probed, constant(1_000, 10), Instant::now());
    assert_eq!(probed.played().await, number);
    assert_eq!(probe.record.started.load(Ordering::SeqCst), 0);
    assert!(
        !probe
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Frame(_))),
        "{:?}",
        probe.heard()
    );

    // The deadline comes while the player waits for the completion of an earlier capture on
    // the same source, which comes at the same time: the first frame of the play is checked
    // at the deadline itself, right before its capture.
    let started = Instant::now();
    probe.complete_at(started + CAPTURE_LIMIT + Duration::from_millis(500));
    let first = play_until(
        &mut probed,
        constant(2_000, 2_000),
        started + Duration::from_secs(5),
    );
    assert_eq!(probed.played().await, first);
    assert_eq!(Instant::now(), started + CAPTURE_LIMIT);
    assert!(probed.own.played(first));
    let deadline = started + CAPTURE_LIMIT + Duration::from_millis(500);
    let second = play_until(&mut probed, constant(3_000, 10), deadline);
    assert_eq!(probed.played().await, second);
    assert_eq!(Instant::now(), deadline);
    assert_eq!(probe.record.started.load(Ordering::SeqCst), 1);
    assert!(
        !probe.heard().contains(&Heard::Frame(3_000)),
        "{:?}",
        probe.heard()
    );
}

#[tokio::test]
async fn a_deadline_that_passes_before_the_first_poll_of_a_capture_gives_no_capture() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let deadline = Instant::now() + Duration::from_millis(200);
    let number = play_until(&mut probed, constant(1_000, 10), deadline);
    // The order that the player reads is the first clone, the source that it keeps for its
    // clear the second: that one takes past the deadline after the guard of the frame.
    probe.slow_clone(2, Duration::from_millis(400));
    assert_eq!(probed.played().await, number);
    assert!(Instant::now() > deadline);
    assert!(probe.record.slow_clone.lock().unwrap().is_none());
    assert_eq!(probe.record.started.load(Ordering::SeqCst), 0);
    assert!(
        !probe
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Frame(_))),
        "{:?}",
        probe.heard()
    );
}

/// A play whose capture timed out, with its completion held: the player keeps the capture and
/// its source.
async fn timed_out(probe: &Probe) -> (Probed, Arc<Gate>) {
    let mut probed = Probed::of(probe);
    let held = probe.hold_next_completion();
    let number = probed.play(constant(1_000, 2_000));
    assert!(held.reached_within(Duration::from_secs(5)).await);
    assert_eq!(probed.played().await, number);
    assert!(probed.own.played(number));
    (probed, held)
}

async fn holders_until(record: &Arc<Record>, count: usize) {
    let started = Instant::now();
    while Arc::strong_count(record) != count {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{} holders of the source",
            Arc::strong_count(record)
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_end_of_a_connection_releases_a_source_whose_capture_timed_out() {
    let probe = Probe::new();
    let (mut probed, _held) = timed_out(&probe).await;
    probed.own.reset();
    probe.complete();
    let record = Arc::downgrade(&probe.record);
    drop(probe);
    let started = Instant::now();
    while record.upgrade().is_some() {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{} holders of the source",
            record.strong_count()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        probed.own.number, 2,
        "no other order than the stop of the reset"
    );
}

#[tokio::test(start_paused = true)]
async fn the_end_of_a_connection_releases_a_source_whose_completion_never_comes() {
    let probe = Probe::new();
    let (mut probed, _held) = timed_out(&probe).await;
    probed.own.reset();
    let record = Arc::downgrade(&probe.record);
    drop(probe);
    let started = Instant::now();
    while record.upgrade().is_some() {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{} holders of the source",
            record.strong_count()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_player_drops_a_capture_whose_completion_came() {
    let probe = Probe::new();
    let (probed, _held) = timed_out(&probe).await;
    // The test and the published track.
    let others = 2;
    assert!(Arc::strong_count(&probe.record) > others);
    probe.complete();
    holders_until(&probe.record, others).await;
    assert!(probed.own.published());
}

/// The places of the one sample of a test frame that is not 0: the first, one in the middle
/// and the last, so that a quiet rule that reads only some samples fails.
const PLACES: [usize; 3] = [0, BLOCK_SAMPLES / 2 + 1, BLOCK_SAMPLES - 1];

/// A received frame of 10 ms, stereo, whose only sample that is not 0 is `value`, at `place`.
fn frame_at(value: i16, place: usize) -> Vec<i16> {
    let mut frame = vec![0; BLOCK_SAMPLES];
    frame[place] = value;
    frame
}

#[test]
fn a_frame_is_quiet_when_no_sample_is_above_sixteen() {
    for place in PLACES {
        for value in [0, 16, -16] {
            assert!(quiet(&frame_at(value, place)), "{value} at {place}");
        }
        for value in [17, -17, i16::MAX, i16::MIN] {
            assert!(!quiet(&frame_at(value, place)), "{value} at {place}");
        }
    }
}

/// A hold that receives a frame every 10 ms, each with its one sample at a place, under the
/// grant that the test sets.
struct Fixture {
    hold: SoundHold,
    now: Instant,
    place: usize,
    number: u32,
    phase: Phase,
}

impl Fixture {
    fn at(place: usize) -> Self {
        Self {
            hold: SoundHold::default(),
            now: Instant::now(),
            place,
            number: 0,
            phase: Phase::Closed,
        }
    }

    fn new() -> Self {
        Self::at(0)
    }

    /// The value that the hold gives the source for a received frame of `value`, after the
    /// check that the given frame has the length of a received one and no other sample.
    fn give(&mut self, value: i16) -> i16 {
        self.now += Duration::from_millis(10);
        let out = self.hold.next(
            frame_at(value, self.place),
            self.number,
            self.phase,
            self.now,
        );
        assert_eq!(out.len(), BLOCK_SAMPLES);
        assert!(
            out.iter()
                .enumerate()
                .all(|(index, sample)| index == self.place || *sample == 0),
            "{value}"
        );
        out[self.place]
    }

    fn gives(&mut self, values: impl IntoIterator<Item = i16>) -> Vec<i16> {
        values.into_iter().map(|value| self.give(value)).collect()
    }

    /// A new grant in this phase.
    fn grant(&mut self, phase: Phase) {
        self.number = self.number.wrapping_add(1);
        self.phase = phase;
    }

    fn held(&self) -> Vec<(i16, bool)> {
        self.hold
            .frames
            .iter()
            .map(|stored| (stored.frame[self.place], stored.granted))
            .collect()
    }
}

fn waiting(values: &[i16]) -> Vec<(i16, bool)> {
    values.iter().map(|value| (*value, false)).collect()
}

#[test]
fn each_rule_of_the_hold_reads_every_sample() {
    for place in PLACES {
        // Closed, empty, quiet: the received frame, nothing stored.
        let mut hold = Fixture::at(place);
        assert_eq!(hold.give(16), 16);
        assert_eq!(hold.give(-9), -9);
        assert!(hold.held().is_empty());
        // Closed, empty, not quiet: stored, a quiet frame given.
        assert_eq!(hold.give(100), 0);
        assert_eq!(hold.held(), waiting(&[100]));
        // Closed, waiting: stored, a quiet frame given.
        assert_eq!(hold.give(5), 0);
        assert_eq!(hold.give(101), 0);
        assert_eq!(hold.held(), waiting(&[100, 5, 101]));
        // A grant: every waiting frame is granted, and the oldest is given.
        hold.grant(Phase::Running);
        assert_eq!(hold.give(3), 100);
        assert_eq!(hold.give(102), 5);
        assert_eq!(hold.held(), [(101, true), (3, true), (102, true)]);
        // Closed: the granted frames leave; a quiet frame is not stored before a loud one.
        hold.phase = Phase::Closed;
        assert_eq!(hold.give(4), 4, "{place}");
        assert!(hold.held().is_empty());
        // Running, empty: the received frame, nothing stored.
        let mut hold = Fixture::at(place);
        hold.grant(Phase::Running);
        assert_eq!(hold.give(200), 200);
        assert_eq!(hold.give(0), 0);
        assert!(hold.held().is_empty());
    }
}

/// The changes of the grant that the engine makes: a new number with any phase that passes,
/// the change from running to ending, and the close.
fn next_grant(hold: &mut Fixture, roll: u64) {
    match roll % 13 {
        0 | 1 => hold.grant(if roll.is_multiple_of(2) {
            Phase::Running
        } else {
            Phase::Ending
        }),
        2 if hold.phase == Phase::Running => hold.phase = Phase::Ending,
        3 => hold.phase = Phase::Closed,
        _ => {}
    }
    if hold.phase == Phase::Closed && roll % 13 == 4 {
        hold.grant(Phase::Running);
    }
}

#[test]
fn one_frame_leaves_for_each_frame_that_arrives_in_any_order_of_phases() {
    let mut hold = Fixture::new();
    let mut seed = 0x2545_f491_u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut next_sound = 100i16;
    let mut last_out = 0i16;
    for _ in 0..25_000 {
        let roll = random();
        next_grant(&mut hold, roll >> 8);
        let value = if roll % 5 < 2 {
            0
        } else {
            next_sound += 1;
            next_sound
        };
        if roll % 997 == 0 {
            hold.now += Duration::from_millis(roll % 700);
        }
        let out = hold.give(value);
        if out != 0 {
            assert!(
                out > last_out,
                "{out} after {last_out}: in order, each once"
            );
            last_out = out;
        }
        assert!(hold.hold.frames.len() <= HOLD_FRAMES);
        let granted = hold
            .held()
            .iter()
            .take_while(|(_, granted)| *granted)
            .count();
        assert!(hold.held()[granted..].iter().all(|(_, granted)| !granted));
    }
}

#[test]
fn after_a_grant_the_frames_leave_in_order_and_the_queue_keeps_its_length() {
    let mut hold = Fixture::new();
    assert_eq!(hold.gives([0; 5]), [0; 5]);
    assert_eq!(hold.gives(100..130), [0; 30]);
    hold.grant(Phase::Running);
    let out: Vec<i16> = (200..260)
        .map(|value| {
            let out = hold.give(value);
            assert_eq!(hold.hold.frames.len(), 30);
            out
        })
        .collect();
    let expected: Vec<i16> = (100..130).chain(200..230).collect();
    assert_eq!(out, expected);
}

#[test]
fn the_fifty_first_frame_drops_the_oldest_and_then_the_quiet_frames_at_the_front() {
    let mut hold = Fixture::new();
    assert_eq!(hold.give(1_000), 0);
    hold.gives([0; 3]);
    hold.gives(1_001..1_047);
    assert_eq!(hold.hold.frames.len(), HOLD_FRAMES);
    assert_eq!(hold.give(2_000), 0);
    let expected: Vec<i16> = (1_001..1_047).chain([2_000]).collect();
    assert_eq!(hold.held(), waiting(&expected));
    // A hold of quiet frames only empties itself.
    let mut hold = Fixture::new();
    assert_eq!(hold.give(500), 0);
    hold.gives([0; HOLD_FRAMES]);
    assert!(hold.held().is_empty());
    assert_eq!(hold.give(7), 7);
}

/// F4: a frame waits at most 500 ms by the time at which it was received, also when no frame
/// came in between.
#[test]
fn a_waiting_frame_received_more_than_500_ms_before_is_not_released() {
    let mut hold = Fixture::new();
    assert_eq!(hold.give(1_000), 0);
    hold.now += Duration::from_millis(490);
    hold.grant(Phase::Running);
    assert_eq!(hold.give(2_000), 1_000, "500 ms old: released");

    let mut hold = Fixture::new();
    assert_eq!(hold.give(1_000), 0);
    hold.now += Duration::from_millis(650);
    hold.grant(Phase::Running);
    assert_eq!(hold.give(2_000), 2_000, "650 ms old: gone");
    assert!(hold.held().is_empty());
}

#[test]
fn waiting_frames_before_a_boundary_are_not_released_with_the_burst_after_it() {
    let mut hold = Fixture::new();
    hold.gives(1_000..1_010);
    hold.gives([0; BOUNDARY_FRAMES]);
    hold.gives(2_000..2_010);
    assert_eq!(hold.held(), waiting(&(2_000..2_010).collect::<Vec<i16>>()));
    hold.grant(Phase::Running);
    let out = hold.gives(3_000..3_020);
    let expected: Vec<i16> = (2_000..2_010).chain(3_000..3_010).collect();
    assert_eq!(out, expected);
}

#[test]
fn a_pause_of_seven_quiet_frames_is_no_boundary() {
    let mut hold = Fixture::new();
    hold.gives(1_000..1_010);
    hold.gives([0; BOUNDARY_FRAMES - 1]);
    hold.gives(2_000..2_010);
    hold.grant(Phase::Running);
    let out = hold.gives(3_000..3_030);
    let expected: Vec<i16> = (1_000..1_010)
        .chain([0; BOUNDARY_FRAMES - 1])
        .chain(2_000..2_010)
        .chain(3_000..3_003)
        .collect();
    assert_eq!(out, expected);
    // After the end event too.
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    hold.gives(1_000..1_010);
    hold.phase = Phase::Ending;
    hold.gives([0; BOUNDARY_FRAMES - 1]);
    assert_eq!(hold.gives(2_000..2_010), values(2_000..2_010));
}

#[test]
fn after_an_end_event_and_a_boundary_a_new_burst_waits_for_its_grant_and_leaves_whole() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    assert_eq!(hold.gives(100..110), values(100..110));
    hold.phase = Phase::Ending;
    hold.gives([0; BOUNDARY_FRAMES]);
    assert_eq!(hold.gives(200..210), [0; 10]);
    assert_eq!(hold.gives([0; 3]), [0; 3]);
    hold.grant(Phase::Running);
    let out = hold.gives(300..320);
    let expected: Vec<i16> = (200..210).chain([0; 3]).chain(300..307).collect();
    assert_eq!(out, expected);
}

#[test]
fn a_pause_of_eight_quiet_frames_before_the_end_event_closes_nothing() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    assert_eq!(hold.gives(100..110), values(100..110));
    hold.gives([0; BOUNDARY_FRAMES]);
    assert_eq!(hold.gives(200..210), values(200..210));
    hold.phase = Phase::Ending;
    assert_eq!(hold.gives(300..310), values(300..310));
}

#[test]
fn ending_without_a_quiet_run_passes_until_the_close() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    hold.gives(100..110);
    hold.phase = Phase::Ending;
    assert_eq!(hold.gives(200..300), values(200..300));
    hold.phase = Phase::Closed;
    assert_eq!(hold.give(300), 0);
}

#[test]
fn ending_with_nothing_heard_passes_one_burst_and_then_closes() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Ending);
    assert_eq!(hold.gives([0; 20]), [0; 20]);
    assert_eq!(hold.gives(100..110), values(100..110));
    hold.gives([0; BOUNDARY_FRAMES]);
    assert_eq!(hold.gives(200..210), [0; 10]);
    assert_eq!(hold.held(), waiting(&values(200..210)));
}

/// After the boundary the delayed rest of the sound leaves one frame for each received frame,
/// and then the hold is empty: the delay is back to zero.
#[test]
fn after_the_boundary_the_delayed_frames_leave_in_order_and_the_hold_is_then_empty() {
    let mut hold = Fixture::new();
    hold.gives(100..120);
    hold.grant(Phase::Running);
    assert_eq!(hold.gives(200..220), values(100..120));
    hold.phase = Phase::Ending;
    let out = hold.gives([0; 40]);
    let expected: Vec<i16> = (200..220).chain([0; 20]).collect();
    assert_eq!(out, expected);
    assert!(hold.held().is_empty());
    assert!(hold.hold.over);
    assert_eq!(hold.give(300), 0, "the next sound waits");
}

#[test]
fn the_close_removes_the_granted_frames() {
    let mut hold = Fixture::new();
    hold.gives(100..110);
    hold.grant(Phase::Running);
    assert_eq!(hold.give(200), 100);
    assert_eq!(hold.held().len(), 10);
    hold.phase = Phase::Closed;
    assert_eq!(hold.give(0), 0);
    assert!(hold.held().is_empty());
    assert_eq!(hold.give(300), 0);
    assert_eq!(hold.held(), waiting(&[300]));
}

/// F3: a close and a new grant that both fall between two reads of the task are seen by the
/// number: the frames that wait are released before the frames that come after.
#[test]
fn a_close_and_a_new_grant_between_two_reads_release_the_frames_that_wait() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    hold.gives(100..110);
    hold.phase = Phase::Ending;
    hold.gives([0; BOUNDARY_FRAMES]);
    assert_eq!(hold.gives(200..210), [0; 10]);
    // Closed and then running under a new grant, unseen.
    hold.grant(Phase::Running);
    let out = hold.gives(300..320);
    let expected: Vec<i16> = (200..210).chain(300..310).collect();
    assert_eq!(out, expected);
}

/// Rule E: a sound that waits with no grant leaves the hold at the 8th quiet frame after it,
/// so the grant of the next sound does not release it.
#[test]
fn a_full_quiet_run_removes_a_waiting_sound_before_the_grant_of_the_next() {
    let mut hold = Fixture::new();
    assert_eq!(hold.give(1_000), 0);
    assert_eq!(hold.gives([0; BOUNDARY_FRAMES]), [0; BOUNDARY_FRAMES]);
    hold.grant(Phase::Running);
    let out = hold.gives((2_000..2_010).chain([0; 10]));
    let expected: Vec<i16> = (2_000..2_010).chain([0; 10]).collect();
    assert_eq!(out, expected);
    assert!(hold.held().is_empty());
}

/// Rule E is judged before the grant: a grant first seen at the 8th quiet frame after a sound
/// grants nothing of it, one first seen at the 7th grants all of it, in order.
#[test]
fn a_grant_seen_at_the_eighth_quiet_frame_grants_nothing_before_it_and_at_the_seventh_all() {
    let mut hold = Fixture::new();
    hold.gives(1_000..1_005);
    hold.gives([0; BOUNDARY_FRAMES - 1]);
    hold.grant(Phase::Running);
    assert_eq!(hold.gives([0; 20]), [0; 20], "seen at the 8th");
    assert!(hold.held().is_empty());

    let mut hold = Fixture::new();
    hold.gives(1_000..1_005);
    hold.gives([0; BOUNDARY_FRAMES - 2]);
    hold.grant(Phase::Running);
    let expected: Vec<i16> = (1_000..1_005).chain([0; 15]).collect();
    assert_eq!(hold.gives([0; 20]), expected, "seen at the 7th");
}

/// The limit of a running grant under which no frame that is not quiet came: after its end
/// event and a full quiet run, the next burst passes, and the grant ends at the first boundary
/// after it.
#[test]
fn an_ending_grant_with_nothing_heard_passes_the_next_burst_up_to_the_boundary_after_it() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    assert_eq!(hold.gives([0; 5]), [0; 5]);
    hold.phase = Phase::Ending;
    assert_eq!(hold.gives([0; BOUNDARY_FRAMES]), [0; BOUNDARY_FRAMES]);
    assert_eq!(hold.gives(2_000..2_010), values(2_000..2_010));
    assert_eq!(hold.gives([0; BOUNDARY_FRAMES]), [0; BOUNDARY_FRAMES]);
    assert!(hold.hold.over);
    assert_eq!(hold.gives(3_000..3_010), [0; 10]);
    assert_eq!(hold.held(), waiting(&values(3_000..3_010)));
}

/// A new grant number removes no granted frame: with no close read between, the granted frames
/// of the sound before play first, in order, then the new sound; with a close read between,
/// only the new sound.
#[test]
fn a_new_grant_keeps_the_granted_frames_in_front_unless_a_close_was_read() {
    for closed in [false, true] {
        let mut hold = Fixture::new();
        hold.gives(1_000..1_010);
        hold.grant(Phase::Running);
        assert_eq!(hold.gives(1_010..1_013), values(1_000..1_003));
        if closed {
            hold.phase = Phase::Closed;
            assert_eq!(hold.give(0), 0);
            assert!(hold.held().is_empty());
        }
        hold.grant(Phase::Running);
        let out = hold.gives(2_000..2_020);
        let expected: Vec<i16> = if closed {
            values(2_000..2_020)
        } else {
            (1_003..1_013).chain(2_000..2_010).collect()
        };
        assert_eq!(out, expected, "closed {closed}");
    }
}

/// The limit of a pause inside a sound: a stop whose end event the listener handles while it
/// receives a pause of 80 ms: the part that the player sent after the pause is not heard.
#[test]
fn the_part_after_a_pause_in_which_the_end_event_comes_is_not_heard() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    assert_eq!(hold.gives(1_000..1_010), values(1_000..1_010));
    assert_eq!(hold.gives([0; 3]), [0; 3]);
    hold.phase = Phase::Ending;
    assert_eq!(
        hold.gives([0; BOUNDARY_FRAMES - 3]),
        [0; BOUNDARY_FRAMES - 3]
    );
    assert_eq!(hold.gives(2_000..2_010), [0; 10]);
    hold.phase = Phase::Closed;
    assert_eq!(hold.gives([0; 20]), [0; 20]);
    assert!(hold.held().is_empty());
}

/// Rule 3 looks one frame back: a full quiet run received while running, the end event at its
/// end, and a first frame in ending that is the onset of the next sound: that sound waits.
#[test]
fn an_end_event_at_the_end_of_a_quiet_run_holds_the_onset_that_follows() {
    let mut hold = Fixture::new();
    hold.grant(Phase::Running);
    assert_eq!(hold.gives(1_000..1_010), values(1_000..1_010));
    assert_eq!(hold.gives([0; BOUNDARY_FRAMES]), [0; BOUNDARY_FRAMES]);
    hold.phase = Phase::Ending;
    assert_eq!(hold.gives(2_000..2_010), [0; 10]);
    assert_eq!(hold.held(), waiting(&values(2_000..2_010)));
}

#[test]
fn the_grant_number_rises_at_each_change_to_passing_and_at_each_new_play() {
    let now = Instant::now();
    let mut grant = Granting::new(now);
    let until = now + Duration::from_secs(5);
    let (first, second) = (SoundPlayId::generate(), SoundPlayId::generate());
    assert_eq!(grant.shared.get(now), (0, Phase::Closed));
    grant.set(Some((first, false, until)));
    assert_eq!(grant.shared.get(now), (1, Phase::Running));
    grant.set(Some((first, true, until)));
    assert_eq!(grant.shared.get(now), (1, Phase::Ending));
    grant.set(Some((second, false, until)));
    assert_eq!(grant.shared.get(now), (2, Phase::Running));
    grant.set(None);
    assert_eq!(grant.shared.get(now), (2, Phase::Closed));
    grant.set(Some((second, false, until)));
    assert_eq!(grant.shared.get(now), (3, Phase::Running));
}

/// F5: the task reads the grant as closed from the close of the gate on, before the engine
/// handles the close.
#[test]
fn the_task_reads_the_grant_as_closed_from_the_close_of_the_gate() {
    let now = Instant::now();
    let mut grant = Granting::new(now);
    let until = now + Duration::from_micros(100_500);
    grant.set(Some((SoundPlayId::generate(), true, until)));
    assert_eq!(
        grant.shared.get(now + Duration::from_millis(100)),
        (1, Phase::Ending)
    );
    assert_eq!(
        grant.shared.get(now + Duration::from_millis(101)),
        (1, Phase::Closed),
        "within a millisecond after the close"
    );
    let far = now + Duration::from_secs(60 * 60 * 24 * 30);
    grant.set(Some((SoundPlayId::generate(), false, far)));
    assert_eq!(
        grant.shared.get(far),
        (2, Phase::Running),
        "beyond the value"
    );
}

/// The close of a gate counts the lead-in of the sender: a 2 s sound announced at 0 s whose
/// lead-in is received from 1.0 s on, with its last frame at 3.11 s, is heard whole; a frame
/// received after the close at 3.12 s is not heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_close_of_an_announce_counts_the_lead_in_of_the_sender() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener
        .state
        .announce(ann, SoundPlayId::generate(), Duration::from_secs(2));
    let close = listener.state.gates.0[&ann].until.unwrap();
    assert!(close < listener.start + Duration::from_millis(3_200));
    let before = listener.step(&fed, [0; 99 + LEAD_FRAMES]).await;
    assert!(before.iter().all(|value| *value == 0));
    let sound = listener.step(&fed, values(1_000..1_200)).await;
    let after = listener.step(&fed, [0, 0, 0, 0, 0, 0, 0, 0, 0]).await;
    let late = listener.step(&fed, [5_000, 0, 0, 0]).await;
    assert_eq!(sound_length(LEAD_FRAMES * FRAME_SAMPLES), LEAD_IN);
    let heard: Vec<i16> = sound
        .into_iter()
        .chain(after)
        .filter(|value| *value != 0)
        .collect();
    assert_eq!(heard, values(1_000..1_200), "the sound is heard whole");
    assert!(
        late.iter().all(|value| *value == 0),
        "a frame received at 3.21 s after the close is not heard: {late:?}"
    );
}

/// F5: an end that leaves the close of the gate unchanged sets no timer.
#[tokio::test(start_paused = true)]
async fn an_end_that_leaves_the_close_unchanged_tells_no_close() {
    let ann = AccountId::generate();
    let (commands, mut told) = mpsc::unbounded_channel();
    let mut state = State::new(commands.downgrade());
    let count = |told: &mut mpsc::UnboundedReceiver<Command>| {
        let mut count = 0;
        while let Ok(command) = told.try_recv() {
            if matches!(command, Command::Soundboard(Message::GateDue)) {
                count += 1;
            }
        }
        count
    };
    let short = SoundPlayId::generate();
    state.announce(ann, short, Duration::from_millis(200));
    tokio::time::sleep(Duration::from_millis(500)).await;
    state.ended(ann, short);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(count(&mut told), 1, "the close of the announce only");
    let long = SoundPlayId::generate();
    state.announce(ann, long, Duration::from_secs(5));
    state.ended(ann, long);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(count(&mut told), 1, "the close of the end");
}

/// The listening side of an engine without a room: its state, its mix, and what it tells
/// itself. The tasks of its received tracks take each frame as received 10 ms after the one
/// before.
struct Listener {
    state: State,
    mixer: Arc<Mixer>,
    told: mpsc::UnboundedReceiver<Command>,
    _commands: mpsc::UnboundedSender<Command>,
    start: Instant,
    fed: Arc<AtomicU64>,
}

/// A received soundboard track of a test: its task carries the frames that the test sends.
struct Fed {
    sid: TrackSid,
    frames: mpsc::UnboundedSender<AudioFrame<'static>>,
}

impl Listener {
    fn new() -> Self {
        Self::on(Mixer::shared())
    }

    fn on(mixer: Arc<Mixer>) -> Self {
        let (commands, told) = mpsc::unbounded_channel();
        Self {
            state: State::new(commands.downgrade()),
            mixer,
            told,
            _commands: commands,
            start: Instant::now(),
            fed: Arc::default(),
        }
    }

    /// A received track of a person, with its task, as the engine makes one.
    fn receive(&mut self, person: AccountId, rank: Rank, name: &str) -> Fed {
        let (frames, read) = mpsc::unbounded_channel::<AudioFrame<'static>>();
        let stream = Box::pin(futures_util::stream::unfold(read, |mut read| async move {
            read.recv().await.map(|frame| (frame, read))
        }));
        let source = Arc::new(self.mixer.add(0.0));
        let grant = Granting::new(Instant::now());
        let (start, fed) = (self.start, self.fed.clone());
        let clock = move || start + Duration::from_millis(10 * fed.load(Ordering::SeqCst));
        let task = tokio::spawn(carry(
            stream,
            Arc::downgrade(&source),
            grant.shared.clone(),
            clock,
        ));
        let (joined, identity, unmuted, arrival) = rank;
        self.state.received.insert(
            sid(name),
            Received {
                person,
                joined,
                identity,
                arrival,
                muted: MuteOf::Fixed(unmuted),
                source,
                task,
                gain: 0.0,
                grant,
            },
        );
        self.state.sync_gains();
        Fed {
            sid: sid(name),
            frames,
        }
    }

    /// Sends a frame of 10 ms, and waits until its task gave the source a frame for it.
    async fn feed_frame(&self, fed: &Fed, frame: Vec<i16>) {
        let source = &self.state.received[&fed.sid].source;
        let before = self.mixer.waiting(source);
        self.fed.fetch_add(1, Ordering::SeqCst);
        fed.frames
            .send(AudioFrame {
                data: frame.into(),
                sample_rate: SAMPLE_RATE,
                num_channels: PLAYOUT_CHANNELS as u32,
                samples_per_channel: FRAME_SAMPLES as u32,
            })
            .unwrap();
        let started = Instant::now();
        while self.mixer.waiting(source) == before {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "the frame was not given"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(self.mixer.waiting(source), before + 1);
    }

    /// Feeds each frame and mixes one block after each.
    async fn step_frames(
        &self,
        fed: &Fed,
        frames: impl IntoIterator<Item = Vec<i16>>,
    ) -> Vec<Vec<i16>> {
        let mut mixed = Vec::new();
        for frame in frames {
            self.feed_frame(fed, frame).await;
            let mut block = [0i16; BLOCK_SAMPLES];
            self.mixer.mix(&mut block);
            mixed.push(block.to_vec());
        }
        mixed
    }

    /// Feeds a frame every sample of which is each value, and mixes one frame after each: the
    /// first sample of each mix. A track is played once three frames of it wait, so each mix
    /// holds the frame fed two before.
    async fn step(&self, fed: &Fed, values: impl IntoIterator<Item = i16>) -> Vec<i16> {
        let frames = values.into_iter().map(|value| vec![value; BLOCK_SAMPLES]);
        self.step_frames(fed, frames)
            .await
            .into_iter()
            .map(|block| block[0])
            .collect()
    }

    fn announce(&mut self, person: AccountId) -> SoundPlayId {
        let play = SoundPlayId::generate();
        self.state.announce(person, play, Duration::from_secs(10));
        play
    }

    fn phase(&self, fed: &Fed) -> Phase {
        self.state.received[&fed.sid]
            .grant
            .shared
            .get(Instant::now())
            .1
    }
}

fn values(range: std::ops::Range<i16>) -> Vec<i16> {
    range.collect()
}

fn rank(joined: i64) -> Rank {
    (
        joined,
        format!("person:{joined}"),
        true,
        Arrival::Told(joined as u64),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_received_300_ms_before_an_announce_are_mixed_after_it_whole_and_in_order() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    let before = listener.step(&fed, [0; 10]).await;
    let held = listener.step(&fed, values(1_000..1_030)).await;
    assert!(before.iter().chain(&held).all(|value| *value == 0));
    listener.announce(ann);
    assert_eq!(listener.phase(&fed), Phase::Running);
    let mixed = listener.step(&fed, values(2_000..2_060)).await;
    let expected: Vec<i16> = [0, 0]
        .into_iter()
        .chain(1_000..1_030)
        .chain(2_000..2_028)
        .collect();
    assert_eq!(mixed, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_frames_received_800_ms_before_an_announce_only_the_last_500_ms_are_mixed() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_080)).await;
    listener.announce(ann);
    let mixed = listener.step(&fed, values(2_000..2_060)).await;
    let expected: Vec<i16> = [0, 0]
        .into_iter()
        .chain(1_030..1_080)
        .chain(2_000..2_008)
        .collect();
    assert_eq!(mixed, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_an_announce_only_quiet_frames_reach_the_source() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    // The gain is forced up, so that the mix shows every frame that reached the source.
    listener.state.received[&fed.sid].source.set_gain(1.0);
    let mixed = listener.step(&fed, values(1_000..1_100)).await;
    assert_eq!(listener.phase(&fed), Phase::Closed);
    assert!(mixed.iter().all(|value| *value == 0), "{mixed:?}");
}

/// F11 through the task: a frame whose one loud sample is at any place waits for the announce.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_whose_one_loud_sample_is_at_any_place_waits_for_the_announce() {
    for place in PLACES {
        let ann = AccountId::generate();
        let mut listener = Listener::new();
        let fed = listener.receive(ann, rank(1), "TR_ann");
        listener.state.received[&fed.sid].source.set_gain(1.0);
        let frames = [1_000, 0, 0, 0, 0].map(|value| frame_at(value, place));
        let before = listener.step_frames(&fed, frames).await;
        assert!(
            before.iter().flatten().all(|sample| *sample == 0),
            "held at {place}"
        );
        listener.announce(ann);
        let after = listener
            .step_frames(&fed, [0; 5].map(|value| frame_at(value, place)))
            .await;
        let heard: Vec<(usize, i16)> = after
            .iter()
            .flat_map(|block| block.iter().copied().enumerate())
            .filter(|(_, sample)| *sample != 0)
            .collect();
        assert_eq!(heard, [(place, 1_000)], "released at {place}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_cuts_nothing_in_the_mix() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_050)).await;
    listener.announce(ann);
    let mixed = listener.step(&fed, values(2_000..2_100)).await;
    assert_eq!(mixed[2..52], values(1_000..1_050));
    assert_eq!(listener.mixer.passed.cut.load(Ordering::Relaxed), 0);
    assert!(
        listener
            .mixer
            .queues()
            .iter()
            .all(|(_, waiting)| *waiting <= 3)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_frames_of_a_muted_person_pass_at_gain_zero() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    listener.state.muted.insert(ann);
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_020)).await;
    listener.announce(ann);
    assert_eq!(listener.phase(&fed), Phase::Running);
    assert_eq!(listener.state.received[&fed.sid].gain, 0.0);
    let muted = listener.step(&fed, values(2_000..2_010)).await;
    assert!(muted.iter().all(|value| *value == 0));
    listener.state.muted.remove(&ann);
    listener.state.sync_gains();
    let mixed = listener.step(&fed, values(3_000..3_020)).await;
    let expected: Vec<i16> = (1_008..1_020).chain(2_000..2_008).collect();
    assert_eq!(mixed, expected, "the muted frames left the hold");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_track_of_the_person_is_not_released() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let older = listener.receive(ann, rank(1), "TR_older");
    let newer = listener.receive(ann, rank(2), "TR_newer");
    listener.step(&older, values(1_000..1_020)).await;
    listener.announce(ann);
    assert_eq!(listener.phase(&newer), Phase::Running);
    assert_eq!(listener.phase(&older), Phase::Closed);
    listener.state.received[&older.sid].source.set_gain(1.0);
    let mixed = listener.step(&older, values(2_000..2_060)).await;
    assert!(mixed.iter().all(|value| *value == 0), "{mixed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_the_end_event_the_gate_closes_after_the_margin_and_the_close_empties_the_hold() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_030)).await;
    let play = listener.announce(ann);
    listener.step(&fed, values(2_000..2_010)).await;
    let ended = Instant::now();
    listener.state.ended(ann, play);
    assert_eq!(
        listener.phase(&fed),
        Phase::Ending,
        "the gate stays open for the margin"
    );
    let after_end = listener.step(&fed, values(3_000..3_010)).await;
    assert_eq!(after_end, values(1_008..1_018), "the held sound goes on");
    let told = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(Command::Soundboard(Message::GateDue)) = listener.told.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(told.is_ok(), "the close was told");
    assert!(ended.elapsed() >= GATE_MARGIN, "{:?}", ended.elapsed());
    listener.state.gate_due();
    assert_eq!(listener.phase(&fed), Phase::Closed);
    // The muted track gives zeros; they empty the queue of the mix, not the hold.
    listener.step(&fed, [0; 3]).await;
    listener.step(&fed, [5_000]).await;
    listener.announce(ann);
    let mixed = listener.step(&fed, values(6_000..6_010)).await;
    let heard: Vec<i16> = mixed.into_iter().filter(|value| *value != 0).collect();
    assert_eq!(heard[0], 5_000, "nothing held before the close: {heard:?}");
    assert_eq!(heard[1..], values(6_000..6_007));
}

/// F2: the frames of a second sound of the person, received after the end event of the first
/// and a boundary, wait for their own announce and are then mixed whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_sound_after_an_end_event_and_eight_quiet_frames_waits_for_its_announce() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    let first = listener.announce(ann);
    listener.step(&fed, values(1_000..1_020)).await;
    listener.state.ended(ann, first);
    assert_eq!(listener.phase(&fed), Phase::Ending);
    listener.step(&fed, [0; BOUNDARY_FRAMES]).await;
    let before = listener.step(&fed, values(2_000..2_030)).await;
    assert!(
        before.iter().all(|value| *value < 2_000),
        "not before its announce: {before:?}"
    );
    listener.announce(ann);
    let after = listener.step(&fed, values(3_000..3_050)).await;
    let heard: Vec<i16> = after.into_iter().filter(|value| *value != 0).collect();
    let expected: Vec<i16> = (2_000..2_030).chain(3_000..3_018).collect();
    assert_eq!(heard, expected);
}

/// F1: a listener that has no announce of a sound and the announce of the next one, after a
/// boundary, mixes only the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listener_without_the_announce_of_a_sound_mixes_only_the_announced_one_after_it() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_020)).await;
    listener.step(&fed, [0; BOUNDARY_FRAMES]).await;
    listener.step(&fed, values(2_000..2_020)).await;
    listener.announce(ann);
    let mixed = listener.step(&fed, values(3_000..3_040)).await;
    let heard: Vec<i16> = mixed.into_iter().filter(|value| *value != 0).collect();
    let expected: Vec<i16> = (2_000..2_020).chain(3_000..3_018).collect();
    assert_eq!(heard, expected);
}

/// Rule E through the task: a listener with no announce of a sound and the announce of the
/// next one, handled after 8 quiet frames and before the first loud frame of the next one,
/// mixes only the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_announce_after_a_full_quiet_run_and_before_the_next_sound_mixes_only_that_sound() {
    let ann = AccountId::generate();
    let mut listener = Listener::new();
    let fed = listener.receive(ann, rank(1), "TR_ann");
    listener.step(&fed, values(1_000..1_020)).await;
    listener.step(&fed, [0; BOUNDARY_FRAMES]).await;
    listener.announce(ann);
    let mixed = listener.step(&fed, values(2_000..2_040)).await;
    let heard: Vec<i16> = mixed.into_iter().filter(|value| *value != 0).collect();
    assert_eq!(heard, values(2_000..2_038));
}

/// N3: while another person's sound is held, the first frame of an own play reaches the own
/// ear in the same step as the source: the own ear never passes through a hold. The first
/// blocks of the ear are the first samples of the sound in order, with no lead-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_own_ear_takes_the_first_frame_with_the_source_while_another_sound_is_held() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let mut listener = Listener::on(probed.mixer.clone());
    let ben = AccountId::generate();
    let fed = listener.receive(ben, rank(1), "TR_ben");
    listener.step(&fed, values(1_000..1_040)).await;
    assert_eq!(listener.phase(&fed), Phase::Closed);
    let gate = probe.hold_next();
    let sound: Arc<[i16]> = (1_000..5_800).collect();
    probed.play(sound.clone());
    assert!(gate.reached_within(Duration::from_secs(1)).await);
    let queues = probed.mixer.queues();
    assert_eq!(queues.len(), 2, "the received source and the own ear");
    assert_eq!(queues[1].1, 1, "the first frame is in the ear: {queues:?}");
    assert_eq!(probe.record.started.load(Ordering::SeqCst), 1);
    let mut gate = gate;
    for _ in 0..2 {
        let next = probe.hold_next();
        gate.open();
        assert!(next.reached_within(Duration::from_secs(1)).await);
        gate = next;
    }
    assert_eq!(probed.mixer.queues()[1].1, 3, "three frames are in the ear");
    let mut ear = Vec::new();
    for _ in 0..3 {
        let mut block = [0i16; BLOCK_SAMPLES];
        probed.mixer.mix(&mut block);
        ear.extend(block.into_iter().step_by(PLAYOUT_CHANNELS));
    }
    assert_eq!(
        ear,
        sound[..3 * FRAME_SAMPLES],
        "the ear starts with the sound"
    );
    gate.open();
    probe
        .until("the lead-in and the first frame", |heard| {
            heard.len() > LEAD_FRAMES
        })
        .await;
    let heard = probe.heard();
    assert!(
        heard[..LEAD_FRAMES]
            .iter()
            .all(|heard| *heard == Heard::Frame(0))
    );
    assert_eq!(heard[LEAD_FRAMES], Heard::Frame(1_000), "{heard:?}");
    probed.played().await;
}

/// The own track of a test is published again through an attempt, asked for by a prepare or
/// not: whether its answer primes.
fn answered_after(own: &mut Own<Probe>, prepared: bool) -> bool {
    let (source, track) = match std::mem::replace(&mut own.track, Track::None) {
        Track::Published { track, source, .. } => (source, track),
        _ => {
            let kept = own.kept.as_ref().unwrap();
            (kept.source.clone(), kept.track.clone())
        }
    };
    own.prepared = prepared;
    let now = Instant::now();
    assert!(
        own.attempt_by(later(now, WAIT_LIMIT), now, || (source, track))
            .is_some()
    );
    own.answered()
}

/// Primes the own track as the actor does: returns the number of the order and whether the
/// mute state was applied unmuted.
fn primed(own: &mut Own<Probe>) -> u64 {
    let mut unmuted = false;
    assert!(own.prime(Instant::now(), |own| unmuted = !own.muted()));
    assert!(unmuted, "the priming runs unmuted");
    own.number
}

fn frames_given(heard: &[Heard]) -> usize {
    heard
        .iter()
        .filter(|heard| matches!(heard, Heard::Frame(_)))
        .count()
}

/// The priming gives the source the lead-in, 15 frames of zeros and the tail, unmuted, and then
/// the track is muted; it has no play, no ear and tells nothing but its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publication_asked_for_by_a_prepare_is_primed_with_zeros_and_the_tail() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    assert!(answered_after(&mut probed.own, true));
    let number = primed(&mut probed.own);
    assert!(probed.own.play.is_none() && !probed.own.muted());
    probe
        .until("a frame of the priming", |heard| frames_given(heard) > 0)
        .await;
    assert!(probed.mixer.queues().is_empty(), "the own ear got a source");
    probe
        .until("the zeros and the tail", |heard| {
            frames_given(heard) == LEAD_FRAMES + PRIMING_FRAMES + TAIL_FRAMES
        })
        .await;
    assert!(!probed.own.muted(), "unmuted until its end is told");
    assert_eq!(probed.played().await, number);
    assert_eq!(
        probe.heard(),
        vec![Heard::Frame(0); LEAD_FRAMES + PRIMING_FRAMES + TAIL_FRAMES]
    );
    assert!(probed.mixer.queues().is_empty(), "the own ear got a source");
    assert!(probed.own.played(number));
    assert!(probed.own.muted() && probed.own.priming.is_none());
    assert!(probed.own.play.is_none());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(probed.told.try_recv().is_err(), "the priming told more");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_publication_of_a_prepared_track_is_primed_again() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    assert!(answered_after(&mut probed.own, true));
    let first = primed(&mut probed.own);
    assert_eq!(probed.played().await, first);
    assert!(probed.own.played(first));
    probed.own.lost_publication();
    assert!(answered_after(&mut probed.own, true));
    let second = primed(&mut probed.own);
    assert_ne!(first, second);
    assert_eq!(probed.played().await, second);
    assert!(probed.own.played(second) && probed.own.muted());
    assert_eq!(
        frames_given(&probe.heard()),
        2 * (LEAD_FRAMES + PRIMING_FRAMES + TAIL_FRAMES)
    );
}

/// A play publishes the track with no prepare: its answer does not prime, also when the play
/// was dropped before the answer, and the play is the first that the source is given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publication_of_a_play_with_no_prepare_is_not_primed() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let now = Instant::now();
    assert!(
        probed
            .own
            .play_asked(Pending::new(constant(1_000, 30), now), now)
    );
    assert!(!answered_after(&mut probed.own, false));
    assert!(probed.own.start(probed.mixer.add(1.0), now, |_| {}));
    let number = probed.own.number;
    assert!(!probed.own.prime(Instant::now(), |_| {}));
    assert_eq!(probed.played().await, number);
    let heard = probe.heard();
    assert!(
        heard[..LEAD_FRAMES]
            .iter()
            .all(|heard| *heard == Heard::Frame(0))
    );
    assert_eq!(heard[LEAD_FRAMES], Heard::Frame(1_000), "{heard:?}");
    assert!(probed.own.played(number));

    probed.own.lost_publication();
    let now = Instant::now();
    assert!(
        probed
            .own
            .play_asked(Pending::new(constant(2_000, 30), now), now)
    );
    probed.own.stop();
    assert!(!answered_after(&mut probed.own, false));
}

/// A play asked during the priming starts at once: after the clear its frames reach the source
/// whole and in order, and the end that is told and mutes is the end of that play.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_play_during_the_priming_starts_at_once_and_its_end_mutes() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    assert!(answered_after(&mut probed.own, true));
    let priming = primed(&mut probed.own);
    probe
        .until("three frames of the priming", |heard| {
            frames_given(heard) >= 3
        })
        .await;
    let clip: Arc<[i16]> = (1..=10)
        .flat_map(|value| std::iter::repeat_n(value, FRAME_SAMPLES))
        .collect();
    let now = Instant::now();
    assert!(probed.own.play_asked(Pending::new(clip, now), now));
    let mut unmuted = false;
    assert!(
        probed
            .own
            .start(probed.mixer.add(1.0), now, |own| unmuted = !own.muted())
    );
    assert!(unmuted && probed.own.priming.is_none());
    let number = probed.own.number;
    assert_eq!(probed.played().await, number);
    assert!(!probed.own.played(priming));
    assert!(!probed.own.muted());
    assert!(probed.own.played(number));
    assert!(probed.own.muted());
    let heard = probe.heard();
    let clear = heard.iter().position(|heard| *heard == Heard::Clear);
    let Some(clear) = clear else {
        panic!("no clear: {heard:?}");
    };
    assert!(heard[..clear].iter().all(|heard| *heard == Heard::Frame(0)));
    let expected: Vec<Heard> = std::iter::repeat_n(Heard::Frame(0), LEAD_FRAMES)
        .chain((1..=10).map(Heard::Frame))
        .chain(std::iter::repeat_n(Heard::Frame(0), TAIL_FRAMES))
        .collect();
    assert_eq!(heard[clear + 1..], expected);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(probed.told.try_recv().is_err(), "the priming told its end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_the_priming_mutes_and_empties_the_source() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    assert!(answered_after(&mut probed.own, true));
    primed(&mut probed.own);
    probe
        .until("a frame of the priming", |heard| frames_given(heard) > 0)
        .await;
    probed.own.stop();
    assert!(probed.own.muted() && probed.own.priming.is_none());
    probe
        .until("the clear", |heard| heard.contains(&Heard::Clear))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let heard = probe.heard();
    let clear = heard.iter().position(|heard| *heard == Heard::Clear);
    assert_eq!(clear, Some(heard.len() - 1), "{heard:?}");
    assert!(probed.told.try_recv().is_err(), "the priming told its end");
}

/// The actor of an engine with no connection and no task of its own, as `Engine::start` makes
/// it, for a test of one of its steps.
fn bare_actor() -> super::super::Actor {
    use super::super as engine;
    let runtime = tokio::runtime::Handle::current();
    let options = engine::EngineOptions {
        camera: Arc::new(crate::camera::synthetic::SyntheticCamera::new()),
        host: Arc::new(crate::audio::synthetic::SyntheticHost::with_tone(440.0)),
        permission: Arc::new(crate::permission::FixedPermission::allowed()),
        capture: Arc::new(crate::share::synthetic::SyntheticCapture::new()),
    };
    let access = options.permission.state();
    let state = watch::Sender::new(engine::EngineState {
        camera: crate::camera::CameraState::Off,
        cameras: Vec::new(),
        connection: engine::Connection::Connecting,
        attempt: 0,
        microphone: engine::MicrophoneState::Closed,
        access,
        published: false,
        input_device: None,
        input_replaced: false,
        strong_paused: false,
        output: engine::OutputState::Closed,
        output_device: None,
        own_shares: std::collections::BTreeMap::new(),
        share_limit: 1,
        share_ended: None,
        shares: Vec::new(),
        share_sounds: HashMap::new(),
        watched: None,
        soundboard_allowed: false,
    });
    let (commands, _) = mpsc::unbounded_channel();
    let (internal, _) = mpsc::unbounded_channel();
    let (frames, _) = mpsc::channel(1);
    let config = engine::VoiceConfig::default();
    engine::Actor {
        id: 0,
        camera: None,
        camera_generation: 0,
        camera_views: None,
        remote_cameras: HashMap::new(),
        camera_pictures: watch::Sender::new(HashMap::new()),
        runtime: runtime.clone(),
        options,
        processor: Arc::new(Processor::new(config.processing)),
        config,
        controls: engine::Controls::default(),
        talking: false,
        volumes: HashMap::new(),
        state,
        levels: watch::Sender::new(engine::Levels::default()),
        internal,
        mixer: Mixer::shared(),
        link: Arc::new(CaptureLink::default()),
        stops: Arc::default(),
        input_held: false,
        #[cfg(feature = "test-support")]
        replacement_hold: (None, None),
        input_used: None,
        camera_wait: (0, false),
        #[cfg(feature = "test-support")]
        camera_answers: 0,
        frames,
        source: Arc::default(),
        pump: runtime.spawn(async {}),
        room: None,
        connected_at: None,
        attempt: 0,
        capture: None,
        capture_generation: 0,
        capture_recovered: None,
        capture_stopped: false,
        asking: false,
        playout: None,
        playout_generation: 0,
        playout_recovered: None,
        publication: engine::Publication::None,
        publish_generation: 0,
        microphone_returns: None,
        remotes: HashMap::new(),
        own_shares: std::collections::BTreeMap::new(),
        share_limit: 1,
        share_ended: None,
        share_generation: 0,
        replacements: 0,
        permissions: None,
        permissions_told: None,
        permissions_sent: 0,
        permissions_applied: 0,
        permissions_held: Arc::new(watch::Sender::new(false)),
        encoder_rule: Arc::default(),
        arriving: HashSet::new(),
        remote_pictures: HashMap::new(),
        remote_sounds: HashMap::new(),
        share_order: 0,
        watch_choice: None,
        watch_stopped: false,
        share_volume: 1.0,
        share_sounds: HashMap::new(),
        share_sound_defaults: HashMap::new(),
        view_size: engine::DEFAULT_VIEW,
        view: watch::Sender::new(engine::View {
            watched: None,
            size: engine::DEFAULT_VIEW,
        }),
        pictures: engine::Pictures {
            receiving: Arc::new(AtomicBool::new(true)),
            main: Arc::new(watch::Sender::new(None)),
            small: Arc::new(watch::Sender::new(HashMap::new())),
        },
        soundboard: State::new(commands.downgrade()),
    }
}

/// The priming of the actor, on a published own track
/// with no room, starts no listen and gives the device mix nothing, while it runs and after
/// its zeros were given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_priming_of_the_actor_starts_no_listen_and_adds_nothing_to_the_device_mix() {
    let mut actor = bare_actor();
    let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    let track =
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(native.clone()));
    let id = track.rtc_track().id();
    let runtime = actor.runtime.clone();
    let own = actor.soundboard.own_or_new(&runtime);
    own.prepared = true;
    own.track = Track::Published {
        track,
        source: Arc::new(native),
        id,
    };
    assert!(actor.prime_soundboard());
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(own.priming.is_some() && !own.muted());
    assert!(
        actor.soundboard.listen.is_none(),
        "the priming started a listen"
    );
    assert!(
        actor.mixer.queues().is_empty(),
        "{:?}",
        actor.mixer.queues()
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        actor.soundboard.listen.is_none(),
        "the priming started a listen"
    );
    assert!(
        actor.mixer.queues().is_empty(),
        "{:?}",
        actor.mixer.queues()
    );
}

#[test]
fn the_soundboard_is_allowed_only_in_a_joined_room_whose_permission_lists_its_source() {
    use Connection::{Connected, Connecting, Lost, Reconnecting};
    assert!(allowed(true, Connected, true));
    assert!(allowed(true, Reconnecting, true));
    assert!(!allowed(true, Connected, false));
    assert!(!allowed(true, Reconnecting, false));
    assert!(!allowed(false, Connected, true));
    assert!(!allowed(true, Connecting, true));
    assert!(!allowed(false, Connecting, true));
    assert!(!allowed(true, Lost(super::super::Lost::Failed), true));
    assert!(!allowed(false, Lost(super::super::Lost::Removed), true));
}

/// An actor without a room does not allow the soundboard, whatever its state said before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_room_the_actor_states_the_soundboard_not_allowed() {
    let actor = bare_actor();
    let mut state = actor.state.borrow().clone();
    assert!(!state.soundboard_allowed);
    state.connection = Connection::Connected;
    state.soundboard_allowed = true;
    actor.tell_soundboard_allowed(&mut state);
    assert!(!state.soundboard_allowed);
}

fn permission(can_publish: bool, sources: &[i32]) -> livekit_protocol::ParticipantPermission {
    livekit_protocol::ParticipantPermission {
        can_publish,
        can_publish_sources: sources.to_vec(),
        ..livekit_protocol::ParticipantPermission::default()
    }
}

/// The judgement of a permission as the engine reads it from the call library.
fn judged(permission: Option<&livekit_protocol::ParticipantPermission>, source: i32) -> bool {
    permits(
        permission.map(|permission| {
            (
                permission.can_publish,
                permission.can_publish_sources.as_slice(),
            )
        }),
        source,
    )
}

#[test]
fn the_permission_of_the_source_unknown_is_judged_from_its_value() {
    assert!(judged(None, UNKNOWN_SOURCE));
    assert!(judged(Some(&permission(true, &[])), UNKNOWN_SOURCE));
    assert!(judged(Some(&permission(true, &[2, 0])), UNKNOWN_SOURCE));
    assert!(!judged(Some(&permission(true, &[2])), UNKNOWN_SOURCE));
    assert!(!judged(Some(&permission(false, &[])), UNKNOWN_SOURCE));
    assert!(!judged(Some(&permission(false, &[0])), UNKNOWN_SOURCE));
    assert!(judged(Some(&permission(true, &[2])), 2));
}

#[test]
fn an_entry_of_a_dead_object_is_found_whatever_its_identifier() {
    let dead: HashSet<String> = ["dead-one".to_owned(), "dead-two".to_owned()].into();
    let entries = [
        (sid("TR_first"), Some("dead-one".to_owned())),
        (sid("TR_live"), Some("live".to_owned())),
        (sid("TR_again"), Some("dead-one".to_owned())),
        (sid("TR_detached"), None),
        (sid("TR_second"), Some("dead-two".to_owned())),
    ];
    assert_eq!(
        dead_entries(&dead, entries.clone()),
        [sid("TR_first"), sid("TR_again"), sid("TR_second")]
    );
    assert!(dead_entries(&HashSet::new(), entries).is_empty());
}

#[test]
fn a_read_settles_only_in_a_connected_room_with_the_same_identifier() {
    let (old, new) = (sid("TR_old"), sid("TR_new"));
    let held = ConnectionState::Connected;
    let moving = ConnectionState::Reconnecting;
    assert!(settled(&old, held, held, &old, Connection::Connected));
    assert!(!settled(&old, moving, held, &old, Connection::Connected));
    assert!(!settled(&old, held, moving, &old, Connection::Connected));
    assert!(!settled(&old, held, held, &new, Connection::Connected));
    assert!(!settled(&old, held, held, &old, Connection::Reconnecting));
}

/// A new source and track object, as the actor makes them for an attempt.
fn new_object(probe: &Probe) -> (Probe, LocalAudioTrack) {
    let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    (
        probe.clone(),
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(native)),
    )
}

/// An attempt of the track that `make` gives, answered.
fn answered_with(own: &mut Own<Probe>, make: impl FnOnce() -> (Probe, LocalAudioTrack)) -> String {
    let now = Instant::now();
    let (_, track) = own
        .attempt_by(later(now, PUBLISH_LIMIT), now, make)
        .unwrap();
    own.answered();
    track.rtc_track().id()
}

/// A dead entry in a room that is not settled waits, and the tick reads it again; once the
/// room is settled it is unpublished, and only then is a new object published.
#[tokio::test]
async fn a_dead_entry_in_a_room_that_is_not_settled_waits_and_is_unpublished_later() {
    let (entry, other) = (sid("TR_dead"), sid("TR_other"));
    let held = ConnectionState::Connected;
    let moving = ConnectionState::Reconnecting;
    assert!(!unpublish_now(
        &entry,
        &entry,
        moving,
        held,
        &entry,
        Connection::Connected
    ));
    assert!(!unpublish_now(
        &entry,
        &entry,
        held,
        held,
        &entry,
        Connection::Reconnecting
    ));
    assert!(!unpublish_now(
        &entry,
        &other,
        held,
        held,
        &other,
        Connection::Connected
    ));
    assert!(!unpublish_now(
        &entry,
        &entry,
        held,
        held,
        &other,
        Connection::Connected
    ));
    assert!(unpublish_now(
        &entry,
        &entry,
        held,
        held,
        &entry,
        Connection::Connected
    ));
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    assert!(probed.own.withdraw());
    assert!(probed.own.allow_again());
    assert!(probed.own.dead_seen);
    assert!(probed.own.open(), "the tick reads the dead entry again");
    assert!(probed.own.kept.is_none() && matches!(probed.own.track, Track::None));
}

#[tokio::test]
async fn a_withdrawal_loses_the_publication_and_makes_its_object_dead() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    unmuted(&probed.own);
    let kept = probed.own.kept.as_ref().unwrap();
    let (id, track) = (kept.id.clone(), kept.track.clone());
    assert!(probed.own.withdraw());
    assert!(matches!(probed.own.track, Track::None));
    assert!(probed.own.kept.is_none(), "a dead object is not kept");
    assert_eq!(probed.own.dead, HashSet::from([id.clone()]));
    assert!(probed.own.withdrawn);
    assert!(track.is_muted());
    assert!(
        probed.own.open(),
        "a tick runs while a dead entry can be in the map"
    );
    assert!(probed.own.allow_again());
    assert!(probed.own.prepared);
    probed.own.end_wait();
    assert!(probed.own.withdrawn, "the intent stays until a publication");
    assert!(probed.own.allow_again(), "a later return publishes again");
    let new = answered_with(&mut probed.own, || new_object(&probe));
    assert!(!probed.own.withdrawn, "the publication ends the intent");
    assert!(!probed.own.allow_again(), "one publication again");
    assert_ne!(new, id, "the return publishes a new track object");
    assert_eq!(
        probed.own.kept.as_ref().map(|kept| kept.id.clone()),
        Some(new)
    );
}

#[tokio::test]
async fn a_withdrawal_ends_a_running_play() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    let number = probed.play(constant(1_000, 2_000));
    assert!(probed.own.play.is_some());
    probed.own.withdraw();
    assert!(probed.own.play.is_none());
    assert!(probed.own.muted());
    assert!(!probed.own.played(number));
    assert!(probed.own.dead.contains(&id));
}

#[tokio::test]
async fn a_withdrawal_while_a_request_runs_makes_its_answer_dead() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    let (source, track) = new_object(&probe);
    let id = track.rtc_track().id();
    probed.own.track = Track::Publishing {
        attempt: 4,
        track,
        source,
        until: later(Instant::now(), PUBLISH_LIMIT),
    };
    assert!(probed.own.withdraw());
    assert_eq!(probed.own.refused, Some(4));
    assert_eq!(probed.own.dead, HashSet::from([id.clone()]));
    assert!(probed.own.withdrawn);
    assert!(
        !probed.own.allow_again(),
        "the return waits for the answer of the request"
    );
    probed.own.refused_answer(true);
    assert!(matches!(probed.own.track, Track::None));
    assert!(probed.own.kept.is_none(), "the dead answer is not kept");
    assert_eq!(probed.own.refused, None);
    assert!(probed.own.allow_again());
    let new = answered_with(&mut probed.own, || new_object(&probe));
    assert_ne!(new, id);
}

#[tokio::test]
async fn a_withdrawal_with_no_publication_makes_the_kept_object_dead() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let id = probed.own.kept.as_ref().unwrap().id.clone();
    probed.own.lose();
    assert!(matches!(probed.own.track, Track::None));
    assert!(probed.own.withdraw(), "the kept object dies");
    assert!(probed.own.kept.is_none());
    assert_eq!(probed.own.dead, HashSet::from([id.clone()]));
    assert!(probed.own.dead_seen, "the map is read for its entry");
    assert!(probed.own.withdrawn, "the return publishes a new track");
    assert!(probed.own.allow_again() && probed.own.prepared);
    let (_, track) = probed.own.object(|| new_object(&probe));
    assert_ne!(
        track.rtc_track().id(),
        id,
        "the dead object is never used again"
    );
}

#[tokio::test]
async fn two_withdrawals_leave_both_objects_dead_and_publish_a_third() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    let first = probed.own.kept.as_ref().unwrap().id.clone();
    assert!(probed.own.withdraw());
    assert!(probed.own.allow_again());
    let second = answered_with(&mut probed.own, || new_object(&probe));
    assert!(probed.own.withdraw());
    assert!(probed.own.allow_again());
    assert_eq!(
        probed.own.dead,
        HashSet::from([first.clone(), second.clone()])
    );
    let third = answered_with(&mut probed.own, || new_object(&probe));
    assert!(third != first && third != second);
}

#[tokio::test]
async fn a_withdrawal_of_a_waiting_prepare_is_published_at_the_return() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.track = Track::Waiting {
        until: later(Instant::now(), WAIT_LIMIT),
    };
    probed.own.prepared = true;
    assert!(!probed.own.withdraw());
    assert!(matches!(probed.own.track, Track::None));
    assert!(probed.own.allow_again());
    assert!(probed.own.prepared);
}

#[tokio::test]
async fn the_end_of_a_connection_forgets_a_withdrawal() {
    let probe = Probe::new();
    let mut probed = Probed::of(&probe);
    probed.own.keep();
    assert!(probed.own.withdraw());
    assert!(!probed.own.dead.is_empty());
    probed.own.reset();
    assert!(probed.own.dead.is_empty() && !probed.own.dead_seen);
    assert!(!probed.own.withdrawn);
    assert_eq!(probed.own.refused, None);
    assert!(!probed.own.allow_again());
}

/// The answer of a request whose source was taken away, through the handler of the actor: its
/// object is not kept and the try ends; the answer of another attempt is not taken as it.
#[tokio::test]
async fn the_answer_after_a_withdrawal_is_handled_as_dead_by_the_actor() {
    let probe = Probe::new();
    let mut actor = bare_actor();
    let runtime = actor.runtime.clone();
    let own = actor.soundboard.own_or_new(&runtime);
    let (_, track) = new_object(&probe);
    let source = Arc::new(NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS));
    own.track = Track::Publishing {
        attempt: 4,
        track,
        source,
        until: later(Instant::now(), PUBLISH_LIMIT),
    };
    own.prepared = true;
    assert!(own.withdraw());
    actor.soundboard_published(3, Err("an earlier attempt".to_owned()));
    let own = actor.soundboard.own.as_ref().unwrap();
    assert_eq!(own.refused, Some(4), "another attempt is not the dead one");
    assert!(matches!(own.track, Track::Publishing { attempt: 4, .. }));
    actor.soundboard_published(4, Err("no answer of the media server".to_owned()));
    let own = actor.soundboard.own.as_ref().unwrap();
    assert_eq!(own.refused, None);
    assert!(matches!(own.track, Track::None));
    assert!(own.kept.is_none());
    assert!(own.withdrawn, "the return publishes again");
    assert!(
        actor.soundboard.published_muted.is_empty(),
        "taken as a publication"
    );
}

/// The own track of an actor, as the actor keeps it after its first answered publication.
fn kept_by_actor(actor: &mut super::super::Actor) -> String {
    let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    let track =
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(native.clone()));
    let id = track.rtc_track().id();
    let runtime = actor.runtime.clone();
    let own = actor.soundboard.own_or_new(&runtime);
    own.track = Track::Published {
        track,
        source: Arc::new(native),
        id: id.clone(),
    };
    own.keep();
    id
}

/// After an ordinary loss, the kept object with no publication: a withdrawal makes it dead, and
/// the return, through the actor, prepares a new track.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_return_after_a_withdrawal_of_a_kept_object_with_no_publication_prepares_anew() {
    let mut actor = bare_actor();
    let id = kept_by_actor(&mut actor);
    actor.soundboard.own.as_mut().unwrap().lost_publication();
    actor.soundboard_permission(false);
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(own.kept.is_none() && own.dead.contains(&id));
    actor.soundboard_permission(true);
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(
        matches!(own.track, Track::Waiting { .. }) && own.prepared,
        "the return prepares no new track"
    );
}

fn native_object() -> (Arc<NativeAudioSource>, LocalAudioTrack) {
    let native = NativeAudioSource::new(options(), SAMPLE_RATE, 1, QUEUE_MS);
    let track =
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(native.clone()));
    (Arc::new(native), track)
}

/// A request of the kept object with no answer one margin after its end, through the tick of the
/// actor: the tick runs while it is under way and does not end it before; then the attempt ends,
/// its object is dead and no longer kept, a late answer of it is dropped, the return prepares
/// anew and the next attempt makes a new object.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_with_no_answer_by_its_deadline_ends_and_its_object_is_dead() {
    let mut actor = bare_actor();
    let id = kept_by_actor(&mut actor);
    let own = actor.soundboard.own.as_mut().unwrap();
    own.lose();
    own.prepared = true;
    let now = Instant::now();
    let (attempt, track) = own
        .attempt_by(later(now, Duration::from_millis(50)), now, native_object)
        .unwrap();
    assert_eq!(
        track.rtc_track().id(),
        id,
        "the attempt takes the kept object"
    );
    assert!(own.open(), "the tick runs while a request is under way");
    assert!(own.arm(Instant::now()).is_some());
    actor.soundboard_tick(Instant::now());
    assert!(matches!(
        actor.soundboard.own.as_ref().unwrap().track,
        Track::Publishing { .. }
    ));
    tokio::time::sleep(Duration::from_millis(50) + ANSWER_MARGIN + WAIT).await;
    actor.soundboard_tick(Instant::now());
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(matches!(own.track, Track::None));
    assert!(own.dead.contains(&id) && own.kept.is_none());
    assert!(own.withdrawn && own.refused.is_none());
    actor.soundboard_published(attempt, Err("a late answer".to_owned()));
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(matches!(own.track, Track::None));
    assert!(actor.soundboard.published_muted.is_empty());
    actor.soundboard_permission(true);
    let own = actor.soundboard.own.as_ref().unwrap();
    assert!(matches!(own.track, Track::Waiting { .. }) && own.prepared);
    let (_, track) = own.object(native_object);
    assert_ne!(
        track.rtc_track().id(),
        id,
        "the dead object is not used again"
    );
}

/// A request that its answer ends before the deadline is not ended by the tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_is_not_ended_before_its_deadline() {
    let mut actor = bare_actor();
    let runtime = actor.runtime.clone();
    let own = actor.soundboard.own_or_new(&runtime);
    own.prepared = true;
    let now = Instant::now();
    own.attempt_by(later(now, PUBLISH_LIMIT), now, native_object)
        .unwrap();
    assert!(!own.end_unanswered(later(now, PUBLISH_LIMIT)));
    assert!(!own.end_unanswered(later(now, PUBLISH_LIMIT + ANSWER_MARGIN)));
    assert!(own.end_unanswered(later(
        now,
        PUBLISH_LIMIT + ANSWER_MARGIN + Duration::from_millis(1)
    )));
}

/// Inside one participant a track whose publication is not muted is played before a later
/// arrival; with both muted or both not muted the later arrival is; across participants the
/// join time and the identity still decide first.
#[test]
fn within_one_participant_the_track_that_is_not_muted_is_played() {
    let (first, second) = (sid("TR_first"), sid("TR_second"));
    let rank = |joined: i64, identity: &str, unmuted: bool, arrival: Arrival| {
        (joined, identity.to_owned(), unmuted, arrival)
    };
    for (what, of_first, of_second) in [
        (
            "a track that is not muted wins over a later arrival that is",
            rank(1, "ann:0", true, Arrival::Told(1)),
            rank(1, "ann:0", false, Arrival::Told(2)),
        ),
        (
            "of two muted tracks the later arrival wins",
            rank(1, "ann:0", false, Arrival::Told(2)),
            rank(1, "ann:0", false, Arrival::Told(1)),
        ),
        (
            "of two tracks that are not muted the later arrival wins",
            rank(1, "ann:0", true, Arrival::Told(2)),
            rank(1, "ann:0", true, Arrival::Told(1)),
        ),
        (
            "a later join time wins over a track that is not muted",
            rank(2, "ann:0", false, Arrival::Told(1)),
            rank(1, "ann:f", true, Arrival::Told(2)),
        ),
        (
            "with equal join times the greater identity wins over a track that is not muted",
            rank(1, "ann:f", false, Arrival::Told(1)),
            rank(1, "ann:0", true, Arrival::Told(2)),
        ),
    ] {
        assert_eq!(
            played([(&first, &of_first), (&second, &of_second)]),
            Some(&first),
            "{what}"
        );
        assert_eq!(
            played([(&second, &of_second), (&first, &of_first)]),
            Some(&first),
            "{what}, in the other order"
        );
    }
}
