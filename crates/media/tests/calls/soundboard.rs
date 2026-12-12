//! A sound of a soundboard in the frames of the microphone of a real call (ADR 0709).

use std::sync::Arc;
use std::time::Duration;

use junto_client_core::ServerHandle;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::soundboard::UserSoundboard;
use junto_media::audio::synthetic::{Tone, tone_level};
use junto_media::audio::{AudioError, DeviceId, FRAME_SAMPLES, SAMPLE_RATE};
use junto_media::calls::{PlayError, SoundToPlay};
use junto_media::engine::{
    Controls, EndedPlay, Engine, EngineOptions, EngineState, MediaJoin, PlayEnd, VoiceConfig,
    Watching,
};

use crate::limit::limited;
use crate::scene::{
    ABSENT_DBFS, HEARD_DBFS, PATIENCE, Person, Room, account, media_server_shared, model_when,
    plain_voice,
};

/// A sound of a soundboard: a tone of `samples` samples.
pub fn sound(hz: f32, samples: usize) -> Arc<[i16]> {
    (0..samples)
        .map(|index| {
            let time = index as f32 / SAMPLE_RATE as f32;
            (8_000.0 * (std::f32::consts::TAU * hz * time).sin()) as i16
        })
        .collect()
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

fn silent(frames: &[Vec<i16>]) -> bool {
    frames.iter().flatten().all(|sample| *sample == 0)
}

/// An engine of `person` in the call of the room, started with the answer of a join.
async fn engine(
    person: &Person,
    handle: &ServerHandle,
    room: &Room,
    config: VoiceConfig,
) -> Engine {
    let answer = handle.api().join_channel_call(room.voice).await.unwrap();
    Engine::start(
        &tokio::runtime::Handle::current(),
        EngineOptions {
            camera: Arc::new(person.camera.clone()),
            host: Arc::new(person.host.clone()),
            permission: Arc::new(person.permission.clone()),
            capture: Arc::new(person.capture.clone()),
        },
        MediaJoin {
            url: answer.media_url,
            token: answer.token,
            shares: answer.shares.unwrap_or(1),
        },
        config,
        Controls::default(),
        Default::default(),
        Watching::default(),
    )
}

async fn until(engine: &Engine, what: &str, holds: impl FnMut(&EngineState) -> bool) {
    let mut state = engine.state();
    if tokio::time::timeout(PATIENCE, state.wait_for(holds))
        .await
        .is_err()
    {
        panic!(
            "after {PATIENCE:?} this did not hold: {what}; the state is {:?}",
            *engine.state().borrow()
        );
    }
}

async fn until_ended(engine: &Engine, play: u64, end: PlayEnd) {
    until(engine, "the sound ended", |state| {
        state.ended_play == Some(EndedPlay { play, end }) && state.sound_play.is_none()
    })
    .await;
}

/// Waits until the recorded frames hold a frame of a sound, and returns them.
async fn until_sounding(engine: &Engine) -> Vec<Vec<i16>> {
    let mut frames = Vec::new();
    let started = tokio::time::Instant::now();
    while silent(&frames) {
        assert!(
            started.elapsed() < PATIENCE,
            "no frame of the sound was sent"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        frames.extend(engine.sent_frames());
    }
    frames
}

/// The frames of a whole sound from the first one that is not silence, with the frames
/// before it silence.
fn sound_frames(frames: &[Vec<i16>], played: &[i16]) -> Vec<Vec<i16>> {
    let first = frames
        .iter()
        .position(|frame| frame.iter().any(|sample| *sample != 0))
        .expect("a frame of the sound");
    assert!(silent(&frames[..first]));
    let expected = chunks(played);
    // The first chunk of a sine starts at zero but is not silence as a whole.
    frames[first..]
        .iter()
        .take(expected.len())
        .cloned()
        .collect()
}

/// With push-to-talk and the key not held the voice gate is closed: every frame of the
/// sound is sent exactly as it is, and nothing of the tone at the microphone. A mute ends a
/// sound, and nothing of it is sent afterwards.
#[tokio::test]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn a_sound_is_sent_without_the_voice_and_a_mute_ends_it() {
    limited(async {
        let _media = media_server_shared().await;
        let person = Person::new(440.0);
        let (room, handle) = Room::new("Soundboard frames", &person, "One").await;
        let config = VoiceConfig {
            push_to_talk: true,
            ..plain_voice()
        };
        let engine = engine(&person, &handle, &room, config).await;
        until(&engine, "the microphone is published", |state| {
            state.published
        })
        .await;

        engine.record_sent_frames();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let played = sound(1_000.0, FRAME_SAMPLES * 30 + 123);
        let play = engine.start_sound_play(played.clone());
        until_ended(&engine, play, PlayEnd::PlayedOut).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let frames = engine.sent_frames();
        assert_eq!(sound_frames(&frames, &played), chunks(&played));
        let first = frames
            .iter()
            .position(|frame| !silent(std::slice::from_ref(frame)));
        let after = first.unwrap() + chunks(&played).len();
        assert!(
            silent(&frames[after..]),
            "something was sent after the sound"
        );

        let long = sound(700.0, SAMPLE_RATE as usize * 5);
        let play = engine.start_sound_play(long);
        until_sounding(&engine).await;
        engine.set_controls(Controls {
            muted: true,
            ..Controls::default()
        });
        until_ended(&engine, play, PlayEnd::Muted).await;
        let _ = engine.sent_frames();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let later = engine.sent_frames();
        assert!(!later.is_empty());
        assert!(
            silent(&later),
            "a frame of the sound was sent after the mute"
        );

        // A sound does not start while the person is muted.
        let play = engine.start_sound_play(sound(700.0, SAMPLE_RATE as usize));
        until_ended(&engine, play, PlayEnd::Muted).await;
        engine.close().await;
    })
    .await;
}

/// The end of the capture stream and the withdrawal of the microphone track each end a
/// sound with their reason.
#[tokio::test]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn the_end_of_the_capture_and_the_withdrawal_of_the_track_end_a_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let person = Person::new(440.0);
        let (room, handle) = Room::new("Soundboard ends", &person, "One").await;
        let engine = engine(&person, &handle, &room, plain_voice()).await;
        until(&engine, "the microphone is published", |state| {
            state.published
        })
        .await;

        engine.record_sent_frames();
        let play = engine.start_sound_play(sound(700.0, SAMPLE_RATE as usize * 5));
        until_sounding(&engine).await;
        person
            .host
            .break_input(AudioError::Failed("disconnected".to_owned()));
        until_ended(&engine, play, PlayEnd::CaptureEnded).await;

        until(&engine, "the microphone runs again", |state| {
            state.published && state.input_device.is_some()
        })
        .await;
        let _ = engine.sent_frames();
        let play = engine.start_sound_play(sound(700.0, SAMPLE_RATE as usize * 5));
        until_sounding(&engine).await;
        engine.set_controls(Controls {
            microphone_blocked: true,
            ..Controls::default()
        });
        until_ended(&engine, play, PlayEnd::Withdrawn).await;
        until(&engine, "the track is withdrawn", |state| !state.published).await;
        engine.close().await;
    })
    .await;
}

