//! The soundboard permission of a room check (ADR 0524): the check decides `use_soundboard`
//! from the access of each member that it loads anyway, in its own transaction, and makes no
//! read of its own.

use junto_protocol::ServerPermission;
use junto_server::media::Publishing;

use crate::calls_support::{Scene, Seat};
use crate::support::{Member, TestServer};

fn names_of(publishing: &Publishing) -> Vec<&'static str> {
    publishing
        .sources
        .iter()
        .map(|source| source.token_name())
        .collect()
}

const OPEN: [&str; 4] = ["camera", "microphone", "screen_share", "screen_share_audio"];
const WITH_SOUNDBOARD: [&str; 5] = [
    "camera",
    "microphone",
    "screen_share",
    "screen_share_audio",
    "unknown",
];

/// What the media server lets `seat` publish now.
fn granted(server: &TestServer, seat: &Seat) -> Option<Vec<&'static str>> {
    server
        .fake()
        .participants(&seat.room)
        .into_iter()
        .find(|participant| participant.identity == seat.identity)
        .and_then(|participant| participant.publishing)
        .map(|publishing| names_of(&publishing))
}

async fn server_rule(server: &TestServer, member: &Member, allow: i64, deny: i64) {
    sqlx::query(
        "insert into server_person_overrides (account_id, allow, deny) values ($1, $2, $3)",
    )
    .bind(member.account_id)
    .bind(allow)
    .bind(deny)
    .execute(&server.db)
    .await
    .unwrap();
}

const SOUNDBOARD_BIT: i64 = 1 << ServerPermission::UseSoundboard as u8;

/// Who gets `unknown` at the room check: a holder by a role, a holder by a person rule, and
/// the owner; not a role holder whose person rule denies it, and not a holder who may not
/// send the microphone.
#[tokio::test]
async fn the_room_check_gives_unknown_to_each_holder_who_may_speak() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let cid = server.join(owner, "Cid").await;
    let dee = server.join(owner, "Dee").await;
    for member in [ann, &cid, &dee] {
        server
            .grant_server(owner, member, &[ServerPermission::UseSoundboard])
            .await;
    }
    server_rule(server, ben, SOUNDBOARD_BIT, 0).await;
    server_rule(server, &cid, 0, SOUNDBOARD_BIT).await;
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, 0, $4)",
    )
    .bind(scene.voice.id)
    .bind(scene.workspace_id)
    .bind(dee.account_id)
    .bind(1_i64 << junto_protocol::WorkspacePermission::Speak as u8)
    .execute(&server.db)
    .await
    .unwrap();
    let mut seats = Vec::new();
    for member in [owner, ann, ben, &cid, &dee] {
        seats.push(server.enter_call(member, scene.voice.id).await);
    }
    server.check().await;
    let granted: Vec<_> = seats.iter().map(|seat| granted(server, seat)).collect();
    assert_eq!(
        granted,
        [
            Some(WITH_SOUNDBOARD.to_vec()),
            Some(WITH_SOUNDBOARD.to_vec()),
            Some(WITH_SOUNDBOARD.to_vec()),
            Some(OPEN.to_vec()),
            Some(vec!["camera", "screen_share"]),
        ]
    );
}
