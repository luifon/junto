//! The events of a play of a sound of a soundboard (ADR 0524): `call_sound_started` when a
//! play is stored, `call_sound_ended` when the stop route, the timer of the play or the sweep
//! of a later play removes it, with the audience of `call_participant_updated`.

use std::time::{Duration as Wait, Instant};

use junto_protocol::WorkspacePermission;
use junto_protocol::call::CallPlace;
use junto_protocol::error::ErrorCode;
use junto_protocol::events::{Event, Level, ReadEvent, Received};
use junto_protocol::ids::{AccountId, CallId, SoundPlayId};
use junto_protocol::soundboard::{self, PlayingSound, ServerSound, SoundKind, SoundPlayed};
use reqwest::StatusCode;
use serde_json::{Value, json};
use time::Duration;

use crate::calls_support::Scene;
use crate::postgres_proxy::{Cut, PostgresProxy, Stop};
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
        for member in [&scene.ann, &scene.ben] {
            scene
                .server
                .grant_workspace(
                    &scene.owner,
                    member,
                    scene.workspace_id,
                    &[WorkspacePermission::PlaySounds],
                )
                .await;
        }
        Self {
            scene,
            _directory: directory,
        }
    }

    async fn sound(&self, name: &str) -> ServerSound {
        let server = &self.scene.server;
        TestServer::reply(
            reqwest::Client::new()
                .post(format!(
                    "{}/api/v1/server/sounds?name={name}&emoji=%F0%9F%8E%BA",
                    server.base
                ))
                .bearer_auth(&self.scene.owner.token)
                .header("content-type", soundboard::MEDIA_TYPE)
                .body(tone(4_800)),
        )
        .await
        .ok(StatusCode::CREATED)
    }

    fn place(&self) -> CallPlace {
        CallPlace::Channel {
            workspace_id: self.scene.workspace_id,
            channel_id: self.scene.voice.id,
        }
    }
}

async fn play(server: &TestServer, member: &Member, mut body: Value) -> Reply {
    let call_id = server
        .own_call(member)
        .await
        .call
        .map_or_else(CallId::generate, |own| own.call.id);
    body["call_id"] = json!(call_id);
    server.post(member, "/api/v1/call/sound", &body).await
}

async fn played(server: &TestServer, member: &Member, body: Value) -> SoundPlayId {
    let answer: SoundPlayed = play(server, member, body).await.ok(StatusCode::OK);
    answer.play_id
}

fn user(duration_ms: u32) -> Value {
    json!({ "kind": "user", "duration_ms": duration_ms, "emoji": "🔔" })
}

async fn stop(server: &TestServer, member: &Member, play_id: SoundPlayId) {
    server
        .delete(member, &format!("/api/v1/call/sound/{play_id}"))
        .await
        .empty(StatusCode::NO_CONTENT);
}

async fn call_id(server: &TestServer, member: &Member) -> CallId {
    server.own_call(member).await.call.unwrap().call.id
}

async fn stored_play(server: &TestServer, account_id: AccountId) -> Option<SoundPlayId> {
    sqlx::query_scalar("select play_id from call_sound_plays where account_id = $1")
        .bind(account_id)
        .fetch_optional(&server.db)
        .await
        .unwrap()
}

/// The events of plays among `events`, in their order.
fn sound_events(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::CallSoundStarted { .. } | Event::CallSoundEnded { .. }
            )
        })
        .cloned()
        .collect()
}

async fn sounds_told(server: &TestServer, member: &Member, stream: &mut Stream) -> Vec<Event> {
    sound_events(&server.call_events(member, stream).await)
}

fn ended(call_id: CallId, place: CallPlace, account_id: AccountId, play_id: SoundPlayId) -> Event {
    Event::CallSoundEnded {
        call_id,
        place,
        account_id,
        play_id,
    }
}