/// Review R3: a play is asked, and its file is still read, when the microphone fails and opens
/// again on the same device. The end of the capture fences the sound: the play, which carries
/// the number of fences from before, never starts after the recovery.
#[tokio::test]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn the_end_of_the_capture_fences_a_play_that_was_asked_before_its_recovery() {
    limited(async {
        let _media = media_server_shared().await;
        let person = Person::new(440.0);
        let (room, handle) = Room::new("Soundboard recovery", &person, "One").await;
        let engine = engine(&person, &handle, &room, plain_voice()).await;
        until(&engine, "the microphone is published", |state| {
            state.published && state.input_device.is_some()
        })
        .await;
        // A running sound shows when the engine took the end of the capture.
        let running = engine.start_sound_play(sound(700.0, SAMPLE_RATE as usize * 5));
        until(&engine, "the sound runs", |state| {
            state.sound_play == Some(running)
        })
        .await;
        let asked = engine.sound_fences();
        person
            .host
            .break_input(AudioError::Failed("disconnected".to_owned()));
        until_ended(&engine, running, PlayEnd::CaptureEnded).await;
        until(&engine, "the microphone runs again", |state| {
            state.published && state.input_device.is_some()
        })
        .await;
        assert!(
            engine.sound_fences() > asked,
            "a play asked before the end of the capture can start after its recovery"
        );
        engine.close().await;
    })
    .await;
}

