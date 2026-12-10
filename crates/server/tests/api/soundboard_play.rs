//! The play of a sound of a soundboard in a call and its ends (ADR 0524).

use std::time::{Duration as Wait, Instant};

use junto_protocol::call::{CallJoin, CallParticipant};
use junto_protocol::error::ErrorCode;
use junto_protocol::events::Event;
use junto_protocol::ids::{AccountId, CallId, ChannelId, SoundPlayId};
use junto_protocol::snapshot::Snapshot;
use junto_protocol::soundboard::{self, PlayingSound, ServerSound, SoundKind, SoundPlayed};
use junto_protocol::{ServerPermission, WorkspacePermission};
use junto_server::media::{TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Value, json};
use time::Duration;

use crate::calls_review2::move_to;
use crate::calls_support::{Scene, Seat};
use crate::soundboard::tone;
use crate::support::{Member, Reply, Scratch, TestServer};

struct Board {
    scene: Scene,
    _directory: Scratch,
}

impl Board {
    async fn open() -> Self {
        let directory = Scratch::new();
        let root = directory.0.clone();
        let server = TestServer::start_for_calls_with(move |config| {
            config.attachments_directory = Some(root);
            config.limits.recordings.reserve_bytes = 0;
        })
        .await;
        let scene = Scene::on(server).await;
        scene
            .server
            .grant_server(&scene.owner, &scene.ann, &[ServerPermission::UseSoundboard])
            .await;
        Self {
            scene,
            _directory: directory,
        }
    }

    async fn sound(&self, name: &str) -> ServerSound {
        let server = &self.scene.server;
        TestServer::reply(
            reqwest::Client::new()
                .post(format!("{}/api/v1/server/sounds?name={name}", server.base))
                .bearer_auth(&self.scene.owner.token)
                .header("content-type", soundboard::MEDIA_TYPE)
                .body(tone(4_800)),
        )
        .await
        .ok(StatusCode::CREATED)
    }
}

/// Asks for a play. A body that names no call names the call of the member now, or an
/// invented one outside a call.
async fn play(server: &TestServer, member: &Member, mut body: Value) -> Reply {
    if body.get("call_id").is_none() {
        let call_id = server
            .own_call(member)
            .await
            .call
            .map_or_else(CallId::generate, |own| own.call.id);
        body["call_id"] = json!(call_id);
    }
    server.post(member, "/api/v1/call/sound", &body).await
}

fn user(duration_ms: u32) -> Value {
    json!({ "kind": "user", "duration_ms": duration_ms, "emoji": "🔔" })
}

async fn played(server: &TestServer, member: &Member, body: Value) -> SoundPlayId {
    let answer: SoundPlayed = play(server, member, body).await.ok(StatusCode::OK);
    answer.play_id
}

async fn stop(server: &TestServer, member: &Member, play_id: SoundPlayId) {
    server
        .delete(member, &format!("/api/v1/call/sound/{play_id}"))
        .await
        .empty(StatusCode::NO_CONTENT);
}

async fn report_state(server: &TestServer, member: &Member, muted: bool) {
    let body = json!({ "muted": muted, "deafened": false });
    server
        .put(member, "/api/v1/call/state", &body)
        .await
        .empty(StatusCode::NO_CONTENT);
}

async fn participant(
    server: &TestServer,
    viewer: &Member,
    channel_id: ChannelId,
    account_id: AccountId,
) -> CallParticipant {
    server
        .channel_call(viewer, channel_id)
        .await
        .call
        .unwrap()
        .participants
        .into_iter()
        .find(|participant| participant.account_id == account_id)
        .unwrap()
}

async fn sound_of(
    server: &TestServer,
    viewer: &Member,
    channel_id: ChannelId,
    account_id: AccountId,
) -> Option<PlayingSound> {
    participant(server, viewer, channel_id, account_id)
        .await
        .sound
}

fn announced(events: &[Event], account_id: AccountId) -> Vec<Option<PlayingSound>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::CallParticipantUpdated { participant, .. }
                if participant.account_id == account_id =>
            {
                Some(participant.sound.clone())
            }
            _ => None,
        })
        .collect()
}