/// Reads the events of `stream` until one is an end of `play_id`, within ten seconds, and
/// returns the events of plays that came up to it.
async fn until_ended(stream: &mut Stream, play_id: SoundPlayId) -> Vec<Event> {
    let mut told = Vec::new();
    let reading = async {
        loop {
            let (_, event) = stream.event().await;
            let end =
                matches!(&event, Event::CallSoundEnded { play_id: ended, .. } if *ended == play_id);
            told.extend(sound_events(std::slice::from_ref(&event)));
            if end {
                return;
            }
        }
    };
    let ended = tokio::time::timeout(Wait::from_secs(10), reading).await;
    assert!(ended.is_ok(), "no end of the play was told: {told:?}");
    told
}

#[tokio::test]
async fn a_play_announces_its_start_with_the_sound_and_its_length() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let trumpet = board.sound("Trumpet").await;
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let mut to_ben = server.full_stream(ben).await;

    let user_play = played(server, ann, user(1_200)).await;
    assert_eq!(
        sounds_told(server, ben, &mut to_ben).await,
        [Event::CallSoundStarted {
            call_id,
            place: board.place(),
            account_id: ann.account_id,
            sound: PlayingSound {
                play_id: user_play,
                kind: SoundKind::User,
                sound_id: None,
                emoji: Some("🔔".to_owned()),
            },
            duration_ms: 1_200,
        }]
    );

    let server_play = played(
        server,
        ann,
        json!({ "kind": "server", "sound_id": trumpet.id }),
    )
    .await;
    assert_eq!(
        sounds_told(server, ben, &mut to_ben).await,
        [Event::CallSoundStarted {
            call_id,
            place: board.place(),
            account_id: ann.account_id,
            sound: PlayingSound {
                play_id: server_play,
                kind: SoundKind::Server,
                sound_id: Some(trumpet.id),
                emoji: Some("🎺".to_owned()),
            },
            duration_ms: 100,
        }]
    );
}

#[tokio::test]
async fn a_second_play_announces_its_start_and_no_end_of_the_first() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let mut to_ben = server.full_stream(ben).await;

    let first = played(server, ann, user(1_000)).await;
    let first_answered = Instant::now();
    let second = played(server, ann, user(5_000)).await;
    assert_ne!(first, second);
    let told = sounds_told(server, ben, &mut to_ben).await;
    let started: Vec<SoundPlayId> = told
        .iter()
        .map(|event| match event {
            Event::CallSoundStarted { sound, .. } => sound.play_id,
            other => panic!("only starts were expected: {other:?}"),
        })
        .collect();
    assert_eq!(started, [first, second]);
    stop(server, ann, first).await;
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
    assert_eq!(stored_play(server, ann.account_id).await, Some(second));

    let past_the_first_end = Wait::from_millis(1_370 + 750);
    tokio::time::sleep(past_the_first_end.saturating_sub(first_answered.elapsed())).await;
    assert_eq!(stored_play(server, ann.account_id).await, Some(second));
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
}

#[tokio::test]
async fn a_stop_announces_one_end_and_a_second_stop_nothing() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let play_id = played(server, ann, user(5_000)).await;
    let mut to_ben = server.full_stream(ben).await;

    stop(server, ann, play_id).await;
    assert_eq!(
        sounds_told(server, ben, &mut to_ben).await,
        [ended(call_id, board.place(), ann.account_id, play_id)]
    );
    stop(server, ann, play_id).await;
    stop(server, ann, SoundPlayId::generate()).await;
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
    assert_eq!(stored_play(server, ann.account_id).await, None);
}