/// Review R3: the call library withdraws the microphone track and publishes it again, while a
/// play is asked and its file is still read. The withdrawal fences the sound: the play never
/// starts on the track that returns.
#[tokio::test]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn the_withdrawal_of_the_track_fences_a_play_that_was_asked_before_it_returns() {
    limited(async {
        let _media = media_server_shared().await;
        let person = Person::new(440.0);
        let (room, handle) = Room::new("Soundboard return", &person, "One").await;
        let engine = engine(&person, &handle, &room, plain_voice()).await;
        until(&engine, "the microphone is published", |state| {
            state.published
        })
        .await;
        // A running sound shows when the engine took the withdrawal of the track.
        let running = engine.start_sound_play(sound(700.0, SAMPLE_RATE as usize * 5));
        until(&engine, "the sound runs", |state| {
            state.sound_play == Some(running)
        })
        .await;
        let asked = engine.sound_fences();
        engine.simulate_full_reconnect();
        until_ended(&engine, running, PlayEnd::Withdrawn).await;
        until(&engine, "the track returns", |state| state.published).await;
        assert!(
            engine.sound_fences() > asked,
            "a play asked before the withdrawal of the track can start on the track that returns"
        );
        engine.close().await;
    })
    .await;
}

/// While the microphone runs on a device that replaced the chosen one, the voice gate holds
/// the voice back; a sound is sent all the same, and nothing of the voice with it.
#[tokio::test]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn a_sound_is_sent_during_the_hold_of_a_replaced_microphone() {
    limited(async {
        let _media = media_server_shared().await;
        let person = Person::new(440.0);
        person
            .host
            .add_input("desk", "Desk microphone", Tone::new(660.0));
        let (room, handle) = Room::new("Soundboard hold", &person, "One").await;
        let config = VoiceConfig {
            input_device: Some(DeviceId("desk".to_owned())),
            ..plain_voice()
        };
        let engine = engine(&person, &handle, &room, config).await;
        until(&engine, "the desk microphone is published", |state| {
            state.published
                && state
                    .input_device
                    .as_ref()
                    .is_some_and(|device| device.id.0 == "desk")
        })
        .await;
        engine.record_sent_frames();
        let voiced = until_sounding(&engine).await;
        assert!(!silent(&voiced));

        person.host.remove_input("desk");
        person
            .host
            .break_input(AudioError::Failed("disconnected".to_owned()));
        until(&engine, "the replaced microphone is held", |state| {
            state.input_replaced && state.published
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = engine.sent_frames();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(silent(&engine.sent_frames()), "the held voice was sent");

        let played = sound(1_000.0, FRAME_SAMPLES * 20);
        let play = engine.start_sound_play(played.clone());
        until_ended(&engine, play, PlayEnd::PlayedOut).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let frames = engine.sent_frames();
        assert_eq!(sound_frames(&frames, &played), chunks(&played));
        engine.close().await;
    })
    .await;
}

/// A sound of the soundboard of the person: a tone of `samples` samples.
fn own_sound(person: &Person, hz: f32, samples: usize) -> SoundToPlay {
    let board = UserSoundboard::new(person.device.client.data_dir().clone());
    let encoded = junto_client_core::protocol::soundboard::encode(&sound(hz, samples));
    let added = board
        .add(&encoded, &format!("Tone {hz}"), Some("🔔"))
        .unwrap();
    SoundToPlay::User {
        board,
        sound: added,
    }
}

/// Gives the account of `member` the permission to use the soundboard.
async fn may_play(owner: &ServerHandle, member: &ServerHandle) {
    let api = owner.api();
    let role = api
        .create_server_role(&CreateServerRole {
            color: None,
            hoist: false,
            name: "Players".to_owned(),
            permissions: vec![ServerPermission::UseSoundboard],
        })
        .await
        .unwrap();
    api.assign_server_role(account(member), role.id)
        .await
        .unwrap();
}

/// The play that `viewer` sees on the participant of `account_id`.
async fn shown_play(
    viewer: &ServerHandle,
    place: &CallPlace,
    account_id: AccountId,
    play: Option<SoundPlayId>,
) {
    model_when(viewer, "the play shows on the participant", |model| {
        model.call_at(place).is_some_and(|call| {
            call.participant(account_id).is_some_and(|participant| {
                participant.sound.as_ref().map(|sound| sound.play_id) == play
            })
        })
    })
    .await;
}

const SOUND_HZ: f32 = 1_760.0;

/// A refused play sends nothing. An accepted one is sent while push-to-talk keeps the voice
/// off: the other person hears the sound and not the tone of the microphone, and sees the
/// play until it is stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn a_refused_play_sends_nothing_and_an_accepted_one_is_heard_without_the_voice() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Soundboard plays", &ann, "Ann").await;
        let ben_at = room.member(&ann_at, &ben, "Ben").await;
        let place = room.target.place;
        ann.calls.set_voice(VoiceConfig {
            push_to_talk: true,
            ..plain_voice()
        });
        ann.enter(room.target).await;
        ben.enter(room.target).await;
        ann.until_heard(&ben).await;
        ben.until_receiving(&ann).await;
        assert!(ben.hears(ann.hz) < ABSENT_DBFS, "{}", ben.hears(ann.hz));

        // Ben's voice is off, so that what Ann plays can hold only a sound that Ben sends.
        ben.calls.set_voice(VoiceConfig {
            push_to_talk: true,
            ..plain_voice()
        });
        ann.until_level(ben.hz, "Ben's voice is off", |level| level < ABSENT_DBFS)
            .await;
        let requested = tokio::time::Instant::now();
        let refused = ben
            .calls
            .play_sound(own_sound(&ben, SOUND_HZ, 48_000))
            .await;
        match refused {
            Err(PlayError::Refused(error)) => {
                assert_eq!(error.code(), Some(ErrorCode::Forbidden), "{error}");
            }
            other => panic!("{other:?}"),
        }
        // Everything that Ann played from the request until a second after the length of the
        // clip, in parts of 100 ms: no part holds its tone.
        tokio::time::sleep_until(requested + Duration::from_millis(2_000)).await;
        let (played, rate) = ann.host.played(requested.elapsed());
        assert!(!played.is_empty());
        for (index, part) in played.chunks(rate as usize / 10).enumerate() {
            let level = tone_level(part, rate, SOUND_HZ);
            assert!(
                level < ABSENT_DBFS,
                "the tone of the refused clip was heard {} ms after the request: {level}",
                index * 100
            );
        }

        may_play(&ann_at, &ann_at).await;
        let play = ann
            .calls
            .play_sound(own_sound(&ann, SOUND_HZ, 8 * 48_000))
            .await
            .unwrap();
        ben.until_level(SOUND_HZ, "the sound arrives", |level| level > HEARD_DBFS)
            .await;
        assert!(ben.hears(ann.hz) < ABSENT_DBFS, "{}", ben.hears(ann.hz));
        shown_play(&ben_at, &place, account(&ann_at), Some(play)).await;

        ann.calls.stop_sound();
        ben.until_level(SOUND_HZ, "the sound has stopped", |level| {
            level < ABSENT_DBFS
        })
        .await;
        shown_play(&ben_at, &place, account(&ann_at), None).await;
    })
    .await;
}

