//! The soundboard track (ADR 0709). The test of a call without a soundboard runs two clients
//! against the server of this repository. The other tests run engines, two in most of them,
//! and some a participant of the call library without an engine, in a room of the LiveKit
//! server of the test run, with a join token that the test signs with the key of that server:
//! the server of this repository grants no source Unknown yet, and an empty list of sources in
//! a token allows every source.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use junto_client_core::protocol::WorkspacePermission;
use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use junto_client_core::protocol::roles::CreateWorkspaceRole;
use junto_client_core::protocol::secret::CallToken;
use junto_media::audio::synthetic::{SyntheticHost, tone_level};
use junto_media::calls::{Phase, Withheld};
use junto_media::camera::synthetic::SyntheticCamera;
use junto_media::engine::soundboard::{Soundboard, SoundboardCheck};
use junto_media::engine::{
    Connection, Controls, Engine, EngineOptions, EngineState, MediaJoin, Person as Camera, Watching,
};
use junto_media::permission::FixedPermission;
use junto_media::share::synthetic::SyntheticCapture;
use livekit::prelude::{TrackSid, TrackSource};
use sha2::{Digest, Sha256};

use crate::limit::{limited, step};
use crate::scene::{
    ABSENT_DBFS, HEARD_DBFS, PATIENCE, Person, Room, account, log_into_test_output,
    media_server_shared, model_when, plain_voice,
};

const SOUND_HZ: f32 = 1_000.0;
/// The tone of a later play, which no earlier play holds.
const LATER_HZ: f32 = 1_500.0;
/// The bound of a step that no gate, sound length or deadline decides: a publication, a
/// subscription, the mute state after a stop.
const STEP: Duration = Duration::from_secs(15);
/// The length that an announce asks for: the gate of the listener cuts it to the longest sound
/// of the protocol.
const LONGEST: Duration = Duration::from_secs(10);
/// How long a gate stays open after its announce: the longest sound and the margin.
const GATE: Duration = Duration::from_secs(11);
/// The bound of a step that a gate, the length of a sound or a deadline decides. A test runs
/// at most three such steps after one announce and checks that they ended inside the gate.
const SHORT: Duration = Duration::from_secs(3);
/// The bound of the publication again after a full new connection of the call library.
const REPUBLISH: Duration = Duration::from_secs(5);
/// A sound that outlasts every step of the longest test.
const LONG: Duration = Duration::from_secs(160);

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let value = chunk.iter().enumerate().fold(0u32, |value, (index, byte)| {
            value | u32::from(*byte) << (16 - 8 * index)
        });
        for index in 0..=chunk.len() {
            text.push(char::from(
                ALPHABET[(value >> (18 - 6 * index) & 63) as usize],
            ));
        }
    }
    text
}

/// The sources that a token lets its participant send.
fn sources_of_token(token: &str) -> Vec<String> {
    let claims = token.split('.').nth(1).expect("the claims of the token");
    let (mut bytes, mut held, mut bits) = (Vec::new(), 0u32, 0);
    for letter in claims.bytes().filter(|letter| *letter != b'=') {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'-' => 62,
            _ => 63,
        };
        held = (held << 6 | u32::from(value)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits & 0xff) as u8);
        }
    }
    let claims: serde_json::Value = serde_json::from_slice(&bytes).expect("the claims");
    claims["video"]["canPublishSources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| source.as_str().map(str::to_lowercase))
        .collect()
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| block.iter().map(|key| key ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

/// A join token of the LiveKit server of the test run for one room, with every source.
pub(super) fn token(room: &str, identity: &str) -> CallToken {
    CallToken::new(signed(identity, join_grant(room)))
}

/// A join token whose permission lists only the microphone, as the join token of the server of
/// this repository does for a person who may use the soundboard.
fn microphone_token(room: &str, identity: &str) -> CallToken {
    let mut grant = join_grant(room);
    grant["canPublishSources"] = serde_json::json!(["microphone"]);
    CallToken::new(signed(identity, grant))
}

fn join_grant(room: &str) -> serde_json::Value {
    serde_json::json!({
        "room": room,
        "roomJoin": true,
        "canSubscribe": true,
        "canPublish": true,
        "canPublishData": false,
    })
}

/// A token of the LiveKit server of the test run with this grant.
fn signed(identity: &str, video: serde_json::Value) -> String {
    let key = std::env::var("JUNTO_TEST_LIVEKIT_API_KEY").expect("the key of the media server");
    let secret = std::env::var("JUNTO_TEST_LIVEKIT_API_SECRET").expect("its secret");
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let claims = serde_json::json!({
        "iss": key,
        "sub": identity,
        "name": identity,
        "nbf": now - 10,
        "exp": now + 3_600,
        "video": video,
    });
    let header = base64url(br#"{"alg":"HS256","typ":"JWT"}"#);
    let signed = format!("{header}.{}", base64url(claims.to_string().as_bytes()));
    let signature = base64url(&hmac_sha256(secret.as_bytes(), signed.as_bytes()));
    format!("{signed}.{signature}")
}

/// Sets the sources that a participant may publish, with the call of the API of the media
/// server that the room check of the server of this repository makes.
pub(super) async fn set_sources(room: &str, identity: &str, sources: &[&str]) {
    let body = serde_json::json!({
        "room": room,
        "identity": identity,
        "permission": {
            "can_subscribe": true,
            "can_publish": true,
            "can_publish_data": false,
            "can_publish_sources": sources,
        },
    });
    room_service(room, "UpdateParticipant", body).await;
}

/// The media server lets the participant send the source Unknown now, by its own record.
async fn server_allows_unknown(room: &str, identity: &str) -> bool {
    let body = serde_json::json!({ "room": room, "identity": identity });
    let participant = room_service(room, "GetParticipant", body).await;
    let permission = &participant["permission"];
    let sources = permission
        .get("canPublishSources")
        .or_else(|| permission.get("can_publish_sources"))
        .and_then(|sources| sources.as_array())
        .cloned()
        .unwrap_or_default();
    sources.is_empty() || sources.iter().any(|source| source == "UNKNOWN")
}

/// One call of the room service of the media server, as an administrator of the room.
pub(super) async fn room_service(
    room: &str,
    method: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let api = std::env::var("JUNTO_TEST_LIVEKIT_API_URL").expect("the API of the media server");
    let api = url::Url::parse(&api).unwrap();
    let (host, port) = (
        api.host_str().unwrap(),
        api.port_or_known_default().unwrap(),
    );
    let body = body.to_string();
    let admin = signed(
        "test-admin",
        serde_json::json!({ "room": room, "roomAdmin": true }),
    );
    let request = format!(
        "POST /twirp/livekit.RoomService/{method} HTTP/1.1\r\nHost: {host}:{port}\r\n\
         Authorization: Bearer {admin}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect((host, port)).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let (_, content) = answer.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(content).unwrap()
}

/// A sound of the soundboard: a tone, `millis` long.
fn sound(millis: usize) -> Arc<[i16]> {
    tone(SOUND_HZ, millis)
}

fn tone(hz: f32, millis: usize) -> Arc<[i16]> {
    (0..millis * 48)
        .map(|index| {
            let time = index as f32 / 48_000.0;
            (8_000.0 * (std::f32::consts::TAU * hz * time).sin()) as i16
        })
        .collect()
}

const FIRST_SEAT: &str = "0123456789abcdef0123456789abcdef";
/// The seat of a second device of an account: greater than the first.
const SECOND_SEAT: &str = "fedcba9876543210fedcba9876543210";

/// One device in the room: an engine with a tone as its microphone and a sink that measures.
pub(super) struct App {
    pub(super) engine: Engine,
    pub(super) host: SyntheticHost,
    camera: SyntheticCamera,
    pub(super) account: AccountId,
    hz: f32,
}

impl App {
    pub(super) fn new(room: &str, hz: f32, controls: Controls) -> Self {
        Self::seat(room, hz, controls, AccountId::generate(), FIRST_SEAT)
    }

    /// A device of this account in this seat.
    fn seat(room: &str, hz: f32, controls: Controls, account: AccountId, seat: &str) -> Self {
        let identity = format!("{account}:{seat}");
        Self::joined(hz, controls, account, token(room, &identity))
    }

    fn joined(hz: f32, controls: Controls, account: AccountId, token: CallToken) -> Self {
        let host = SyntheticHost::with_tone(hz);
        let camera = SyntheticCamera::new();
        let engine = Engine::start(
            &tokio::runtime::Handle::current(),
            EngineOptions {
                camera: Arc::new(camera.clone()),
                host: Arc::new(host.clone()),
                permission: Arc::new(FixedPermission::allowed()),
                capture: Arc::new(SyntheticCapture::new()),
            },
            MediaJoin {
                url: std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server"),
                token,
                shares: 3,
            },
            plain_voice(),
            controls,
            HashMap::new(),
            Watching::default(),
        );
        Self {
            engine,
            host,
            camera,
            account,
            hz,
        }
    }

    fn hears(&self, hz: f32) -> f32 {
        let (played, rate) = self.host.played(Duration::from_millis(500));
        tone_level(&played, rate, hz)
    }

    pub(super) async fn check(&self) -> SoundboardCheck {
        self.engine
            .soundboard_check()
            .await
            .expect("the engine runs")
    }

    async fn until_level(&self, hz: f32, what: &str, holds: impl Fn(f32) -> bool) -> f32 {
        self.until_level_within(STEP, hz, what, holds).await
    }

    async fn until_level_within(
        &self,
        patience: Duration,
        hz: f32,
        what: &str,
        holds: impl Fn(f32) -> bool,
    ) -> f32 {
        step(format!("{what}: {hz} Hz"));
        let started = tokio::time::Instant::now();
        loop {
            let level = self.hears(hz);
            let elapsed = started.elapsed();
            assert!(
                elapsed < patience || !holds(level),
                "{what} held only after {elapsed:?}, past {patience:?}"
            );
            if holds(level) {
                return level;
            }
            assert!(
                elapsed < patience,
                "after {patience:?} this did not hold: {what}; {hz} Hz is at {level} dBFS; {:?}",
                self.check().await
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits until `holds` accepts a check of the engine, and returns that check.
    pub(super) async fn until_check(
        &self,
        what: &str,
        holds: impl Fn(&SoundboardCheck) -> bool,
    ) -> SoundboardCheck {
        self.until_check_within(STEP, what, holds).await
    }

    async fn until_check_within(
        &self,
        patience: Duration,
        what: &str,
        holds: impl Fn(&SoundboardCheck) -> bool,
    ) -> SoundboardCheck {
        step(what);
        let started = tokio::time::Instant::now();
        loop {
            let check = self.check().await;
            let elapsed = started.elapsed();
            assert!(
                elapsed < patience || !holds(&check),
                "{what} held only after {elapsed:?}, past {patience:?}: {check:?}"
            );
            if holds(&check) {
                return check;
            }
            assert!(
                elapsed < patience,
                "after {patience:?} this did not hold: {what}; {check:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The level of a tone stays below `limit` for `span`.
    async fn stays_below(&self, hz: f32, limit: f32, span: Duration) {
        let started = tokio::time::Instant::now();
        while started.elapsed() < span {
            let level = self.hears(hz);
            assert!(level < limit, "{hz} Hz is at {level} dBFS");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Opens the gate of a person: the play and the time at which the gate opened.
    pub(super) fn announce(&self, of: &App) -> (SoundPlayId, tokio::time::Instant) {
        let play = SoundPlayId::generate();
        let opened = tokio::time::Instant::now();
        self.engine.soundboard(Soundboard::Announce {
            person: of.account,
            play,
            length: LONGEST,
        });
        (play, opened)
    }
}

/// The steps since a gate opened ended while it was open: what they saw was not its close.
fn inside_gate(opened: tokio::time::Instant, what: &str) {
    assert!(
        opened.elapsed() < GATE,
        "{what} took {:?}, past the gate",
        opened.elapsed()
    );
}

pub(super) fn muted_track() -> (String, TrackSource, bool) {
    ("soundboard".to_owned(), TrackSource::Unknown, true)
}

fn room_name() -> String {
    format!("soundboard-{}", uuid::Uuid::new_v4())
}

/// Two engines in one room that hear each other.
async fn two(controls: Controls) -> (App, App) {
    two_in(&room_name(), controls).await
}

async fn two_in(room: &str, controls: Controls) -> (App, App) {
    let (ann, ben) = (
        App::new(room, 440.0, controls),
        App::new(room, 880.0, Controls::default()),
    );
    ben.until_level_within(PATIENCE, ann.hz, "Ben hears Ann", |level| {
        level > HEARD_DBFS
    })
    .await;
    (ann, ben)
}

pub(super) fn soundboard_tracks(check: &SoundboardCheck) -> Vec<&(String, TrackSource, bool)> {
    check
        .own
        .iter()
        .filter(|(name, _, _)| name == "soundboard")
        .collect()
}

/// Two clients in a call send no soundboard command, and each
/// publishes and receives the tracks that it does on `main`: its microphone, and the
/// microphone of the other. The list of `main` is what this test gave on the base commit,
/// whose media engine is that of `main`, before the soundboard was added.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_call_without_a_soundboard_has_the_tracks_of_main() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Acme", &ann, "Ann").await;
        room.member(&ann_at, &ben, "Ben").await;
        ann.calls.set_voice(plain_voice());
        ben.calls.set_voice(plain_voice());
        ann.enter(room.target).await;
        ben.enter(room.target).await;
        ben.until_heard(&ann).await;
        ann.until_heard(&ben).await;
        for (listener, other) in [(&ann, &ben), (&ben, &ann)] {
            let check = listener.calls.sound_check().await.unwrap();
            let other_identity = other.calls.view().call.unwrap().identity;
            let mut tracks: Vec<(String, String, String, bool)> = check
                .remote_participants
                .iter()
                .flat_map(|participant| {
                    let identity = participant.identity().as_str().to_owned();
                    participant
                        .track_publications()
                        .into_values()
                        .map(move |publication| {
                            (
                                identity.clone(),
                                format!("{:?}", publication.source()),
                                publication.name(),
                                publication.is_subscribed(),
                            )
                        })
                })
                .collect();
            tracks.sort();
            assert!(
                tracks.iter().all(|(_, source, _, _)| source != "Unknown"),
                "{tracks:?}"
            );
            assert_eq!(
                tracks,
                [(
                    other_identity,
                    "Microphone".to_owned(),
                    "microphone".to_owned(),
                    true
                )]
            );
            assert_eq!(check.own_track, Some(false), "the own microphone track");
            assert_eq!(check.remote_share_tracks, []);
        }
    })
    .await;
}

/// The microphone track carries nothing of a sound: with no soundboard command, and while a
/// sound plays into the soundboard track of the same device, a listener whose gate of that
/// person is closed hears the microphone and nothing of the sound. The frames of the pump
/// byte for byte: `engine::soundboard::tests::the_microphone_frames_are_those_of_the_frame_queue_with_and_without_a_sound`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_microphone_track_carries_nothing_of_a_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ben.stays_below(SOUND_HZ, ABSENT_DBFS, Duration::from_secs(1))
            .await;
        let check = ann.check().await;
        assert!(soundboard_tracks(&check).is_empty(), "{check:?}");
        assert_eq!(
            check.player, None,
            "a call without a soundboard command has no player"
        );

        // Two steps and three seconds.
        let length = Duration::from_secs(40);
        let played = tokio::time::Instant::now();
        ann.engine.soundboard(Soundboard::Play(
            sound(length.as_millis() as usize),
            tokio::time::Instant::now(),
        ));
        ben.until_check("Ben receives the soundboard track of Ann", |check| {
            check.received == [(ann.account, 0.0)]
        })
        .await;
        ann.until_level_within(SHORT, SOUND_HZ, "Ann hears her sound", |level| {
            level > HEARD_DBFS
        })
        .await;
        ben.stays_below(SOUND_HZ, ABSENT_DBFS, Duration::from_secs(3))
            .await;
        assert!(played.elapsed() < length, "the sound ended");
        let heard = ben.hears(ann.hz);
        assert!(
            heard > HEARD_DBFS,
            "the microphone of Ann is at {heard} dBFS"
        );
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_prepare_publishes_one_muted_soundboard_track_of_source_unknown() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published and muted", |check| {
            soundboard_tracks(check) == [&("soundboard".to_owned(), TrackSource::Unknown, true)]
        })
        .await;
        ann.engine.soundboard(Soundboard::Prepare);
        // The actor starts an attempt while it handles the prepare, before this check.
        let check = ann.check().await;
        assert_eq!(check.attempts, 1, "a second publication attempt: {check:?}");
        ben.until_check("Ben receives it", |check| {
            check.received == [(ann.account, 0.0)]
        })
        .await;
        let check = ann.check().await;
        assert_eq!(soundboard_tracks(&check).len(), 1, "{check:?}");
        assert_eq!(
            check
                .own
                .iter()
                .filter(|(_, source, _)| *source == TrackSource::Unknown)
                .count(),
            1
        );
    })
    .await;
}

/// After a real prepare the priming runs, and the snapshot
/// in which it runs shows no listen: the priming adds no sound of this device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_priming_of_a_prepare_runs_with_no_listen() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        step("the priming runs");
        let started = tokio::time::Instant::now();
        let check = loop {
            let check = ann.check().await;
            if check.priming {
                break check;
            }
            assert!(started.elapsed() < STEP, "no priming: {check:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(
            !check.listening,
            "the priming runs with a listen: {check:?}"
        );
        ann.until_check("the priming ended and the track is muted", |check| {
            !check.priming && soundboard_tracks(check) == [&muted_track()]
        })
        .await;
        assert!(!ann.check().await.listening);
    })
    .await;
}

/// The listener hears a sound only while the gate of the player is open, the player is not
/// muted for it and its volume is above 0; a stop silences it, and the end of the connection
/// of the player drops the track. A listen is heard on this device only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_listener_hears_a_sound_only_through_an_open_gate_and_its_own_settings() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        let played = tokio::time::Instant::now();
        ann.engine.soundboard(Soundboard::Play(
            sound(LONG.as_millis() as usize),
            tokio::time::Instant::now(),
        ));
        ben.until_check("Ben receives the soundboard track of Ann", |check| {
            check.received.len() == 1
        })
        .await;
        ben.stays_below(SOUND_HZ, ABSENT_DBFS, Duration::from_secs(1))
            .await;

        let (_, opened) = ben.announce(&ann);
        ben.until_level_within(SHORT, SOUND_HZ, "the gate is open", |level| {
            level > HEARD_DBFS
        })
        .await;
        ben.engine
            .soundboard(Soundboard::MutePerson(ann.account, true));
        ben.until_level_within(SHORT, SOUND_HZ, "Ann is muted", |level| level < ABSENT_DBFS)
            .await;
        ben.engine
            .soundboard(Soundboard::MutePerson(ann.account, false));
        ben.until_level_within(SHORT, SOUND_HZ, "Ann is not muted", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the mute of a person");

        let (_, opened) = ben.announce(&ann);
        ben.engine.soundboard(Soundboard::Volume(0.0));
        ben.until_level_within(SHORT, SOUND_HZ, "the volume is 0", |level| {
            level < ABSENT_DBFS
        })
        .await;
        ben.engine.soundboard(Soundboard::Volume(1.0));
        ben.until_level_within(SHORT, SOUND_HZ, "the volume is back", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the volume");

        let (play, opened) = ben.announce(&ann);
        ben.until_level_within(SHORT, SOUND_HZ, "a new play", |level| level > HEARD_DBFS)
            .await;
        ben.engine.soundboard(Soundboard::Ended {
            person: ann.account,
            play,
        });
        ben.until_level_within(SHORT, SOUND_HZ, "the play ended", |level| {
            level < ABSENT_DBFS
        })
        .await;
        inside_gate(opened, "the end of a play");

        let (_, opened) = ben.announce(&ann);
        ben.until_level_within(SHORT, SOUND_HZ, "another play", |level| level > HEARD_DBFS)
            .await;
        assert!(played.elapsed() < LONG, "the sound ended before the stop");
        ann.engine.soundboard(Soundboard::Stop);
        ben.until_level_within(SHORT, SOUND_HZ, "the stop", |level| level < ABSENT_DBFS)
            .await;
        inside_gate(opened, "the stop");
        ann.until_check("the track is muted", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;

        ben.engine.soundboard(Soundboard::Listen(sound(5_000)));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben listens", |level| level > HEARD_DBFS)
            .await;
        assert!(ann.hears(SOUND_HZ) < ABSENT_DBFS, "{}", ann.hears(SOUND_HZ));
        let check = ben.check().await;
        assert!(
            check
                .own
                .iter()
                .all(|(_, source, _)| *source != TrackSource::Unknown),
            "a listen publishes nothing: {check:?}"
        );

        ann.engine.close().await;
        ben.until_check("the track of Ann is dropped", |check| {
            check.received.is_empty()
        })
        .await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_sound_raises_no_speaking_level_of_the_player() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let muted = Controls {
            muted: true,
            ..Controls::default()
        };
        let (ann, ben) = (
            App::new(&room, 440.0, muted),
            App::new(&room, 880.0, Controls::default()),
        );
        ann.until_level(ben.hz, "Ann hears Ben", |level| level > HEARD_DBFS)
            .await;
        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the sound", |level| {
            level > HEARD_DBFS
        })
        .await;
        let levels = ben.engine.levels();
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_secs(3) {
            let ann_level = levels.borrow().people.get(&ann.account).copied();
            assert!(
                ann_level.is_none_or(|level| level.level < 0.05 && !level.speaking),
                "{ann_level:?}"
            );
            assert!(ben.hears(SOUND_HZ) > HEARD_DBFS);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        inside_gate(opened, "the levels while the sound is heard");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_prepare_during_a_camera_publication_publishes_after_it() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        ann.engine.start_camera(None);
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published", |check| {
            !soundboard_tracks(check).is_empty()
        })
        .await;
        let check = ann.check().await;
        assert!(
            check.guards.first() == Some(&true),
            "the prepare was handled while the camera publication was under way: {check:?}"
        );
        assert_eq!(check.guards.last(), Some(&false), "{check:?}");
        let beside = check.beside.clone().unwrap_or_default();
        assert!(beside.contains(&TrackSource::Camera), "{check:?}");
        assert!(
            check
                .own
                .iter()
                .any(|(_, source, _)| *source == TrackSource::Camera),
            "{check:?}"
        );
    })
    .await;
}

