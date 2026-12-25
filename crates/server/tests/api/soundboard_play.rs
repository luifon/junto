//! The play of a sound of a soundboard in a call and its ends (ADR 0524). The play is
//! stored apart from the participant: no read, snapshot or event of the call shows it.

use std::time::{Duration as Wait, Instant};

use junto_protocol::WorkspacePermission;
use junto_protocol::call::CallJoin;
use junto_protocol::error::ErrorCode;
use junto_protocol::events::Event;
use junto_protocol::ids::{AccountId, CallId, ChannelId, SoundId, SoundPlayId};
use junto_protocol::soundboard::{self, ServerSound, SoundPlayed};
use junto_server::media::{TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Map, Value, json};
use time::Duration;

use crate::calls_review2::move_to;
use crate::calls_support::{Scene, Seat, names};
use crate::soundboard::tone;
use crate::stream_support::Stream;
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
            .grant_workspace(
                &scene.owner,
                &scene.ann,
                scene.workspace_id,
                &[WorkspacePermission::PlaySounds],
            )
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

/// Every participant object of `account_id` in a JSON document as the server sent it: an
/// element of a `participants` list or the value of a `participant` field.
fn wire_participants(document: &Value, account_id: AccountId) -> Vec<Map<String, Value>> {
    let account = json!(account_id);
    let mut found = Vec::new();
    let mut next = vec![document];
    while let Some(value) = next.pop() {
        match value {
            Value::Object(map) => {
                let listed = map
                    .get("participants")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .chain(map.get("participant"));
                for candidate in listed {
                    if let Some(object) = candidate.as_object()
                        && object.get("account_id") == Some(&account)
                    {
                        found.push(object.clone());
                    }
                }
                next.extend(map.values());
            }
            Value::Array(values) => next.extend(values),
            _ => {}
        }
    }
    found
}

/// The sound that the raw JSON of the participant states in a document that names the
/// participant; the participant has no such field (ADR 0524).
#[track_caller]
fn wire_sound(document: &Value, account_id: AccountId) -> Option<Value> {
    let found = wire_participants(document, account_id);
    assert!(!found.is_empty(), "the participant is not in {document}");
    found
        .iter()
        .find_map(|participant| participant.get("sound").cloned())
}

async fn sound_of(
    server: &TestServer,
    viewer: &Member,
    channel_id: ChannelId,
    account_id: AccountId,
) -> Option<Value> {
    let call: Value = server
        .get(viewer, &format!("/api/v1/channels/{channel_id}/call"))
        .await
        .ok(StatusCode::OK);
    wire_sound(&call, account_id)
}

/// The snapshot of `viewer` as the server sent it.
async fn raw_snapshot(server: &TestServer, viewer: &Member) -> Value {
    server
        .get(viewer, "/api/v1/snapshot")
        .await
        .ok(StatusCode::OK)
}

/// The stored play of each member: account, play, kind, server sound and emoji.
type StoredPlay = (
    AccountId,
    SoundPlayId,
    String,
    Option<SoundId>,
    Option<String>,
);

async fn stored(server: &TestServer) -> Vec<StoredPlay> {
    sqlx::query_as(
        "select account_id, play_id, kind, sound_id, emoji from call_sound_plays
         order by account_id",
    )
    .fetch_all(&server.db)
    .await
    .unwrap()
}

async fn stored_play(server: &TestServer, account_id: AccountId) -> Option<SoundPlayId> {
    sqlx::query_scalar("select play_id from call_sound_plays where account_id = $1")
        .bind(account_id)
        .fetch_optional(&server.db)
        .await
        .unwrap()
}

