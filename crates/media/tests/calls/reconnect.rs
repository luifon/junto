//! The own tracks over a full reconnect of the call library (ADR 0733): a publication or a
//! change of the permission that comes while the session connects anew. The call library is
//! held at a step of the publication, so each order is forced. The two devices are engines
//! in a room of the media server, as in the tests of the soundboard track.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use junto_media::audio::synthetic::{SyntheticHost, tone_level};
use junto_media::camera::CameraState;
use junto_media::camera::synthetic::SyntheticCamera;
use junto_media::engine::soundboard::Soundboard;
use junto_media::engine::{
    Connection, Controls, Engine, EngineOptions, EngineState, Lost, MediaJoin, Person, ShareId,
    ShareState, Watching,
};
use junto_media::permission::FixedPermission;
use junto_media::share::synthetic::{Colour, SyntheticCapture};
use junto_media::share::{CaptureRequest, PictureSource, ShareQuality, SoundChoice};
use livekit::options::TrackPublishOptions;
use livekit::participant::HeldPublication;
use livekit::prelude::{
    LocalAudioTrack, LocalParticipant, LocalTrack, LocalVideoTrack, TrackSource,
};
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use tokio::sync::oneshot;

use crate::limit::{limited, step};
use crate::scene::{HEARD_DBFS, media_server_shared, plain_voice};
use crate::soundboard_track::{room_service, set_sources, token};

/// The bound of a step: a publication, a subscription, a reconnect.
const STEP: Duration = Duration::from_secs(15);
/// The time that a reconnect gets to overtake a held publication. It is shorter than the
/// time that the engine waits for a publication, and longer than a reconnect takes.
const OVERTAKES: Duration = Duration::from_secs(4);
/// A track that the media server does not let the device send does not hold the reconnect up
/// for the 10 seconds after which a request without an answer ends.
const WITHOUT_A_REFUSED_REQUEST: Duration = Duration::from_secs(6);
/// Two requests of 10 seconds without an answer, the second between them, and a margin.
const GIVEN_UP: Duration = Duration::from_secs(30);
/// The sound of a share arrives at half its level on each channel.
const SHARE_HEARD_DBFS: f32 = -26.0;

const VOICE_HZ: f32 = 440.0;
/// The left tone of all system sound of the synthetic capture.
const SHARE_HZ: f32 = 700.0;

const GREEN: Colour = (30, 160, 60);
const YELLOW: Colour = (210, 190, 40);

const EVERY: [&str; 5] = [
    "CAMERA",
    "MICROPHONE",
    "SCREEN_SHARE",
    "SCREEN_SHARE_AUDIO",
    "UNKNOWN",
];
/// What a microphone block of the server leaves (ADR 0510).
const BLOCKED: [&str; 2] = ["CAMERA", "SCREEN_SHARE"];

const BLOCK: Controls = Controls {
    muted: false,
    deafened: false,
    microphone_blocked: true,
    sound_blocked: false,
    camera_held: false,
    push_to_talk: false,
};

struct Device {
    engine: Engine,
    host: SyntheticHost,
    camera: SyntheticCamera,
    capture: SyntheticCapture,
    account: AccountId,
    room: String,
}

impl Device {
    fn new(room: &str, hz: f32) -> Self {
        let account = AccountId::generate();
        let host = SyntheticHost::with_tone(hz);
        let camera = SyntheticCamera::new();
        let capture = SyntheticCapture::new();
        let engine = Engine::start(
            &tokio::runtime::Handle::current(),
            EngineOptions {
                camera: Arc::new(camera.clone()),
                host: Arc::new(host.clone()),
                permission: Arc::new(FixedPermission::allowed()),
                capture: Arc::new(capture.clone()),
            },
            MediaJoin {
                url: std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server"),
                token: token(room, &identity(account)),
                shares: 3,
            },
            plain_voice(),
            Controls::default(),
            HashMap::new(),
            Watching::default(),
        );
        Self {
            engine,
            host,
            camera,
            capture,
            account,
            room: room.to_owned(),
        }
    }