fn in_snapshot(snapshot: &Snapshot, account_id: AccountId) -> Option<PlayingSound> {
    snapshot
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.calls)
        .filter_map(|call| call.call.as_ref())
        .flat_map(|call| &call.participants)
        .find(|participant| participant.account_id == account_id)
        .and_then(|participant| participant.sound.clone())
}

#[tokio::test]
async fn a_play_shows_on_the_participant_in_events_reads_and_the_snapshot_until_it_stops() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let bell = board.sound("Bell").await;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;

    let first = played(
        server,
        ann,
        json!({ "kind": "server", "sound_id": bell.id }),
    )
    .await;
    let shown = PlayingSound {
        play_id: first,
        kind: SoundKind::Server,
        sound_id: Some(bell.id),
        emoji: bell.emoji.clone(),
    };
    assert_eq!(
        sound_of(server, ben, voice, ann.account_id).await,
        Some(shown.clone())
    );
    assert_eq!(
        in_snapshot(&server.snapshot(ben).await, ann.account_id),
        Some(shown.clone())
    );

    let second = played(server, ann, user(2_000)).await;
    let own = PlayingSound {
        play_id: second,
        kind: SoundKind::User,
        sound_id: None,
        emoji: Some("🔔".to_owned()),
    };
    assert_eq!(
        sound_of(server, ben, voice, ann.account_id).await,
        Some(own.clone())
    );
    assert_eq!(server.count("call_sound_plays").await, 1);

    stop(server, ann, first).await;
    assert_eq!(
        sound_of(server, ben, voice, ann.account_id).await,
        Some(own.clone())
    );
    stop(server, ann, second).await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    stop(server, ann, second).await;
    assert_eq!(
        in_snapshot(&server.snapshot(ben).await, ann.account_id),
        None
    );

    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(
        announced(&events, ann.account_id),
        [Some(shown), Some(own), None]
    );
    assert_eq!(server.count("call_sound_plays").await, 0);
}

#[tokio::test]
async fn a_play_request_is_refused_for_the_first_reason_that_holds() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let bell = board.sound("Bell").await;
    let gone = board.sound("Gone").await;

    play(server, ben, user(500))
        .await
        .error(ErrorCode::Forbidden);
    play(server, ann, user(500))
        .await
        .error(ErrorCode::NotInCall);
    server.enter_call(ben, voice).await;
    play(server, ben, user(500))
        .await
        .error(ErrorCode::Forbidden);
    server.enter_call(ann, voice).await;

    let block = format!(
        "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
        ann.account_id
    );
    server
        .put_empty(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    report_state(server, ann, true).await;
    play(server, ann, json!({ "kind": "user" }))
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    play(server, ann, json!({ "kind": "user" }))
        .await
        .error(ErrorCode::Conflict);
    report_state(server, ann, false).await;

    server
        .delete(owner, &format!("/api/v1/server/sounds/{}", gone.id))
        .await
        .empty(StatusCode::NO_CONTENT);
    for (body, code) in [
        (
            json!({ "kind": "server", "sound_id": gone.id }),
            ErrorCode::NotFound,
        ),
        (
            json!({ "kind": "server", "sound_id": uuid::Uuid::now_v7() }),
            ErrorCode::NotFound,
        ),
        (
            json!({ "kind": "server", "sound_id": bell.id, "duration_ms": 500 }),
            ErrorCode::InvalidRequest,
        ),
        (json!({ "kind": "server" }), ErrorCode::InvalidRequest),
        (json!({ "kind": "user" }), ErrorCode::InvalidRequest),
        (user(0), ErrorCode::InvalidRequest),
        (user(10_001), ErrorCode::InvalidRequest),
        (
            json!({ "kind": "user", "duration_ms": 500, "emoji": "bell" }),
            ErrorCode::InvalidRequest,
        ),
        (
            json!({ "kind": "user", "duration_ms": 500, "sound_id": bell.id }),
            ErrorCode::InvalidRequest,
        ),
        (
            json!({ "kind": "user", "duration_ms": 500, "name": "Bell" }),
            ErrorCode::InvalidRequest,
        ),
    ] {
        play(server, ann, body.clone()).await.error(code);
    }
    assert_eq!(server.count("call_sound_plays").await, 0);

    // No refusal above counted: five plays pass.
    played(server, ann, user(1)).await;
    played(server, ann, user(10_000)).await;
    played(
        server,
        ann,
        json!({ "kind": "server", "sound_id": bell.id }),
    )
    .await;
    played(server, ann, json!({ "kind": "user", "duration_ms": 500 })).await;
    played(server, ann, user(500)).await;
}

