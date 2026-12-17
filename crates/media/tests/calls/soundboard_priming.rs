//! The priming of the soundboard track at a prepare and the lead-in of every sound (ADR 0709):
//! a first play after a prepare does not click. Ann prepares; One, a participant of the call
//! library without an engine, subscribes at the prepare; Ben, an engine, receives the track
//! gated; Cal, a second participant without an engine, joins and subscribes about 1 s before
//! the play. A run clicks for a listener when one of its first 10 frames after the play that are
//! not quiet has a peak of at least 30,000.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use junto_media::engine::Controls;
use junto_media::engine::soundboard::Soundboard;
use livekit::prelude::RemoteTrack;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use tokio::time::Instant;

use crate::limit::{limited, restart_limit, step};
use crate::scene::media_server_shared;
use crate::soundboard_track::{App, muted_track, soundboard_tracks, token};

/// The bound of a step: a join, a subscription, the end of the priming.
const STEP: Duration = Duration::from_secs(15);
/// A sample at or below this in absolute value is quiet (`QUIET_SAMPLE` of the hold).
const QUIET: i32 = 16;
/// A frame whose peak is at least this is a click.
const FULL: i32 = 30_000;
/// The frames read after a play: the first ones that are not quiet.
const ROWS: usize = 10;
/// When Ben is given the announce of a play, after the play.
const ANNOUNCE_AFTER: Duration = Duration::from_millis(100);
/// From a play to the end of its gate at Ben.
const PLAY_SPAN: Duration = Duration::from_millis(2_500);
/// The runs of the test, unless `JUNTO_PRIMING_RUNS` gives another count.
const RUNS: usize = 5;
/// The runs in which Cal, who receives no packet of the track before the play, may click: the
/// stated limit of ADR 0709.
const CAL_CLICKS: usize = 1;

/// The test sound of the measuring rounds: 1 s of a tone of 1,000 Hz at 8,000.
fn sound() -> Arc<[i16]> {
    (0..48_000)
        .map(|index| {
            let time = index as f32 / 48_000.0;
            (8_000.0 * (std::f32::consts::TAU * 1_000.0 * time).sin()) as i16
        })
        .collect()
}

type Frames = Arc<Mutex<Vec<(Instant, Vec<i16>)>>>;

/// A received soundboard track of a probe, read from its subscription event on at 48,000 Hz
/// with two channels, as the engine reads it.
struct Tap {
    identity: String,
    name: String,
    frames: Frames,
}

/// A participant of the room without an engine that subscribes to every track and reads every
/// received audio track.
struct Probe {
    room: livekit::Room,
    taps: Arc<Mutex<Vec<Tap>>>,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    events: tokio::task::JoinHandle<()>,
}

impl Probe {
    async fn join(room: &str, identity: &str) -> Self {
        step(format!("the probe {identity} joins"));
        let mut options = livekit::RoomOptions::default();
        options.auto_subscribe = true;
        let url = std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server");
        let (room, mut events) =
            livekit::Room::connect(&url, token(room, identity).expose(), options)
                .await
                .expect("the probe joins");
        let taps: Arc<Mutex<Vec<Tap>>> = Arc::default();
        let tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
        let events = tokio::spawn({
            let (taps, tasks) = (taps.clone(), tasks.clone());
            async move {
                while let Some(event) = events.recv().await {
                    if let livekit::RoomEvent::TrackSubscribed {
                        track: RemoteTrack::Audio(track),
                        publication,
                        participant,
                    } = event
                    {
                        let frames: Frames = Arc::default();
                        let mut stream = NativeAudioStream::new(track.rtc_track(), 48_000, 2);
                        let into = frames.clone();
                        tasks.lock().unwrap().push(tokio::spawn(async move {
                            while let Some(frame) = stream.next().await {
                                let at = Instant::now();
                                into.lock().unwrap().push((at, frame.data.into_owned()));
                            }
                        }));
                        taps.lock().unwrap().push(Tap {
                            identity: participant.identity().as_str().to_owned(),
                            name: publication.name(),
                            frames,
                        });
                    }
                }
            }
        });
        Self {
            room,
            taps,
            tasks,
            events,
        }
    }

