//! What a person may publish in a call, with and without the server permission
//! `use_soundboard`: the answer of `publishing_of` and the sources of the join token. A holder
//! that may send the microphone also may publish a track of the source `unknown`, the second
//! track of the soundboard (ADR 0524). Every other answer is the one of a server without the
//! soundboard.

use std::collections::BTreeSet;

use junto_protocol::call::CallJoin;
use junto_protocol::ids::{CallId, ChannelId};
use junto_protocol::{ServerPermission, WorkspacePermission};
use junto_server::calls::store::{self, By};
use junto_server::media::fake::KEY;
use junto_server::media::{TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::calls_support::{Scene, Seat, claims};
use crate::support::{Member, TestServer};

use TrackSource::{Camera, Microphone, ScreenShare, ScreenShareAudio, Unknown};

/// A scene in which Ann holds `use_soundboard` and Ben does not.
async fn scene() -> Scene {
    let scene = Scene::start().await;
    scene
        .server
        .grant_server(&scene.owner, &scene.ann, &[ServerPermission::UseSoundboard])
        .await;
    scene
}

async fn publishing(
    server: &TestServer,
    call_id: CallId,
    member: &Member,
) -> BTreeSet<TrackSource> {
    let mut connection = server.db.acquire().await.unwrap();
    let call = store::call(&mut connection, By::Id(call_id), false)
        .await
        .unwrap()
        .unwrap();
    store::publishing_of(&mut connection, &call, member.account_id)
        .await
        .unwrap()
        .sources
}

fn token_sources(join: &CallJoin) -> Value {
    claims(join)["video"]["canPublishSources"].clone()
}

fn set(sources: &[TrackSource]) -> BTreeSet<TrackSource> {
    sources.iter().copied().collect()
}

fn open() -> BTreeSet<TrackSource> {
    set(&[Camera, Microphone, ScreenShare, ScreenShareAudio])
}

fn pictures() -> BTreeSet<TrackSource> {
    set(&[Camera, ScreenShare])
}

async fn deny_in_voice(scene: &Scene, member: &Member, permission: WorkspacePermission) {
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, 0, $4)",
    )
    .bind(scene.voice.id)
    .bind(scene.workspace_id)
    .bind(member.account_id)
    .bind(1_i64 << permission as u8)
    .execute(&scene.server.db)
    .await
    .unwrap();
}