#[tokio::test]
async fn the_sixth_play_in_ten_seconds_is_refused_while_the_other_call_actions_pass() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    server.enter_call(ann, scene.voice.id).await;
    for _ in 0..5 {
        played(server, ann, user(5_000)).await;
    }
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::RateLimited);
    server
        .put_empty(ann, "/api/v1/call/hand")
        .await
        .empty(StatusCode::NO_CONTENT);
    report_state(server, ann, false).await;
    server.clock.advance(Duration::seconds(10));
    played(server, ann, user(5_000)).await;
}

#[tokio::test]
async fn a_play_ends_at_its_time_by_the_timer_and_by_the_room_check() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;

    played(server, ann, user(50)).await;
    let started = Instant::now();
    while sound_of(server, ben, voice, ann.account_id).await.is_some() {
        assert!(
            started.elapsed() < Wait::from_secs(10),
            "the timer did not end the play"
        );
        tokio::time::sleep(Wait::from_millis(20)).await;
    }
    assert!(started.elapsed() >= Wait::from_millis(250));

    let long = played(server, ann, user(10_000)).await;
    server.clock.advance(Duration::seconds(10));
    server.check().await;
    assert_eq!(
        sound_of(server, ben, voice, ann.account_id)
            .await
            .map(|sound| sound.play_id),
        Some(long)
    );
    let mut to_ben = server.full_stream(ben).await;
    server.clock.advance(Duration::milliseconds(250));
    server.check().await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), [None]);
}

#[tokio::test]
async fn a_muted_report_a_block_and_meeting_mode_end_a_play_and_refuse_the_next() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    let ben_seat = server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;

    played(server, ann, user(5_000)).await;
    server
        .put(
            ann,
            "/api/v1/call/state",
            &json!({ "muted": false, "deafened": true }),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    assert!(sound_of(server, ben, voice, ann.account_id).await.is_some());
    report_state(server, ann, true).await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    report_state(server, ann, false).await;

    played(server, ann, user(5_000)).await;
    let block = format!(
        "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
        ann.account_id
    );
    server
        .put_empty(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    let events = server.call_events(ben, &mut to_ben).await;
    let shown = announced(&events, ann.account_id);
    assert!(shown.contains(&None), "{shown:?}");

    played(server, ann, user(5_000)).await;
    share(server, ben, &ben_seat).await;
    server
        .put_empty(ben, &format!("/api/v1/channels/{voice}/call/meeting"))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
    assert_eq!(server.count("call_sound_plays").await, 0);
}

async fn share(server: &TestServer, member: &Member, seat: &Seat) {
    server
        .put(
            member,
            "/api/v1/call/screen-share",
            &json!({ "audio": "none" }),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    assert!(server.fake().publish(
        &seat.room,
        &seat.identity,
        TrackKind::Video,
        TrackSource::ScreenShare
    ));
    server.check().await;
}

#[tokio::test]
async fn leaving_the_call_and_a_start_of_the_server_end_every_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let seat = server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;

    played(server, ann, user(5_000)).await;
    server
        .delete(ann, &format!("/api/v1/call?identity={}", seat.identity))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(server.count("call_sound_plays").await, 0);

    server.enter_call(ann, voice).await;
    played(server, ann, user(10_000)).await;
    assert_eq!(server.count("call_sound_plays").await, 1);
    let restarted = server.restart().await;
    assert_eq!(restarted.count("call_sound_plays").await, 0);
    assert_eq!(sound_of(&restarted, ben, voice, ann.account_id).await, None);
}

#[tokio::test]
async fn a_play_in_a_direct_message_call_is_the_same() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    play(server, ann, user(500))
        .await
        .error(ErrorCode::NotInCall);
    server.enter_direct(ann, ben).await;
    let play_id = played(server, ann, user(5_000)).await;
    let shown = |snapshot: Snapshot| {
        snapshot
            .direct_calls
            .iter()
            .flat_map(|call| &call.participants)
            .find(|participant| participant.account_id == ann.account_id)
            .and_then(|participant| participant.sound.clone())
            .map(|sound| sound.play_id)
    };
    assert_eq!(shown(server.snapshot(ann).await), Some(play_id));
    report_state(server, ann, true).await;
    assert_eq!(shown(server.snapshot(ann).await), None);
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Conflict);
}