fn announced(events: &[Event], account_id: AccountId) -> Vec<AccountId> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::CallParticipantUpdated { participant, .. }
                if participant.account_id == account_id =>
            {
                Some(participant.account_id)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_play_is_stored_apart_from_the_participant_until_it_stops() {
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
    assert_eq!(
        stored(server).await,
        [(
            ann.account_id,
            first,
            "server".to_owned(),
            Some(bell.id),
            bell.emoji.clone()
        )]
    );
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    assert_eq!(
        wire_sound(&raw_snapshot(server, ben).await, ann.account_id),
        None
    );

    let second = played(server, ann, user(2_000)).await;
    assert_eq!(
        stored(server).await,
        [(
            ann.account_id,
            second,
            "user".to_owned(),
            None,
            Some("🔔".to_owned())
        )]
    );
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);

    stop(server, ann, first).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(second));
    stop(server, ann, second).await;
    assert_eq!(stored_play(server, ann.account_id).await, None);
    stop(server, ann, second).await;
    assert_eq!(
        wire_sound(&raw_snapshot(server, ben).await, ann.account_id),
        None
    );

    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), []);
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

    for person in [ann, ben] {
        play(server, person, user(500))
            .await
            .error(ErrorCode::NotInCall);
    }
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
        .error(ErrorCode::InvalidRequest);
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

/// The timer ends a play at its time. The room check does not read the plays.
#[tokio::test]
async fn a_play_ends_at_its_time_by_the_timer_and_not_by_the_room_check() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;

    // The timer sleeps in real time from after the server stored the play, so the time of
    // the play is measured from right before its request, and from its insert to its delete
    // on the clock of the database.
    for statement in [
        "create table play_times (inserted boolean not null, at timestamptz not null)",
        "create function note_the_play() returns trigger language plpgsql as \
         $$ begin insert into play_times values (tg_op = 'INSERT', clock_timestamp()); \
         return null; end $$",
        "create trigger note_the_play after insert or delete on call_sound_plays \
         for each row execute function note_the_play()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
    let mut short = user(50);
    short["call_id"] = json!(server.own_call(ann).await.call.unwrap().call.id);
    let sent = Instant::now();
    played(server, ann, short).await;
    while stored_play(server, ann.account_id).await.is_some() {
        assert!(
            sent.elapsed() < Wait::from_secs(10),
            "the timer did not end the play"
        );
        tokio::time::sleep(Wait::from_millis(20)).await;
    }
    assert!(
        sent.elapsed() >= Wait::from_millis(50 + 370),
        "{:?}",
        sent.elapsed()
    );
    let stored_for: f64 = sqlx::query_scalar(
        "select extract(epoch from max(at) filter (where not inserted) \
         - max(at) filter (where inserted))::float8 from play_times",
    )
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert!(
        stored_for >= 0.050 + 0.370,
        "the play was stored for {stored_for} s"
    );
    sqlx::query("drop trigger note_the_play on call_sound_plays")
        .execute(&server.db)
        .await
        .unwrap();

    // The timer of the play reads the clock once, after its reads of the database; when they
    // come after the advance, it ends the play at once. The play is stored under another
    // identifier from its insert on, which no timer ends: only a check that ended the plays of
    // their time would.
    let kept = SoundPlayId::generate();
    for statement in [
        format!(
            "create function keep_the_play() returns trigger language plpgsql as \
             $$ begin new.play_id := '{kept}'; return new; end $$"
        ),
        "create trigger keep_the_play before insert on call_sound_plays \
         for each row execute function keep_the_play()"
            .to_owned(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&server.db)
            .await
            .unwrap();
    }
    let long = played(server, ann, user(10_000)).await;
    assert_ne!(long, kept);
    assert_eq!(stored_play(server, ann.account_id).await, Some(kept));
    let mut to_ben = server.full_stream(ben).await;
    server.clock.advance(Duration::milliseconds(10_370));
    server.check().await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(kept));
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), []);
}