/// A participant of the room without an engine: what the media server tells it is what every
/// listener sees first.
async fn observer(
    room: &str,
) -> (
    livekit::Room,
    tokio::sync::mpsc::UnboundedReceiver<livekit::RoomEvent>,
) {
    let mut options = livekit::RoomOptions::default();
    options.auto_subscribe = false;
    let url = std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server");
    livekit::Room::connect(&url, token(room, "observer").expose(), options)
        .await
        .expect("the observer joins")
}

/// The first publication of the player that the observer sees with this name: its identifier
/// and whether it is muted.
async fn first_sight(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<livekit::RoomEvent>,
    of: &App,
    name: &str,
) -> (TrackSid, bool) {
    step(format!("the observer sees the track {name}"));
    let player = of.account.to_string();
    loop {
        let event = tokio::time::timeout(PATIENCE, events.recv())
            .await
            .expect("the observer saw the publication")
            .expect("the observer is in the room");
        if let livekit::RoomEvent::TrackPublished {
            publication,
            participant,
        } = event
            && publication.name() == name
            && participant.identity().as_str().starts_with(&player)
        {
            return (publication.sid(), publication.is_muted());
        }
    }
}

/// The mute states of the publication `sid` that the observer saw, each with the time after
/// the first sight at which the test took it, the first being the state of the first sight.
/// It ends once the track was seen unmuted and then muted again, or at `until`.
async fn mute_changes(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<livekit::RoomEvent>,
    sid: &TrackSid,
    muted: bool,
    seen_at: tokio::time::Instant,
    until: tokio::time::Instant,
) -> Vec<(Duration, bool)> {
    let mut changes = vec![(Duration::ZERO, muted)];
    while remuted(&changes).is_none() {
        let Ok(Some(event)) = tokio::time::timeout_at(until, events.recv()).await else {
            break;
        };
        let state = match event {
            livekit::RoomEvent::TrackMuted { publication, .. } if publication.sid() == *sid => true,
            livekit::RoomEvent::TrackUnmuted { publication, .. } if publication.sid() == *sid => {
                false
            }
            _ => continue,
        };
        changes.push((seen_at.elapsed(), state));
    }
    changes
}

/// The time of the first mute seen after the track was seen unmuted.
fn remuted(changes: &[(Duration, bool)]) -> Option<Duration> {
    let unmuted = changes.iter().position(|(_, muted)| !muted)?;
    changes[unmuted..]
        .iter()
        .find(|(_, muted)| *muted)
        .map(|(at, _)| *at)
}

/// The soundboard track is muted when the call library publishes it, at a prepare and at a
/// first play; the priming of a prepare and a play unmute it after the answer, so the first
/// sight of a listener is muted or unmuted (ADR 0709). After a prepare the observer sees the
/// track unmuted by the priming and then muted again within 2 s of its first sight.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_soundboard_track_is_published_muted() {
    limited(async {
        let _media = media_server_shared().await;
        for what in ["prepare", "play"] {
            let room = room_name();
            let (seen, mut events) = observer(&room).await;
            let ann = App::new(&room, 440.0, Controls::default());
            first_sight(&mut events, &ann, "microphone").await;
            let prepare = what == "prepare";
            ann.engine.soundboard(if prepare {
                Soundboard::Prepare
            } else {
                Soundboard::Play(sound(5_000), tokio::time::Instant::now())
            });
            let (sid, muted) = first_sight(&mut events, &ann, "soundboard").await;
            let seen_at = tokio::time::Instant::now();
            ann.until_check("the answer to the publication", |check| {
                !check.published_muted.is_empty()
            })
            .await;
            let check = ann.check().await;
            assert_eq!(check.published_muted, [true], "{what}: {check:?}");
            if prepare {
                let limit = Duration::from_secs(2);
                let changes =
                    mute_changes(&mut events, &sid, muted, seen_at, seen_at + limit).await;
                assert!(
                    remuted(&changes).is_some_and(|at| at <= limit),
                    "not unmuted and muted again within 2 s of the first sight: {changes:?}"
                );
                assert!(!ann.check().await.priming, "{changes:?}");
            }
            ann.engine.close().await;
            let _ = seen.close().await;
        }
    })
    .await;
}

/// Prepares the soundboard track of Ann, waits until Ben receives it, and withdraws it: the
/// identifier of the withdrawn publication and of its track object.
async fn prepared_then_withdrawn(ann: &App, ben: &App) -> (TrackSid, Option<String>) {
    ann.engine.soundboard(Soundboard::Prepare);
    ann.until_check("the soundboard track is published", |check| {
        check.soundboard.len() == 1 && check.track.is_some()
    })
    .await;
    let before = ann.check().await;
    let (sid, track) = before.soundboard[0].clone();
    assert_eq!(track, before.track, "{before:?}");
    ben.until_check("Ben receives the soundboard track of Ann", |check| {
        check.received.len() == 1
    })
    .await;
    ann.engine.soundboard_withdraw();
    ann.until_check("the soundboard track is gone", |check| {
        soundboard_tracks(check).is_empty()
    })
    .await;
    ben.until_check("Ben dropped it", |check| check.received.is_empty())
        .await;
    (sid, track)
}

/// After a play, one soundboard publication under a new identifier with the track object of
/// before, and Ben hears the sound.
async fn published_again_and_heard(ann: &App, ben: &App, old: &(TrackSid, Option<String>)) {
    ann.until_check("the soundboard track is published again", |check| {
        check.soundboard.len() == 1 && check.soundboard[0].0 != old.0
    })
    .await;
    let check = ann.check().await;
    assert_eq!(
        check.soundboard[0].1, old.1,
        "the same track object: {check:?}"
    );
    assert_eq!(check.track, old.1, "{check:?}");
    ben.until_check("Ben receives the soundboard track again", |check| {
        check.received.len() == 1
    })
    .await;
    let (_, opened) = ben.announce(ann);
    ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the sound", |level| {
        level > HEARD_DBFS
    })
    .await;
    inside_gate(
        opened,
        "the sound on the publication of the same track object",
    );
    let check = ann.check().await;
    assert_eq!(check.soundboard.len(), 1, "{check:?}");
    ann.engine.soundboard(Soundboard::Stop);
}

fn microphone_of(check: &SoundboardCheck) -> Option<TrackSid> {
    check
        .publications
        .iter()
        .find(|(name, _)| name == "microphone")
        .map(|(_, sid)| sid.clone())
}

/// A publication withdrawn in the same session is published again with the same track object.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_lost_soundboard_publication_is_published_again() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        let old = prepared_then_withdrawn(&ann, &ben).await;
        ann.engine
            .soundboard(Soundboard::Play(sound(60_000), tokio::time::Instant::now()));
        published_again_and_heard(&ann, &ben, &old).await;
    })
    .await;
}

/// A publication that a full new connection does not publish again, because it was not in the
/// map, is published again in the new session with the same track object.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_publication_lost_before_a_full_new_connection_is_published_again_in_the_new_session() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        let old = prepared_then_withdrawn(&ann, &ben).await;
        let microphone = microphone_of(&ann.check().await);
        assert!(microphone.is_some());
        ann.engine.simulate_full_reconnect();
        ann.until_check(
            "the microphone is published again and the room is connected",
            |check| {
                check.connected && microphone_of(check).is_some_and(|sid| Some(sid) != microphone)
            },
        )
        .await;
        assert!(soundboard_tracks(&ann.check().await).is_empty());
        ann.engine
            .soundboard(Soundboard::Play(sound(60_000), tokio::time::Instant::now()));
        published_again_and_heard(&ann, &ben, &old).await;
    })
    .await;
}

/// The read says lost while the publication is in the map: the next prepare takes the
/// publication of the kept track object and makes no request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_wrong_loss_takes_the_publication_in_the_map_with_no_request() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published and muted", |check| {
            soundboard_tracks(check) == [&muted_track()] && check.track.is_some()
        })
        .await;
        ben.until_check("Ben receives the soundboard track of Ann", |check| {
            check.received.len() == 1
        })
        .await;
        let before = ann.check().await;
        ann.engine.soundboard_lose();
        let lost = ann.check().await;
        assert_eq!(lost.track, None, "{lost:?}");
        assert_eq!(lost.soundboard, before.soundboard, "{lost:?}");
        ann.engine.soundboard(Soundboard::Prepare);
        let after = ann.check().await;
        assert_eq!(after.track, before.track, "{after:?}");
        assert_eq!(after.soundboard, before.soundboard, "{after:?}");
        assert_eq!(after.attempts, before.attempts, "no request: {after:?}");
        assert_eq!(soundboard_tracks(&after), [&muted_track()]);
        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the sound", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the sound on the taken publication");
        let check = ann.check().await;
        assert_eq!(check.soundboard, before.soundboard, "{check:?}");
        assert_eq!(check.attempts, before.attempts, "{check:?}");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

/// The actor reads the time of a publication attempt after its reads of the map: a wait whose
/// end comes while the actor reads makes no attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_publication_whose_end_comes_during_the_reads_of_the_actor_is_not_made() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        ann.engine
            .soundboard_publish_late(Duration::from_millis(100), Duration::from_millis(300));
        let check = ann.check().await;
        assert_eq!(check.guards, [false], "the step ran: {check:?}");
        assert_eq!(check.attempts, 0, "{check:?}");
        assert_eq!(check.track, None, "{check:?}");
        assert!(soundboard_tracks(&check).is_empty(), "{check:?}");
        ann.engine
            .soundboard_publish_late(Duration::from_secs(5), Duration::from_millis(10));
        ann.until_check("a publication whose end comes later is made", |check| {
            check.attempts == 1 && soundboard_tracks(check) == [&muted_track()]
        })
        .await;
    })
    .await;
}

/// The subscription of a publication reaches the soundboard of the listener after the
/// publication was removed, then the same track object is published again: the listener
/// receives the current publication, stays subscribed to it and hears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_late_subscription_of_a_removed_publication_leaves_the_current_one_received() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ben.engine.soundboard_hold_subscription();
        ben.check().await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published", |check| {
            check.soundboard.len() == 1 && check.track.is_some()
        })
        .await;
        let removed = ann.check().await.soundboard[0].0.clone();
        ben.until_check("Ben holds the subscription", |check| {
            check.held_subscriptions == [removed.clone()] && check.received.is_empty()
        })
        .await;
        ann.engine.soundboard_withdraw();
        ben.until_check("the publication left the room of Ben", |check| {
            check.remote.is_empty()
        })
        .await;
        ben.engine.soundboard_release_subscription();
        let check = ben.check().await;
        assert_eq!(check.received_tracks, [], "nothing was built: {check:?}");
        assert_eq!(check.held_subscriptions, [], "{check:?}");
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published again", |check| {
            check.soundboard.len() == 1 && check.soundboard[0].0 != removed
        })
        .await;
        let current = ann.check().await.soundboard[0].0.clone();
        let expected = [(ann.account, current.clone())];
        ben.until_check("Ben receives the current publication", |check| {
            check.received_tracks == expected
        })
        .await;
        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the sound", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the sound on the current publication");
        let check = ben.check().await;
        assert_eq!(check.received_tracks, expected, "{check:?}");
        assert_eq!(check.remote, [(current, true)], "{check:?}");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