/// A play that names the call of the device before a move is refused, and nothing is
/// announced in the call of now.
#[tokio::test]
async fn a_play_that_names_the_call_before_a_move_is_refused_and_announces_nothing() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let lounge = scene.voice.id;
    let garden = server.voice(owner, scene.workspace_id, "garden").await.id;
    let before = server.enter_call(ann, lounge).await.join.call.id;
    server.enter_call(ben, garden).await;
    let pending = move_to(server, owner, lounge, ann.account_id, garden).await;
    let join: CallJoin = server
        .post(
            ann,
            &format!("/api/v1/call/moves/{}/join", pending.id),
            &Value::Null,
        )
        .await
        .ok(StatusCode::OK);
    server.connect(join);
    server.check().await;
    let now = server.own_call(ann).await.call.unwrap().call.id;
    assert_ne!(now, before);
    let mut to_ben = server.full_stream(ben).await;

    play(
        server,
        ann,
        json!({ "call_id": before, "kind": "user", "duration_ms": 500 }),
    )
    .await
    .error(ErrorCode::NotInCall);
    assert_eq!(server.count("call_sound_plays").await, 0);
    assert_eq!(sound_of(server, ben, garden, ann.account_id).await, None);
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), []);

    played(server, ann, user(500)).await;
}

/// Plays do not use up the requests of a stop: after thirty play requests in the window the
/// stop of the running play ends it.
#[tokio::test]
async fn a_stop_after_many_play_requests_ends_the_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut running = None;
    for _ in 0..5 {
        running = Some(played(server, ann, user(10_000)).await);
    }
    for _ in 0..25 {
        play(server, ann, user(10_000))
            .await
            .error(ErrorCode::RateLimited);
    }
    let running = running.unwrap();
    let mut to_ben = server.full_stream(ben).await;
    stop(server, ann, running).await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), [None]);
}

/// The channel no longer lets the person speak: the room check that withdraws the
/// microphone ends the play and announces the participant.
#[tokio::test]
async fn a_lost_permission_to_speak_ends_the_play_at_the_room_check() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    played(server, ann, user(5_000)).await;
    let mut to_ben = server.full_stream(ben).await;

    let speak = 1_i64 << WorkspacePermission::Speak as u8;
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, 0, $4)",
    )
    .bind(voice)
    .bind(scene.workspace_id)
    .bind(ann.account_id)
    .bind(speak)
    .execute(&server.db)
    .await
    .unwrap();
    server.check().await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    assert_eq!(server.count("call_sound_plays").await, 0);
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id).last(), Some(&None));
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
}

/// The timer ends a play at the end that the server stored when the request began, also
/// when the request took a while to finish.
#[tokio::test]
async fn the_timer_ends_a_play_at_its_stored_end() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;

    let mut lock = server.db.begin().await.unwrap();
    sqlx::query("lock table call_sound_plays in exclusive mode")
        .execute(&mut *lock)
        .await
        .unwrap();
    let held = async {
        tokio::time::sleep(Wait::from_millis(600)).await;
        server.clock.advance(Duration::milliseconds(2_250));
        lock.rollback().await.unwrap();
    };
    let (play_id, ()) = tokio::join!(played(server, ann, user(2_000)), held);
    let answered = Instant::now();
    loop {
        let shown = sound_of(server, ben, voice, ann.account_id).await;
        if shown.is_none() {
            break;
        }
        assert_eq!(shown.map(|sound| sound.play_id), Some(play_id));
        assert!(
            answered.elapsed() < Wait::from_millis(1_000),
            "the play did not end at its stored end"
        );
        tokio::time::sleep(Wait::from_millis(20)).await;
    }
}