    /// The tap of the track `name` of `of`, once the probe has subscribed to it: its index.
    async fn tap(&self, of: &App, name: &str) -> usize {
        step(format!("the probe subscribes to {name}"));
        let person = of.account.to_string();
        let started = Instant::now();
        loop {
            if let Some(index) = self
                .taps
                .lock()
                .unwrap()
                .iter()
                .position(|tap| tap.name == name && tap.identity.starts_with(&person))
            {
                return index;
            }
            assert!(started.elapsed() < STEP, "no subscription to {name}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The frames of a tap received from `from` on, before `to`.
    fn frames(&self, index: usize, from: Instant, to: Option<Instant>) -> Vec<Vec<i16>> {
        let taps = self.taps.lock().unwrap();
        let frames = taps[index].frames.lock().unwrap();
        frames
            .iter()
            .filter(|(at, _)| *at >= from && to.is_none_or(|to| *at < to))
            .map(|(_, frame)| frame.clone())
            .collect()
    }

    async fn close(self) {
        self.events.abort();
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
        let _ = self.room.close().await;
    }
}

fn peak(frame: &[i16]) -> i32 {
    frame
        .iter()
        .map(|sample| i32::from(*sample).abs())
        .max()
        .unwrap_or(0)
}

/// What a listener received after a play: the peaks of its first frames that are not quiet,
/// and the first 8 samples of the first channel of each.
#[derive(Debug)]
struct Heard {
    frames: usize,
    peaks: Vec<i32>,
    first8: Vec<Vec<i16>>,
}

impl Heard {
    fn of(frames: &[Vec<i16>]) -> Self {
        let loud: Vec<&Vec<i16>> = frames
            .iter()
            .skip_while(|frame| peak(frame) <= QUIET)
            .take(ROWS)
            .collect();
        Self {
            frames: frames.len(),
            peaks: loud.iter().map(|frame| peak(frame)).collect(),
            first8: loud
                .iter()
                .map(|frame| frame.iter().step_by(2).take(8).copied().collect())
                .collect(),
        }
    }

    fn clicks(&self) -> bool {
        self.peaks.iter().any(|peak| *peak >= FULL)
    }
}

/// The highest peak of what a sink played, scaled to 16 bits.
fn sink_peak(played: &[f32]) -> i32 {
    played
        .iter()
        .map(|sample| (sample.abs() * 32_767.0).round() as i32)
        .max()
        .unwrap_or(0)
}

struct Run {
    one: Heard,
    cal: Heard,
    /// The frames that One received from the prepare to the play, and their highest peak.
    one_before: (usize, i32),
    /// The highest peak that Ben's sink played from his receipt of the track to the play.
    ben_before: i32,
}

/// Ann's soundboard track is published muted and no play or priming runs.
async fn settled(ann: &App) {
    ann.until_check("the priming ended and the track is muted", |check| {
        !check.playing && !check.priming && soundboard_tracks(check) == [&muted_track()]
    })
    .await;
}

/// One run in a new room on the path of the product: a prepare, the priming, and a first play.
async fn priming_run() -> Run {
    let room = format!("soundboard-priming-{}", uuid::Uuid::new_v4());
    let probe = Probe::join(&room, "listener-probe-one").await;
    let ben = App::new(&room, 880.0, Controls::default());
    let ann = App::new(&room, 440.0, Controls::default());
    ann.host.hush("tone", true);
    probe.tap(&ann, "microphone").await;
    probe.tap(&ben, "microphone").await;
    let prepared = Instant::now();
    ann.engine.soundboard(Soundboard::Prepare);
    let one = probe.tap(&ann, "soundboard").await;
    ben.until_check("Ben receives the soundboard track of Ann", |check| {
        check.received.len() == 1
    })
    .await;
    ben.host.record_played();
    let received = Instant::now();
    settled(&ann).await;
    tokio::time::sleep_until(received + Duration::from_secs(1)).await;
    let cal = Probe::join(&room, "listener-probe-cal").await;
    let cal_tap = cal.tap(&ann, "soundboard").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (before, _) = ben.host.played_since_clear();
    let ben_before = sink_peak(&before);
    ben.host.clear_played();
    let command = Instant::now();
    ann.engine.soundboard(Soundboard::Play(sound(), command));
    tokio::time::sleep_until(command + ANNOUNCE_AFTER).await;
    let (play, _) = ben.announce(&ann);
    tokio::time::sleep_until(command + PLAY_SPAN).await;
    ben.engine.soundboard(Soundboard::Ended {
        person: ann.account,
        play,
    });
    settled(&ann).await;
    let before = probe.frames(one, prepared, Some(command));
    let run = Run {
        one: Heard::of(&probe.frames(one, command, None)),
        cal: Heard::of(&cal.frames(cal_tap, command, None)),
        one_before: (
            before.len(),
            before.iter().map(|frame| peak(frame)).max().unwrap_or(0),
        ),
        ben_before,
    };
    ann.engine.close().await;
    ben.engine.close().await;
    probe.close().await;
    cal.close().await;
    run
}

/// A first play after a prepare does not click at a listener subscribed at the prepare, and at
/// most `CAL_CLICKS` times at one subscribed after the priming; never at both in one run. The
/// gated listener plays nothing of the priming. `JUNTO_PRIMING_RUNS` sets the count of runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_first_play_after_a_prepare_does_not_click() {
    let runs = std::env::var("JUNTO_PRIMING_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(RUNS);
    limited(async {
        let _media = media_server_shared().await;
        let mut clicks = (Vec::new(), Vec::new());
        for number in 1..=runs {
            restart_limit();
            let run = priming_run().await;
            println!(
                "run {number}: One {} frames, peaks {:?}; Cal {} frames, peaks {:?}; One from the \
                 prepare to the play {} frames of peak {}; Ben before the play {}",
                run.one.frames,
                run.one.peaks,
                run.cal.frames,
                run.cal.peaks,
                run.one_before.0,
                run.one_before.1,
                run.ben_before
            );
            assert!(run.one.peaks.len() == ROWS && run.cal.peaks.len() == ROWS);
            assert!(run.ben_before <= QUIET, "Ben played the priming");
            if run.one.clicks() {
                println!("run {number}: One clicks, {:?}", run.one.first8);
                clicks.0.push(number);
            }
            if run.cal.clicks() {
                println!("run {number}: Cal clicks, {:?}", run.cal.first8);
                clicks.1.push(number);
            }
        }
        println!(
            "clicks in {runs} runs: One {:?}, Cal {:?}",
            clicks.0, clicks.1
        );
        assert!(
            clicks.0.iter().all(|run| !clicks.1.contains(run)),
            "a run clicked at both: {clicks:?}"
        );
        assert!(clicks.0.is_empty(), "One clicked: {clicks:?}");
        assert!(clicks.1.len() <= CAL_CLICKS, "Cal clicked: {clicks:?}");
    })
    .await;
}