    async fn until(&self, what: &str, holds: impl Fn(&EngineState) -> bool) {
        step(what);
        let mut state = self.engine.state();
        let held = tokio::time::timeout(STEP, state.wait_for(holds)).await;
        assert!(
            held.is_ok_and(|seen| seen.is_ok()),
            "after {STEP:?} this did not hold: {what}; {:?}",
            self.engine.state().borrow()
        );
    }

    async fn library(&self) -> LocalParticipant {
        let check = self
            .engine
            .sound_check_now()
            .await
            .expect("the engine runs");
        check.local_participant.expect("the room")
    }

    async fn permit(&self, sources: &[&str]) {
        set_sources(&self.room, &identity(self.account), sources).await;
    }

    /// The media server takes the sound sources away, as at a block of a moderator, and the
    /// engine has withdrawn the microphone.
    async fn block(&self) {
        self.engine.set_controls(BLOCK);
        self.permit(&BLOCKED).await;
        self.until("the block takes the sound sources away", |state| {
            !state.published && !state.soundboard_allowed
        })
        .await;
    }

    async fn unblock(&self) {
        self.permit(&EVERY).await;
        self.engine.set_controls(Controls::default());
    }

    /// The sources of the tracks that the media server holds for this device.
    async fn at_the_server(&self) -> Vec<String> {
        let body = serde_json::json!({ "room": self.room, "identity": identity(self.account) });
        let participant = room_service(&self.room, "GetParticipant", body).await;
        let mut sources: Vec<String> = participant["tracks"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|track| track["source"].as_str().unwrap_or("UNKNOWN").to_owned())
            .collect();
        sources.sort();
        sources
    }

    /// The mute state that the media server holds for the track of this name.
    async fn muted_at_the_server(&self, name: &str) -> Option<bool> {
        let body = serde_json::json!({ "room": self.room, "identity": identity(self.account) });
        let participant = room_service(&self.room, "GetParticipant", body).await;
        let tracks = participant["tracks"].as_array()?;
        let track = tracks.iter().find(|track| track["name"] == name)?;
        Some(track["muted"].as_bool().unwrap_or(false))
    }