#[tokio::test]
async fn the_timer_ends_a_short_play_after_its_margin_and_announces_one_end() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let mut to_ben = server.full_stream(ben).await;

    let play_id = played(server, ann, user(1)).await;
    let answered = Instant::now();
    let told = until_ended(&mut to_ben, play_id).await;
    assert!(
        answered.elapsed() >= Wait::from_millis(371),
        "{:?}",
        answered.elapsed()
    );
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        matches!(&told[0], Event::CallSoundStarted { sound, duration_ms: 1, .. } if sound.play_id == play_id)
    );
    assert_eq!(
        told[1],
        ended(call_id, board.place(), ann.account_id, play_id)
    );
    assert_eq!(stored_play(server, ann.account_id).await, None);
    tokio::time::sleep(Wait::from_millis(300)).await;
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
}

/// A play request ends the plays of its call whose time has passed, with their events, before
/// it starts its own; a play of the call whose time has not passed and a play of another call
/// stay.
#[tokio::test]
async fn a_play_ends_the_plays_of_its_call_whose_time_has_passed() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let garden = server.voice(owner, scene.workspace_id, "garden").await;
    let cid = server.join(owner, "Cid").await;
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    server.enter_call(&cid, scene.voice.id).await;
    server.enter_call(owner, garden.id).await;
    let lounge_call = call_id(server, ann).await;
    let garden_call = call_id(server, owner).await;
    let (stale, elsewhere, running) = (
        SoundPlayId::generate(),
        SoundPlayId::generate(),
        SoundPlayId::generate(),
    );
    let now = server.clock.now();
    for (call, account_id, play_id, ends_at) in [
        (
            lounge_call,
            ben.account_id,
            stale,
            now - Duration::seconds(1),
        ),
        (
            garden_call,
            owner.account_id,
            elsewhere,
            now - Duration::seconds(1),
        ),
        (
            lounge_call,
            cid.account_id,
            running,
            now + Duration::seconds(5),
        ),
    ] {
        sqlx::query(
            "insert into call_sound_plays
                 (call_id, account_id, play_id, kind, started_at, ends_at)
             values ($1, $2, $3, 'user', $4, $5)",
        )
        .bind(call)
        .bind(account_id)
        .bind(play_id)
        .bind(now - Duration::seconds(3))
        .bind(ends_at)
        .execute(&server.db)
        .await
        .unwrap();
    }
    let mut to_ben = server.full_stream(ben).await;
    let mut to_owner = server.full_stream(owner).await;

    let fresh = played(server, ann, user(5_000)).await;
    let told = sounds_told(server, ben, &mut to_ben).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(
        told[0],
        ended(lounge_call, board.place(), ben.account_id, stale)
    );
    assert!(
        matches!(&told[1], Event::CallSoundStarted { account_id, sound, .. }
            if *account_id == ann.account_id && sound.play_id == fresh)
    );
    assert_eq!(stored_play(server, ben.account_id).await, None);
    assert_eq!(stored_play(server, cid.account_id).await, Some(running));
    assert_eq!(stored_play(server, owner.account_id).await, Some(elsewhere));
    let to_the_other_call = sounds_told(server, owner, &mut to_owner).await;
    assert!(
        !to_the_other_call.iter().any(
            |event| matches!(event, Event::CallSoundEnded { play_id, .. } if *play_id == elsewhere)
        ),
        "{to_the_other_call:?}"
    );

    // A refused play ends nothing.
    sqlx::query("update call_sound_plays set ends_at = $1 where play_id = $2")
        .bind(now - Duration::seconds(1))
        .bind(fresh)
        .execute(&server.db)
        .await
        .unwrap();
    play(server, ben, json!({ "kind": "user" }))
        .await
        .error(ErrorCode::InvalidRequest);
    assert_eq!(stored_play(server, ann.account_id).await, Some(fresh));
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
}