async fn afk_channel(scene: &Scene) -> ChannelId {
    let path = format!("/api/v1/workspaces/{}/afk", scene.workspace_id);
    let settings: Value = scene
        .server
        .get(&scene.owner, &path)
        .await
        .ok(StatusCode::OK);
    serde_json::from_value(settings["channel_id"].clone()).unwrap()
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

/// A person without `use_soundboard` in an open call may publish the four sources, as on a
/// server without the soundboard.
#[tokio::test]
async fn a_person_without_the_soundboard_may_publish_the_four_sources() {
    let scene = scene().await;
    let (server, ben) = (&scene.server, &scene.ben);
    let join = server.join_call(ben, scene.voice.id).await;
    assert_eq!(
        token_sources(&join),
        json!(["camera", "microphone", "screen_share", "screen_share_audio"])
    );
    assert_eq!(claims(&join)["video"]["canPublish"], true);
    let call_id = join.call.id;
    server.connect(join);
    server.check().await;
    assert_eq!(publishing(server, call_id, ben).await, open());
}

/// The join token of a person without `use_soundboard` has exactly the claims of a server
/// without the soundboard.
#[tokio::test]
async fn the_join_token_of_a_person_without_the_soundboard_has_the_claims_of_before() {
    let scene = scene().await;
    let (server, ben) = (&scene.server, &scene.ben);
    let now = server.clock.now().unix_timestamp();
    let join = server.join_call(ben, scene.voice.id).await;
    let room = claims(&join)["video"]["room"].clone();
    assert_eq!(
        claims(&join),
        json!({
            "iss": KEY,
            "sub": join.identity,
            "name": "Ben",
            "nbf": now,
            "exp": now + 60,
            "video": {
                "room": room,
                "roomJoin": true,
                "canSubscribe": true,
                "canPublish": true,
                "canPublishData": false,
                "canPublishSources": ["camera", "microphone", "screen_share", "screen_share_audio"],
                "canUpdateOwnMetadata": false,
            },
        })
    );
}

/// A block of a moderator leaves pictures to both people, also in the token of a new join.
#[tokio::test]
async fn a_blocked_person_may_publish_pictures_only_with_or_without_the_soundboard() {
    let scene = scene().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let call_id = server.enter_call(ann, voice).await.join.call.id;
    server.enter_call(ben, voice).await;
    for member in [ann, ben] {
        let block = format!(
            "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
            member.account_id
        );
        server
            .put_empty(owner, &block)
            .await
            .empty(StatusCode::NO_CONTENT);
        assert_eq!(publishing(server, call_id, member).await, pictures());
    }
    for member in [ann, ben] {
        server.leave_call(member).await;
        server.check().await;
        let rejoined = server.join_call(member, voice).await;
        assert_eq!(token_sources(&rejoined), json!(["camera", "screen_share"]));
    }
}

/// Meeting mode without the floor leaves pictures to both people, also to one who enters
/// during the meeting.
#[tokio::test]
async fn meeting_mode_without_the_floor_leaves_pictures_only_with_or_without_the_soundboard() {
    let scene = scene().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let presenter = server.enter_call(owner, voice).await;
    let call_id = presenter.join.call.id;
    server.enter_call(ann, voice).await;
    share(server, owner, &presenter).await;
    server
        .put_empty(owner, &format!("/api/v1/channels/{voice}/call/meeting"))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(publishing(server, call_id, ann).await, pictures());
    assert_eq!(publishing(server, call_id, ben).await, pictures());
    let late = server.join_call(ben, voice).await;
    assert_eq!(token_sources(&late), json!(["camera", "screen_share"]));
    server.leave_call(ann).await;
    server.check().await;
    let again = server.join_call(ann, voice).await;
    assert_eq!(token_sources(&again), json!(["camera", "screen_share"]));
}

/// Without the permission to speak in the channel, neither person may send sound.
#[tokio::test]
async fn without_speak_neither_person_may_send_sound() {
    let scene = scene().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    for member in [ann, ben] {
        deny_in_voice(&scene, member, WorkspacePermission::Speak).await;
        let join = server.join_call(member, scene.voice.id).await;
        assert_eq!(token_sources(&join), json!(["camera", "screen_share"]));
        let call_id = join.call.id;
        server.connect(join);
        server.check().await;
        assert_eq!(publishing(server, call_id, member).await, pictures());
    }
}

/// In the room for people who are away nobody publishes anything.
#[tokio::test]
async fn in_the_room_for_people_who_are_away_nobody_publishes() {
    let scene = scene().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let afk = afk_channel(&scene).await;
    for member in [ann, ben] {
        let join = server.join_call(member, afk).await;
        assert_eq!(token_sources(&join), json!([]));
        assert_eq!(claims(&join)["video"]["canPublish"], false);
        let call_id = join.call.id;
        server.connect(join);
        server.check().await;
        assert_eq!(publishing(server, call_id, member).await, set(&[]));
    }
}

/// A holder of `use_soundboard` that may send the microphone gets the source `unknown` in
/// the answer and in the token, in a channel and in a direct call; once the permission is
/// taken away, the next answer has none.
#[tokio::test]
async fn a_holder_who_may_speak_gets_the_source_unknown_until_the_permission_is_taken() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let role = server
        .grant_server(owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    let join = server.join_call(ann, scene.voice.id).await;
    assert_eq!(
        token_sources(&join),
        json!([
            "camera",
            "microphone",
            "screen_share",
            "screen_share_audio",
            "unknown"
        ])
    );
    let call_id = join.call.id;
    server.connect(join);
    server.check().await;
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(publishing(server, call_id, ann).await, granted);

    server
        .delete(
            owner,
            &format!("/api/v1/accounts/{}/server-roles/{role}", ann.account_id),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(publishing(server, call_id, ann).await, open());

    server.leave_call(ann).await;
    server
        .grant_server(owner, ben, &[ServerPermission::UseSoundboard])
        .await;
    let direct = server.enter_direct(ben, ann).await;
    assert!(
        token_sources(&direct.join)
            .as_array()
            .unwrap()
            .contains(&json!("unknown"))
    );
    assert_eq!(publishing(server, direct.join.call.id, ben).await, granted);
}

/// Makes the permission read of the grant fail on one connection: a temporary view that
/// refuses every read hides the table of the person rules of the server. No hook of the
/// server makes that one read fail.
async fn refuse_permission_reads(connection: &mut sqlx::PgConnection) {
    for statement in [
        "create function pg_temp.refused_account() returns uuid language plpgsql as $$
         begin
             raise exception 'refused read';
         end $$",
        "create temporary view server_person_overrides as
         select account_id, allow, deny from public.server_person_overrides
         union all
         select pg_temp.refused_account(), 0::bigint, 0::bigint",
    ] {
        sqlx::query(statement)
            .execute(&mut *connection)
            .await
            .unwrap();
    }
}

/// The answer of `publishing_of` inside a transaction in which every read of the person
/// rules of the server fails. The transaction goes on after the answer.
async fn publishing_after_a_failed_read(
    server: &TestServer,
    call_id: CallId,
    member: &Member,
) -> BTreeSet<TrackSource> {
    let mut connection = server.db.acquire().await.unwrap();
    // A statement that the connection prepared before would still read the table.
    sqlx::Connection::clear_cached_statements(&mut *connection)
        .await
        .unwrap();
    let mut transaction = sqlx::Connection::begin(&mut *connection).await.unwrap();
    refuse_permission_reads(&mut transaction).await;
    let call = store::call(&mut transaction, By::Id(call_id), false)
        .await
        .unwrap()
        .unwrap();
    let sources = store::publishing_of(&mut transaction, &call, member.account_id)
        .await
        .unwrap()
        .sources;
    let alive: i32 = sqlx::query_scalar("select 1")
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
    assert_eq!(alive, 1);
    transaction.rollback().await.unwrap();
    sources
}

/// Writes the log lines of a scoped subscriber.
#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The value of `work` and the lines of warning and error of the server that it logged.
async fn logged<T>(work: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
    use tracing::instrument::WithSubscriber;
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    let value = work.with_subscriber(subscriber).await;
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines = text
        .lines()
        .filter(|line| line.contains("junto_server"))
        .map(str::to_owned)
        .collect();
    (value, lines)
}

const SOUNDBOARD_WARNING: &str =
    "use_soundboard could not be read; the person gets no track of the soundboard";

/// A permission read that fails logs one warning, the one of the soundboard, and no error:
/// the request goes on.
#[tokio::test]
async fn a_failed_permission_read_logs_one_warning_and_no_error() {
    let scene = scene().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let direct = server.enter_direct(ann, ben).await;
    let call_id = direct.join.call.id;
    let (sources, lines) = logged(publishing_after_a_failed_read(server, call_id, ann)).await;
    assert_eq!(sources, open());
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(" WARN "), "{lines:#?}");
    assert!(lines[0].contains(SOUNDBOARD_WARNING), "{lines:#?}");
}

/// A permission read that fails leaves the open list without `unknown`, for a holder and for
/// a person without the permission, and does not end the transaction.
#[tokio::test]
async fn a_failed_permission_read_gives_the_open_list_without_unknown() {
    let scene = scene().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    let direct = server.enter_direct(ann, ben).await;
    let call_id = direct.join.call.id;
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(publishing(server, call_id, ann).await, granted);
    assert_eq!(
        publishing_after_a_failed_read(server, call_id, ann).await,
        open()
    );
    assert_eq!(
        publishing_after_a_failed_read(server, call_id, ben).await,
        open()
    );
    assert_eq!(publishing(server, call_id, ann).await, granted);
}

/// The permission read runs only for the open list: in the room for people who are away a
/// read that would fail is not made.
#[tokio::test]
async fn the_permission_read_is_not_made_in_the_room_for_people_who_are_away() {
    let scene = scene().await;
    let (server, ann) = (&scene.server, &scene.ann);
    let afk = afk_channel(&scene).await;
    let join = server.join_call(ann, afk).await;
    let call_id = join.call.id;
    server.connect(join);
    server.check().await;
    let (sources, lines) = logged(publishing_after_a_failed_read(server, call_id, ann)).await;
    assert_eq!(sources, set(&[]));
    assert!(lines.is_empty(), "{lines:#?}");
}

/// The updates of what `identity` may publish that the server ordered to the media server.
fn updates_of(server: &TestServer, identity: &str) -> Vec<BTreeSet<TrackSource>> {
    server
        .fake()
        .updated()
        .into_iter()
        .filter(|(_, updated, _)| updated == identity)
        .map(|(_, _, publishing)| publishing.sources)
        .collect()
}

/// What the media server lets `seat` publish now.
fn granted_by_media(server: &TestServer, seat: &Seat) -> Option<BTreeSet<TrackSource>> {
    server
        .fake()
        .participants(&seat.room)
        .into_iter()
        .filter(|participant| participant.identity == seat.identity)
        .find_map(|participant| participant.publishing)
        .map(|publishing| publishing.sources)
}

/// A holder in a running room loses `use_soundboard`: the room check orders the media server
/// an update without `unknown`.
#[tokio::test]
async fn the_room_check_takes_unknown_from_a_holder_who_loses_the_permission() {
    let scene = Scene::start().await;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    let role = server
        .grant_server(owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    let seat = server.enter_call(ann, scene.voice.id).await;
    server.check().await;
    assert!(granted_by_media(server, &seat).is_some_and(|sources| sources.contains(&Unknown)));
    let before = updates_of(server, &seat.identity).len();

    server
        .delete(
            owner,
            &format!("/api/v1/accounts/{}/server-roles/{role}", ann.account_id),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    server.check().await;
    let after = updates_of(server, &seat.identity);
    assert_eq!(after.len(), before + 1, "{after:?}");
    assert_eq!(after[before], open());
    assert!(
        server
            .fake()
            .identities(&seat.room)
            .contains(&seat.identity)
    );
}

fn removed(server: &TestServer, seat: &Seat) -> bool {
    server
        .fake()
        .removed()
        .contains(&(seat.room.clone(), seat.identity.clone()))
}

/// A holder who publishes a video track of the source `unknown` is removed from the room: the
/// track of the soundboard is audio.
#[tokio::test]
async fn a_holder_who_publishes_video_of_the_source_unknown_is_removed() {
    let scene = scene().await;
    let (server, ann) = (&scene.server, &scene.ann);
    let seat = server.enter_call(ann, scene.voice.id).await;
    server.check().await;
    assert!(
        server
            .fake()
            .publish(&seat.room, &seat.identity, TrackKind::Video, Unknown)
    );
    server.check().await;
    assert!(removed(server, &seat));
}

/// A holder who publishes an audio track of the source `unknown` stays.
#[tokio::test]
async fn a_holder_who_publishes_audio_of_the_source_unknown_stays() {
    let scene = scene().await;
    let (server, ann) = (&scene.server, &scene.ann);
    let seat = server.enter_call(ann, scene.voice.id).await;
    server.check().await;
    assert!(
        server
            .fake()
            .publish(&seat.room, &seat.identity, TrackKind::Audio, Unknown)
    );
    server.check().await;
    assert!(!removed(server, &seat));
    assert!(
        server
            .fake()
            .identities(&seat.room)
            .contains(&seat.identity)
    );
}

/// A person without `use_soundboard` whose track of the source `unknown` the media server
/// lists is removed, audio or video, as on a server without the soundboard.
#[tokio::test]
async fn a_person_without_the_soundboard_who_publishes_the_source_unknown_is_removed() {
    for kind in [TrackKind::Audio, TrackKind::Video] {
        let scene = scene().await;
        let (server, ben) = (&scene.server, &scene.ben);
        let seat = server.enter_call(ben, scene.voice.id).await;
        server.check().await;
        assert!(
            !server
                .fake()
                .publish(&seat.room, &seat.identity, kind, Unknown)
        );
        server
            .fake()
            .force_track(&seat.room, &seat.identity, kind, Unknown);
        server.check().await;
        assert!(removed(server, &seat), "{kind:?}");
    }
}

/// The fake media server keeps `unknown` of a join token, as LiveKit does: the first check
/// after the join of a holder orders no update.
#[tokio::test]
async fn the_first_check_after_the_join_of_a_holder_orders_no_update() {
    let scene = scene().await;
    let (server, ann) = (&scene.server, &scene.ann);
    let join = server.join_call(ann, scene.voice.id).await;
    let seat = server.connect(join);
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(granted_by_media(server, &seat), Some(granted));
    server.check().await;
    assert_eq!(
        updates_of(server, &seat.identity),
        Vec::<BTreeSet<_>>::new()
    );
}