    /// The media server holds one track of each of these sources and no other.
    async fn until_at_the_server(&self, wanted: &[&str]) {
        step(format!("the media server holds {wanted:?}"));
        let started = tokio::time::Instant::now();
        loop {
            let held = self.at_the_server().await;
            if held == wanted {
                return;
            }
            assert!(
                started.elapsed() < STEP,
                "the media server holds {held:?} and not {wanted:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A tone in sound that was all played after this call.
    async fn hears(&self, hz: f32, over: f32, what: &str) {
        step(format!("{what}: {hz} Hz"));
        self.host.clear_played();
        let started = tokio::time::Instant::now();
        loop {
            let (played, rate) = self.host.played(Duration::from_millis(500));
            let level = tone_level(&played, rate, hz);
            if !played.is_empty() && level > over {
                return;
            }
            assert!(
                started.elapsed() < STEP,
                "{what}: {hz} Hz is at {level} dBFS; {}",
                self.engine
                    .sound_check_now()
                    .await
                    .expect("the engine runs")
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn hears_voice(&self, of: &Device) {
        assert_ne!(self.account, of.account);
        self.hears(VOICE_HZ, HEARD_DBFS, "the voice").await;
    }

    /// Hears a new sound of the soundboard of the other person.
    async fn hears_sound(&self, of: &Device, hz: f32) {
        step("the soundboard track is published and received");
        of.engine.soundboard(Soundboard::Prepare);
        let started = tokio::time::Instant::now();
        loop {
            let own = of.engine.soundboard_check().await.expect("the engine runs");
            let other = self
                .engine
                .soundboard_check()
                .await
                .expect("the engine runs");
            if own.soundboard.len() == 1
                && own.track == own.soundboard[0].1
                && !own.priming
                && other.received_tracks == [(of.account, own.soundboard[0].0.clone())]
            {
                break;
            }
            assert!(
                started.elapsed() < STEP,
                "the soundboard track does not arrive: {own:?}; {other:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.engine.soundboard(Soundboard::Announce {
            person: of.account,
            play: SoundPlayId::generate(),
            length: Duration::from_secs(10),
        });
        of.engine
            .soundboard(Soundboard::Play(tone(hz), tokio::time::Instant::now()));
        self.hears(hz, HEARD_DBFS, "the sound of the soundboard")
            .await;
        of.engine.soundboard(Soundboard::Stop);
    }

    /// Sees a new picture of the camera of the other person.
    async fn sees_camera(&self, of: &Device, left: Colour, right: Colour) {
        step(format!("the camera shows {left:?} and {right:?}"));
        of.camera.set_colours(left, right);
        let mut pictures = self.engine.camera_pictures();
        let seen = tokio::time::timeout(
            STEP,
            pictures.wait_for(|pictures| {
                pictures.get(&Person::Of(of.account)).is_some_and(|frame| {
                    let at = |x| frame.pixel(x, frame.height / 2);
                    near(at(frame.width / 4), left) && near(at(frame.width * 3 / 4), right)
                })
            }),
        )
        .await
        .is_ok();
        assert!(
            seen,
            "no picture of the camera arrives; {:?}",
            of.engine.state().borrow()
        );
    }

    /// Sees a new picture of the share of the other person.
    async fn sees_share(&self, of: &Device, left: Colour, right: Colour) {
        of.capture.set_colours(left, right);
        self.until("the share is listed", |state| {
            state
                .shares
                .iter()
                .any(|share| share.account_id == of.account)
        })
        .await;
        let share = ShareId::of(of.account, 0);
        self.engine.watch(Some(share));
        step(format!("the share shows {left:?} and {right:?}"));
        let mut picture = self.engine.main_picture();
        let seen = tokio::time::timeout(
            STEP,
            picture.wait_for(|picture| {
                picture.as_ref().is_some_and(|picture| {
                    let frame = &picture.frame;
                    let at = |x| frame.pixel(x, frame.height / 2);
                    picture.share == share
                        && near(at(frame.width / 4), left)
                        && near(at(frame.width * 3 / 4), right)
                })
            }),
        )
        .await
        .is_ok();
        assert!(
            seen,
            "no picture of the share arrives; {:?}",
            of.engine.state().borrow()
        );
    }

    /// Hears the sound of the share of the other person, in sound that is played from now on.
    async fn hears_share(&self, of: &Device) {
        assert_ne!(self.account, of.account);
        self.hears(SHARE_HZ, SHARE_HEARD_DBFS, "the sound of the share")
            .await;
    }

    async fn share(&self) {
        self.engine.start_share(CaptureRequest {
            picture: PictureSource::Display(1),
            sound: SoundChoice::System,
            quality: ShareQuality::default(),
            dialog_parent: None,
        });
    }

    /// Starts a full reconnect and gives it the time to overtake what the test holds.
    /// Returns whether it ended in that time.
    async fn reconnect_overtakes(&self) -> bool {
        step("a full reconnect gets the time to overtake the held publication");
        let mut state = self.engine.state();
        self.engine.simulate_full_reconnect();
        tokio::time::timeout(OVERTAKES, async {
            let is = |wanted: Connection| move |state: &EngineState| state.connection == wanted;
            state.wait_for(is(Connection::Reconnecting)).await.is_ok()
                && state.wait_for(is(Connection::Connected)).await.is_ok()
        })
        .await
        .unwrap_or(false)
    }

    async fn until_connected(&self) {
        self.until("the connection is restored", |state| {
            state.connection == Connection::Connected
        })
        .await;
    }
}

fn identity(account: AccountId) -> String {
    format!("{account}:0123456789abcdef0123456789abcdef")
}

fn near(seen: Option<Colour>, sent: Colour) -> bool {
    seen.is_some_and(|seen| {
        seen.0.abs_diff(sent.0) < 45 && seen.1.abs_diff(sent.1) < 45 && seen.2.abs_diff(sent.2) < 45
    })
}

fn tone(hz: f32) -> Arc<[i16]> {
    (0..8 * 48_000)
        .map(|index| {
            let time = index as f32 / 48_000.0;
            (8_000.0 * (std::f32::consts::TAU * hz * time).sin()) as i16
        })
        .collect()
}

type Held = (oneshot::Receiver<()>, oneshot::Sender<()>);

/// Waits until the call library is at the step, and returns what lets it go on.
async fn entered(what: &str, held: Held) -> oneshot::Sender<()> {
    step(format!("the call library is held: {what}"));
    tokio::time::timeout(STEP, held.0)
        .await
        .unwrap_or_else(|_| panic!("the call library does not come to: {what}"))
        .expect("the step is held");
    held.1
}

/// Tells when the next full reconnect has installed its session. Held publications keep the
/// session before, and until they end the room can say that it is connected in that one.
fn next_session(library: &LocalParticipant) -> oneshot::Receiver<()> {
    let (installed, release) = library.hold_publication_for_test(HeldPublication::Again);
    let _ = release.send(());
    installed
}

async fn session_replaced(installed: oneshot::Receiver<()>) {
    step("the new session is installed");
    tokio::time::timeout(STEP, installed)
        .await
        .expect("no new session")
        .expect("the step is reached");
}

/// Two devices in a room, and the first sends its voice.
async fn two() -> (Device, Device) {
    let room = format!("reconnect-{}", uuid::Uuid::new_v4());
    let (ann, ben) = (Device::new(&room, VOICE_HZ), Device::new(&room, 880.0));
    ben.hears_voice(&ann).await;
    (ann, ben)
}

/// The first device also has a soundboard track, a camera, and a share with its sound.
async fn two_with_every_track() -> (Device, Device) {
    let (ann, ben) = two().await;
    ben.hears_sound(&ann, 1_100.0).await;
    ann.engine.start_camera(None);
    ben.sees_camera(&ann, (200, 30, 30), (30, 30, 200)).await;
    ann.share().await;
    ben.sees_share(&ann, (200, 30, 30), (30, 30, 200)).await;
    ben.hears_share(&ann).await;
    ann.until_at_the_server(&EVERY).await;
    (ann, ben)
}

/// Ben receives new sound and new pictures of every track of Ann, and none is published
/// twice.
async fn every_track_arrives(ann: &Device, ben: &Device) {
    ann.until_at_the_server(&EVERY).await;
    ben.hears_voice(ann).await;
    ben.hears_sound(ann, 1_500.0).await;
    ben.sees_camera(ann, GREEN, YELLOW).await;
    ben.sees_share(ann, YELLOW, GREEN).await;
    ben.hears_share(ann).await;
    assert_eq!(ann.at_the_server().await, EVERY);
}

/// The media server stops to answer the requests of Ann while her connection stays open. Her
/// engine gives the connection up, and after a new token Ben hears her.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_media_server_that_answers_no_request_gets_a_new_connection() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two().await;
        ann.engine.lose_requests(true);
        ann.engine.set_controls(BLOCK);
        ann.until("the microphone is withdrawn", |state| !state.published)
            .await;
        ann.engine.set_controls(Controls::default());
        step("the connection without answers is given up");
        let mut state = ann.engine.state();
        let given_up = state.wait_for(|state| state.connection == Connection::Lost(Lost::Failed));
        tokio::time::timeout(GIVEN_UP, given_up)
            .await
            .expect("the engine keeps a connection without answers")
            .expect("the engine runs");
        ann.engine.lose_requests(false);
        ann.engine.reconnect(MediaJoin {
            url: std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server"),
            token: token(&ann.room, &identity(ann.account)),
            shares: 3,
        });
        ann.until("the microphone is published", |state| state.published)
            .await;
        ben.hears_voice(&ann).await;
    })
    .await;
}

/// The microphone and the soundboard are given back, the media server has answered both
/// publications, and the session connects anew before the tracks have a sender. Both are
/// heard afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_microphone_given_back_during_a_reconnect_is_heard_with_the_soundboard() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        ann.block().await;
        ann.until_at_the_server(&BLOCKED).await;
        let library = ann.library().await;
        let microphone =
            library.hold_publication_for_test(HeldPublication::Answered(TrackSource::Microphone));
        let soundboard =
            library.hold_publication_for_test(HeldPublication::Answered(TrackSource::Unknown));
        ann.unblock().await;
        let microphone = entered("the answer of the microphone", microphone).await;
        let soundboard = entered("the answer of the soundboard", soundboard).await;
        let installed = next_session(&library);
        let overtook = ann.reconnect_overtakes().await;
        let _ = microphone.send(());
        let _ = soundboard.send(());
        session_replaced(installed).await;
        ann.until("the microphone is published", |state| state.published)
            .await;
        ann.until_connected().await;
        every_track_arrives(&ann, &ben).await;
        assert!(!overtook, "the session was replaced under two publications");
    })
    .await;
}