/// The sweep compares the end of a play with the time at the sweep: a play that ends while
/// the play request waits for the lock of its call is ended by that request.
#[tokio::test]
async fn the_sweep_ends_a_play_whose_time_passed_while_the_request_waited() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let stale = SoundPlayId::generate();
    let now = server.clock.now();
    sqlx::query(
        "insert into call_sound_plays (call_id, account_id, play_id, kind, started_at, ends_at)
         values ($1, $2, $3, 'user', $4, $5)",
    )
    .bind(call_id)
    .bind(ben.account_id)
    .bind(stale)
    .bind(now)
    .bind(now + Duration::seconds(1))
    .execute(&server.db)
    .await
    .unwrap();
    let mut to_ben = server.full_stream(ben).await;

    let mut lock = server.db.begin().await.unwrap();
    sqlx::query("select id from calls where id = $1 for update")
        .bind(call_id)
        .execute(&mut *lock)
        .await
        .unwrap();
    let held = async {
        let started = Instant::now();
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "select count(*) from pg_stat_activity
                 where datname = current_database() and wait_event_type = 'Lock'
                   and query like 'update calls set revision%'",
            )
            .fetch_one(&server.db)
            .await
            .unwrap();
            if waiting == 1 {
                break;
            }
            assert!(
                started.elapsed() < Wait::from_secs(10),
                "the play request did not wait for the lock of its call"
            );
            tokio::time::sleep(Wait::from_millis(20)).await;
        }
        server.clock.advance(Duration::seconds(2));
        lock.rollback().await.unwrap();
    };
    let (fresh, ()) = tokio::join!(played(server, ann, user(5_000)), held);

    let told = sounds_told(server, ben, &mut to_ben).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(
        told[0],
        ended(call_id, board.place(), ben.account_id, stale)
    );
    assert!(matches!(&told[1], Event::CallSoundStarted { sound, .. } if sound.play_id == fresh));
    assert_eq!(stored_play(server, ben.account_id).await, None);
    assert_eq!(stored_play(server, ann.account_id).await, Some(fresh));
}

#[tokio::test]
async fn a_person_who_leaves_while_playing_loses_the_play_without_an_end() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let seat = server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    played(server, ann, user(300)).await;
    let mut to_ben = server.full_stream(ben).await;

    server
        .delete(ann, &format!("/api/v1/call?identity={}", seat.identity))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(server.count("call_sound_plays").await, 0);
    tokio::time::sleep(Wait::from_millis(800)).await;
    let told = server.call_events(ben, &mut to_ben).await;
    assert!(
        told.iter()
            .any(|event| matches!(event, Event::CallParticipantLeft { account_id, .. } if *account_id == ann.account_id)),
        "{told:?}"
    );
    assert_eq!(sound_events(&told), []);
}

/// A reader that opened its stream with revision 27 gets the events of a play as events of
/// types that it does not know, skips them and reads on (ADR 0206).
#[tokio::test]
async fn a_reader_of_revision_27_reads_on_after_a_play() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let mut older = server.stream_at(ben, Some(27)).await;
    older.subscribe(Level::Full, None).await;

    let play_id = played(server, ann, user(5_000)).await;
    stop(server, ann, play_id).await;
    server
        .put(
            ann,
            "/api/v1/call/state",
            &json!({ "muted": true, "deafened": false }),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    let told = server.traffic(ben, &mut older).await;
    let names: Vec<&str> = told
        .iter()
        .map(|(_, event)| event.name())
        .filter(|name| name.starts_with("call_"))
        .collect();
    assert_eq!(
        names,
        [
            "call_sound_started",
            "call_sound_ended",
            "call_participant_updated"
        ]
    );

    let mut skipped = 0;
    let mut read = Vec::new();
    for text in &older.raw {
        let earlier = text
            .replace("\"call_sound_started\"", "\"type_of_revision_28\"")
            .replace("\"call_sound_ended\"", "\"type_of_revision_28\"");
        if let Received::Change { events, .. } = junto_protocol::events::decode(&earlier).unwrap() {
            for event in events {
                match event {
                    ReadEvent::Unknown { event_type, .. } => {
                        assert_eq!(event_type, "type_of_revision_28");
                        skipped += 1;
                    }
                    ReadEvent::Known { event, .. } => read.push(event.event.name()),
                }
            }
        }
    }
    assert_eq!(skipped, 2);
    assert!(read.contains(&"call_participant_updated"), "{read:?}");
    assert!(read.contains(&"device_renamed"), "{read:?}");
}