/// The server ends a play at its stated time: the participant no longer states it, and the
/// device stops sending a sound that would last longer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn a_play_that_the_participant_no_longer_states_stops_sending() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Soundboard ends", &ann, "Ann").await;
        room.member(&ann_at, &ben, "Ben").await;
        may_play(&ann_at, &ann_at).await;
        ann.calls.set_voice(VoiceConfig {
            push_to_talk: true,
            ..plain_voice()
        });
        ann.enter(room.target).await;
        ben.enter(room.target).await;
        ben.until_receiving(&ann).await;

        let mut long = own_sound(&ann, SOUND_HZ, 9 * 48_000);
        if let SoundToPlay::User { sound, .. } = &mut long {
            sound.duration_ms = 1_500;
        }
        let asked = tokio::time::Instant::now();
        ann.calls.play_sound(long).await.unwrap();
        ben.until_level(SOUND_HZ, "the sound arrives", |level| level > HEARD_DBFS)
            .await;
        ben.until_level(SOUND_HZ, "the sound has stopped", |level| {
            level < ABSENT_DBFS
        })
        .await;
        assert!(
            asked.elapsed() < Duration::from_secs(6),
            "{:?}",
            asked.elapsed()
        );
        assert!(!ann.calls.view().muted);
    })
    .await;
}