/// The same order for a camera and for the picture and the sound of a share: the first
/// publication of each is held after its answer while the session connects anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_camera_started_during_a_reconnect_is_seen() {
    started_during_a_reconnect(TrackSource::Camera).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_picture_of_a_share_started_during_a_reconnect_is_seen() {
    started_during_a_reconnect(TrackSource::Screenshare).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_sound_of_a_share_started_during_a_reconnect_is_heard() {
    started_during_a_reconnect(TrackSource::ScreenshareAudio).await;
}

async fn started_during_a_reconnect(source: TrackSource) {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two().await;
        let library = ann.library().await;
        let held = library.hold_publication_for_test(HeldPublication::Answered(source));
        if source == TrackSource::Camera {
            ann.engine.start_camera(None);
        } else {
            ann.share().await;
        }
        let release = entered("the answer of the track", held).await;
        let installed = next_session(&library);
        let overtook = ann.reconnect_overtakes().await;
        let _ = release.send(());
        session_replaced(installed).await;
        if source == TrackSource::Camera {
            ann.until("the camera runs", |state| {
                state.camera == CameraState::Running
            })
            .await;
            ann.until_connected().await;
            ben.sees_camera(&ann, GREEN, YELLOW).await;
            ann.until_at_the_server(&["CAMERA", "MICROPHONE"]).await;
        } else {
            ann.until("the share runs", |state| {
                matches!(state.own_shares.get(&0), Some(ShareState::Running(_)))
            })
            .await;
            ann.until_connected().await;
            ben.sees_share(&ann, GREEN, YELLOW).await;
            ben.hears_share(&ann).await;
            ann.until_at_the_server(&["MICROPHONE", "SCREEN_SHARE", "SCREEN_SHARE_AUDIO"])
                .await;
        }
        ben.hears_voice(&ann).await;
        assert!(!overtook, "the session was replaced under a publication");
    })
    .await;
}