/// The events of a play reach exactly the streams that `call_participant_updated` of the
/// player reaches: the people inside, a viewer outside an ordinary call, and not a person who
/// may not view the channel.
#[tokio::test]
async fn the_events_of_a_play_reach_the_audience_of_a_participant_update() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let cid = server.join(owner, "Cid").await;
    let dee = server.join(owner, "Dee").await;
    server
        .put(
            owner,
            &format!("/api/v1/channels/{voice}/rules/people/{}", dee.account_id),
            &json!({ "allow": [], "deny": [WorkspacePermission::ViewChannel] }),
        )
        .await
        .ok::<Value>(StatusCode::OK);
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut streams = Vec::new();
    for member in [ben, &cid, &dee] {
        streams.push((member, server.full_stream(member).await));
    }

    let play_id = played(server, ann, user(5_000)).await;
    stop(server, ann, play_id).await;
    server
        .put(
            ann,
            "/api/v1/call/state",
            &json!({ "muted": true, "deafened": false }),
        )
        .await
        .empty(StatusCode::NO_CONTENT);

    let mut reached = Vec::new();
    for (member, stream) in &mut streams {
        let told = server.call_events(member, stream).await;
        let has = |name: &str| {
            told.iter().any(|event| {
                event.name() == name
                    && match event {
                        Event::CallSoundStarted { account_id, .. }
                        | Event::CallSoundEnded { account_id, .. } => *account_id == ann.account_id,
                        Event::CallParticipantUpdated { participant, .. } => {
                            participant.account_id == ann.account_id
                        }
                        _ => false,
                    }
            })
        };
        let updated = has("call_participant_updated");
        assert_eq!(has("call_sound_started"), updated, "{told:?}");
        assert_eq!(has("call_sound_ended"), updated, "{told:?}");
        if updated {
            reached.push(member.account_id);
        }
    }
    assert_eq!(reached, [ben.account_id, cid.account_id]);
}

#[tokio::test]
async fn the_events_of_a_play_in_a_hidden_call_reach_only_the_people_inside() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    server
        .call_settings(owner, voice, json!({ "hides_occupants": true }))
        .await;
    let cid = server.join(owner, "Cid").await;
    server.enter_call(ann, voice).await;
    server.enter_call(ben, voice).await;
    let mut to_ben = server.full_stream(ben).await;
    let mut to_cid = server.full_stream(&cid).await;
    let mut to_owner = server.full_stream(owner).await;

    let play_id = played(server, ann, user(5_000)).await;
    stop(server, ann, play_id).await;

    let inside = sounds_told(server, ben, &mut to_ben).await;
    assert_eq!(
        inside.iter().map(Event::name).collect::<Vec<_>>(),
        ["call_sound_started", "call_sound_ended"]
    );
    for (member, stream) in [(&cid, &mut to_cid), (owner, &mut to_owner)] {
        assert_eq!(sounds_told(server, member, stream).await, []);
        let raw = stream.raw.join("\n");
        assert!(!raw.contains(&play_id.to_string()), "{raw}");
        assert!(!raw.contains(&ann.account_id.to_string()), "{raw}");
    }
}