/// A second seat of the account of Ann joins the room and prepares: Ben receives both
/// soundboard tracks of Ann and plays the one of the seat that joined last. When that seat
/// leaves, the track of the first seat plays with no new subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_second_seat_of_a_person_is_received_beside_the_first_and_heard_after_it_goes() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("seat 1 publishes its soundboard track", |check| {
            check.soundboard.len() == 1 && check.track.is_some()
        })
        .await;
        let first = ann.check().await.soundboard[0].0.clone();
        received_by(&ben, &ann, &first).await;

        let second_seat = App::seat(&room, 660.0, Controls::default(), ann.account, SECOND_SEAT);
        second_seat.engine.soundboard(Soundboard::Prepare);
        second_seat
            .until_check("seat 2 publishes its soundboard track", |check| {
                check.soundboard.len() == 1 && check.track.is_some()
            })
            .await;
        let second = second_seat.check().await.soundboard[0].0.clone();
        let mut both = vec![(ann.account, first.clone()), (ann.account, second.clone())];
        both.sort_by(|a, b| a.1.cmp(&b.1));
        let mut remote = vec![(first.clone(), true), (second.clone(), true)];
        remote.sort();
        ben.until_check("Ben receives both soundboard tracks of Ann", |check| {
            check.received_tracks == both && check.remote == remote
        })
        .await;

        let (_, opened) = ben.announce(&ann);
        let check = ben.check().await;
        let gains: Vec<(TrackSid, f32)> = check
            .received_tracks
            .iter()
            .zip(&check.received)
            .map(|((_, sid), (_, gain))| (sid.clone(), *gain))
            .collect();
        let mut expected = vec![(first.clone(), 0.0), (second.clone(), 1.0)];
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(gains, expected, "the track of seat 2 plays: {check:?}");
        second_seat.engine.soundboard(Soundboard::Play(
            tone(LATER_HZ, 8_000),
            tokio::time::Instant::now(),
        ));
        ben.until_level_within(SHORT, LATER_HZ, "Ben hears seat 2", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the play of seat 2");

        second_seat.engine.close().await;
        let only_first = [(ann.account, first.clone())];
        ben.until_check("seat 2 left: Ben receives the track of seat 1", |check| {
            check.received_tracks == only_first
        })
        .await;
        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears seat 1", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the play of seat 1 after seat 2 left");
        let check = ben.check().await;
        assert_eq!(check.received_tracks, only_first, "{check:?}");
        assert_eq!(check.remote, [(first, true)], "{check:?}");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

/// The soundboard volume of the listener in the test of two attached tracks of one seat.
const VOLUME: f32 = 0.6;

/// A participant of the call library without an engine, in the first seat of an account,
/// that publishes two audio tracks of source Unknown. Its events and sources are kept with it.
async fn two_tracks_of_a_seat(
    room: &str,
    account: AccountId,
) -> (
    livekit::Room,
    tokio::sync::mpsc::UnboundedReceiver<livekit::RoomEvent>,
    Vec<livekit::webrtc::audio_source::native::NativeAudioSource>,
) {
    use livekit::webrtc::audio_source::native::NativeAudioSource;
    use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};

    let mut options = livekit::RoomOptions::default();
    options.auto_subscribe = false;
    let url = std::env::var("JUNTO_TEST_LIVEKIT_URL").expect("the media server");
    let identity = format!("{account}:{FIRST_SEAT}");
    let (seat, events) = livekit::Room::connect(&url, token(room, &identity).expose(), options)
        .await
        .expect("the seat joins");
    let mut sources = Vec::new();
    for name in ["soundboard-1", "soundboard-2"] {
        let source = NativeAudioSource::new(
            AudioSourceOptions {
                echo_cancellation: false,
                noise_suppression: false,
                auto_gain_control: false,
            },
            48_000,
            1,
            50,
        );
        let track = livekit::prelude::LocalAudioTrack::create_audio_track(
            name,
            RtcAudioSource::Native(source.clone()),
        );
        seat.local_participant()
            .publish_track(
                livekit::prelude::LocalTrack::Audio(track),
                livekit::options::TrackPublishOptions {
                    source: TrackSource::Unknown,
                    ..livekit::options::TrackPublishOptions::default()
                },
            )
            .await
            .expect("the seat publishes");
        sources.push(source);
    }
    (seat, events, sources)
}

/// Ben, who holds every soundboard subscription, and a participant of the call library in the
/// first seat of the account of Ann with two attached soundboard tracks whose subscriptions
/// Ben holds.
struct Attached {
    ben: App,
    ann: AccountId,
    seat: livekit::Room,
    _events: tokio::sync::mpsc::UnboundedReceiver<livekit::RoomEvent>,
    _sources: Vec<livekit::webrtc::audio_source::native::NativeAudioSource>,
    lo: TrackSid,
    hi: TrackSid,
}

impl Attached {
    async fn new(part: &str) -> Self {
        let room = room_name();
        let ann = AccountId::generate();
        let ben = App::new(&room, 880.0, Controls::default());
        ben.until_check_within(PATIENCE, "Ben is connected", |check| check.connected)
            .await;
        ben.engine.soundboard(Soundboard::Volume(VOLUME));
        ben.engine.soundboard_hold_every_subscription();
        ben.check().await;
        let (seat, events, sources) = two_tracks_of_a_seat(&room, ann).await;
        let mut sids: Vec<TrackSid> = seat
            .local_participant()
            .track_publications()
            .into_keys()
            .collect();
        sids.sort();
        let [lo, hi] = <[TrackSid; 2]>::try_from(sids).expect("two publications");
        let attached = Self {
            ben,
            ann,
            seat,
            _events: events,
            _sources: sources,
            lo,
            hi,
        };
        attached
            .ben
            .until_check(
                &format!("part {part}: Ben holds both subscriptions of attached tracks"),
                |check| {
                    let mut held = check.held_subscriptions.clone();
                    held.sort();
                    held == [attached.lo.clone(), attached.hi.clone()]
                        && check.remote == attached.remote()
                        && check.received_tracks.is_empty()
                },
            )
            .await;
        attached
    }

    /// The other track of the seat.
    fn other(&self, sid: &TrackSid) -> TrackSid {
        if *sid == self.lo {
            self.hi.clone()
        } else {
            self.lo.clone()
        }
    }

    fn remote(&self) -> [(TrackSid, bool); 2] {
        [(self.lo.clone(), true), (self.hi.clone(), true)]
    }

    fn both(&self) -> [(AccountId, TrackSid); 2] {
        [(self.ann, self.lo.clone()), (self.ann, self.hi.clone())]
    }

    /// A value for each of the two tracks, by identifier.
    fn each<T>(&self, sid: &TrackSid, of_sid: T, of_other: T) -> Vec<(TrackSid, T)> {
        let mut values = vec![(sid.clone(), of_sid), (self.other(sid), of_other)];
        values.sort_by(|a, b| a.0.cmp(&b.0));
        values
    }

    fn announce(&self) -> tokio::time::Instant {
        let opened = tokio::time::Instant::now();
        self.ben.engine.soundboard(Soundboard::Announce {
            person: self.ann,
            play: SoundPlayId::generate(),
            length: LONGEST,
        });
        opened
    }

    async fn close(self) {
        self.ben.engine.close().await;
        let _ = self.seat.close().await;
    }
}

/// For each received track, by its identifier: the gain that its source was given last.
fn gains(check: &SoundboardCheck) -> Vec<(TrackSid, f32)> {
    check
        .received_tracks
        .iter()
        .zip(&check.received)
        .map(|((_, sid), (_, gain))| (sid.clone(), *gain))
        .collect()
}

/// For each received track, by its identifier: its number of arrival, or none.
fn numbers(check: &SoundboardCheck) -> Vec<(TrackSid, Option<u64>)> {
    check
        .received_tracks
        .iter()
        .zip(&check.arrivals)
        .map(|((_, sid), number)| (sid.clone(), *number))
        .collect()
}

/// Two attached soundboard tracks of one seat whose subscription events Ben holds and releases
/// one by one: whichever identifier is greater, Ben plays the track whose event it handled
/// last, and a track whose event it has not handled plays only while neither has a number.
/// Each part releases the event of one of them first, with or without an announce before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn of_two_attached_tracks_of_a_seat_the_one_subscribed_last_plays() {
    limited(async {
        let _media = media_server_shared().await;
        for (part, first_hi, announce_first) in [
            ("A", true, false),
            ("B", true, true),
            ("C", false, false),
            ("D", false, true),
        ] {
            subscribed_last_part(part, first_hi, announce_first).await;
        }
    })
    .await;
}

async fn subscribed_last_part(part: &'static str, first_hi: bool, announce_first: bool) {
    let seat = Attached::new(part).await;
    let ben = &seat.ben;
    let (first, other) = if first_hi {
        (seat.hi.clone(), seat.lo.clone())
    } else {
        (seat.lo.clone(), seat.hi.clone())
    };
    let early = announce_first.then(|| seat.announce());
    if early.is_some() {
        let check = ben.check().await;
        assert_eq!(
            check.received_tracks,
            seat.both(),
            "part {part}: the announce receives both: {check:?}"
        );
        assert_eq!(
            numbers(&check),
            seat.each(&first, None, None),
            "part {part}: neither has a number: {check:?}"
        );
        assert_eq!(
            gains(&check),
            seat.each(&seat.hi, VOLUME, 0.0),
            "part {part}: the greater identifier plays: {check:?}"
        );
    }
    ben.engine.soundboard_release_subscription_of(first.clone());
    ben.until_check(
        &format!("part {part}: Ben receives both after the event of {first}"),
        |check| check.received_tracks == seat.both(),
    )
    .await;
    let check = ben.check().await;
    assert_eq!(
        numbers(&check),
        seat.each(&first, Some(1), None),
        "part {part}: {first} is numbered by its event, {other} has none: {check:?}"
    );
    assert_eq!(
        check.held_subscriptions,
        std::slice::from_ref(&other),
        "{check:?}"
    );
    let opened = early.unwrap_or_else(|| seat.announce());
    let check = ben.check().await;
    assert_eq!(
        gains(&check),
        seat.each(&first, VOLUME, 0.0),
        "part {part}: {first}, the numbered track, plays beside {other}, whose event the engine \
         has not handled: {check:?}"
    );
    ben.engine.soundboard_release_subscription_of(other.clone());
    let check = ben.check().await;
    assert_eq!(check.held_subscriptions, [], "{check:?}");
    assert_eq!(
        numbers(&check),
        seat.each(&first, Some(1), Some(2)),
        "part {part}: both numbered: {check:?}"
    );
    assert_eq!(
        gains(&check),
        seat.each(&other, VOLUME, 0.0),
        "part {part}: {other}, whose event came last, plays: {check:?}"
    );
    inside_gate(opened, &format!("part {part}: the gains after the events"));
    seat.close().await;
}

/// Two attached soundboard tracks of one seat whose subscription events Ben holds, and a test
/// command that drops one of them by its identifier as its unsubscribe or unpublish event does,
/// while the room still holds it: Ben then plays the other track, also after the event of that
/// other track and after an announce. Each order runs with the dropped track of the greater and
/// of the smaller identifier.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dropped_track_that_the_room_still_holds_does_not_play_in_place_of_the_other() {
    limited(async {
        let _media = media_server_shared().await;
        for (part, dropped_hi, drop_first) in [
            ("A", true, true),
            ("B", false, true),
            ("C", true, false),
            ("D", false, false),
        ] {
            dropped_part(part, dropped_hi, drop_first).await;
        }
    })
    .await;
}

/// With `drop_first`: an announce, the event of the dropped track, its drop, then the event of
/// the current track. Otherwise: both events, the drop, then an announce.
async fn dropped_part(part: &'static str, dropped_hi: bool, drop_first: bool) {
    let seat = Attached::new(part).await;
    let ben = &seat.ben;
    let (old, new) = if dropped_hi {
        (seat.hi.clone(), seat.lo.clone())
    } else {
        (seat.lo.clone(), seat.hi.clone())
    };
    let only_new = [(seat.ann, new.clone())];
    let opened = if drop_first {
        let opened = seat.announce();
        let check = ben.check().await;
        assert_eq!(check.received_tracks, seat.both(), "part {part}: {check:?}");
        assert_eq!(
            numbers(&check),
            seat.each(&old, None, None),
            "part {part}: the announce numbers neither: {check:?}"
        );
        ben.engine.soundboard_release_subscription_of(old.clone());
        let check = ben.check().await;
        assert_eq!(
            numbers(&check),
            seat.each(&old, Some(1), None),
            "part {part}: {check:?}"
        );
        assert_eq!(
            gains(&check),
            seat.each(&old, VOLUME, 0.0),
            "part {part}: {old}, the numbered track, plays: {check:?}"
        );
        ben.engine.soundboard_drop_received(old.clone());
        let check = ben.check().await;
        assert_eq!(check.received_tracks, only_new, "part {part}: {check:?}");
        assert_eq!(
            check.remote,
            seat.remote(),
            "the room holds both: {check:?}"
        );
        assert_eq!(
            gains(&check),
            [(new.clone(), VOLUME)],
            "part {part}: {new} plays after the drop of {old}: {check:?}"
        );
        ben.engine.soundboard_release_subscription_of(new.clone());
        opened
    } else {
        ben.engine.soundboard_release_subscription_of(old.clone());
        ben.engine.soundboard_release_subscription_of(new.clone());
        let check = ben.check().await;
        assert_eq!(check.received_tracks, seat.both(), "part {part}: {check:?}");
        assert_eq!(
            numbers(&check),
            seat.each(&old, Some(1), Some(2)),
            "part {part}: both numbered: {check:?}"
        );
        ben.engine.soundboard_drop_received(old.clone());
        let check = ben.check().await;
        assert_eq!(check.received_tracks, only_new, "part {part}: {check:?}");
        assert_eq!(
            check.remote,
            seat.remote(),
            "the room holds both: {check:?}"
        );
        seat.announce()
    };
    let check = ben.check().await;
    assert_eq!(check.held_subscriptions, [], "{check:?}");
    assert_eq!(
        check.received_tracks,
        seat.both(),
        "part {part}: {old} is received again from the room: {check:?}"
    );
    assert_eq!(
        numbers(&check),
        seat.each(&new, Some(2), None),
        "part {part}: {new} numbered, {old} without a number: {check:?}"
    );
    assert_eq!(
        gains(&check),
        seat.each(&new, VOLUME, 0.0),
        "part {part}: {new} plays, not {old}: {check:?}"
    );
    inside_gate(opened, &format!("part {part}: the gains after the drop"));
    seat.close().await;
}