/// A block arrives after the session connected anew and before the tracks are published
/// again. The engine withdraws the microphone at that moment. The camera and the share are
/// published again, the sound sources are not, and nothing waits for a refused request; each
/// is heard once the block has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_block_before_the_tracks_are_published_again_takes_only_the_sound_sources() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let again = ann
            .library()
            .await
            .hold_publication_for_test(HeldPublication::Again);
        ann.engine.simulate_full_reconnect();
        let release = entered("the tracks are to be published again", again).await;
        ann.block().await;
        let _ = release.send(());
        let released = tokio::time::Instant::now();
        ann.until_connected().await;
        assert!(released.elapsed() < WITHOUT_A_REFUSED_REQUEST);
        ann.until_at_the_server(&BLOCKED).await;
        ben.sees_camera(&ann, YELLOW, GREEN).await;
        ben.sees_share(&ann, GREEN, YELLOW).await;
        ann.unblock().await;
        every_track_arrives(&ann, &ben).await;
    })
    .await;
}

/// A block and its end both arrive before the tracks are published again. The track object of
/// the soundboard from before the block does not return beside the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_block_and_its_end_before_the_tracks_are_published_again_publish_each_once() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let again = ann
            .library()
            .await
            .hold_publication_for_test(HeldPublication::Again);
        ann.engine.simulate_full_reconnect();
        let release = entered("the tracks are to be published again", again).await;
        ann.block().await;
        ann.unblock().await;
        ann.until("the end of the block arrives", |state| {
            state.soundboard_allowed
        })
        .await;
        let _ = release.send(());
        ann.until_connected().await;
        every_track_arrives(&ann, &ben).await;
    })
    .await;
}

