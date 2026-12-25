//! What a person may publish in a call, with and without the workspace permission
//! `play_sounds`: the answer of `publishing_of`, the sources of the join token and the
//! orders of the room check. The room check lets a holder that may send the microphone also
//! publish a track of the source `unknown`, the second track of the soundboard (ADR 0524).
//! Every other answer, and the join token of everyone, is the one of a server without the
//! soundboard.

use std::collections::BTreeSet;

use junto_protocol::WorkspacePermission;
use junto_protocol::call::CallJoin;
use junto_protocol::ids::{CallId, ChannelId};
use junto_server::calls::store::{self, By};
use junto_server::media::fake::KEY;
use junto_server::media::{TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::calls_support::{Scene, Seat, claims};
use crate::support::{Member, TestServer};

use TrackSource::{Camera, Microphone, ScreenShare, ScreenShareAudio, Unknown};

/// A scene in which Ann holds `play_sounds` and Ben does not.
async fn scene() -> Scene {
    let scene = Scene::start().await;
    scene
        .server
        .grant_workspace(
            &scene.owner,
            &scene.ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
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

fn with_soundboard() -> BTreeSet<TrackSource> {
    set(&[Camera, Microphone, ScreenShare, ScreenShareAudio, Unknown])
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

/// A person without `play_sounds` in an open call may publish the four sources, as on a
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

/// The join token of a person without `play_sounds` has exactly the claims of a server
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
/// The room check takes `unknown` from the blocked holder and does not give it back.
#[tokio::test]
async fn a_blocked_person_may_publish_pictures_only_with_or_without_the_soundboard() {
    let scene = scene().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let ann_seat = server.enter_call(ann, voice).await;
    let call_id = ann_seat.join.call.id;
    let ben_seat = server.enter_call(ben, voice).await;
    assert_eq!(granted_by_media(server, &ann_seat), Some(with_soundboard()));
    for (member, seat) in [(ann, &ann_seat), (ben, &ben_seat)] {
        let block = format!(
            "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
            member.account_id
        );
        server
            .put_empty(owner, &block)
            .await
            .empty(StatusCode::NO_CONTENT);
        assert_eq!(publishing(server, call_id, member).await, pictures());
        for _ in 0..2 {
            server.check().await;
            assert_eq!(granted_by_media(server, seat), Some(pictures()));
        }
    }
    let last = updates_of(server, &ann_seat.identity).pop();
    assert_eq!(last, Some(pictures()));
    for member in [ann, ben] {
        server.leave_call(member).await;
        server.check().await;
        let rejoined = server.join_call(member, voice).await;
        assert_eq!(token_sources(&rejoined), json!(["camera", "screen_share"]));
    }
}

/// Meeting mode without the floor leaves pictures to both people, also to one who enters
/// during the meeting. The room check takes `unknown` from the holder without the floor and
/// does not give it back; the presenter, the owner, keeps it.
#[tokio::test]
async fn meeting_mode_without_the_floor_leaves_pictures_only_with_or_without_the_soundboard() {
    let scene = scene().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let voice = scene.voice.id;
    let presenter = server.enter_call(owner, voice).await;
    let call_id = presenter.join.call.id;
    let ann_seat = server.enter_call(ann, voice).await;
    assert_eq!(granted_by_media(server, &ann_seat), Some(with_soundboard()));
    share(server, owner, &presenter).await;
    server
        .put_empty(owner, &format!("/api/v1/channels/{voice}/call/meeting"))
        .await
        .empty(StatusCode::NO_CONTENT);
    assert_eq!(publishing(server, call_id, ann).await, pictures());
    for _ in 0..2 {
        server.check().await;
        assert_eq!(granted_by_media(server, &ann_seat), Some(pictures()));
        let floor = granted_by_media(server, &presenter);
        assert!(floor.is_some_and(|sources| sources.contains(&Unknown)));
    }
    assert_eq!(
        updates_of(server, &ann_seat.identity).pop(),
        Some(pictures())
    );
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

/// In the room for people who are away nobody publishes anything, and the room check gives a
/// holder no `unknown` there.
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
        let seat = server.connect(join);
        server.check().await;
        assert_eq!(publishing(server, call_id, member).await, set(&[]));
        assert_eq!(granted_by_media(server, &seat), Some(set(&[])));
        assert_eq!(
            updates_of(server, &seat.identity),
            Vec::<BTreeSet<_>>::new()
        );
    }
}

/// A holder of `play_sounds` that may send the microphone gets the source `unknown` from
/// the room check, in a channel and in a direct call; the join token is the one of a server
/// without the soundboard. Once the permission is taken away, the next check takes it.
#[tokio::test]
async fn a_holder_who_may_speak_gets_the_source_unknown_until_the_permission_is_taken() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let role = server
        .grant_workspace(
            owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let join = server.join_call(ann, scene.voice.id).await;
    assert_eq!(
        token_sources(&join),
        json!(["camera", "microphone", "screen_share", "screen_share_audio"])
    );
    let call_id = join.call.id;
    let seat = server.connect(join);
    server.check().await;
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(granted_by_media(server, &seat), Some(granted.clone()));
    assert_eq!(publishing(server, call_id, ann).await, open());

    server
        .delete(
            owner,
            &format!(
                "/api/v1/workspaces/{}/members/{}/roles/{role}",
                scene.workspace_id, ann.account_id
            ),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    server.check().await;
    assert_eq!(granted_by_media(server, &seat), Some(open()));

    server.leave_call(ann).await;
    server
        .grant_workspace(
            owner,
            ben,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let direct = server.enter_direct(ben, ann).await;
    assert!(
        !token_sources(&direct.join)
            .as_array()
            .unwrap()
            .contains(&json!("unknown"))
    );
    assert_eq!(granted_by_media(server, &direct), Some(granted));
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

/// A holder in a running room who publishes the track of the soundboard loses
/// `play_sounds`: the room check orders the media server an update without `unknown`, and
/// the holder is not removed, then or in the checks after it.
#[tokio::test]
async fn the_room_check_takes_unknown_from_a_holder_who_loses_the_permission() {
    let scene = Scene::start().await;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    let role = server
        .grant_workspace(
            owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let seat = server.enter_call(ann, scene.voice.id).await;
    server.check().await;
    assert!(granted_by_media(server, &seat).is_some_and(|sources| sources.contains(&Unknown)));
    assert!(
        server
            .fake()
            .publish(&seat.room, &seat.identity, TrackKind::Audio, Unknown)
    );
    let before = updates_of(server, &seat.identity).len();

    server
        .delete(
            owner,
            &format!(
                "/api/v1/workspaces/{}/members/{}/roles/{role}",
                scene.workspace_id, ann.account_id
            ),
        )
        .await
        .empty(StatusCode::NO_CONTENT);
    server.check().await;
    let after = updates_of(server, &seat.identity);
    assert_eq!(after.len(), before + 1, "{after:?}");
    assert_eq!(after[before], open());
    for _ in 0..3 {
        server.check().await;
    }
    assert_eq!(updates_of(server, &seat.identity).len(), before + 1);
    assert!(!removed(server, &seat));
    assert!(
        server
            .fake()
            .identities(&seat.room)
            .contains(&seat.identity)
    );
}

/// A holder moved into another call has the permission of the move token after the check that
/// completes the move, and gets `unknown` at the next check, as a member of the destination.
#[tokio::test]
async fn a_moved_holder_gets_unknown_at_the_check_after_the_one_that_completes_the_move() {
    let scene = scene().await;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    let lounge = scene.voice.id;
    let garden = server.voice(owner, scene.workspace_id, "garden").await.id;
    let source = server.enter_call(ann, lounge).await;
    server.check().await;
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(granted_by_media(server, &source), Some(granted.clone()));

    let path = format!(
        "/api/v1/channels/{lounge}/call/participants/{}/move",
        ann.account_id
    );
    let pending: Value = server
        .post(owner, &path, &json!({ "to_channel_id": garden }))
        .await
        .ok(StatusCode::CREATED);
    let join: CallJoin = server
        .post(
            ann,
            &format!(
                "/api/v1/call/moves/{}/join",
                pending["id"].as_str().unwrap()
            ),
            &Value::Null,
        )
        .await
        .ok(StatusCode::OK);
    let destination = server.connect(join);
    server.check().await;
    assert_eq!(server.occupants(owner, garden).await, [ann.account_id]);
    assert_eq!(granted_by_media(server, &destination), Some(open()));
    assert!(updates_of(server, &destination.identity).is_empty());

    server.check().await;
    assert_eq!(
        granted_by_media(server, &destination),
        Some(granted.clone())
    );
    assert_eq!(updates_of(server, &destination.identity), vec![granted]);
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

/// A person without `play_sounds` whose track of the source `unknown` the media server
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

/// The first check after the join of a holder orders the update that adds `unknown`, and the
/// check after it orders none.
#[tokio::test]
async fn the_first_check_after_the_join_of_a_holder_gives_unknown() {
    let scene = scene().await;
    let (server, ann) = (&scene.server, &scene.ann);
    let join = server.join_call(ann, scene.voice.id).await;
    let seat = server.connect(join);
    assert_eq!(granted_by_media(server, &seat), Some(open()));
    server.check().await;
    let mut granted = open();
    granted.insert(Unknown);
    assert_eq!(updates_of(server, &seat.identity), vec![granted.clone()]);
    server.check().await;
    assert_eq!(updates_of(server, &seat.identity), vec![granted]);
}