/// The position of the change in a stream that shows the play `play_id` on the participant
/// of `account_id`, and the position of the first change after it that shows the participant
/// without it.
fn shown_and_ended(
    events: &[(u64, Event)],
    account_id: AccountId,
    play_id: SoundPlayId,
) -> (u64, u64) {
    let sound = |event: &Event| match event {
        Event::CallParticipantUpdated { participant, .. }
            if participant.account_id == account_id =>
        {
            Some(participant.sound.as_ref().map(|sound| sound.play_id))
        }
        _ => None,
    };
    let shown = events
        .iter()
        .find(|(_, event)| sound(event) == Some(Some(play_id)))
        .map(|(position, _)| *position)
        .unwrap();
    let ended = events
        .iter()
        .find(|(position, event)| *position > shown && sound(event) == Some(None))
        .map(|(position, _)| *position)
        .unwrap();
    (shown, ended)
}

/// The answer names the position after the change of the play itself: the end of the play
/// and a change of another person that commit before the answer leaves do not move it.
#[tokio::test]
async fn the_answer_names_the_change_of_the_play_and_not_a_later_one() {
    use crate::support::drive_until;

    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;
    let mut body = user(5_000);
    body["call_id"] = json!(server.own_call(ann).await.call.unwrap().call.id);

    server.gate().hold_after_next_commit();
    let mut playing = Box::pin(play(server, ann, body));
    drive_until(&mut playing, server.gate().arrived()).await;
    let play_id: SoundPlayId = sqlx::query_scalar("select play_id from call_sound_plays")
        .fetch_one(&server.db)
        .await
        .unwrap();
    stop(server, ann, play_id).await;
    report_state(server, ben, true).await;
    server.gate().release();
    let answer: SoundPlayed = playing.await.ok(StatusCode::OK);
    assert_eq!(answer.play_id, play_id);

    let events = server.traffic(ben, &mut to_ben).await;
    let (shown, ended) = shown_and_ended(&events, ann.account_id, play_id);
    let cursor = answer.cursor.unwrap();
    assert_eq!(cursor.position, shown | 0xffff, "{events:?}");
    assert!(cursor.position < ended);
}

/// A play whose commit applied and then ended with a database error is answered as a play,
/// without a position, and shows on the participant.
#[tokio::test]
async fn a_play_whose_commit_ended_with_an_error_after_it_applied_is_answered_as_played() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;

    server.gate().err_after_next_commit(1);
    let reply = play(server, ann, user(5_000)).await;
    let answer: SoundPlayed = reply.ok(StatusCode::OK);
    assert_eq!(answer.cursor, None);
    assert_eq!(reply.header("junto-event-cursor"), None);
    assert_eq!(
        sound_of(server, ben, voice, ann.account_id)
            .await
            .map(|sound| sound.play_id),
        Some(answer.play_id)
    );
    let ordinary: SoundPlayed = play(server, ann, user(5_000)).await.ok(StatusCode::OK);
    assert!(ordinary.cursor.is_some());
}

/// A member whom the media server does not list for a moment, within the grace of an
/// absence, loses the permission to speak: the room check ends the play of the member.
#[tokio::test]
async fn a_lost_permission_to_speak_ends_the_play_of_a_member_who_is_briefly_absent() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let seat = server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    played(server, ann, user(5_000)).await;
    server.fake().leave(&seat.room, &seat.identity);
    server.check().await;
    assert_eq!(server.count("call_sound_plays").await, 1);

    let speak = 1_i64 << WorkspacePermission::Speak as u8;
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, 0, $4)",
    )
    .bind(voice)
    .bind(scene.workspace_id)
    .bind(ann.account_id)
    .bind(speak)
    .execute(&server.db)
    .await
    .unwrap();
    server.check().await;
    assert_eq!(server.count("call_sound_plays").await, 0);
    let member: i64 = sqlx::query_scalar("select count(*) from call_members where account_id = $1")
        .bind(ann.account_id)
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(member, 1, "the absent member left the call");
}