/// The subscription of the soundboard track of Ann reaches the soundboard of Ben after a full
/// new connection of Ben, under the identifier that the room still holds: Ben keeps hearing
/// the track of the current connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_late_subscription_after_a_new_connection_of_the_listener_keeps_the_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ben.engine.soundboard_hold_subscription();
        ben.check().await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published", |check| {
            check.soundboard.len() == 1 && check.track.is_some()
        })
        .await;
        let sid = ann.check().await.soundboard[0].0.clone();
        ben.until_check("Ben holds the subscription", |check| {
            check.held_subscriptions == [sid.clone()]
        })
        .await;
        ben.engine.simulate_full_reconnect();
        let expected = [(ann.account, sid.clone())];
        ben.until_check(
            "Ben is connected again and receives the soundboard track of Ann",
            |check| check.connected && check.received_tracks == expected,
        )
        .await;
        let check = ann.check().await;
        assert_eq!(check.soundboard.len(), 1, "{check:?}");
        assert_eq!(check.soundboard[0].0, sid, "the same identifier: {check:?}");

        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears a first play", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the first play after the new connection");
        ann.engine.soundboard(Soundboard::Stop);
        ann.until_check("the track is muted after the stop", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;

        ben.engine.soundboard_release_subscription();
        let check = ben.check().await;
        assert_eq!(check.held_subscriptions, [], "{check:?}");
        let (_, opened) = ben.announce(&ann);
        ann.engine.soundboard(Soundboard::Play(
            tone(LATER_HZ, 8_000),
            tokio::time::Instant::now(),
        ));
        ben.until_level_within(
            SHORT,
            LATER_HZ,
            "Ben hears a play after the late subscription",
            |level| level > HEARD_DBFS,
        )
        .await;
        inside_gate(opened, "the play after the late subscription");
        let check = ben.check().await;
        assert_eq!(check.received_tracks, expected, "{check:?}");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

/// Ben receives the soundboard publication of Ann of this identifier, and only that one: the
/// identifier that Ben received.
async fn received_by(ben: &App, ann: &App, sid: &TrackSid) -> TrackSid {
    let expected = [(ann.account, sid.clone())];
    ben.until_check(
        &format!("Ben receives the soundboard publication {sid} of Ann"),
        |check| check.received_tracks == expected,
    )
    .await;
    ben.check().await.received_tracks[0].1.clone()
}

/// Two full new connections of the call library, the second after the first completed: the
/// room is connected again, the soundboard track of Ann is published under a new identifier
/// and Ben received that identifier. Three identifiers of one publication of the same track
/// object, then a play is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn two_full_new_connections_in_a_row_keep_one_soundboard_track_object() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published", |check| {
            check.soundboard.len() == 1 && check.track.is_some()
        })
        .await;
        let before = ann.check().await;
        let (first, track) = before.soundboard[0].clone();
        assert_eq!(track, before.track, "{before:?}");
        let mut sids = vec![first.clone()];
        let mut received = vec![received_by(&ben, &ann, &first).await];
        let mut restarts = 0;
        for restart in 1..=2 {
            ann.engine.simulate_full_reconnect();
            ann.until_check(
                &format!("restart {restart}: connected, one soundboard publication under a new identifier"),
                |check| {
                    check.connected
                        && check.soundboard.len() == 1
                        && !sids.contains(&check.soundboard[0].0)
                },
            )
            .await;
            let check = ann.check().await;
            assert_eq!(check.soundboard[0].1, track, "the same track object: {check:?}");
            assert_eq!(check.track, track, "{check:?}");
            let current = check.soundboard[0].0.clone();
            received.push(received_by(&ben, &ann, &current).await);
            sids.push(current);
            restarts += 1;
        }
        assert_eq!(restarts, 2);
        let mut distinct = sids.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 3, "{sids:?}");
        assert_eq!(received, sids, "Ben received the identifier of each stage");

        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ben.until_level_within(
            SHORT,
            SOUND_HZ,
            "Ben hears the sound after two new connections",
            |level| level > HEARD_DBFS,
        )
        .await;
        inside_gate(opened, "the sound after two new connections");
        let check = ann.check().await;
        assert_eq!(check.soundboard.len(), 1, "{check:?}");
        assert_eq!(check.soundboard[0].1, track, "{check:?}");
        assert_eq!(check.track, track, "{check:?}");
        let current = check.soundboard[0].0.clone();
        let heard = ben.check().await;
        assert_eq!(heard.received_tracks, [(ann.account, current)], "{heard:?}");
        ann.engine.soundboard(Soundboard::Stop);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_track_is_muted_at_the_end_of_a_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        let played = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Play(sound(5_000), tokio::time::Instant::now()));
        // The play starts after the publication, and lasts five seconds.
        ann.until_check_within(SHORT, "the track is published and unmuted", |check| {
            soundboard_tracks(check) == [&("soundboard".to_owned(), TrackSource::Unknown, false)]
        })
        .await;
        // The deadline of the play is six seconds after it was asked for; the tick mutes at
        // most two ticks after it.
        ann.until_check_within(
            Duration::from_millis(6_200).saturating_sub(played.elapsed()),
            "the track is muted after the sound",
            |check| soundboard_tracks(check) == [&muted_track()],
        )
        .await;
        assert!(played.elapsed() >= Duration::from_secs(5));
        assert_eq!(ann.check().await.taken, ["play"]);
    })
    .await;
}

/// A listen through the engine plays to this device and ends: the engine drops it at the end
/// that its task tells.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_listen_is_heard_on_the_device_and_ends() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        let length = Duration::from_secs(4);
        let listened = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Listen(sound(length.as_millis() as usize)));
        assert!(ann.check().await.listening, "the listen started");
        ann.until_level_within(SHORT, SOUND_HZ, "Ann hears her listen", |level| {
            level > HEARD_DBFS
        })
        .await;
        ann.until_check("the listen ended", |check| !check.listening)
            .await;
        assert!(listened.elapsed() >= length);
        // The actor takes the start and the end of the listen. The task gives 420 frames of
        // 10 ms, the first at its start: the sound and 200 ms of silence, less one frame. The
        // start of the task and the dispatch of its end take at most 200 ms.
        let check = ann.check().await;
        let given = length + Duration::from_millis(190);
        let [took] = check.listened[..] else {
            panic!("one listen ended: {check:?}");
        };
        assert!(
            took >= given && took < given + Duration::from_millis(200),
            "the listen took {took:?}"
        );
    })
    .await;
}

/// A stop of the play only ends the posted play and mutes the track; a listen that runs goes
/// on to its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_stop_of_the_play_leaves_a_listen_to_its_end() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, _ben) = two(Controls::default()).await;
        ann.engine
            .soundboard(Soundboard::Play(sound(30_000), tokio::time::Instant::now()));
        ann.until_check_within(SHORT, "the play runs on the unmuted track", |check| {
            check.playing
                && soundboard_tracks(check)
                    == [&("soundboard".to_owned(), TrackSource::Unknown, false)]
        })
        .await;
        let length = Duration::from_secs(3);
        let listened = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Listen(sound(length.as_millis() as usize)));
        assert!(ann.check().await.listening, "the listen started");
        ann.engine.soundboard(Soundboard::StopPlay);
        ann.until_check_within(SHORT, "the play ended and the track is muted", |check| {
            !check.playing && soundboard_tracks(check) == [&muted_track()]
        })
        .await;
        let check = ann.check().await;
        assert!(check.listening, "the listen goes on: {check:?}");
        assert!(listened.elapsed() < length, "{:?}", listened.elapsed());
        ann.until_check("the listen ended", |check| !check.listening)
            .await;
        let check = ann.check().await;
        let [took] = check.listened[..] else {
            panic!("one listen ended: {check:?}");
        };
        assert!(took >= length, "the listen took {took:?}");
        assert!(!check.playing, "{check:?}");
    })
    .await;
}

/// A full new connection of the call library publishes the own track object again under a
/// new identifier: one soundboard publication stays; a play that runs across the new
/// connection goes on and is heard on the new publication, and a play after it is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_full_new_connection_publishes_the_same_soundboard_track_again() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the soundboard track is published and muted", |check| {
            soundboard_tracks(check) == [&muted_track()]
                && check.soundboard.len() == 1
                && check.track.is_some()
        })
        .await;
        let before = ann.check().await;
        let (old_sid, old_track) = before.soundboard[0].clone();
        assert_eq!(old_track, before.track, "{before:?}");
        ben.until_check("Ben receives the soundboard track", |check| {
            check.received.len() == 1
        })
        .await;

        let played = tokio::time::Instant::now();
        let length = Duration::from_secs(30);
        ann.engine
            .soundboard(Soundboard::Play(sound(length.as_millis() as usize), played));
        ann.until_check_within(SHORT, "the play runs, unmuted", |check| {
            check.playing
                && soundboard_tracks(check)
                    == [&("soundboard".to_owned(), TrackSource::Unknown, false)]
        })
        .await;
        let running = ann.check().await.player;
        ann.engine.simulate_full_reconnect();
        ann.until_check_within(
            REPUBLISH,
            "one soundboard publication under a new identifier",
            |check| check.soundboard.len() == 1 && check.soundboard[0].0 != old_sid,
        )
        .await;
        let after = ann.check().await;
        assert_eq!(
            after.soundboard[0].1, old_track,
            "the same track object: {after:?}"
        );
        assert_eq!(after.track, old_track, "{after:?}");
        assert!(
            after.playing,
            "the play ran across the new connection: {after:?}"
        );
        assert_eq!(after.player, running, "no other order: {after:?}");

        received_by(&ben, &ann, &after.soundboard[0].0).await;
        let (_, opened) = ben.announce(&ann);
        ben.until_level_within(
            SHORT,
            SOUND_HZ,
            "Ben hears the running play after the new identifier",
            |level| level > HEARD_DBFS,
        )
        .await;
        inside_gate(opened, "the running play after the new connection");
        let check = ann.check().await;
        assert!(check.playing && check.player == running, "{check:?}");
        assert!(played.elapsed() < length, "the sound ended");
        ann.engine.soundboard(Soundboard::Stop);
        ann.until_check("the track is muted after the stop", |check| {
            !check.playing && soundboard_tracks(check) == [&muted_track()]
        })
        .await;
        let check = ann.check().await;
        assert_eq!(check.soundboard.len(), 1, "{check:?}");
        assert_eq!(check.soundboard[0].1, old_track, "{check:?}");

        let (_, opened) = ben.announce(&ann);
        ann.engine.soundboard(Soundboard::Play(
            tone(LATER_HZ, 8_000),
            tokio::time::Instant::now(),
        ));
        ben.until_level_within(
            SHORT,
            LATER_HZ,
            "Ben hears a play after the new connection",
            |level| level > HEARD_DBFS,
        )
        .await;
        inside_gate(opened, "the play after the new connection");
        ann.engine.soundboard(Soundboard::Stop);
        ann.until_check("the track is muted after the stop", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;
    })
    .await;
}

/// The length of the rising tone of the tests of the hold.
const RISE_MS: u32 = 3_000;
/// A block of the measures of a heard sound: 20 ms.
const BLOCK_MS: f32 = 20.0;
/// A block holds a tone when its level is above this.
const BLOCK_DBFS: f32 = -40.0;
/// A band in which the tones of the tests of the hold have no energy: a block holds the wanted
/// tone only when its level is 10 dB above the level of this band, so a click or another sound
/// that spreads over every band does not count.
const OFF_HZ: f32 = 1_300.0;
/// The zeros that the player gives the source before a sound (`LEAD_FRAMES`, ADR 0709).
const LEAD_MS: u64 = 120;
/// The latest first block of a held sound after its announce: the next received frame (10 ms),
/// the start queue of the mix (up to three blocks of 10 ms) and one block of the measure. The
/// live tests measured 20 to 40 ms.
const RELEASE_BOUND_MS: f32 = 60.0;
/// The onset of a voice with a held sound is within this of its onset alone: one block and the
/// difference that three runs on the base of the hold measured.
const VOICE_BOUND_MS: f32 = 40.0;

/// A tone whose amplitude rises from a quarter to the whole over its length, so that the
/// level of a heard part tells how far into the sound it is.
fn rising(millis: u32) -> Arc<[i16]> {
    let count = 48 * millis as usize;
    (0..count)
        .map(|index| {
            let rise = 0.25 + 0.75 * index as f32 / count as f32;
            let phase = std::f32::consts::TAU * SOUND_HZ * index as f32 / 48_000.0;
            (phase.sin() * rise * 0.5 * f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// The level of a tone in each block of 20 ms of a recording.
fn block_levels(samples: &[f32], rate: u32, hz: f32) -> Vec<f32> {
    samples
        .chunks_exact(rate as usize / 50)
        .map(|block| tone_level(block, rate, hz))
        .collect()
}

/// What a listener heard of a rising tone of `RISE_MS`.
#[derive(Debug)]
struct Heard {
    /// From when the actor handled the announce to when the sink started to fill the first
    /// 10 ms that hold the tone at any level: below zero when they were filled before.
    loud_after_handled_ms: f32,
    /// From the start of the recording to the first heard block.
    onset_ms: f32,
    /// The length of the sound minus the length of the heard blocks.
    lost_by_length_ms: f32,
    /// From the level of the 2nd and of the 6th heard block against the end of the ramp: the
    /// time into the sound at that block minus the blocks before it.
    lost_by_level_ms: [f32; 2],
    /// From the start of the recording to when the announce was given to the engine of the
    /// listener, and to when the engine answered the check that it took after the announce.
    announce_ms: [f32; 2],
    /// From the start of the recording to when the actor of the listener handled the announce.
    handled_ms: f32,
    /// The first block whose sound the sink filled wholly after the actor handled the
    /// announce: no block before it can hold a granted frame.
    handled_block: usize,
    /// From when the actor handled the announce to when the sink started to fill the first
    /// 10 ms that hold the wanted tone.
    release_ms: f32,
    /// The part of the sound that Ben received more than 500 ms before the actor handled the
    /// announce: the frames that are not quiet, each timed from its arrival at Ben's task.
    past_hold_ms: f32,
}

/// What the levels of a recording hold of the rising tone; `tracks` states the tracks of the
/// play for a failure.
fn heard_of(levels: &[f32], off: &[f32], tracks: &str) -> Heard {
    assert!(
        levels
            .iter()
            .zip(off)
            .any(|(level, off)| *level > BLOCK_DBFS && *level > off + 10.0),
        "the wanted tone is heard: {levels:?}; {tracks}"
    );
    let loud: Vec<(usize, f32)> = levels
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, level)| *level > BLOCK_DBFS)
        .collect();
    assert!(loud.len() > 20, "{levels:?}; {tracks}");
    let reference = loud[loud.len() - 10..]
        .iter()
        .map(|(_, level)| *level)
        .fold(f32::MIN, f32::max);
    let heard: Vec<(usize, f32)> = loud
        .iter()
        .copied()
        .filter(|(_, level)| *level <= reference + 3.0)
        .collect();
    let lost_at = |nth: usize| {
        let ratio = 10f32.powf((heard[nth - 1].1 - reference) / 20.0);
        RISE_MS as f32 * (ratio - 0.25) / 0.75 - BLOCK_MS * (nth - 1) as f32
    };
    Heard {
        loud_after_handled_ms: 0.0,
        onset_ms: heard[0].0 as f32 * BLOCK_MS,
        lost_by_length_ms: RISE_MS as f32 - heard.len() as f32 * BLOCK_MS,
        lost_by_level_ms: [lost_at(2), lost_at(6)],
        announce_ms: [0.0; 2],
        handled_ms: 0.0,
        handled_block: 0,
        release_ms: 0.0,
        past_hold_ms: 0.0,
    }
}

/// Ann plays the rising tone, and Ben is given its announce `after` its lead-in. Returns what
/// Ben heard, timed from the play; the gate of Ann is closed again at the end.
async fn held_play(ann: &App, ben: &App, after: Duration) -> Heard {
    held_play_when(ann, ben, after, None, None).await.0
}

/// As `held_play`; with `unmuted`, the announce waits until Ben sees that publication unmuted.
/// With `ranking_waits`, Ben's engine has taken the mute event of the unmute of that
/// publication before the announce and has not yet run the ranking that it started, as a
/// ranking delayed by `soundboard_delay_mute_changes` does. Also returns the check of Ben right
/// after the announce.
async fn held_play_when(
    ann: &App,
    ben: &App,
    after: Duration,
    unmuted: Option<&TrackSid>,
    ranking_waits: Option<&TrackSid>,
) -> (Heard, SoundboardCheck) {
    let rise = Duration::from_millis(u64::from(RISE_MS));
    let before = if ranking_waits.is_some() {
        Some(
            ben.until_check(
                "the rankings of the earlier mute events have run",
                |check| check.mute_rankings == check.mute_events,
            )
            .await,
        )
    } else {
        None
    };
    let unmute_since = |before: &SoundboardCheck, check: &SoundboardCheck| {
        ranking_waits.is_some_and(|sid| {
            check
                .mute_changes
                .get(before.mute_changes.len()..)
                .is_some_and(|changes| changes.contains(&(sid.clone(), false)))
        })
    };
    ben.host.record_played();
    let started = tokio::time::Instant::now();
    ann.engine
        .soundboard(Soundboard::Play(rising(RISE_MS), started));
    tokio::time::sleep_until(started + Duration::from_millis(LEAD_MS) + after).await;
    if let Some(sid) = unmuted {
        ben.until_check("Ben sees the publication unmuted", |check| {
            check.remote_muted.contains(&(sid.clone(), false))
        })
        .await;
    }
    if let Some(before) = &before {
        ben.until_check(
            "Ben's engine has taken the mute event of the unmute of the publication",
            |check| unmute_since(before, check),
        )
        .await;
    }
    let play = SoundPlayId::generate();
    let given = started.elapsed();
    ben.engine.soundboard(Soundboard::Announce {
        person: ann.account,
        play,
        length: rise,
    });
    let at_announce = ben.check().await;
    let taken = started.elapsed();
    if let Some(before) = &before {
        assert!(
            unmute_since(before, &at_announce) && at_announce.mute_rankings == before.mute_rankings,
            "the ranking of the unmute does not wait at the announce: before the play {} events \
             and {} rankings, at the announce {at_announce:?}",
            before.mute_events,
            before.mute_rankings
        );
    }
    tokio::time::sleep_until(started + rise + Duration::from_millis(1_500)).await;
    ben.engine.soundboard(Soundboard::Ended {
        person: ann.account,
        play,
    });
    let (played, rate) = ben.host.played_since_clear();
    let filled = ben.host.filled_since_record();
    ben.host.clear_played();
    let closed = ben
        .until_check("the gate of Ann is closed", |check| {
            check.unclosed.is_empty()
        })
        .await;
    let handled = closed
        .announced
        .iter()
        .find(|(_, announced, _)| *announced == play)
        .map(|(.., at)| at.into_std())
        .expect("the actor handled the announce");
    let own = ann.check().await;
    let tracks = format!(
        "Ben at the announce: received {:?} with the arrivals {:?} and the gains {:?}, muted {:?}; \
         at the end: received {:?} with the arrivals {:?}, muted {:?}, the mute events {:?}, not \
         quiet frames {:?}; Ann: her publications {:?}, the track {:?}",
        at_announce.received_tracks,
        at_announce.arrivals,
        at_announce.received,
        at_announce.remote_muted,
        closed.received_tracks,
        closed.arrivals,
        closed.remote_muted,
        closed.remote_mutes,
        closed.loud_at.iter().map(Vec::len).collect::<Vec<_>>(),
        own.soundboard,
        own.track
    );
    let mut heard = heard_of(
        &block_levels(&played, rate, SOUND_HZ),
        &block_levels(&played, rate, OFF_HZ),
        &tracks,
    );
    heard.announce_ms = [given, taken].map(|at| at.as_secs_f32() * 1_000.0);
    heard.handled_ms = handled
        .saturating_duration_since(started.into_std())
        .as_secs_f32()
        * 1_000.0;
    let ticks = (BLOCK_MS / 10.0) as usize;
    heard.handled_block = filled
        .chunks(ticks)
        .position(|block| block.iter().all(|at| *at >= handled))
        .unwrap_or(filled.len() / ticks);
    let since_handled = |tick: Option<usize>| {
        tick.and_then(|tick| filled.get(tick))
            .map_or(f32::MAX, |at| {
                if *at >= handled {
                    at.duration_since(handled).as_secs_f32() * 1_000.0
                } else {
                    -handled.duration_since(*at).as_secs_f32() * 1_000.0
                }
            })
    };
    let tick_levels = |hz: f32| {
        played
            .chunks_exact(rate as usize / 100)
            .map(|tick| tone_level(tick, rate, hz))
            .collect::<Vec<f32>>()
    };
    let (tone, off) = (tick_levels(SOUND_HZ), tick_levels(OFF_HZ));
    heard.loud_after_handled_ms = since_handled(tone.iter().position(|level| *level > BLOCK_DBFS));
    heard.release_ms = since_handled(
        tone.iter()
            .zip(&off)
            .position(|(level, off)| *level > BLOCK_DBFS && *level > off + 10.0),
    );
    let started = started.into_std();
    let past = handled.checked_sub(Duration::from_millis(500));
    heard.past_hold_ms = closed
        .loud_at
        .iter()
        .flatten()
        .map(|at| at.into_std())
        .filter(|at| *at >= started && past.is_some_and(|past| *at < past))
        .count() as f32
        * 10.0;
    (heard, at_announce)
}

/// Ann's track is published and Ben receives it.
async fn prepared(ann: &App, ben: &App) {
    ann.engine.soundboard(Soundboard::Prepare);
    ben.until_check("Ben receives the soundboard track of Ann", |check| {
        check.received.len() == 1
    })
    .await;
}

/// A sound is held until its announce. No 10 ms that the sink started to fill before the
/// actor of the listener handled the announce hold its tone above `BLOCK_DBFS`, and the
/// first 10 ms that hold its tone are filled within `RELEASE_BOUND_MS` after the actor
/// handled it.
/// Announced 100 ms and 300 ms after the lead-in of the play, the rising tone is heard from its
/// start to its end; announced 700 ms after it, only the part that reached the listener more
/// than 500 ms before the actor handled the announce can be lost. The times are those of the
/// actor, of the task of the received track and of the sink, so a late wake of the test on a
/// busy machine does not move them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_sound_held_until_its_announce_is_heard_whole_within_500_ms() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        prepared(&ann, &ben).await;
        let past_hold = |heard: &Heard| heard.past_hold_ms;
        let after_handled =
            |at_ms: f32, heard: &Heard| at_ms >= heard.handled_block as f32 * BLOCK_MS;
        for after in [100, 300] {
            let heard = held_play(&ann, &ben, Duration::from_millis(after)).await;
            assert!(heard.loud_after_handled_ms >= 0.0, "{after} ms: {heard:?}");
            assert!(
                heard.release_ms <= RELEASE_BOUND_MS,
                "{after} ms: {heard:?}"
            );
            assert!(
                after_handled(heard.onset_ms, &heard),
                "{after} ms: {heard:?}"
            );
            assert!(
                heard.lost_by_level_ms[1] < 150.0 + past_hold(&heard),
                "{after} ms: {heard:?}"
            );
            assert!(
                heard.lost_by_length_ms < 60.0 + past_hold(&heard),
                "{after} ms: {heard:?}"
            );
        }
        // At most the part that Ben received more than 500 ms before the announce is lost.
        let heard = held_play(&ann, &ben, Duration::from_millis(700)).await;
        assert!(heard.loud_after_handled_ms >= 0.0, "700 ms: {heard:?}");
        assert!(heard.release_ms <= RELEASE_BOUND_MS, "700 ms: {heard:?}");
        assert!(after_handled(heard.onset_ms, &heard), "700 ms: {heard:?}");
        assert!(
            heard.lost_by_level_ms[1] < 50.0 + past_hold(&heard),
            "700 ms: {heard:?}"
        );
        assert!(
            heard.lost_by_length_ms < 60.0 + past_hold(&heard),
            "700 ms: {heard:?}"
        );
    })
    .await;
}