/// Two full reconnects, and a block between them: the second one starts while the first one
/// publishes the tracks again and holds the answer of each.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn two_reconnects_with_a_block_between_them_lose_no_track() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let library = ann.library().await;
        let mut held = Vec::new();
        for source in [
            TrackSource::Camera,
            TrackSource::Microphone,
            TrackSource::Screenshare,
            TrackSource::ScreenshareAudio,
            TrackSource::Unknown,
        ] {
            let hold = library.hold_publication_for_test(HeldPublication::Answered(source));
            held.push((source, hold));
        }
        ann.engine.simulate_full_reconnect();
        let mut releases = Vec::new();
        for (source, hold) in held {
            releases.push(entered(&format!("the answer of {source:?}"), hold).await);
        }
        ann.block().await;
        let installed = next_session(&library);
        ann.engine.simulate_full_reconnect();
        step("the second reconnect gets the time to overtake the held publications");
        let mut state = ann.engine.state();
        let overtook = tokio::time::timeout(
            OVERTAKES,
            state.wait_for(|state| state.connection == Connection::Connected),
        )
        .await
        .is_ok();
        for release in releases {
            let _ = release.send(());
        }
        session_replaced(installed).await;
        ann.until_connected().await;
        ann.until_at_the_server(&BLOCKED).await;
        ben.sees_camera(&ann, YELLOW, GREEN).await;
        ben.sees_share(&ann, GREEN, YELLOW).await;
        ann.unblock().await;
        every_track_arrives(&ann, &ben).await;
        assert!(!overtook, "the session was replaced under the publications");
    })
    .await;
}

/// The second full reconnect ends before the first one took a track: both have read the
/// same tracks. Each track is published once, and the room says that it is connected only
/// after the last of the two has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn two_reconnects_that_read_the_same_tracks_publish_each_once() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let library = ann.library().await;
        let first = library.hold_publication_for_test(HeldPublication::Again);
        let second = library.hold_publication_for_test(HeldPublication::Again);
        ann.engine.simulate_full_reconnect();
        let first = entered("the first reconnect", first).await;
        ann.engine.simulate_full_reconnect();
        let second = entered("the second reconnect", second).await;
        let _ = second.send(());
        ann.until_at_the_server(&EVERY).await;
        let early = ann.engine.state().borrow().connection;
        let _ = first.send(());
        ann.until_connected().await;
        every_track_arrives(&ann, &ben).await;
        assert_eq!(early, Connection::Reconnecting);
    })
    .await;
}

/// A track of the first reconnect waits for the session of the second one, and a block arrives
/// before the second one ends. No request goes out for the microphone, so nothing waits for its
/// answer, and the end of the block publishes it anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_block_while_a_track_waits_for_the_next_session_is_not_asked_against() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let library = ann.library().await;
        let begun =
            library.hold_publication_for_test(HeldPublication::Begun(TrackSource::Microphone));
        ann.engine.simulate_full_reconnect();
        let begun = entered("the microphone is to be published again", begun).await;
        let installed = library.hold_publication_for_test(HeldPublication::Installed);
        ann.engine.simulate_full_reconnect();
        let installed = entered("the second session, before its reconnect ends", installed).await;
        let _ = begun.send(());
        ann.block().await;
        let _ = installed.send(());
        let released = tokio::time::Instant::now();
        ann.until_connected().await;
        let waited = released.elapsed();
        ann.until_at_the_server(&BLOCKED).await;
        ann.unblock().await;
        every_track_arrives(&ann, &ben).await;
        assert!(waited < WITHOUT_A_REFUSED_REQUEST, "waited {waited:?}");
    })
    .await;
}