/// The end of the capture ends the sound on the device, which tells the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn the_end_of_the_capture_tells_the_server_that_the_play_stopped() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Soundboard capture", &ann, "Ann").await;
        let ben_at = room.member(&ann_at, &ben, "Ben").await;
        let place = room.target.place;
        may_play(&ann_at, &ann_at).await;
        ann.enter(room.target).await;
        ben.enter(room.target).await;
        ben.until_receiving(&ann).await;

        let play = ann
            .calls
            .play_sound(own_sound(&ann, SOUND_HZ, 10 * 48_000))
            .await
            .unwrap();
        shown_play(&ben_at, &place, account(&ann_at), Some(play)).await;
        let broken = tokio::time::Instant::now();
        ann.host
            .break_input(AudioError::Failed("disconnected".to_owned()));
        shown_play(&ben_at, &place, account(&ann_at), None).await;
        assert!(
            broken.elapsed() < Duration::from_secs(5),
            "{:?}",
            broken.elapsed()
        );
        assert!(!ann.calls.view().muted);
    })
    .await;
}

/// A mute and an unmute in quick succession, before the call has taken the mute, end a
/// sound: the other person stops hearing it and the participant no longer states it, long
/// before the end of the clip, and the person stays unmuted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs PostgreSQL and LiveKit"]
async fn a_quick_mute_and_unmute_end_the_sound() {
    limited(async {
        let _media = media_server_shared().await;
        let (ann, ben) = (Person::new(440.0), Person::new(880.0));
        let (room, ann_at) = Room::new("Soundboard quick mute", &ann, "Ann").await;
        let ben_at = room.member(&ann_at, &ben, "Ben").await;
        let place = room.target.place;
        may_play(&ann_at, &ann_at).await;
        ann.calls.set_voice(VoiceConfig {
            push_to_talk: true,
            ..plain_voice()
        });
        ann.enter(room.target).await;
        ben.enter(room.target).await;
        ben.until_receiving(&ann).await;

        let play = ann
            .calls
            .play_sound(own_sound(&ann, SOUND_HZ, 10 * 48_000))
            .await
            .unwrap();
        ben.until_level(SOUND_HZ, "the sound arrives", |level| level > HEARD_DBFS)
            .await;
        shown_play(&ben_at, &place, account(&ann_at), Some(play)).await;
        let muted = tokio::time::Instant::now();
        ann.calls.set_muted(true);
        ann.calls.set_muted(false);
        ben.until_level(SOUND_HZ, "the sound has stopped", |level| {
            level < ABSENT_DBFS
        })
        .await;
        shown_play(&ben_at, &place, account(&ann_at), None).await;
        assert!(
            muted.elapsed() < Duration::from_secs(5),
            "{:?}",
            muted.elapsed()
        );
        assert!(!ann.calls.view().muted);
    })
    .await;
}