/// The blocks of a recording that hold a tone, 10 dB above another one.
fn holds_of(samples: &[f32], rate: u32, hz: f32, other: f32) -> Vec<bool> {
    block_levels(samples, rate, hz)
        .into_iter()
        .zip(block_levels(samples, rate, other))
        .map(|(level, other)| level > BLOCK_DBFS && level > other + 10.0)
        .collect()
}

/// The start of the first and the end of the last block of a recording that hold a tone, 10 dB
/// above another one, in milliseconds.
fn span_of(samples: &[f32], rate: u32, hz: f32, other: f32) -> Option<(f32, f32)> {
    let holds = holds_of(samples, rate, hz, other);
    let first = holds.iter().position(|holds| *holds)?;
    let last = holds.iter().rposition(|holds| *holds)?;
    Some((first as f32 * BLOCK_MS, (last + 1) as f32 * BLOCK_MS))
}

/// The starts of the blocks between the first and the last block that hold a tone in which the
/// tone is missing, in milliseconds.
fn gaps_of(samples: &[f32], rate: u32, hz: f32, other: f32) -> Vec<f32> {
    let holds = holds_of(samples, rate, hz, other);
    let first = holds.iter().position(|holds| *holds).unwrap_or(0);
    let last = holds.iter().rposition(|holds| *holds).unwrap_or(0);
    (first..last)
        .filter(|block| !holds[*block])
        .map(|block| block as f32 * BLOCK_MS)
        .collect()
}

/// Ann stops a sound that Ben holds, and plays another one
/// 200 ms later. Ben hears the delayed end of the first sound whole (what the player sent of it
/// after its lead-in), and nothing of the second before its own announce, after which he hears
/// it whole; each sound plays with no gap inside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_stop_during_a_held_sound_keeps_its_end_and_a_replay_waits_for_its_announce() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        prepared(&ann, &ben).await;
        hushed(&ann, &ben).await;
        let at = |millis: u64| Duration::from_millis(millis);
        let (stop, replay, announced) = (1_500.0, 1_700.0, 2_100.0);
        ben.host.record_played();
        let started = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Play(rising(RISE_MS), started));
        tokio::time::sleep_until(started + at(200)).await;
        let first = SoundPlayId::generate();
        ben.engine.soundboard(Soundboard::Announce {
            person: ann.account,
            play: first,
            length: at(u64::from(RISE_MS)),
        });
        tokio::time::sleep_until(started + at(1_500)).await;
        ann.engine.soundboard(Soundboard::Stop);
        ben.engine.soundboard(Soundboard::Ended {
            person: ann.account,
            play: first,
        });
        tokio::time::sleep_until(started + at(1_700)).await;
        ann.engine.soundboard(Soundboard::Play(
            tone(LATER_HZ, 1_000),
            tokio::time::Instant::now(),
        ));
        tokio::time::sleep_until(started + at(2_100)).await;
        let second = SoundPlayId::generate();
        ben.engine.soundboard(Soundboard::Announce {
            person: ann.account,
            play: second,
            length: at(1_000),
        });
        tokio::time::sleep_until(started + at(3_600)).await;
        ben.engine.soundboard(Soundboard::Ended {
            person: ann.account,
            play: second,
        });
        let (played, rate) = ben.host.played_since_clear();
        ben.host.clear_played();
        let held = span_of(&played, rate, SOUND_HZ, LATER_HZ).expect("Ben hears the first sound");
        let again = span_of(&played, rate, LATER_HZ, SOUND_HZ).expect("Ben hears the second sound");
        assert!(held.0 >= 200.0, "not before its announce: {held:?}");
        assert!(
            held.1 - held.0 > stop - LEAD_MS as f32 - 60.0,
            "the end held at the stop is heard: {held:?}"
        );
        assert!(held.1 > stop, "its end comes after the stop: {held:?}");
        assert!(
            again.0 >= announced,
            "the replay of {replay} ms waits for its announce: {again:?}"
        );
        assert!(again.1 - again.0 > 940.0, "the replay is whole: {again:?}");
        let gaps = (
            gaps_of(&played, rate, SOUND_HZ, LATER_HZ),
            gaps_of(&played, rate, LATER_HZ, SOUND_HZ),
        );
        assert!(
            gaps.0.is_empty() && gaps.1.is_empty(),
            "a gap inside a sound: {gaps:?}"
        );
        ben.until_check("the gates of Ann are closed", |check| {
            check.unclosed.is_empty()
        })
        .await;
    })
    .await;
}

/// The first 10 ms of a recording that hold a tone.
fn first_tick_of(samples: &[f32], rate: u32, hz: f32) -> Option<usize> {
    samples
        .chunks_exact(rate as usize / 100)
        .position(|tick| tone_level(tick, rate, hz) > BLOCK_DBFS)
}

/// The time from when Ann's microphone gave the first samples of her voice after its last
/// pause to when Ben's sink filled the first 10 ms that hold the voice, since Ben's recording
/// started.
fn voice_delay(ann: &App, ben: &App) -> Option<f32> {
    let sounding = ann.host.sounding_since("tone")?;
    let (played, rate) = ben.host.played_since_clear();
    let tick = first_tick_of(&played, rate, ann.hz)?;
    let filled = *ben.host.filled_since_record().get(tick)?;
    Some(filled.saturating_duration_since(sounding).as_secs_f32() * 1_000.0)
}

/// The longest that a received frame waits in the queue of the mix before the sink takes it:
/// the queue keeps at most 20 blocks of 10 ms.
const MIX_QUEUE: Duration = Duration::from_millis(200);

/// When Ben's sink started to fill the first 10 ms that hold Ann's voice, `MIX_QUEUE` or more
/// after Ben's task received the first frame of a sound of Ann that is not quiet at or after
/// `since`, the start of the hold of that sound: a voice that Ben received after the hold
/// began.
fn voice_after_hold_began(
    ann: &App,
    ben: &App,
    check: &SoundboardCheck,
    since: tokio::time::Instant,
) -> Option<std::time::Instant> {
    let began = check
        .loud_at
        .iter()
        .flatten()
        .filter(|at| **at >= since)
        .min()?
        .into_std()
        + MIX_QUEUE;
    let (played, rate) = ben.host.played_since_clear();
    if rate == 0 {
        return None;
    }
    let filled = ben.host.filled_since_record();
    played
        .chunks_exact(rate as usize / 100)
        .zip(&filled)
        .find(|(tick, at)| **at >= began && tone_level(tick, rate, ann.hz) > BLOCK_DBFS)
        .map(|(_, at)| *at)
}

/// How long Ben holds the sound of Ann at least before its announce is given: twice the longest
/// time that the hold keeps a frame.
const HOLD_CHECKED: Duration = Duration::from_secs(1);
/// The longest time in a hold without a received frame of the voice, and the longest part of
/// the output of the listener without the voice.
const VOICE_GAP: Duration = Duration::from_millis(100);

/// When Ben's task received the first and the last frame of a sound of Ann that is not quiet
/// at or after `since`.
fn sound_received(
    check: &SoundboardCheck,
    since: tokio::time::Instant,
) -> Option<(std::time::Instant, std::time::Instant)> {
    let at = || check.loud_at.iter().flatten().filter(|at| **at >= since);
    Some((at().min()?.into_std(), at().max()?.into_std()))
}

/// The longest time between `from` and `to` that holds none of the times `at`, and when it
/// starts after `from`.
fn longest_gap(
    from: std::time::Instant,
    to: std::time::Instant,
    at: &[std::time::Instant],
) -> (Duration, Duration) {
    let mut last = from;
    let mut longest = (Duration::ZERO, Duration::ZERO);
    let inside = at.iter().copied().filter(|at| *at > from && *at < to);
    for next in inside.chain([to]) {
        longest = longest.max((next.saturating_duration_since(last), last - from));
        last = next;
    }
    longest
}

/// The longest part without a tone of the 10 ms blocks that a sink started to fill at or after
/// `from`, in the time of the output, so that blocks filled late together count in full.
fn longest_silence(
    played: &[f32],
    rate: u32,
    filled: &[std::time::Instant],
    from: std::time::Instant,
    hz: f32,
) -> Duration {
    let (mut run, mut longest) = (0, 0);
    for (tick, _) in played
        .chunks_exact(rate as usize / 100)
        .zip(filled)
        .filter(|(_, at)| **at >= from)
    {
        run = if tone_level(tick, rate, hz) > BLOCK_DBFS {
            0
        } else {
            run + 1
        };
        longest = longest.max(run);
    }
    Duration::from_millis(10) * longest
}

/// Waits until Ben hears Ann's voice, checking every 10 ms, and returns its delay.
async fn heard_voice_delay(ann: &App, ben: &App) -> f32 {
    let started = tokio::time::Instant::now();
    loop {
        if let Some(delay) = voice_delay(ann, ben) {
            return delay;
        }
        assert!(started.elapsed() < STEP, "Ben hears Ann's voice");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Ann's microphone is silent, and Ben hears nothing of it.
async fn hushed(ann: &App, ben: &App) {
    ann.host.hush("tone", true);
    ben.until_level(ann.hz, "Ann's voice is silent", |level| level < ABSENT_DBFS)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// The voice of a person whose soundboard sound is held is not delayed. Ann's voice starts
/// together with a sound. While Ben's hold keeps frames of the sound that are not quiet and
/// Ben has heard nothing of the sound, Ben hears the voice: in 10 ms that Ben's sink started
/// to fill `MIX_QUEUE` or more after Ben's task received the first frame of the sound that is
/// not quiet, so a voice that Ben received after the hold began, with the hold still keeping
/// such frames after them. Only then, and once the hold has lasted `HOLD_CHECKED`, is the
/// announce given. From the first held frame to when Ben's actor handled the announce, Ben's
/// task received frames of the voice with no gap above `VOICE_GAP`, and what Ben's sink played
/// from that frame to the announce has no longer part without the voice. The time from when
/// Ann's microphone gave the first samples of the voice to when Ben's sink filled the first
/// 10 ms of it is that of the voice without a sound in the same run, within `VOICE_BOUND_MS`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_voice_of_a_person_whose_sound_is_held_is_not_delayed() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        prepared(&ann, &ben).await;

        hushed(&ann, &ben).await;
        ben.host.record_played();
        ann.host.hush("tone", false);
        let alone = heard_voice_delay(&ann, &ben).await;

        hushed(&ann, &ben).await;
        ben.host.record_played();
        let since = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Play(rising(RISE_MS), since));
        ann.host.hush("tone", false);
        let holding = ben
            .until_check(
                "Ben holds sound of Ann's play and hears her voice after the hold began",
                |check| {
                    check.held_loud.iter().any(|frames| *frames > 0)
                        && voice_delay(&ann, &ben).is_some()
                        && voice_after_hold_began(&ann, &ben, check, since).is_some()
                        && sound_received(check, since)
                            .is_some_and(|(first, last)| last - first >= HOLD_CHECKED)
                },
            )
            .await;
        let in_hold = voice_after_hold_began(&ann, &ben, &holding, since)
            .expect("Ben hears the voice after the hold began");
        let still = ben.check().await;
        assert!(
            still.held_loud.iter().any(|frames| *frames > 0),
            "the hold keeps the sound after the voice heard at {in_hold:?}: {:?}",
            still.held_loud
        );
        let with_sound = voice_delay(&ann, &ben).expect("Ben hears the voice before the announce");
        let (played, rate) = ben.host.played_since_clear();
        let filled = ben.host.filled_since_record();
        let sound_before = tone_level(&played, rate, SOUND_HZ);
        let play = SoundPlayId::generate();
        ben.engine.soundboard(Soundboard::Announce {
            person: ann.account,
            play,
            length: Duration::from_millis(u64::from(RISE_MS)),
        });
        assert!(
            sound_before < ABSENT_DBFS,
            "the sound is held: {sound_before}, {:?}",
            holding.held_loud
        );
        let after = ben.check().await;
        let handled = after
            .announced
            .iter()
            .find(|(_, announced, _)| *announced == play)
            .map(|(.., at)| at.into_std())
            .expect("the actor handled the announce");
        let (began, _) = sound_received(&holding, since).expect("Ben holds the sound");
        let (_, voice) = after
            .voice_at
            .iter()
            .find(|(person, _)| *person == ann.account)
            .expect("Ben receives Ann's voice");
        let (gap, at) = longest_gap(began, handled, voice);
        let silence = longest_silence(&played, rate, &filled, began, ann.hz);
        println!(
            "a hold of {:?}: the longest gap of the received voice {gap:?}, {at:?} after its \
             start; the longest part of the output without it {silence:?}",
            handled - began
        );
        assert!(
            gap <= VOICE_GAP,
            "Ben received no voice for {gap:?} from {at:?} after the first held frame on, in a \
             hold of {:?}",
            handled - began
        );
        assert!(
            silence <= VOICE_GAP,
            "Ben's sink played {silence:?} without the voice in a hold of {:?}",
            handled - began
        );
        assert!(
            (with_sound - alone).abs() <= VOICE_BOUND_MS,
            "Ann's voice reaches Ben's sink {with_sound} ms after her microphone with the held \
             sound and {alone} ms alone"
        );
        ben.until_level_within(SHORT, SOUND_HZ, "the sound after the announce", |level| {
            level > HEARD_DBFS
        })
        .await;
        ben.engine.soundboard(Soundboard::Ended {
            person: ann.account,
            play,
        });
    })
    .await;
}