/// A block and meeting mode refuse the next play; neither they nor a report of the own state
/// touch the stored play, which ends at its time.
#[tokio::test]
async fn a_block_and_meeting_mode_refuse_the_next_play_and_leave_the_stored_one() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    let ben_seat = server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;

    let first = played(server, ann, user(5_000)).await;
    server
        .put(
            ann,
            "/api/v1/call/state",
            &json!({ "muted": false, "deafened": true }),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    report_state(server, ann, true).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(first));
    report_state(server, ann, false).await;

    let second = played(server, ann, user(5_000)).await;
    let block = format!(
        "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
        ann.account_id
    );
    server
        .put_empty(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(stored_play(server, ann.account_id).await, Some(second));
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);

    let third = played(server, ann, user(5_000)).await;
    share(server, ben, &ben_seat).await;
    server
        .put_empty(ben, &format!("/api/v1/channels/{voice}/call/meeting"))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(stored_play(server, ann.account_id).await, Some(third));
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
    let events = server.call_events(ben, &mut to_ben).await;
    assert!(!announced(&events, ann.account_id).is_empty());
    let (named, sounds) = streamed_sounds(&to_ben, ann.account_id);
    assert!(named > 0 && sounds.is_empty(), "{sounds:?}");
}

/// How many participant objects of `account_id` the raw frames of a stream carry, and the
/// sounds that they state.
fn streamed_sounds(stream: &Stream, account_id: AccountId) -> (usize, Vec<Value>) {
    let shown: Vec<Map<String, Value>> = stream
        .raw
        .iter()
        .filter_map(|frame| serde_json::from_str::<Value>(frame).ok())
        .flat_map(|frame| wire_participants(&frame, account_id))
        .collect();
    let sounds = shown
        .iter()
        .filter_map(|participant| participant.get("sound").cloned())
        .collect();
    (shown.len(), sounds)
}

/// The events of the raw frames of a stream with a `type` among `types`, in the order in which
/// the server sent them.
fn typed_events(stream: &Stream, types: &[&str]) -> Vec<(String, Value)> {
    fn walk(value: &Value, types: &[&str], found: &mut Vec<(String, Value)>) {
        match value {
            Value::Object(map) => {
                if let Some(kind) = map.get("type").and_then(Value::as_str)
                    && types.contains(&kind)
                {
                    found.push((kind.to_owned(), value.clone()));
                }
                for inner in map.values() {
                    walk(inner, types, found);
                }
            }
            Value::Array(values) => {
                for inner in values {
                    walk(inner, types, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for frame in &stream.raw {
        if let Ok(frame) = serde_json::from_str::<Value>(frame) {
            walk(&frame, types, &mut found);
        }
    }
    found
}

/// The raw JSON of the call of a channel,
/// of the snapshot and of the frames of the event stream names the participant who plays, and
/// none of them states a sound. A participant state update arrives between the start and the
/// end event of the play, and it has no field of a play.
#[tokio::test]
async fn no_raw_form_of_a_participant_who_plays_states_a_sound() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;
    server.enter_call(ann, voice).await;
    let play_id = played(server, ann, user(5_000)).await;
    assert_eq!(sound_of(server, ben, voice, ann.account_id).await, None);
    assert_eq!(
        wire_sound(&raw_snapshot(server, ben).await, ann.account_id),
        None
    );
    report_state(server, ann, true).await;
    stop(server, ann, play_id).await;
    let events = server.call_events(ben, &mut to_ben).await;
    assert!(names(&events).contains(&"call_sound_started"), "{events:?}");
    let (named, sounds) = streamed_sounds(&to_ben, ann.account_id);
    assert!(named > 0, "no frame of the stream names the participant");
    assert_eq!(sounds, Vec::<Value>::new());
    let ordered = typed_events(
        &to_ben,
        &[
            "call_sound_started",
            "call_participant_updated",
            "call_sound_ended",
        ],
    );
    let play = json!(play_id);
    let at = |kind: &str| {
        ordered.iter().position(|(seen, event)| {
            seen == kind
                && (event.get("play_id") == Some(&play)
                    || event.pointer("/sound/play_id") == Some(&play))
        })
    };
    let (started, ended) = (at("call_sound_started"), at("call_sound_ended"));
    let (Some(started), Some(ended)) = (started, ended) else {
        panic!("the stream lacks the start or the end of the play: {ordered:?}");
    };
    let account = json!(ann.account_id);
    let during: Vec<&Value> = ordered[started..ended]
        .iter()
        .filter(|(kind, _)| kind == "call_participant_updated")
        .filter_map(|(_, event)| event.get("participant"))
        .filter(|participant| participant.get("account_id") == Some(&account))
        .collect();
    assert!(
        !during.is_empty(),
        "no state update of the participant arrives during the play: {ordered:?}"
    );
    for participant in during {
        let fields = participant.as_object().unwrap();
        assert!(
            ["sound", "play", "play_id", "playing"]
                .iter()
                .all(|field| !fields.contains_key(*field)),
            "{participant}"
        );
    }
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
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));
    let snapshot = raw_snapshot(server, ben).await;
    assert_eq!(wire_sound(&snapshot["direct_calls"], ann.account_id), None);
    report_state(server, ann, true).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));
    let muted = played(server, ann, user(5_000)).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(muted));
}

