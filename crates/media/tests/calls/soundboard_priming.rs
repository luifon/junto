//! The priming of the soundboard track at a prepare and the lead-in of every sound (ADR 0709):
//! a first play after a prepare does not click. Ann prepares; One, a participant of the call
//! library without an engine, subscribes at the prepare; Ben, an engine, receives the track
//! gated; Cal, a second participant without an engine, joins and subscribes about 1 s before
//! the play. A run clicks for a listener when one of its first 10 frames after the play that are
//! not quiet, wherever quiet frames fall among them, has a peak of at least 30,000. Each of those
//! frames that does not click and is not low holds the tone alone at most at its level; of the
//! frame in which the decoder's sound starts only the level is checked. On a busy machine a
//! packet can come too late for the receiver, which then makes up sound that fades (loss
//! concealment) and lets the tone rise again. The statistics of the call library tell it: in such
//! a run the tone is not judged at that listener and the run is made again, while the clicks and
//! the levels still count.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use junto_media::engine::Controls;
use junto_media::engine::soundboard::Soundboard;
use livekit::prelude::{RemoteAudioTrack, RemoteTrack};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::stats::RtcStats;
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
/// The sign changes of the first channel of a frame of 10 ms of the tone of 1,000 Hz: 20, and
/// the bounds of a frame that holds the tone.
const TONE_CHANGES: std::ops::RangeInclusive<usize> = 17..=23;
/// The peak of a frame that holds the tone of 8,000 after its rise.
const TONE_PEAK: std::ops::RangeInclusive<i32> = 6_000..=10_000;
/// The least part of the power of a frame, from its first sample that is not quiet, that a sine
/// of 1,000 Hz fits in a frame that holds the tone alone.
const TONE_FIT: f64 = 0.9;
/// A frame below this peak is the start of the sound of the decoder: no tone is asked of it.
const RISE_PEAK: i32 = 1_000;
/// When Ben is given the announce of a play, after the play.
const ANNOUNCE_AFTER: Duration = Duration::from_millis(100);
/// From a play to the end of its gate at Ben.
const PLAY_SPAN: Duration = Duration::from_millis(2_500);
/// The runs of the test, unless `JUNTO_PRIMING_RUNS` gives another count.
const RUNS: usize = 5;
/// The runs in which Cal, who receives no packet of the track before the play, may click: the
/// stated limit of ADR 0709.
const CAL_CLICKS: usize = 1;
/// One run of this many, and at least one, may be made again because the receiver of a listener
/// made up sound for late packets.
const CONCEALED_ONE_OF: usize = 5;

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
    track: RemoteAudioTrack,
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
                            track,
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

    /// The samples of a tap that its receiver has made up for missing packets, without those of
    /// silence.
    async fn concealed(&self, index: usize) -> u64 {
        let track = self.taps.lock().unwrap()[index].track.clone();
        let stats = tokio::time::timeout(STEP, track.get_stats())
            .await
            .expect("the statistics come in time")
            .expect("the statistics of the track");
        stats
            .into_iter()
            .find_map(|stat| match stat {
                RtcStats::InboundRtp(inbound) => Some(
                    inbound
                        .inbound
                        .concealed_samples
                        .saturating_sub(inbound.inbound.silent_concealed_samples),
                ),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// `concealed` from the last reading before the sound of a play is received to the first one after
    /// its last row.
    async fn concealed_in_rows(&self, index: usize, command: Instant) -> u64 {
        let mut before = self.concealed(index).await;
        loop {
            let now = self.concealed(index).await;
            let peaks = Heard::of(&self.frames(index, command, None)).peaks;
            if peaks.iter().all(|peak| *peak < RISE_PEAK) {
                before = now;
            }
            if peaks.len() == ROWS || command.elapsed() >= PLAY_SPAN {
                return self.concealed(index).await.saturating_sub(before);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Each frame of a tap received from `from` on, for the message of a failure: when, its
    /// peak, and the fit of the tone of a frame that is not quiet.
    fn trace(&self, index: usize, from: Instant) -> String {
        let taps = self.taps.lock().unwrap();
        let frames = taps[index].frames.lock().unwrap();
        frames
            .iter()
            .filter(|(at, _)| *at >= from)
            .map(|(at, frame)| {
                let (at, peak) = ((*at - from).as_secs_f32() * 1_000.0, peak(frame));
                if peak > QUIET {
                    format!("{at:.0}:{peak}/{:.3}", tone_fit(frame))
                } else {
                    format!("{at:.0}:{peak}")
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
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

/// The sign changes of the first channel of a frame.
fn sign_changes(frame: &[i16]) -> usize {
    let first: Vec<i16> = frame.iter().step_by(2).copied().collect();
    first
        .windows(2)
        .filter(|pair| (pair[0] < 0) != (pair[1] < 0))
        .count()
}

/// The part of the power of the first channel of a frame, from its first sample that is not
/// quiet, that the sine of 1,000 Hz that fits it best has: 1 for the tone alone, also in a frame
/// in which the tone starts.
fn tone_fit(frame: &[i16]) -> f64 {
    let first: Vec<f64> = frame
        .iter()
        .step_by(2)
        .skip_while(|sample| i32::from(**sample).abs() <= QUIET)
        .map(|sample| f64::from(*sample))
        .collect();
    let (mut ss, mut sc, mut cc) = (0.0, 0.0, 0.0);
    let (mut xs, mut xc, mut power) = (0.0, 0.0, 0.0);
    for (index, sample) in first.iter().enumerate() {
        let phase = std::f64::consts::TAU * 1_000.0 * index as f64 / 48_000.0;
        let (sine, cosine) = phase.sin_cos();
        ss += sine * sine;
        sc += sine * cosine;
        cc += cosine * cosine;
        xs += sample * sine;
        xc += sample * cosine;
        power += sample * sample;
    }
    let determinant = ss * cc - sc * sc;
    if power == 0.0 || determinant.abs() < 1e-9 {
        return 0.0;
    }
    let sine = (xs * cc - xc * sc) / determinant;
    let cosine = (xc * ss - xs * sc) / determinant;
    (sine * xs + cosine * xc) / power
}

/// What a listener received after a play: of its first frames that are not quiet, the peak,
/// the fit of the tone, the sign changes and the first 8 samples of the first channel.
#[derive(Debug)]
struct Heard {
    frames: usize,
    peaks: Vec<i32>,
    fits: Vec<f64>,
    changes: Vec<usize>,
    first8: Vec<Vec<i16>>,
    /// The samples, not of silence, that the receiver made up for missing packets from the last
    /// reading before the sound until the rows were received.
    concealed: u64,
}

impl Heard {
    fn concealed(self, concealed: u64) -> Self {
        Self { concealed, ..self }
    }

    /// The receiver made up sound, so the tone of the rows is not judged: there are 10 rows,
    /// and none that does not click is above the level of the tone.
    fn concealed_only(&self) -> bool {
        self.concealed > 0
            && self.peaks.len() == ROWS
            && self
                .peaks
                .iter()
                .all(|peak| *peak >= FULL || *peak <= *TONE_PEAK.end())
    }

    fn of(frames: &[Vec<i16>]) -> Self {
        let loud: Vec<&Vec<i16>> = frames
            .iter()
            .filter(|frame| peak(frame) > QUIET)
            .take(ROWS)
            .collect();
        Self {
            frames: frames.len(),
            peaks: loud.iter().map(|frame| peak(frame)).collect(),
            fits: loud.iter().map(|frame| tone_fit(frame)).collect(),
            changes: loud.iter().map(|frame| sign_changes(frame)).collect(),
            first8: loud
                .iter()
                .map(|frame| frame.iter().step_by(2).take(8).copied().collect())
                .collect(),
            concealed: 0,
        }
    }

    /// The rows that click.
    fn clicks(&self) -> usize {
        self.peaks.iter().filter(|peak| **peak >= FULL).count()
    }

    /// There are 10 rows, and every row that does not click is low, or is at most at the level of
    /// the tone and, after the first row that is not low (the onset of the decoder, whose shape
    /// is not checked), holds the tone alone; the last of them is the tone after its rise: its
    /// frequency and its level.
    fn holds_the_tone(&self) -> bool {
        let rows: Vec<usize> = (0..self.peaks.len())
            .filter(|row| self.peaks[*row] < FULL)
            .collect();
        let Some(&last) = rows.last() else {
            return false;
        };
        let onset = self.peaks.iter().position(|peak| *peak >= RISE_PEAK);
        self.peaks.len() == ROWS
            && rows.iter().all(|row| {
                self.peaks[*row] < RISE_PEAK
                    || (self.peaks[*row] <= *TONE_PEAK.end()
                        && (Some(*row) == onset || self.fits[*row] >= TONE_FIT))
            })
            && TONE_CHANGES.contains(&self.changes[last])
            && TONE_PEAK.contains(&self.peaks[last])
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
    /// What One and Cal received from the play on, by `Probe::trace`.
    traces: [String; 2],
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
    let announce = async {
        tokio::time::sleep_until(command + ANNOUNCE_AFTER).await;
        ben.announce(&ann).0
    };
    let (play, one_concealed, cal_concealed) = tokio::join!(
        announce,
        probe.concealed_in_rows(one, command),
        cal.concealed_in_rows(cal_tap, command)
    );
    tokio::time::sleep_until(command + PLAY_SPAN).await;
    ben.engine.soundboard(Soundboard::Ended {
        person: ann.account,
        play,
    });
    settled(&ann).await;
    let before = probe.frames(one, prepared, Some(command));
    let run = Run {
        one: Heard::of(&probe.frames(one, command, None)).concealed(one_concealed),
        cal: Heard::of(&cal.frames(cal_tap, command, None)).concealed(cal_concealed),
        one_before: (
            before.len(),
            before.iter().map(|frame| peak(frame)).max().unwrap_or(0),
        ),
        ben_before,
        traces: [probe.trace(one, command), cal.trace(cal_tap, command)],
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
        let mut again = Vec::new();
        let may_repeat = (runs / CONCEALED_ONE_OF).max(1);
        let mut number = 0;
        while number < runs + again.len() {
            number += 1;
            restart_limit();
            let run = priming_run().await;
            println!(
                "run {number}: One {} frames, peaks {:?}, tone fits {:.3?}; Cal {} frames, \
                 peaks {:?}, tone fits {:.3?}; One from the prepare to the play {} frames of \
                 peak {}; Ben before the play {}; made up {} and {} samples",
                run.one.frames,
                run.one.peaks,
                run.one.fits,
                run.cal.frames,
                run.cal.peaks,
                run.cal.fits,
                run.one_before.0,
                run.one_before.1,
                run.ben_before,
                run.one.concealed,
                run.cal.concealed
            );
            if run.one.clicks() > 0 {
                println!("run {number}: One clicks, {:?}", run.one.first8);
                clicks.0.push(number);
            }
            if run.cal.clicks() > 0 {
                println!("run {number}: Cal clicks, {:?}", run.cal.first8);
                clicks.1.push(number);
            }
            let click = run.one.clicks() + run.cal.clicks() > 0;
            if click || !run.one.holds_the_tone() || !run.cal.holds_the_tone() {
                let [one, cal] = &run.traces;
                println!(
                    "run {number}: the frames from the play on, ms:peak/fit: One {one}; Cal {cal}"
                );
            }
            let judged = [&run.one, &run.cal].map(Heard::holds_the_tone);
            assert!(
                (judged[0] || run.one.concealed_only()) && (judged[1] || run.cal.concealed_only()),
                "run {number}: One {:?}, Cal {:?}",
                run.one,
                run.cal
            );
            if judged != [true, true] {
                again.push(number);
                assert!(
                    again.len() <= may_repeat,
                    "the receivers made up sound for late packets in the runs {again:?}: One {:?}, \
                     Cal {:?}",
                    run.one,
                    run.cal
                );
            }
            assert!(run.ben_before <= QUIET, "Ben played the priming");
        }
        println!(
            "clicks in {number} runs: One {:?}, Cal {:?}; the tone not judged in {again:?}",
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

/// The frames of 10 ms of the test sound, with two channels, from its start.
fn tone_frames(count: usize) -> Vec<Vec<i16>> {
    sound()
        .chunks(480)
        .take(count)
        .map(|frame| frame.iter().flat_map(|sample| [*sample, *sample]).collect())
        .collect()
}

#[test]
fn a_click_after_a_low_frame_and_nine_quiet_frames_is_found() {
    let mut frames = vec![vec![0i16; 960]; 3];
    frames.push(vec![100; 960]);
    frames.extend(vec![vec![5i16; 960]; 9]);
    frames.push(vec![32_000; 960]);
    frames.extend(tone_frames(20));
    let heard = Heard::of(&frames);
    assert_eq!(heard.peaks[..2], [100, 32_000], "{heard:?}");
    assert_eq!(heard.clicks(), 1, "{heard:?}");
}

#[test]
fn a_clean_tone_does_not_click_and_holds_the_tone() {
    let mut frames = vec![vec![0i16; 960]; 12];
    frames.extend(tone_frames(20));
    let heard = Heard::of(&frames);
    assert_eq!(heard.clicks(), 0, "{heard:?}");
    assert!(heard.holds_the_tone(), "{heard:?}");
    assert!(!Heard::of(&frames[..15]).holds_the_tone(), "too few rows");
}

#[test]
fn a_clean_tone_with_a_full_frame_at_row_ten_clicks_once_and_holds_the_tone() {
    let mut frames = vec![vec![0i16; 960]; 12];
    frames.extend(tone_frames(9));
    frames.push(vec![32_000; 960]);
    frames.extend(tone_frames(10));
    let heard = Heard::of(&frames);
    assert_eq!(heard.peaks.len(), ROWS, "{heard:?}");
    assert_eq!(heard.peaks[ROWS - 1], 32_000, "{heard:?}");
    assert_eq!(heard.clicks(), 1, "{heard:?}");
    assert!(heard.holds_the_tone(), "{heard:?}");
}

#[test]
fn unrelated_sound_in_row_three_fails_the_tone() {
    let other: Vec<i16> = (0..480)
        .map(|index| {
            let time = index as f32 / 48_000.0;
            (8_000.0 * (std::f32::consts::TAU * 300.0 * time).sin()) as i16
        })
        .flat_map(|sample| [sample, sample])
        .collect();
    let mut frames = vec![vec![0i16; 960]; 12];
    frames.extend(tone_frames(20));
    frames[12 + 2] = other;
    let heard = Heard::of(&frames);
    assert_eq!(heard.clicks(), 0, "{heard:?}");
    assert!(!heard.holds_the_tone(), "{heard:?}");
    frames[12 + 2] = tone_frames(3)[2].clone();
    assert!(Heard::of(&frames).holds_the_tone());
}

#[test]
fn a_low_start_and_a_frame_in_which_the_tone_starts_hold_it() {
    let low: Vec<i16> = (0..960)
        .map(|index| [30, -30, -20, 20][index % 4])
        .collect();
    let mut start = vec![0i16; 960];
    start[600..].copy_from_slice(&tone_frames(1)[0][..360]);
    let mut frames = vec![vec![0i16; 960]; 12];
    frames.push(low);
    frames.push(start);
    frames.extend(tone_frames(20));
    let heard = Heard::of(&frames);
    assert_eq!(heard.peaks[0], 30, "{heard:?}");
    assert!(heard.fits[1] >= 0.99, "{heard:?}");
    assert!(heard.holds_the_tone(), "{heard:?}");
}

#[test]
fn a_gap_in_the_tone_is_accepted_only_when_the_receiver_made_up_sound() {
    let mut frames = vec![vec![0i16; 960]; 12];
    frames.extend(tone_frames(2));
    let other = |hz: f32, level: f32| -> Vec<i16> {
        (0..480)
            .map(|index| {
                let time = index as f32 / 48_000.0;
                (level * (std::f32::consts::TAU * hz * time).sin()) as i16
            })
            .flat_map(|sample| [sample, sample])
            .collect()
    };
    frames.push(other(300.0, 1_280.0));
    frames.extend(tone_frames(20));
    let heard = Heard::of(&frames);
    assert!(
        !heard.holds_the_tone() && !heard.concealed_only(),
        "{heard:?}"
    );
    assert!(heard.concealed(480).concealed_only());
    // Sound above the level of the tone is a failure also then, and a click stays a click.
    frames[14] = other(300.0, 12_000.0);
    assert!(!Heard::of(&frames).concealed(480).concealed_only());
    frames[14] = vec![32_000; 960];
    let heard = Heard::of(&frames).concealed(480);
    assert_eq!(heard.clicks(), 1, "{heard:?}");
}