#[test]
fn a_voice_that_stops_at_the_hold_and_one_with_a_gap_inside_it_have_long_gaps() {
    let began = std::time::Instant::now();
    let at = |millis: u64| began + Duration::from_millis(millis);
    let frames = |from: u64, to: u64| (from..to).step_by(10).map(at).collect::<Vec<_>>();
    let ms = Duration::from_millis;
    let whole = frames(0, 1_200);
    assert_eq!(longest_gap(at(100), at(1_100), &whole).0, ms(10));
    // Frames received before the hold only.
    assert_eq!(
        longest_gap(at(100), at(1_100), &frames(0, 100)),
        (ms(1_000), ms(0))
    );
    // A gap that ends inside the hold.
    let mut cut = frames(0, 310);
    cut.extend(frames(800, 1_200));
    assert_eq!(longest_gap(at(100), at(1_100), &cut), (ms(500), ms(200)));
    // A voice that ends inside the hold.
    assert_eq!(
        longest_gap(at(100), at(1_100), &frames(0, 910)),
        (ms(200), ms(800))
    );
}

/// The picture of a person's camera that a listener sees holds these colours on its left and
/// right.
async fn sees_picture(ben: &App, of: &App, left: (u8, u8, u8), right: (u8, u8, u8)) {
    let mut pictures = ben.engine.camera_pictures();
    tokio::time::timeout(
        STEP,
        pictures.wait_for(|pictures| {
            pictures.get(&Camera::Of(of.account)).is_some_and(|frame| {
                let near = |seen: Option<(u8, u8, u8)>, wanted: (u8, u8, u8)| {
                    seen.is_some_and(|seen| {
                        seen.0.abs_diff(wanted.0) < 45
                            && seen.1.abs_diff(wanted.1) < 45
                            && seen.2.abs_diff(wanted.2) < 45
                    })
                };
                near(frame.pixel(frame.width / 4, frame.height / 2), left)
                    && near(frame.pixel(frame.width * 3 / 4, frame.height / 2), right)
            })
        }),
    )
    .await
    .expect("the picture in time")
    .expect("the engine runs");
}

/// The camera of a person whose soundboard sound is held goes on. Ann's picture
/// changes after her sound started; Ben sees the new picture while the sound is still held,
/// before its announce. The delay of the picture is not measured.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_camera_of_a_person_updates_while_the_sound_is_held() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        prepared(&ann, &ben).await;
        ann.engine.start_camera(None);
        sees_picture(&ben, &ann, (200, 30, 30), (30, 30, 200)).await;

        ben.host.record_played();
        let started = tokio::time::Instant::now();
        ann.engine
            .soundboard(Soundboard::Play(rising(RISE_MS), started));
        tokio::time::sleep(Duration::from_millis(100)).await;
        ann.camera.set_colours((30, 160, 60), (210, 190, 40));
        sees_picture(&ben, &ann, (30, 160, 60), (210, 190, 40)).await;
        let seen = started.elapsed();
        let (played, rate) = ben.host.played_since_clear();
        assert!(
            played.len() >= rate as usize / 10,
            "{} samples",
            played.len()
        );
        let sound_before = tone_level(&played, rate, SOUND_HZ);
        assert!(
            sound_before < ABSENT_DBFS,
            "the sound is held while the picture changes: {sound_before} after {seen:?}"
        );
        let play = SoundPlayId::generate();
        ben.engine.soundboard(Soundboard::Announce {
            person: ann.account,
            play,
            length: Duration::from_millis(u64::from(RISE_MS)),
        });
        ben.until_level_within(SHORT, SOUND_HZ, "the sound after the announce", |level| {
            level > HEARD_DBFS
        })
        .await;
        ben.engine.soundboard(Soundboard::Ended {
            person: ann.account,
            play,
        });
        ann.engine.stop_camera();
    })
    .await;
}

/// The quiet runs that Ben received on the soundboard track of Ann, in order.
async fn quiet_runs(ben: &App) -> Vec<usize> {
    ben.check().await.quiet_runs.concat()
}

/// Waits until Ann's play has ended, checking every 5 ms.
async fn play_ended(ann: &App) {
    let started = tokio::time::Instant::now();
    while ann.check().await.playing {
        assert!(started.elapsed() < SHORT, "the play of Ann ends");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Ann plays a sound, and another one as soon as the engine has ended the first: the quiet
/// runs that Ben received from the start of the first to the end of the second.
async fn two_plays(ann: &App, ben: &App) -> Vec<usize> {
    let from = quiet_runs(ben).await.len();
    ann.engine
        .soundboard(Soundboard::Play(sound(300), tokio::time::Instant::now()));
    ann.until_check("Ann plays", |check| check.playing).await;
    play_ended(ann).await;
    ann.engine.soundboard(Soundboard::Play(
        tone(LATER_HZ, 300),
        tokio::time::Instant::now(),
    ));
    ann.until_check("Ann plays again", |check| check.playing)
        .await;
    play_ended(ann).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    quiet_runs(ben).await[from..].to_vec()
}

/// The quiet run that a listener receives between two plays in a row is a play boundary: the
/// second play starts as soon as the engine has ended the first. With the 20 frames of silence
/// after a sound and the 12 frames of the lead-in of the next the live tests measured 24 to 26
/// frames; a stop with a replay right after it gave 10 to 13.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn two_plays_in_a_row_are_parted_by_a_play_boundary() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = two(Controls::default()).await;
        prepared(&ann, &ben).await;
        for _ in 0..10 {
            let runs = two_plays(&ann, &ben).await;
            assert_eq!(runs.len(), 2, "{runs:?}");
            assert!(runs[1] >= 8, "{runs:?}");
        }
    })
    .await;
}

/// The engine states that the media server allows the soundboard track, and when it learns it.
async fn until_allowed(app: &App, allowed: bool, what: &str) {
    step(what);
    let mut state = app.engine.state();
    let changed = tokio::time::timeout(
        STEP,
        state.wait_for(|state| state.soundboard_allowed == allowed),
    )
    .await;
    assert!(
        changed.is_ok_and(|seen| seen.is_ok()),
        "after {STEP:?} this did not hold: {what}; {:?}",
        app.engine.state().borrow()
    );
}

/// The fact of the engine after a full new connection is the permission that the media
/// server holds for the participant: the rejoin takes the token that the media server last
/// refreshed, which can come from before the last update of the permission.
async fn as_the_server_states(app: &App, room: &str, identity: &str) -> bool {
    let server = server_allows_unknown(room, identity).await;
    let now = app.engine.state().borrow().clone();
    assert_eq!(now.soundboard_allowed, server, "{now:?}");
    server
}

/// The token of the next full new connection of the app has exactly these sources. The media
/// server sends it after the update of the permission, so an app that follows the permission
/// can still hold the token from before the update, and would join again with the permission
/// from before it (ADR 0709).
async fn until_token_has(app: &App, sources: &[&str]) {
    app.until_check(
        "the media server sent the token with the new permission",
        |check| {
            check
                .refreshed_tokens
                .last()
                .is_some_and(|token| sources_of_token(token) == sources)
        },
    )
    .await;
}

/// A full new connection of the call library has started and ended.
async fn reconnected(app: &App) {
    step("the full new connection ends");
    let mut state = app.engine.state();
    let connection = |wanted: Connection| move |state: &EngineState| state.connection == wanted;
    let left = tokio::time::timeout(
        REPUBLISH,
        state.wait_for(connection(Connection::Reconnecting)),
    );
    assert!(
        left.await.is_ok_and(|seen| seen.is_ok()),
        "the call library connects anew"
    );
    let back = tokio::time::timeout(PATIENCE, state.wait_for(connection(Connection::Connected)));
    assert!(
        back.await.is_ok_and(|seen| seen.is_ok()),
        "{:?}",
        app.engine.state().borrow()
    );
}

/// The fact of the engine that the media server allows the soundboard track (ADR 0709): not
/// before the connection, not after a join whose permission lists only the microphone, from
/// the update that adds the source Unknown until the one that removes it, and not after the
/// connection ended. After a full new connection the fact is the permission that the media
/// server then holds, which follows the last update or, when the rejoin came before the token
/// that the media server refreshed after it, the one before; the test then makes the update
/// again in the new session. A prepare publishes the track only while the fact holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_engine_states_whether_the_media_server_allows_the_soundboard_track() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let account = AccountId::generate();
        let identity = format!("{account}:{FIRST_SEAT}");
        let ann = App::joined(
            440.0,
            Controls::default(),
            account,
            microphone_token(&room, &identity),
        );
        assert!(!ann.engine.state().borrow().soundboard_allowed);
        step("Ann joins");
        let mut state = ann.engine.state();
        tokio::time::timeout(
            PATIENCE,
            state.wait_for(|state| state.connection == Connection::Connected),
        )
        .await
        .unwrap()
        .unwrap();
        ann.until_check("the microphone is published", |check| {
            check
                .own
                .iter()
                .any(|(_, source, _)| *source == TrackSource::Microphone)
        })
        .await;
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_secs(1) {
            assert!(!ann.engine.state().borrow().soundboard_allowed);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        ann.engine.soundboard(Soundboard::Prepare);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(soundboard_tracks(&ann.check().await).is_empty());

        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        until_allowed(&ann, true, "the update that adds Unknown allows the track").await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the prepare publishes the track", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;

        set_sources(&room, &identity, &["MICROPHONE"]).await;
        until_allowed(&ann, false, "the update that removes Unknown").await;

        ann.engine.simulate_full_reconnect();
        reconnected(&ann).await;
        if as_the_server_states(&ann, &room, &identity).await {
            set_sources(&room, &identity, &["MICROPHONE"]).await;
            until_allowed(&ann, false, "Unknown is removed again in the new session").await;
        }

        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        until_allowed(&ann, true, "Unknown is added in the new session").await;
        ann.engine.soundboard(Soundboard::Prepare);
        ann.until_check("the prepare publishes the track", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;
        ann.engine.simulate_full_reconnect();
        reconnected(&ann).await;
        if !as_the_server_states(&ann, &room, &identity).await {
            set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
            until_allowed(&ann, true, "Unknown is added again in the new session").await;
            ann.engine.soundboard(Soundboard::Prepare);
        }
        ann.until_check("the track is published again", |check| {
            soundboard_tracks(check) == [&muted_track()]
        })
        .await;

        ann.engine.simulate_connection_loss();
        step("the connection is lost");
        let mut state = ann.engine.state();
        let lost = tokio::time::timeout(
            STEP,
            state.wait_for(|state| matches!(state.connection, Connection::Lost(_))),
        )
        .await;
        assert!(lost.is_ok_and(|seen| seen.is_ok()));
        assert!(!ann.engine.state().borrow().soundboard_allowed);
    })
    .await;
}

/// The calls show the fact of the engine in `Withheld::soundboard` of the call (ADR 0709): the
/// call of a person who may use the soundboard withholds it from its start until the room
/// check of the server has granted the track, a block of a moderator takes the grant away and
/// its end gives it back, and the other fields of `Withheld` stay as the channel gives them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_shown_call_withholds_the_soundboard_until_the_media_server_allows_it() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Acme", &ann, "Ann").await;
        let ben_at = room.member(&ann_at, &ben, "Ben").await;
        let ben_id = account(&ben_at);
        let players = ann_at
            .api()
            .create_workspace_role(
                room.workspace_id,
                &CreateWorkspaceRole {
                    color: None,
                    hoist: false,
                    name: "Players".to_owned(),
                    permissions: vec![WorkspacePermission::PlaySounds],
                },
            )
            .await
            .unwrap();
        ann_at
            .api()
            .assign_workspace_role(room.workspace_id, ben_id, players.id)
            .await
            .unwrap();
        model_when(&ben_at, "Ben plays sounds", |model| {
            model.workspaces[0].holds(WorkspacePermission::PlaySounds)
        })
        .await;

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut watch = ben.calls.watch();
        let record = tokio::spawn({
            let seen = seen.clone();
            async move {
                loop {
                    if let Some(call) = watch.borrow_and_update().call.as_ref() {
                        seen.lock().unwrap().push((call.phase, call.withheld));
                    }
                    if watch.changed().await.is_err() {
                        break;
                    }
                }
            }
        });
        let others_unchanged = |seen: &[(Phase, Withheld)]| {
            seen.iter().all(|(_, withheld)| {
                Withheld {
                    soundboard: false,
                    ..*withheld
                } == Withheld::default()
            })
        };

        ann.enter(room.target).await;
        step("Ben asks to join the call");
        ben.calls.join(room.target).await.unwrap();
        ben.until("the media server allows the track of Ben", |view| {
            view.call
                .as_ref()
                .is_some_and(|call| call.phase == Phase::Connected && !call.withheld.soundboard)
        })
        .await;
        {
            let seen = seen.lock().unwrap();
            assert_eq!(
                seen.first().map(|(_, withheld)| withheld.soundboard),
                Some(true),
                "{seen:?}"
            );
            assert!(others_unchanged(&seen), "{seen:?}");
        }

        ann_at
            .api()
            .block_microphone(room.voice, ben_id)
            .await
            .unwrap();
        ben.until("the block takes the grant away", |view| {
            view.call
                .as_ref()
                .is_some_and(|call| call.microphone_block.is_some() && call.withheld.soundboard)
        })
        .await;
        ann_at
            .api()
            .unblock_microphone(room.voice, ben_id)
            .await
            .unwrap();
        ben.until("the end of the block gives it back", |view| {
            view.call
                .as_ref()
                .is_some_and(|call| call.microphone_block.is_none() && !call.withheld.soundboard)
        })
        .await;
        ann.until("the owner holds the grant too", |view| {
            view.call
                .as_ref()
                .is_some_and(|call| !call.withheld.soundboard)
        })
        .await;
        record.abort();
        let seen = seen.lock().unwrap();
        assert!(others_unchanged(&seen), "{seen:?}");
    })
    .await;
}

/// Ann's track is prepared, and Ben hears a first sound on it: the identifier of the
/// publication and of its track object.
async fn heard_once(ann: &App, ben: &App) -> (TrackSid, Option<String>) {
    prepared(ann, ben).await;
    ann.until_check("the soundboard track is published", |check| {
        check.soundboard.len() == 1 && check.track.is_some()
    })
    .await;
    let before = ann.check().await;
    let (_, opened) = ben.announce(ann);
    ann.engine
        .soundboard(Soundboard::Play(sound(8_000), tokio::time::Instant::now()));
    ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the first sound", |level| {
        level > HEARD_DBFS
    })
    .await;
    inside_gate(opened, "the first sound");
    ann.engine.soundboard(Soundboard::Stop);
    ann.until_check("the track is muted after the stop", |check| {
        soundboard_tracks(check) == [&muted_track()]
    })
    .await;
    before.soundboard[0].clone()
}