/// A person who reported the microphone muted, and one whose device sends no microphone
/// (it reports muted and publishes no microphone track), may play: the check reads what the
/// person may send (`publishing_of`), not the own report or a device. A block, meeting mode
/// without the floor and a channel without `speak` still refuse the play of a muted person.
#[tokio::test]
async fn a_muted_person_and_a_person_without_a_microphone_may_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server
        .grant_workspace(
            owner,
            ben,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    server.enter_call(ann, voice).await;
    let ben_seat = server.enter_call(ben, voice).await;

    report_state(server, ann, true).await;
    let muted = played(server, ann, user(500)).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(muted));

    report_state(server, ben, true).await;
    assert!(server.fake().publish(
        &ben_seat.room,
        &ben_seat.identity,
        TrackKind::Video,
        TrackSource::Camera
    ));
    server.check().await;
    let listed = server.fake().participants(&ben_seat.room);
    let ben_listed = listed
        .iter()
        .find(|participant| participant.identity == ben_seat.identity)
        .unwrap();
    assert!(!ben_listed.publishes(TrackSource::Microphone));
    let without = played(server, ben, user(500)).await;
    assert_eq!(stored_play(server, ben.account_id).await, Some(without));

    let block = format!(
        "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
        ann.account_id
    );
    server
        .put_empty(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);
    play(server, ann, user(500))
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(owner, &block)
        .await
        .empty(StatusCode::NO_CONTENT);

    share(server, ben, &ben_seat).await;
    let meeting = format!("/api/v1/channels/{voice}/call/meeting");
    server
        .put_empty(ben, &meeting)
        .await
        .empty(StatusCode::NO_CONTENT);
    play(server, ann, user(500))
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(ben, &meeting)
        .await
        .empty(StatusCode::NO_CONTENT);
    server.check().await;
    played(server, ann, user(500)).await;

    deny_speak(server, scene, ann).await;
    play(server, ann, user(500))
        .await
        .error(ErrorCode::Forbidden);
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
    assert_eq!(stored_play(server, ann.account_id).await, Some(running));
    let mut to_ben = server.full_stream(ben).await;
    stop(server, ann, running).await;
    assert_eq!(stored_play(server, ann.account_id).await, None);
    let events = server.call_events(ben, &mut to_ben).await;
    assert_eq!(announced(&events, ann.account_id), []);
}

/// The channel no longer lets the person speak: the next play is refused. The room check
/// that withdraws the microphone leaves the stored play to its end.
#[tokio::test]
async fn a_lost_permission_to_speak_refuses_the_next_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let play_id = played(server, ann, user(5_000)).await;

    deny_speak(server, scene, ann).await;
    server.check().await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
}