/// A play whose COMMIT PostgreSQL ran and whose answer did not reach the server is answered
/// with an error; its timer still ends it at its time and announces the end.
#[tokio::test]
async fn a_play_whose_commit_answer_is_lost_still_ends_by_its_timer() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (direct, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    direct.enter_call(ann, scene.voice.id).await;
    direct.enter_call(ben, scene.voice.id).await;
    let proxy = PostgresProxy::start(direct.database_options()).await;
    let server = direct.through(&proxy).await;
    let mut to_ben = direct.subscribed(ben, Level::Full).await;

    let struck =
        proxy.arm(Stop::at("commit", Cut::AfterAnswer).after("insert into call_sound_plays"));
    play(&server, ann, user(400))
        .await
        .error(ErrorCode::Unavailable);
    struck.wait().await;
    let play_id = stored_play(direct, ann.account_id)
        .await
        .expect("the play was stored");

    let told = until_ended(&mut to_ben, play_id).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(matches!(&told[0], Event::CallSoundStarted { sound, .. } if sound.play_id == play_id));
    assert_eq!(stored_play(direct, ann.account_id).await, None);
}

/// A play request that is dropped while PostgreSQL still runs its COMMIT: a deferred trigger
/// of the test holds the COMMIT for three seconds and the client gives up after one. The
/// timer waits until the COMMIT has applied, then ends the play at its time.
#[tokio::test]
async fn a_play_dropped_while_its_commit_runs_still_ends_by_its_timer() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let mut to_ben = server.full_stream(ben).await;
    for statement in [
        "create function hold_play_commit() returns trigger language plpgsql as $$
         begin
             perform pg_sleep(3);
             return new;
         end $$",
        "create constraint trigger hold_play_commit after insert on call_sound_plays
         deferrable initially deferred for each row execute function hold_play_commit()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }

    let impatient = reqwest::Client::builder()
        .timeout(Wait::from_secs(1))
        .build()
        .unwrap();
    let mut body = user(400);
    body["call_id"] = json!(call_id);
    let sent = impatient
        .post(format!("{}/api/v1/call/sound", server.base))
        .bearer_auth(&ann.token)
        .json(&body)
        .send()
        .await;
    assert!(sent.is_err_and(|error| error.is_timeout()));
    let committing: i64 = sqlx::query_scalar(
        "select count(*) from pg_stat_activity
         where datname = current_database() and wait_event = 'PgSleep'
           and lower(query) like 'commit%'",
    )
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert_eq!(committing, 1);
    assert_eq!(stored_play(server, ann.account_id).await, None);

    let reading = async {
        loop {
            if let (_, Event::CallSoundStarted { sound, .. }) = to_ben.event().await {
                return sound.play_id;
            }
        }
    };
    let play_id = tokio::time::timeout(Wait::from_secs(10), reading)
        .await
        .expect("the start of the play was told");
    let told = until_ended(&mut to_ben, play_id).await;
    assert_eq!(
        told,
        [ended(call_id, board.place(), ann.account_id, play_id)]
    );
    assert_eq!(stored_play(server, ann.account_id).await, None);
    tokio::time::sleep(Wait::from_millis(500)).await;
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
    for statement in [
        "drop trigger hold_play_commit on call_sound_plays",
        "drop function hold_play_commit()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
}

/// The read of the status of a transaction by the timer of a play, by its text as
/// `pg_stat_statements` keeps it.
const STATUS_READ: &str = "select pg_xact_status($1::text::xid8)";

/// How many times the connections of the database of `server` read the status of a
/// transaction.
async fn status_reads(server: &TestServer) -> i64 {
    sqlx::query_scalar(
        "select coalesce(sum(calls), 0)::bigint from pg_stat_statements
         where dbid = (select oid from pg_database where datname = current_database())
           and query = $1",
    )
    .bind(STATUS_READ)
    .fetch_one(&server.db)
    .await
    .unwrap()
}