/// After the source came back: one soundboard publication under a new identifier, of a new
/// track object, whose priming started and ended, muted after it, and Ben hears the first
/// sound on it. Returns the new publication.
async fn heard_after_the_return(
    ann: &App,
    ben: &App,
    old: &(TrackSid, Option<String>),
) -> (TrackSid, Option<String>) {
    ann.until_check_within(
        PATIENCE,
        "one soundboard publication again, under a new identifier",
        |check| check.soundboard.len() == 1 && check.soundboard[0].0 != old.0,
    )
    .await;
    let check = ann.check().await;
    let new = check.soundboard[0].clone();
    assert_ne!(new.1, old.1, "a new track object: {check:?}");
    assert!(new.1.is_some(), "{check:?}");
    assert_eq!(check.track, new.1, "{check:?}");
    ann.until_check(
        "the priming of the new track object ended, and the track is muted",
        |check| {
            soundboard_tracks(check) == [&muted_track()]
                && !check.priming
                && check
                    .primings
                    .iter()
                    .any(|(id, ended)| Some(id) == new.1.as_ref() && *ended)
        },
    )
    .await;
    received_by(ben, ann, &new.0).await;
    let (_, opened) = ben.announce(ann);
    ann.engine.soundboard(Soundboard::Play(
        tone(LATER_HZ, 8_000),
        tokio::time::Instant::now(),
    ));
    let level = ben
        .until_level_within(
            SHORT,
            LATER_HZ,
            "Ben hears the first sound after the return",
            |level| level > HEARD_DBFS,
        )
        .await;
    step(format!(
        "Ben hears the first sound after the return at {level} dBFS"
    ));
    inside_gate(opened, "the first sound after the return");
    let check = ann.check().await;
    assert_eq!(check.soundboard.len(), 1, "{check:?}");
    ann.engine.soundboard(Soundboard::Stop);
    ann.until_check("the track is muted after the stop", |check| {
        soundboard_tracks(check) == [&muted_track()] && !check.playing
    })
    .await;
    ben.until_level(LATER_HZ, "the sound has ended", |level| level < ABSENT_DBFS)
        .await;
    new
}

/// The room service takes the source Unknown away or gives it back, and the engine follows.
async fn sources_of(app: &App, room: &str, identity: &str, unknown: bool) {
    let sources: &[&str] = if unknown {
        &["MICROPHONE", "UNKNOWN"]
    } else {
        &["MICROPHONE"]
    };
    set_sources(room, identity, sources).await;
    until_allowed(app, unknown, "the engine follows the permission").await;
}

fn identity_of(app: &App) -> String {
    format!("{}:{FIRST_SEAT}", app.account)
}

/// In a call with no soundboard command, the source taken away and given back makes the engine
/// unpublish nothing and publish nothing: the own publications stay the microphone, under its
/// identifier, and the listener still hears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_withdrawal_and_return_in_a_call_without_a_soundboard_publish_nothing() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let before = ann.check().await;
        let microphone = microphone_of(&before);
        assert!(microphone.is_some(), "{before:?}");
        sources_of(&ann, &room, &identity, false).await;
        sources_of(&ann, &room, &identity, true).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let after = ann.check().await;
        assert_eq!(after.publications, before.publications, "{after:?}");
        assert_eq!(microphone_of(&after), microphone);
        assert!(soundboard_tracks(&after).is_empty(), "{after:?}");
        assert_eq!(
            (after.attempts, after.track.as_deref()),
            (0, None),
            "{after:?}"
        );
        assert_eq!(after.player, None, "no own track was made: {after:?}");
        ben.until_level(ann.hz, "Ben still hears Ann", |level| level > HEARD_DBFS)
            .await;
    })
    .await;
}

/// The media server ends the soundboard track when its source is taken away. Given back in the
/// same connection, the engine publishes a new track object, muted and primed, and
/// the other person hears the first sound.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_source_taken_away_and_given_back_is_heard_at_the_first_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        sources_of(&ann, &room, &identity, false).await;
        ann.until_check("the withdrawn publication is unpublished", |check| {
            soundboard_tracks(check).is_empty() && check.track.is_none()
        })
        .await;
        ben.until_check("Ben dropped it", |check| check.received.is_empty())
            .await;
        sources_of(&ann, &room, &identity, true).await;
        heard_after_the_return(&ann, &ben, &old).await;
    })
    .await;
}

/// The microphone and the source Unknown taken away and given back together, as a block of a
/// moderator and its end do: the listener stops hearing the voice, and after the return the
/// soundboard track is published again under a new identifier and a new track object, the
/// listener hears the first sound and the voice again, and the media server holds the
/// microphone track and the soundboard track. The test does not set the order of the two
/// publications.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_block_and_its_end_are_heard_at_the_first_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        set_sources(&room, &identity, &["CAMERA"]).await;
        until_allowed(&ann, false, "the block takes the source away").await;
        ben.until_level(ann.hz, "Ben no longer hears Ann", |level| {
            level < ABSENT_DBFS
        })
        .await;
        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        until_allowed(&ann, true, "the end of the block gives it back").await;
        heard_after_the_return(&ann, &ben, &old).await;
        ben.until_level(ann.hz, "Ben hears Ann again", |level| level > HEARD_DBFS)
            .await;
        assert!(
            server_holds_both(&room, &identity, SHORT).await,
            "the media server holds the microphone and the soundboard track: {:?}",
            server_audio(&room, &identity).await
        );
    })
    .await;
}

/// A withdrawal and a return that the engine handles one after the other: the engine is held
/// while the media server applies both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_quick_withdrawal_and_return_are_heard_at_the_first_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        let (waits, held) = ann.engine.hold();
        waits.await.unwrap();
        set_sources(&room, &identity, &["MICROPHONE"]).await;
        assert!(!server_allows_unknown(&room, &identity).await);
        tokio::time::sleep(Duration::from_millis(500)).await;
        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        assert!(server_allows_unknown(&room, &identity).await);
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(held);
        heard_after_the_return(&ann, &ben, &old).await;
    })
    .await;
}

/// A withdrawal, a full new connection of the call library, the return, a second withdrawal
/// and a second return: after each return one soundboard publication, of a new track object,
/// and the first sound is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_withdrawal_before_a_full_new_connection_is_heard_after_the_return() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        sources_of(&ann, &room, &identity, false).await;
        ann.engine.simulate_full_reconnect();
        reconnected(&ann).await;
        if as_the_server_states(&ann, &room, &identity).await {
            sources_of(&ann, &room, &identity, false).await;
        }
        ann.until_check(
            "no soundboard publication while the source is taken",
            |check| soundboard_tracks(check).is_empty(),
        )
        .await;
        sources_of(&ann, &room, &identity, true).await;
        let second = heard_after_the_return(&ann, &ben, &old).await;
        sources_of(&ann, &room, &identity, false).await;
        ann.until_check("the second withdrawal unpublishes the track", |check| {
            soundboard_tracks(check).is_empty() && check.track.is_none()
        })
        .await;
        sources_of(&ann, &room, &identity, true).await;
        let third = heard_after_the_return(&ann, &ben, &second).await;
        assert_ne!(third.1, old.1, "the first object is not used again");
        let check = ann.check().await;
        assert_eq!(check.soundboard, [third], "{check:?}");
    })
    .await;
}

/// The rounds of `the_end_of_a_block_during_the_soundboard_request_keeps_the_voice_and_the_sound`.
fn block_rounds() -> usize {
    std::env::var("JUNTO_BLOCK_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(2)
}

/// Whether a tone reaches the level of a heard sound within `patience`.
async fn heard_within(app: &App, hz: f32, patience: Duration) -> bool {
    let started = tokio::time::Instant::now();
    loop {
        if app.hears(hz) > HEARD_DBFS {
            return true;
        }
        if started.elapsed() >= patience {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Whether a check of the engine holds within `patience`.
async fn holds_within(
    app: &App,
    patience: Duration,
    holds: impl Fn(&SoundboardCheck) -> bool,
) -> bool {
    let started = tokio::time::Instant::now();
    loop {
        if holds(&app.check().await) {
            return true;
        }
        if started.elapsed() >= patience {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The audio tracks of a participant that the media server holds: the name and the source of
/// each.
async fn server_audio(room: &str, identity: &str) -> Vec<(String, String)> {
    let body = serde_json::json!({ "room": room, "identity": identity });
    let participant = room_service(room, "GetParticipant", body).await;
    let mut tracks: Vec<_> = participant["tracks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|track| track["type"].as_str().unwrap_or("AUDIO") == "AUDIO")
        .map(|track| {
            (
                track["name"].as_str().unwrap_or_default().to_owned(),
                track["source"].as_str().unwrap_or("UNKNOWN").to_owned(),
            )
        })
        .collect();
    tracks.sort();
    tracks
}

/// Whether the media server holds the microphone and the soundboard track of the participant,
/// each of its own source, within `patience`.
async fn server_holds_both(room: &str, identity: &str, patience: Duration) -> bool {
    let expected = [
        ("microphone".to_owned(), "MICROPHONE".to_owned()),
        ("soundboard".to_owned(), "UNKNOWN".to_owned()),
    ];
    let started = tokio::time::Instant::now();
    loop {
        if server_audio(room, identity).await == expected {
            return true;
        }
        if started.elapsed() >= patience {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One block whose end the engine handles in the bad order: the media server gives both
/// sources back while the engine still holds `microphone_blocked`, so the soundboard track is
/// published again first, and the block ends while that request runs (its answer is held until
/// the microphone has its own). Checks that this order occurred; returns whether the listener
/// heard the voice as the microphone, the sound on the soundboard track, whether the media
/// server holds both tracks, each of its own source, and whether the soundboard track is a
/// track object that `objects`, those of the connection before, does not hold.
async fn block_ended_during_the_request(
    ann: &App,
    ben: &App,
    room: &str,
    identity: &str,
    objects: &mut Vec<String>,
) -> (bool, bool, bool, bool) {
    ann.engine.set_controls(Controls {
        microphone_blocked: true,
        ..Controls::default()
    });
    set_sources(room, identity, &["CAMERA"]).await;
    until_allowed(ann, false, "the block takes both sources away").await;
    ann.until_check("the soundboard publication is gone", |check| {
        soundboard_tracks(check).is_empty() && check.track.is_none()
    })
    .await;
    let mut state = ann.engine.state();
    let unpublished = tokio::time::timeout(STEP, state.wait_for(|state| !state.published));
    assert!(unpublished.await.is_ok_and(|seen| seen.is_ok()));
    ben.until_level(ann.hz, "Ben no longer hears Ann", |level| {
        level < ABSENT_DBFS
    })
    .await;
    ben.until_check("Ben dropped the soundboard track", |check| {
        check.received.is_empty()
    })
    .await;
    let answers = ann.check().await.microphone_during.len();
    let told = ann.engine.soundboard_hold_answer();
    set_sources(room, identity, &["MICROPHONE", "UNKNOWN"]).await;
    step("the soundboard request starts while the microphone is blocked");
    let release = tokio::time::timeout(STEP, told)
        .await
        .expect("the soundboard request starts")
        .expect("the engine runs");
    ann.engine.set_controls(Controls::default());
    let published = tokio::time::timeout(STEP, state.wait_for(|state| state.published));
    assert!(
        published.await.is_ok_and(|seen| seen.is_ok()),
        "the microphone is published"
    );
    drop(release);
    ann.until_check("the soundboard answer is handled", |check| {
        check.microphone_during.len() > answers
    })
    .await;
    let check = ann.check().await;
    assert_eq!(
        check.microphone_during.get(answers),
        Some(&true),
        "the microphone started during the soundboard request: {check:?}"
    );
    let voice = heard_within(ben, ann.hz, Duration::from_secs(5)).await;
    let republished = holds_within(ann, STEP, |check| {
        check.soundboard.len() == 1
            && !check.priming
            && soundboard_tracks(check) == [&muted_track()]
    })
    .await;
    let check = ann.check().await;
    let sid = check.soundboard.first().map(|(sid, _)| sid.clone());
    let fresh = check
        .track
        .as_ref()
        .is_some_and(|track| !objects.contains(track));
    objects.extend(check.track.clone());
    let received = match (republished, sid) {
        (true, Some(sid)) => {
            let expected = [(ann.account, sid)];
            holds_within(ben, STEP, |check| check.received_tracks == expected).await
        }
        _ => false,
    };
    let sound = received && {
        let (_, opened) = ben.announce(ann);
        ann.engine.soundboard(Soundboard::Play(
            tone(LATER_HZ, 8_000),
            tokio::time::Instant::now(),
        ));
        let heard = heard_within(ben, LATER_HZ, SHORT).await;
        inside_gate(opened, "the sound after the end of the block");
        heard
    };
    ann.engine.soundboard(Soundboard::Stop);
    let both = server_holds_both(room, identity, Duration::from_secs(5)).await;
    eprintln!(
        "voice {voice}, sound {sound}, the media server holds both {both}, a new object \
         {fresh}: {:?}",
        server_audio(room, identity).await
    );
    (voice, sound, both, fresh)
}

/// A block of a moderator whose end the engine handles in the bad order, in rounds
/// (`JUNTO_BLOCK_ROUNDS`): the listener hears the voice as the microphone and the sound as the
/// soundboard, and the media server holds both, after every round. A round that loses either
/// leaves its room, and the next round starts in a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_end_of_a_block_during_the_soundboard_request_keeps_the_voice_and_the_sound() {
    log_into_test_output();
    limited(async {
        let _media = media_server_shared().await;
        let rounds = block_rounds();
        let (mut voices, mut sounds, mut tracks, mut reused) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut round = 0;
        while round < rounds {
            let room = room_name();
            let (ann, ben) = two_in(&room, Controls::default()).await;
            let identity = identity_of(&ann);
            let mut objects: Vec<String> = heard_once(&ann, &ben).await.1.into_iter().collect();
            while round < rounds {
                let (voice, sound, both, fresh) =
                    block_ended_during_the_request(&ann, &ben, &room, &identity, &mut objects)
                        .await;
                eprintln!(
                    "round {round}: voice {voice}, sound {sound}, both {both}, new object {fresh}"
                );
                for (kept, lost) in [
                    (voice, &mut voices),
                    (sound, &mut sounds),
                    (both, &mut tracks),
                    (fresh, &mut reused),
                ] {
                    if !kept {
                        lost.push(round);
                    }
                }
                round += 1;
                if !(voice && sound && both) {
                    break;
                }
                ann.until_check("the track is muted after the stop", |check| {
                    soundboard_tracks(check) == [&muted_track()] && !check.playing
                })
                .await;
                ben.until_level(LATER_HZ, "the sound has ended", |level| level < ABSENT_DBFS)
                    .await;
            }
            ann.engine.close().await;
            ben.engine.close().await;
        }
        eprintln!(
            "{rounds} rounds: lost voices in {voices:?}, lost sounds in {sounds:?}, a track \
             missing at the media server in {tracks:?}, an earlier object in {reused:?}"
        );
        assert!(
            voices.is_empty() && sounds.is_empty() && tracks.is_empty() && reused.is_empty(),
            "lost voices in {voices:?}, lost sounds in {sounds:?}, a track missing at the media \
             server in {tracks:?}, an earlier object in {reused:?} of {rounds} rounds"
        );
    })
    .await;
}

/// A withdrawal whose dead entry is still in the map when a full new connection of the call
/// library starts while the source is taken (the check of dead entries is held, so the engine
/// unpublishes nothing): the call library withdraws the entry and does not publish the dead
/// object again without the permission, so no entry of the dead object stays and the media
/// server holds no soundboard track. After the return one publication of a new track object is
/// heard. A full new connection after the return publishes the dead object again; the test after
/// this one covers that order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_entry_over_a_full_new_connection_while_the_source_is_taken_is_not_published_again()
{
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        ann.engine.soundboard_hold_dead(true);
        set_sources(&room, &identity, &["CAMERA"]).await;
        until_allowed(&ann, false, "the block takes both sources away").await;
        ann.until_check("the dead entry stays while the check is held", |check| {
            check.soundboard == [old.clone()] && check.track.is_none()
        })
        .await;
        until_token_has(&ann, &["camera"]).await;
        ann.engine.simulate_full_reconnect();
        reconnected(&ann).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let after = ann.check().await;
        assert!(
            !as_the_server_states(&ann, &room, &identity).await,
            "the media server allows the source Unknown to Ann in the new session"
        );
        let held = server_audio(&room, &identity).await;
        eprintln!(
            "after the full new connection: {:?}; the media server holds {held:?}",
            after.soundboard
        );
        assert!(
            after.soundboard.iter().all(|(_, track)| *track != old.1),
            "an entry of the dead object stays while the check is held: {after:?}"
        );
        assert!(
            held.iter().all(|(name, _)| name != "soundboard"),
            "the media server holds a soundboard track: {held:?}"
        );
        assert!(after.track.is_none(), "{after:?}");
        ann.engine.soundboard_hold_dead(false);
        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        until_allowed(&ann, true, "the end of the block gives it back").await;
        let new = heard_after_the_return(&ann, &ben, &old).await;
        let check = ann.check().await;
        assert_eq!(check.soundboard, [new], "{check:?}");
    })
    .await;
}

/// A withdrawal whose dead entry is still in the map (the check of dead entries is held) when
/// the source is given back and a full new connection of the call library starts: the call
/// library publishes the dead object again under a new identifier, and the engine takes no
/// entry of it. Once the check runs, every entry of the dead object is unpublished, one
/// publication of a new track object is primed, and Ben hears the next play whole, also when
/// he still holds a subscription of the dead object beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_entry_published_again_after_the_return_is_unpublished_and_the_next_play_heard() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        ann.engine.soundboard_hold_dead(true);
        set_sources(&room, &identity, &["CAMERA"]).await;
        until_allowed(&ann, false, "the block takes both sources away").await;
        ann.until_check("the dead entry stays while the check is held", |check| {
            check.soundboard == [old.clone()] && check.track.is_none()
        })
        .await;
        set_sources(&room, &identity, &["MICROPHONE", "UNKNOWN"]).await;
        until_allowed(&ann, true, "the end of the block gives it back").await;
        ann.engine.simulate_full_reconnect();
        reconnected(&ann).await;
        if !as_the_server_states(&ann, &room, &identity).await {
            sources_of(&ann, &room, &identity, true).await;
        }
        let again = |check: &SoundboardCheck| -> Vec<TrackSid> {
            check
                .soundboard
                .iter()
                .filter(|(sid, track)| *track == old.1 && *sid != old.0)
                .map(|(sid, _)| sid.clone())
                .collect()
        };
        ann.until_check(
            "the full new connection published the dead object again",
            |check| !again(check).is_empty(),
        )
        .await;
        let after = ann.check().await;
        let republished = again(&after);
        assert_eq!(after.track, None, "the dead entry was taken: {after:?}");
        ann.engine.soundboard_hold_dead(false);
        ann.until_check_within(
            PATIENCE,
            "every dead entry is unpublished, and a new track object is primed and muted",
            |check| {
                check.soundboard.len() == 1
                    && check.soundboard[0].1 != old.1
                    && check.track == check.soundboard[0].1
                    && soundboard_tracks(check) == [&muted_track()]
                    && check
                        .primings
                        .iter()
                        .any(|(id, ended)| Some(id) == check.track.as_ref() && *ended)
            },
        )
        .await;
        let check = ann.check().await;
        for sid in &republished {
            assert!(check.dead_unpublished.contains(sid), "{check:?}");
        }
        let new = check.soundboard[0].0.clone();
        ben.until_check("Ben receives the new publication", |check| {
            check.received_tracks.iter().any(|(_, sid)| *sid == new)
        })
        .await;
        let heard = held_play(&ann, &ben, Duration::from_millis(100)).await;
        assert!(heard.lost_by_level_ms[1] < 150.0, "{heard:?}");
        assert!(heard.lost_by_length_ms < 60.0, "{heard:?}");
        eprintln!(
            "the dead object was published again as {republished:?}; Ben holds {:?}; the media \
             server holds {:?}",
            ben.check().await.received_tracks,
            server_audio(&room, &identity).await
        );
    })
    .await;
}

/// A dead track object that is published again while the new one is published: the engine
/// unpublishes it at the event of its publication, keeps the new one, and the next press is
/// heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_object_published_beside_the_new_one_is_unpublished_and_the_next_press_heard() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        sources_of(&ann, &room, &identity, false).await;
        ann.until_check("the withdrawn publication is unpublished", |check| {
            soundboard_tracks(check).is_empty() && check.track.is_none()
        })
        .await;
        sources_of(&ann, &room, &identity, true).await;
        let new = heard_after_the_return(&ann, &ben, &old).await;
        let before = ann.check().await.dead_unpublished.len();
        ann.engine.soundboard_publish_dead();
        ann.until_check(
            "the dead object published again is unpublished, and the new one stays",
            |check| check.dead_unpublished.len() > before && check.soundboard == [new.clone()],
        )
        .await;
        received_by(&ben, &ann, &new.0).await;
        let (_, opened) = ben.announce(&ann);
        ann.engine
            .soundboard(Soundboard::Play(sound(8_000), tokio::time::Instant::now()));
        ben.until_level_within(SHORT, SOUND_HZ, "Ben hears the next press", |level| {
            level > HEARD_DBFS
        })
        .await;
        inside_gate(opened, "the next press");
        ann.engine.soundboard(Soundboard::Stop);
        let check = ann.check().await;
        assert_eq!(check.soundboard, [new], "{check:?}");
    })
    .await;
}

/// The own request of a prepare runs, and its entry is in the map, when the source is taken
/// away; the request is answered once the source is taken. Returns the entry, whether it was
/// unpublished while the request ran, and the check before the answer.
async fn withdrawn_during_the_request(
    ann: &App,
    room: &str,
    identity: &str,
    silent: bool,
) -> ((TrackSid, Option<String>), bool, SoundboardCheck) {
    if silent {
        ann.engine.soundboard_silence_answer();
    }
    let told = ann.engine.soundboard_hold_answer();
    ann.engine.soundboard(Soundboard::Prepare);
    step("the request of the prepare starts");
    let release = tokio::time::timeout(STEP, told)
        .await
        .expect("the request starts")
        .expect("the engine runs");
    ann.until_check("the entry of the request is in the map", |check| {
        check.soundboard.len() == 1 && check.track.is_some() && check.soundboard[0].1 == check.track
    })
    .await;
    let running = ann.check().await.soundboard[0].clone();
    sources_of(ann, room, identity, false).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let during = ann.check().await;
    let unpublished = during.dead_unpublished.contains(&running.0)
        || during.soundboard.iter().all(|(sid, _)| *sid != running.0);
    drop(release);
    (running, unpublished, during)
}

/// The source is taken away while the request of a prepare runs and its entry is in the map,
/// and the request task then ends without an answer, as one whose callback panicked. The engine
/// leaves the entry of its running request in the map, ends the attempt at its deadline and
/// unpublishes the entry then, and the grant after it publishes a new track object, primed,
/// whose first sound is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_request_that_ends_without_an_answer_after_a_withdrawal_is_published_anew_at_the_grant() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let (running, unpublished, during) =
            withdrawn_during_the_request(&ann, &room, &identity, true).await;
        sources_of(&ann, &room, &identity, true).await;
        heard_after_the_return(&ann, &ben, &running).await;
        assert!(
            !unpublished,
            "the entry of the running request was unpublished: {during:?}"
        );
        let check = ann.check().await;
        assert!(
            check.dead_unpublished.contains(&running.0),
            "the entry of the ended attempt was not unpublished: {check:?}"
        );
    })
    .await;
}