/// A request that the session before never answers: the permission is taken after the call
/// library read it, and the media server does not answer the request for a source that the
/// person may not send. The reconnect does not wait for its end, and the call library makes the
/// request again in the new session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_request_without_an_answer_is_made_again_in_the_new_session() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two().await;
        let library = ann.library().await;
        let asked =
            library.hold_publication_for_test(HeldPublication::Permitted(TrackSource::Camera));
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 320,
                height: 180,
            },
            false,
        );
        let track = LocalVideoTrack::create_video_track("late", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Camera,
            ..TrackPublishOptions::default()
        };
        let participant = library.clone();
        let request = tokio::spawn(async move {
            participant
                .publish_track(LocalTrack::Video(track), options)
                .await
        });
        let asked = entered("the request of the camera", asked).await;
        ann.permit(&["MICROPHONE"]).await;
        ann.until("the permission arrives", |state| !state.soundboard_allowed)
            .await;
        let _ = asked.send(());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !request.is_finished(),
            "the media server refuses the source"
        );
        ann.permit(&EVERY).await;
        ann.until("the permission arrives", |state| state.soundboard_allowed)
            .await;
        let started = tokio::time::Instant::now();
        assert!(ann.reconnect_overtakes().await, "the reconnect waits");
        let published = tokio::time::timeout(STEP, request).await.unwrap().unwrap();
        assert!(published.is_ok(), "{published:?}");
        eprintln!("published {:?} after the start", started.elapsed());
        ann.until_at_the_server(&["CAMERA", "MICROPHONE"]).await;
    })
    .await;
}

/// The call library needs longer than the wait of the engine for a withdrawn track, because
/// the publication of the camera and of the share is held. The tracks that return are still
/// those of the person, and neither capture ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_track_that_returns_late_during_a_reconnect_is_still_the_own_track() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two_with_every_track().await;
        let library = ann.library().await;
        let camera =
            library.hold_publication_for_test(HeldPublication::Answered(TrackSource::Camera));
        let share =
            library.hold_publication_for_test(HeldPublication::Answered(TrackSource::Screenshare));
        ann.engine.simulate_full_reconnect();
        let camera = entered("the answer of the camera", camera).await;
        let share = entered("the answer of the share", share).await;
        step("the wait of the engine for a withdrawn track passes");
        tokio::time::sleep(Duration::from_secs(12)).await;
        let _ = camera.send(());
        let _ = share.send(());
        ann.until_connected().await;
        every_track_arrives(&ann, &ben).await;
        assert_eq!(ann.camera.started(), 1);
        assert_eq!(ann.capture.started().len(), 1);
    })
    .await;
}

/// A track is unmuted between its request and the entry of its publication: the media server
/// does not keep the mute state of the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_track_unmuted_while_it_is_published_is_unmuted_at_the_media_server() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two().await;
        let library = ann.library().await;
        let held =
            library.hold_publication_for_test(HeldPublication::Answered(TrackSource::Unknown));
        let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 0);
        let track = LocalAudioTrack::create_audio_track("late", RtcAudioSource::Native(source));
        track.mute();
        let options = TrackPublishOptions {
            source: TrackSource::Unknown,
            ..TrackPublishOptions::default()
        };
        let (participant, published) = (library.clone(), track.clone());
        let request = tokio::spawn(async move {
            participant
                .publish_track(LocalTrack::Audio(published), options)
                .await
        });
        let release = entered("the answer of the track", held).await;
        track.unmute();
        let _ = release.send(());
        let publication = request.await.unwrap().unwrap();
        assert!(!publication.is_muted());
        step("the media server holds the track as unmuted");
        let started = tokio::time::Instant::now();
        while ann.muted_at_the_server("late").await != Some(false) {
            assert!(started.elapsed() < STEP, "the track stays muted");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
}