async fn deny_speak(server: &TestServer, scene: &Scene, member: &Member) {
    let speak = 1_i64 << WorkspacePermission::Speak as u8;
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, 0, $4)",
    )
    .bind(scene.voice.id)
    .bind(scene.workspace_id)
    .bind(member.account_id)
    .bind(speak)
    .execute(&server.db)
    .await
    .unwrap();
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
        server.clock.advance(Duration::milliseconds(2_370));
        lock.rollback().await.unwrap();
    };
    let (play_id, ()) = tokio::join!(played(server, ann, user(2_000)), held);
    let answered = Instant::now();
    loop {
        let shown = stored_play(server, ann.account_id).await;
        if shown.is_none() {
            break;
        }
        assert_eq!(shown, Some(play_id));
        assert!(
            answered.elapsed() < Wait::from_millis(1_000),
            "the play did not end at its stored end"
        );
        tokio::time::sleep(Wait::from_millis(20)).await;
    }
}

/// The answer of a play names no position; its receipt is the position of the change that
/// announces the play (ADR 0214).
#[tokio::test]
async fn the_answer_of_a_play_names_no_position() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;

    let reply = play(server, ann, user(5_000)).await;
    let receipt: Option<junto_protocol::events::Cursor> =
        serde_json::from_str(reply.header("junto-event-cursor").unwrap()).unwrap();
    let answer: SoundPlayed = reply.ok(StatusCode::OK);
    assert_eq!(answer.cursor, None);
    let told = server.traffic(ben, &mut to_ben).await;
    let started = told
        .iter()
        .find_map(|(position, event)| match event {
            Event::CallSoundStarted { sound, .. } if sound.play_id == answer.play_id => {
                Some(*position)
            }
            _ => None,
        })
        .expect("the start of the play was told");
    let change = junto_server::events::log::change_of(started);
    assert_eq!(receipt, Some(to_ben.change_cursor(change)));
    assert_eq!(
        stored_play(server, ann.account_id).await,
        Some(answer.play_id)
    );
    stop(server, ann, answer.play_id).await;
    let mut events: Vec<Event> = told.into_iter().map(|(_, event)| event).collect();
    events.extend(server.call_events(ben, &mut to_ben).await);
    assert_eq!(announced(&events, ann.account_id), []);
}

/// A play whose commit ends with an error is an error answer and leaves the stored play as
/// it was; the next play replaces the one play row of the member.
#[tokio::test]
async fn a_play_whose_commit_ends_with_an_error_is_an_error_and_a_retry_replaces_the_row() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let first = played(server, ann, user(5_000)).await;

    for statement in [
        "create function refuse_play_commit() returns trigger language plpgsql as $$
         begin
             raise exception 'refused at commit';
         end $$",
        "create constraint trigger refuse_play_commit after insert or update on call_sound_plays
         deferrable initially deferred for each row execute function refuse_play_commit()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Internal);
    assert_eq!(stored_play(server, ann.account_id).await, Some(first));

    sqlx::query("drop trigger refuse_play_commit on call_sound_plays")
        .execute(&server.db)
        .await
        .unwrap();
    let retried = played(server, ann, user(5_000)).await;
    assert_ne!(retried, first);
    assert_eq!(stored_play(server, ann.account_id).await, Some(retried));
    let rows: i64 =
        sqlx::query_scalar("select count(*) from call_sound_plays where account_id = $1")
            .bind(ann.account_id)
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert_eq!(rows, 1);
}

/// A member whom the media server does not list for a moment, within the grace of an
/// absence, loses the permission to speak: the room check keeps the member and the stored
/// play, and the next play is refused.
#[tokio::test]
async fn a_lost_permission_to_speak_of_a_member_who_is_briefly_absent_refuses_the_next_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let seat = server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let play_id = played(server, ann, user(5_000)).await;
    server.fake().leave(&seat.room, &seat.identity);
    server.check().await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));

    deny_speak(server, scene, ann).await;
    server.check().await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));
    let member: i64 = sqlx::query_scalar("select count(*) from call_members where account_id = $1")
        .bind(ann.account_id)
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(member, 1, "the absent member left the call");
    play(server, ann, user(5_000))
        .await
        .error(ErrorCode::Forbidden);
}