/// A transaction of a play that runs again, after two commits that met a serialization
/// failure, keeps one timer for its play: the status of a transaction is read once, by the
/// one timer, after the last attempt committed (`pg_stat_statements` counts the reads on
/// every connection of a server process started after the test turned the counts on), one
/// statement of the timer tries to end the play (a trigger of the test counts the statements
/// that end one play), and one end is told.
#[tokio::test]
async fn a_play_whose_transaction_ran_again_has_one_timer_and_one_end() {
    let board = Board::open().await;
    let scene = &board.scene;
    let name: String = sqlx::query_scalar("select current_database()")
        .fetch_one(&scene.server.db)
        .await
        .unwrap();
    for statement in [
        "create extension if not exists pg_stat_statements".to_owned(),
        format!("alter database {name} set pg_stat_statements.track = 'top'"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&scene.server.db)
            .await
            .unwrap();
    }
    let counted = scene.server.restart().await;
    counted.check().await;
    let (server, ann, ben) = (&counted, &scene.ann, &scene.ben);
    let evictions = server.statement_evictions().await;
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let mut to_ben = server.full_stream(ben).await;
    for statement in [
        "create sequence play_commits",
        "create function lose_play_commit() returns trigger language plpgsql as $$
         begin
             if nextval('play_commits') <= 2 then
                 raise exception 'lost' using errcode = '40001';
             end if;
             return new;
         end $$",
        "create constraint trigger lose_play_commit after insert or update on call_sound_plays
         deferrable initially deferred for each row execute function lose_play_commit()",
        "create sequence play_end_statements",
        "create function count_play_end() returns trigger language plpgsql as $$
         begin
             if position('and play_id = ' in current_query()) > 0 then
                 perform nextval('play_end_statements');
             end if;
             return null;
         end $$",
        "create trigger count_play_end before delete on call_sound_plays
         for each statement execute function count_play_end()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }

    let reads_before = status_reads(server).await;
    let play_id = played(server, ann, user(1)).await;
    let commits: i64 = sqlx::query_scalar("select last_value from play_commits")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(commits, 3);
    let told = until_ended(&mut to_ben, play_id).await;
    assert_eq!(
        told.iter().map(Event::name).collect::<Vec<_>>(),
        ["call_sound_started", "call_sound_ended"]
    );
    tokio::time::sleep(Wait::from_millis(500)).await;
    assert_eq!(sounds_told(server, ben, &mut to_ben).await, []);
    let end_statements: i64 = sqlx::query_scalar(
        "select case when is_called then last_value else 0 end from play_end_statements",
    )
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert_eq!(end_statements, 1, "the play had more than one timer");
    let reads = status_reads(server).await - reads_before;
    assert_eq!(
        reads, 1,
        "the play had more than one timer, or its timer read the status of an attempt before \
         the last one committed"
    );
    server.require_no_statement_eviction(evictions).await;
}

const TIMED_TRIES: i64 = 5;

/// Refuses the deletion of a play the first `refused` times and counts every try. The time of
/// each of the first tries is kept in the sequence `play_end_at_<try>`, which the rollback of
/// a refused try does not undo.
async fn refuse_ends(server: &TestServer, refused: i64) {
    let mut statements = vec!["create sequence play_end_tries".to_owned()];
    for at in 1..=TIMED_TRIES {
        statements.push(format!("create sequence play_end_at_{at}"));
    }
    statements.push(format!(
        "create function refuse_play_end() returns trigger language plpgsql as $$
         declare
             attempt bigint := nextval('play_end_tries');
         begin
             if attempt <= {TIMED_TRIES} then
                 perform setval(format('play_end_at_%s', attempt)::regclass,
                     (extract(epoch from clock_timestamp()) * 1000000)::bigint);
             end if;
             if attempt <= {refused} then
                 raise exception 'refused end';
             end if;
             return old;
         end $$"
    ));
    statements.push(
        "create trigger refuse_play_end before delete on call_sound_plays
         for each row execute function refuse_play_end()"
            .to_owned(),
    );
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&server.db)
            .await
            .unwrap();
    }
}

async fn end_tries(server: &TestServer) -> i64 {
    sqlx::query_scalar("select last_value from play_end_tries")
        .fetch_one(&server.db)
        .await
        .unwrap()
}