/// The source is taken away while the request of a prepare runs and its entry is in the map,
/// and the request is then answered with its publication: no dead entry is unpublished until
/// the answer, the actor takes the answer as dead, unpublishes its entry and publishes nothing
/// of it, and the return publishes a new track object whose first sound is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_publication_answered_after_its_withdrawal_is_unpublished_and_not_taken() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let answers = ann.check().await.microphone_during.len();
        let (running, unpublished, during) =
            withdrawn_during_the_request(&ann, &room, &identity, false).await;
        assert!(
            !unpublished && during.dead_unpublished.is_empty(),
            "a dead entry was unpublished while the request ran: {during:?}"
        );
        ann.until_check(
            "the answer is handled, and its entry is unpublished as dead",
            |check| {
                check.microphone_during.len() > answers
                    && check.dead_unpublished.contains(&running.0)
                    && check.soundboard.is_empty()
                    && check.track.is_none()
            },
        )
        .await;
        let check = ann.check().await;
        assert!(
            check.published_muted.is_empty(),
            "the dead answer was taken as a publication: {check:?}"
        );
        sources_of(&ann, &room, &identity, true).await;
        heard_after_the_return(&ann, &ben, &running).await;
    })
    .await;
}

/// The engine is held while the media server applies the updates of the sources, in order.
async fn held_updates(ann: &App, room: &str, identity: &str, updates: &[bool]) {
    let (waits, held) = ann.engine.hold();
    waits.await.unwrap();
    for unknown in updates {
        let sources: &[&str] = if *unknown {
            &["MICROPHONE", "UNKNOWN"]
        } else {
            &["MICROPHONE"]
        };
        set_sources(room, identity, sources).await;
        assert_eq!(server_allows_unknown(room, identity).await, *unknown);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    drop(held);
}

/// After a first withdrawal removed the prepared track, a return and a second withdrawal that
/// the media server applies while the engine is held; then a withdrawal, a return and a second
/// withdrawal all held. After each, the grant publishes a new track object, primed, and the
/// first sound on it is heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_return_between_two_withdrawals_held_in_the_engine_keeps_the_recovery() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        sources_of(&ann, &room, &identity, false).await;
        ann.until_check("the withdrawn publication is unpublished", |check| {
            soundboard_tracks(check).is_empty() && check.track.is_none()
        })
        .await;
        held_updates(&ann, &room, &identity, &[true, false]).await;
        until_allowed(&ann, false, "the engine took the second withdrawal").await;
        sources_of(&ann, &room, &identity, true).await;
        let second = heard_after_the_return(&ann, &ben, &old).await;
        held_updates(&ann, &room, &identity, &[false, true, false]).await;
        until_allowed(&ann, false, "the engine took the three updates").await;
        ann.until_check(
            "no soundboard publication while the source is taken",
            |check| soundboard_tracks(check).is_empty() && check.track.is_none(),
        )
        .await;
        sources_of(&ann, &room, &identity, true).await;
        heard_after_the_return(&ann, &ben, &second).await;
    })
    .await;
}

/// The dead track object of Ann is published again beside the new one and stays published (the
/// check of dead entries is held, as when its removal reaches the listener late). Ben holds both
/// subscriptions, the dead one arrived last and is seen muted. Each ranking after a change of a
/// mute state waits `delay`. A play is announced after its lead-in: Ben hears the rising tone
/// from the subscription that is not muted, with less than 150 ms of its onset lost by its
/// level and at most two blocks of 20 ms fewer than its length. Once that one is muted again
/// nothing is heard of the dead one, and the next play is heard by the same measure.
async fn heard_beside_a_dead_subscription(delay: Option<Duration>) {
    let (ann, ben, new, dead) = beside_a_dead_subscription(delay).await;
    for press in ["the first press", "the next press"] {
        let (heard, _) = held_play_when(
            &ann,
            &ben,
            Duration::from_millis(100),
            None,
            delay.is_some().then_some(&new.0),
        )
        .await;
        eprintln!("Ben heard {press} beside the dead subscription: {heard:?}");
        assert!(heard.lost_by_level_ms[1] < 150.0, "{press}: {heard:?}");
        assert!(heard.lost_by_length_ms < 60.0, "{press}: {heard:?}");
        ben.until_check("Ben sees both publications muted", |check| {
            check.remote_muted.contains(&(new.0.clone(), true))
                && check.remote_muted.contains(&(dead.clone(), true))
                && check.received_tracks.len() == 2
        })
        .await;
        ben.stays_below(SOUND_HZ, ABSENT_DBFS, Duration::from_secs(1))
            .await;
    }
    ann.engine.soundboard_hold_dead(false);
    ann.until_check("the dead object is unpublished again", |check| {
        check.soundboard == [new.clone()]
    })
    .await;
}

/// Ann's track is withdrawn and given back, and her dead track object is published again
/// beside the new one, with the check of dead entries held. Ben holds both subscriptions, the
/// dead one arrived last and seen muted; each of his rankings after a change of a mute state
/// waits `delay`. Returns both people, the new publication and the dead one.
async fn beside_a_dead_subscription(
    delay: Option<Duration>,
) -> (App, App, (TrackSid, Option<String>), TrackSid) {
    let room = room_name();
    let (ann, ben) = two_in(&room, Controls::default()).await;
    let identity = identity_of(&ann);
    let old = heard_once(&ann, &ben).await;
    sources_of(&ann, &room, &identity, false).await;
    ann.until_check("the withdrawn publication is unpublished", |check| {
        soundboard_tracks(check).is_empty() && check.track.is_none()
    })
    .await;
    sources_of(&ann, &room, &identity, true).await;
    let new = heard_after_the_return(&ann, &ben, &old).await;
    if let Some(delay) = delay {
        ben.engine.soundboard_delay_mute_changes(delay);
    }
    let dead = beside_the_valid_one(&ann, &ben, &new).await;
    (ann, ben, new, dead)
}

/// The gain of each received track of a check, by its identifier.
fn gain_of(check: &SoundboardCheck, sid: &TrackSid) -> Option<f32> {
    check
        .received_tracks
        .iter()
        .zip(&check.received)
        .find(|((_, held), _)| held == sid)
        .map(|(_, (_, gain))| *gain)
}

/// A dead subscription beside the valid one, each ranking after a change of a mute state 900 ms
/// late, and the announce of a play once Ben sees the valid publication unmuted: the gain goes
/// to the valid subscription at the announce, by the mute state that the publication shows,
/// and the press is heard by the measure of the test without delay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn an_announce_before_the_ranking_of_an_unmute_gives_the_gain_to_the_unmuted_subscription() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben, new, dead) =
            beside_a_dead_subscription(Some(Duration::from_millis(900))).await;
        let (heard, at_announce) = held_play_when(
            &ann,
            &ben,
            Duration::from_millis(100),
            Some(&new.0),
            Some(&new.0),
        )
        .await;
        eprintln!(
            "Ben heard the press beside the dead subscription: {heard:?}; at the announce: \
             valid {:?}, dead {:?}",
            gain_of(&at_announce, &new.0),
            gain_of(&at_announce, &dead)
        );
        assert!(
            gain_of(&at_announce, &new.0).is_some_and(|gain| gain > 0.0)
                && gain_of(&at_announce, &dead) == Some(0.0),
            "the gain at the announce: {at_announce:?}"
        );
        assert!(heard.lost_by_level_ms[1] < 150.0, "{heard:?}");
        assert!(heard.lost_by_length_ms < 60.0, "{heard:?}");
        ann.engine.soundboard_hold_dead(false);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_subscription_that_arrives_after_the_valid_one_does_not_take_the_next_press() {
    limited(async {
        let _media = media_server_shared().await;
        heard_beside_a_dead_subscription(None).await;
    })
    .await;
}

/// As the test before, with the reaction of Ben's engine to each mute event 300 ms late. The
/// media server sends the mute update at once, and the publications that Ben reads show it at
/// once; only the ranking that the event starts waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_subscription_beside_the_valid_one_with_a_late_unmute_does_not_take_the_press() {
    limited(async {
        let _media = media_server_shared().await;
        heard_beside_a_dead_subscription(Some(Duration::from_millis(300))).await;
    })
    .await;
}

/// Publishes the dead track object of Ann again beside the new one, with the check of dead
/// entries held, until Ben holds both subscriptions, the dead one arrived last and seen muted.
/// Returns its identifier.
async fn beside_the_valid_one(ann: &App, ben: &App, new: &(TrackSid, Option<String>)) -> TrackSid {
    ann.engine.soundboard_hold_dead(true);
    ann.engine.soundboard_publish_dead();
    ann.until_check("the dead object is published beside the new one", |check| {
        check.soundboard.len() == 2
    })
    .await;
    let dead = ann
        .check()
        .await
        .soundboard
        .iter()
        .find(|(sid, _)| *sid != new.0)
        .map(|(sid, _)| sid.clone())
        .expect("the dead object is published");
    ben.until_check(
        "Ben holds both subscriptions, the dead one arrived last and is muted",
        |check| {
            let arrival = |wanted: &TrackSid| {
                check
                    .received_tracks
                    .iter()
                    .zip(&check.arrivals)
                    .find(|((_, sid), _)| sid == wanted)
                    .and_then(|(_, arrival)| *arrival)
            };
            matches!((arrival(&new.0), arrival(&dead)), (Some(valid), Some(late)) if late > valid)
                && check.remote_muted.contains(&(dead.clone(), true))
        },
    )
    .await;
    dead
}

/// The first reads of the dead entry after a withdrawal find the room not settled: the tick
/// reads it again until a settled read unpublishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_dead_entry_read_while_the_room_is_not_settled_is_unpublished_by_the_tick() {
    limited(async {
        let _media = media_server_shared().await;
        let room = room_name();
        let (ann, ben) = two_in(&room, Controls::default()).await;
        let identity = identity_of(&ann);
        let old = heard_once(&ann, &ben).await;
        ann.engine.soundboard_unsettled_reads(5);
        sources_of(&ann, &room, &identity, false).await;
        ann.until_check(
            "the tick read the dead entry again until it was unpublished",
            |check| {
                check.unsettled_reads == 0
                    && check.dead_unpublished.contains(&old.0)
                    && soundboard_tracks(check).is_empty()
            },
        )
        .await;
    })
    .await;
}