/// The time between each try of an end and the next, of the first `tries`.
async fn end_intervals(server: &TestServer, tries: i64) -> Vec<Wait> {
    let mut times = Vec::new();
    for at in 1..=tries {
        let micros: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select last_value from play_end_at_{at}"
        )))
        .fetch_one(&server.db)
        .await
        .unwrap();
        times.push(micros);
    }
    times
        .windows(2)
        .map(|pair| Wait::from_micros(u64::try_from(pair[1] - pair[0]).unwrap()))
        .collect()
}

/// Each try after a failed one comes one second later. It also waits again until the stored
/// end of the play, which the clock of the test, standing still, keeps 371 ms ahead: a wait of
/// 371 ms, which leaves about 629 ms under the ceiling of 2 s for the retry.
fn one_second_apart(intervals: &[Wait]) {
    for interval in intervals {
        assert!(
            (Wait::from_millis(1_371)..Wait::from_secs(2)).contains(interval),
            "{intervals:?}"
        );
    }
}

/// An end that fails is tried again one second later.
#[tokio::test]
async fn an_end_that_fails_twice_ends_the_play_at_the_third_try() {
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let mut to_ben = server.full_stream(ben).await;
    refuse_ends(server, 2).await;

    let play_id = played(server, ann, user(1)).await;
    let answered = Instant::now();
    let told = until_ended(&mut to_ben, play_id).await;
    assert!(
        answered.elapsed() >= Wait::from_millis(2_371),
        "{:?}",
        answered.elapsed()
    );
    assert_eq!(
        told.iter().map(Event::name).collect::<Vec<_>>(),
        ["call_sound_started", "call_sound_ended"]
    );
    assert_eq!(end_tries(server).await, 3);
    let intervals = end_intervals(server, 3).await;
    assert_eq!(intervals.len(), 2);
    one_second_apart(&intervals);
}

/// What the server logs while a test holds it: the server of a test runs on the thread of
/// the test, which holds this as its default subscriber.
#[derive(Clone, Default)]
struct Logged(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logged {
    /// The logged lines that hold `text`, each beginning with its level.
    fn lines(&self, text: &str) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock().unwrap())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_owned)
            .collect()
    }
}

/// An end that fails four times, one second apart, is logged once at level WARN and leaves
/// the play stored, without an end, until a later play in the call ends it.
#[tokio::test]
async fn an_end_is_tried_three_more_times_and_the_next_play_ends_it() {
    let logged = Logged::default();
    let writer = logged.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let board = Board::open().await;
    let scene = &board.scene;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    let call_id = call_id(server, ann).await;
    let mut to_ben = server.full_stream(ben).await;
    refuse_ends(server, 4).await;

    let play_id = played(server, ann, user(1)).await;
    let started = Instant::now();
    while end_tries(server).await < 4 {
        assert!(
            started.elapsed() < Wait::from_secs(10),
            "the timer did not try four times"
        );
        tokio::time::sleep(Wait::from_millis(50)).await;
    }
    tokio::time::sleep(Wait::from_millis(1_500)).await;
    assert_eq!(end_tries(server).await, 4);
    one_second_apart(&end_intervals(server, 4).await);
    let warned = logged.lines("the end of a sound of a soundboard failed");
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(
        warned[0].split_whitespace().next(),
        Some("WARN"),
        "{warned:?}"
    );
    assert_eq!(stored_play(server, ann.account_id).await, Some(play_id));
    assert_eq!(
        sounds_told(server, ben, &mut to_ben)
            .await
            .iter()
            .map(Event::name)
            .collect::<Vec<_>>(),
        ["call_sound_started"]
    );

    server.clock.advance(Duration::seconds(1));
    let next = played(server, ben, user(5_000)).await;
    let told = sounds_told(server, ben, &mut to_ben).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(
        told[0],
        ended(call_id, board.place(), ann.account_id, play_id)
    );
    assert!(matches!(&told[1], Event::CallSoundStarted { sound, .. } if sound.play_id == next));
}
