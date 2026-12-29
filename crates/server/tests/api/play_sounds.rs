//! The workspace permission `play_sounds` (ADR 0312): the rules of the channel of a call
//! decide in the play route and in the room check; who holds it in any workspace or voice
//! channel reads the sounds of the server, receives their events and plays in calls without
//! a channel; and it takes the place of the server permission `use_soundboard`.

use junto_protocol::error::ErrorCode;
use junto_protocol::events::Level;
use junto_protocol::ids::{CallId, ChannelId, WorkspaceId};
use junto_protocol::roles::WorkspaceRole;
use junto_protocol::soundboard::SoundPlayed;
use junto_protocol::structure::{Channel, Workspace};
use junto_protocol::{ServerPermission, WorkspacePermission as W};
use junto_server::bootstrap;
use junto_server::calls::admission;
use junto_server::media::TrackSource;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::calls_support::{Scene, Seat};
use crate::permission_revisions::as_reader;
use crate::support::{Member, Reply, TestServer};

const PLAY_SOUNDS: i64 = 1 << W::PlaySounds as u8;

async fn play(server: &TestServer, member: &Member) -> Reply {
    let call_id = server
        .own_call(member)
        .await
        .call
        .map_or_else(CallId::generate, |own| own.call.id);
    let body = json!({ "kind": "user", "duration_ms": 500, "call_id": call_id });
    server.post(member, "/api/v1/call/sound", &body).await
}

/// Whether the media server lets `seat` publish the track of the soundboard.
fn publishes_sounds(server: &TestServer, seat: &Seat) -> bool {
    server
        .fake()
        .participants(&seat.room)
        .into_iter()
        .find(|participant| participant.identity == seat.identity)
        .and_then(|participant| participant.publishing)
        .is_some_and(|publishing| publishing.sources.contains(&TrackSource::Unknown))
}

/// The play route and the room check decide alike: `member` plays sounds in the call of the
/// channel when `expected`. The member is in no call before and after.
async fn plays_in(server: &TestServer, member: &Member, channel: ChannelId, expected: bool) {
    let seat = server.enter_call(member, channel).await;
    server.check().await;
    assert_eq!(publishes_sounds(server, &seat), expected);
    let answer = play(server, member).await;
    if expected {
        answer.ok::<SoundPlayed>(StatusCode::OK);
    } else {
        answer.error(ErrorCode::Forbidden);
    }
    server.leave_call(member).await;
}

#[track_caller]
fn done(reply: &Reply) {
    assert!(reply.status.is_success(), "{}", reply.text());
}

async fn account_states(server: &TestServer, member: &Member) -> bool {
    let of = |account: &Value| {
        account["server_permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("use_soundboard"))
    };
    let account: Value = server
        .get(member, "/api/v1/account")
        .await
        .ok(StatusCode::OK);
    let snapshot: Value = server
        .get(member, "/api/v1/snapshot")
        .await
        .ok(StatusCode::OK);
    assert_eq!(of(&account), of(&snapshot["account"]));
    of(&account)
}

/// Whether the member lists the sounds, which is what its account states as well.
async fn reads(server: &TestServer, member: &Member) -> bool {
    let answer = server.get(member, "/api/v1/server/sounds").await;
    let reads = answer.status == StatusCode::OK;
    if !reads {
        answer.error(ErrorCode::Forbidden);
    }
    assert_eq!(account_states(server, member).await, reads);
    reads
}

async fn person_rule(
    server: &TestServer,
    owner: &Member,
    channel: &Channel,
    member: &Member,
    allow: &[W],
    deny: &[W],
) {
    server
        .put(
            owner,
            &format!(
                "/api/v1/channels/{}/rules/people/{}",
                channel.id, member.account_id
            ),
            &json!({ "allow": allow, "deny": deny }),
        )
        .await
        .ok::<Value>(StatusCode::OK);
}

async fn other_workspace(server: &TestServer, owner: &Member) -> WorkspaceId {
    let workspace: Workspace = server
        .post(owner, "/api/v1/workspaces", &json!({ "name": "Elsewhere" }))
        .await
        .ok(StatusCode::CREATED);
    workspace.id
}

#[tokio::test]
async fn the_rules_of_the_channel_of_the_call_decide() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let lounge = &scene.voice;
    let quiet = server.voice(owner, scene.workspace_id, "quiet").await;
    server
        .grant_workspace(owner, ann, scene.workspace_id, &[W::PlaySounds])
        .await;
    person_rule(server, owner, &quiet, ann, &[], &[W::PlaySounds]).await;
    person_rule(server, owner, &quiet, ben, &[W::PlaySounds], &[]).await;
    for (member, channel, expected) in [
        (ann, lounge.id, true),
        (ann, quiet.id, false),
        (ben, lounge.id, false),
        (ben, quiet.id, true),
        (owner, quiet.id, true),
    ] {
        plays_in(server, member, channel, expected).await;
    }

    // Holding it in another workspace gives nothing here.
    let elsewhere = other_workspace(server, owner).await;
    let cid = server
        .join_into(owner, "Cid", &[scene.workspace_id, elsewhere])
        .await;
    server
        .grant_workspace(owner, &cid, elsewhere, &[W::PlaySounds])
        .await;
    assert!(reads(server, &cid).await);
    plays_in(server, &cid, lounge.id, false).await;

    // The rule of the category reaches a channel that takes its rules.
    let category = server.category(owner, scene.workspace_id, "Rooms", 0).await;
    let room: Channel = server
        .post(
            owner,
            &format!("/api/v1/workspaces/{}/channels", scene.workspace_id),
            &json!({ "name": "room", "kind": "voice", "category_id": category.id }),
        )
        .await
        .ok(StatusCode::CREATED);
    plays_in(server, ben, room.id, false).await;
    server
        .put(
            owner,
            &format!(
                "/api/v1/workspaces/{}/categories/{}/rules/people/{}",
                scene.workspace_id, category.id, ben.account_id
            ),
            &json!({ "allow": [W::PlaySounds], "deny": [] }),
        )
        .await
        .ok::<Value>(StatusCode::OK);
    plays_in(server, ben, room.id, true).await;
}

/// An administrator of a workspace, who holds no server permission, gives and takes the
/// permission in the workspace, as far as it holds the permission (ADR 0304). It cannot
/// change the sounds of the server.
#[tokio::test]
async fn an_administrator_of_a_workspace_controls_it_without_a_server_permission() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let roles = format!("/api/v1/workspaces/{}/roles", scene.workspace_id);
    // A role enters at the bottom: "Players" stands below the role of Ann.
    let leads = server
        .grant_workspace(owner, ann, scene.workspace_id, &[W::ManageRoles])
        .await;
    let players: WorkspaceRole = server
        .post(
            owner,
            &roles,
            &json!({ "name": "Players", "permissions": [] }),
        )
        .await
        .ok(StatusCode::CREATED);
    let change = json!({ "permissions": [W::PlaySounds] });
    let players = format!("{roles}/{}", players.id);
    server
        .patch(ann, &players, &change)
        .await
        .error(ErrorCode::ExceedsOwnPermissions);
    server
        .patch(
            owner,
            &format!("{roles}/{leads}"),
            &json!({ "permissions": [W::ManageRoles, W::PlaySounds] }),
        )
        .await
        .ok::<WorkspaceRole>(StatusCode::OK);
    server
        .patch(ann, &players, &change)
        .await
        .ok::<WorkspaceRole>(StatusCode::OK);
    let id = players.rsplit('/').next().unwrap();
    let held = format!(
        "/api/v1/workspaces/{}/members/{}/roles/{id}",
        scene.workspace_id, ben.account_id
    );
    server
        .put_empty(ann, &held)
        .await
        .empty(StatusCode::NO_CONTENT);
    plays_in(server, ben, scene.voice.id, true).await;
    server
        .delete(ann, &held)
        .await
        .empty(StatusCode::NO_CONTENT);
    plays_in(server, ben, scene.voice.id, false).await;
    server
        .patch(
            ann,
            &format!("/api/v1/server/sounds/{}", Uuid::now_v7()),
            &json!({ "name": "Gong" }),
        )
        .await
        .error(ErrorCode::Forbidden);
}

/// Who plays in one voice channel only lists the sounds and receives their events; a rule of
/// a text channel, a rule of a channel that the person does not see, and a membership that
/// ended give nothing.
#[tokio::test]
async fn who_plays_somewhere_reads_the_sounds_and_receives_their_events() {
    let board = crate::soundboard::Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let workspace = server.default_workspace(owner).await.id;
    let member = server.join(owner, "Member").await;
    assert!(!reads(server, &member).await);

    let text: Channel = server
        .post(
            owner,
            &format!("/api/v1/workspaces/{workspace}/channels"),
            &json!({ "name": "notes", "kind": "text" }),
        )
        .await
        .ok(StatusCode::CREATED);
    person_rule(server, owner, &text, &member, &[W::PlaySounds], &[]).await;
    assert!(!reads(server, &member).await);
    let lounge = server.voice(owner, workspace, "lounge").await;
    person_rule(
        server,
        owner,
        &lounge,
        &member,
        &[W::PlaySounds],
        &[W::ViewChannel],
    )
    .await;
    assert!(!reads(server, &member).await);

    let mut stream = server.subscribed(&member, Level::Full).await;
    let sounds = |events: Vec<(u64, junto_protocol::events::Event)>| -> usize {
        events
            .iter()
            .filter(|(_, event)| event.name().starts_with("server_sound"))
            .count()
    };
    board.added(owner, "Before", 480).await;
    assert_eq!(sounds(server.traffic(&member, &mut stream).await), 0);
    person_rule(server, owner, &lounge, &member, &[W::PlaySounds], &[]).await;
    assert!(reads(server, &member).await);
    let sound = board.added(owner, "Bell", 480).await;
    done(&board.download(&member, &sound).await);
    assert_eq!(sounds(server.traffic(&member, &mut stream).await), 1);

    done(
        &server
            .delete(owner, &format!("/api/v1/channels/{}", lounge.id))
            .await,
    );
    assert!(!reads(server, &member).await);
    board.added(owner, "After", 480).await;
    assert_eq!(sounds(server.traffic(&member, &mut stream).await), 0);

    let role = server
        .grant_workspace(owner, &member, workspace, &[W::PlaySounds])
        .await;
    assert!(reads(server, &member).await);
    done(
        &server
            .delete(
                owner,
                &format!("/api/v1/workspaces/{workspace}/roles/{role}"),
            )
            .await,
    );
    assert!(!reads(server, &member).await);
}

/// A direct call has no channel: who plays somewhere plays there. The change of the workspace
/// that takes the permission marks the room of the direct call, so the check of the marked
/// rooms takes the track.
#[tokio::test]
async fn a_direct_call_follows_the_permission_of_the_workspaces() {
    let scene = Scene::start().await;
    let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
    let role = server
        .grant_workspace(owner, ann, scene.workspace_id, &[W::PlaySounds])
        .await;
    let first = server.enter_direct(ann, ben).await;
    let second = server.enter_direct(ben, ann).await;
    server.check().await;
    assert!(publishes_sounds(server, &first));
    assert!(!publishes_sounds(server, &second));
    play(server, ann).await.ok::<SoundPlayed>(StatusCode::OK);
    play(server, ben).await.error(ErrorCode::Forbidden);
    admission::check_marked(&server.state).await.unwrap();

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
    play(server, ann).await.error(ErrorCode::Forbidden);
    admission::check_marked(&server.state).await.unwrap();
    assert!(!publishes_sounds(server, &first));
}

/// No server role and no person rule holds `use_soundboard`: each write that would give or
/// deny it names the permission that replaced it, and stores nothing.
#[tokio::test]
async fn use_soundboard_is_given_no_more() {
    let server = TestServer::start().await;
    let owner = server.owner().await;
    let member = server.join(&owner, "Member").await;
    let role = server
        .grant_server(&owner, &member, &[ServerPermission::CreateInvites])
        .await;
    let role_path = format!("/api/v1/server-roles/{role}");
    let person = format!("/api/v1/accounts/{}/server-permissions", member.account_id);
    let structure: Value = server
        .get(&owner, "/api/v1/structure")
        .await
        .ok(StatusCode::OK);
    let structure_change = |change: Value| {
        (
            Method::POST,
            "/api/v1/structure/changes".to_owned(),
            json!({ "revision": structure["revision"], "changes": [change] }),
        )
    };
    let named = json!(["use_soundboard"]);
    for (method, path, body) in [
        (
            Method::POST,
            "/api/v1/server-roles".to_owned(),
            json!({ "name": "Players", "permissions": named }),
        ),
        (
            Method::PATCH,
            role_path.clone(),
            json!({ "permissions": named }),
        ),
        (
            Method::PATCH,
            format!("{role_path}/permissions"),
            json!({ "permission": "use_soundboard", "enabled": true }),
        ),
        (
            Method::PUT,
            person.clone(),
            json!({ "allow": named, "deny": [] }),
        ),
        (
            Method::PUT,
            person.clone(),
            json!({ "allow": [], "deny": named }),
        ),
        (
            Method::PATCH,
            person.clone(),
            json!({ "permission": "use_soundboard", "state": "allow" }),
        ),
        structure_change(
            json!({ "change": "create_server_role", "id": Uuid::now_v7(),
                                 "name": "Players", "permissions": named }),
        ),
        structure_change(json!({ "change": "update_server_role", "id": role,
                                 "permissions": named })),
    ] {
        for revision in [27, 29, 30] {
            let answer = as_reader(
                &server,
                &owner,
                method.clone(),
                &path,
                Some(body.clone()),
                Some(revision),
            )
            .await;
            let refusal: Value = serde_json::from_str(&answer.text()).unwrap();
            let message = refusal["error"]["message"].as_str().unwrap();
            assert!(
                message.contains("use_soundboard"),
                "{method} {path}: {message}"
            );
            assert!(
                message.contains("play_sounds"),
                "{method} {path}: {message}"
            );
            // A client shows the first 200 characters of the message of a code that it
            // does not know (ADR 0209).
            assert!(message.chars().count() <= 200, "{message}");
            answer.error(ErrorCode::PermissionReplaced);
        }
    }
    let stored: Vec<i64> =
        sqlx::query_scalar("select permissions from server_roles where permissions & 64 <> 0")
            .fetch_all(&server.db)
            .await
            .unwrap();
    assert!(stored.is_empty());
    assert_eq!(server.count("server_person_overrides").await, 0);
    assert!(!account_states(&server, &member).await);
}

fn lists(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields {
                if junto_server::permission_names::FIELDS.contains(&name.as_str())
                    && let Some(items) = field.as_array()
                {
                    found.extend(items.iter().filter_map(Value::as_str).map(str::to_owned));
                }
                lists(field, found);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| lists(item, found)),
        _ => {}
    }
}

/// A client of release 0.5.0 (event revision 29) knows no `play_sounds`: it receives the name
/// nowhere, its whole lists of a role and of a rule keep the permission, and the account
/// states `use_soundboard`, from which that client enables its soundboard (ADR 0216).
#[tokio::test]
async fn a_client_of_release_0_5_0_reads_and_writes_without_the_name() {
    let scene = Scene::start().await;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    let role = server
        .grant_workspace(
            owner,
            ann,
            scene.workspace_id,
            &[W::PlaySounds, W::RecordCalls],
        )
        .await;
    person_rule(server, owner, &scene.voice, ann, &[W::PlaySounds], &[]).await;
    let workspace = scene.workspace_id;
    let role_path = format!("/api/v1/workspaces/{workspace}/roles/{role}");
    let rule_path = format!(
        "/api/v1/channels/{}/rules/people/{}",
        scene.voice.id, ann.account_id
    );
    let mut old = server.stream_at(owner, Some(29)).await;
    old.subscribe(Level::Full, None).await;
    let read = async |member: &Member, path: String, revision: u32| -> Vec<String> {
        let answer: Value = as_reader(server, member, Method::GET, &path, None, Some(revision))
            .await
            .ok(StatusCode::OK);
        let mut found = Vec::new();
        lists(&answer, &mut found);
        found
    };
    for path in [
        "/api/v1/snapshot".to_owned(),
        "/api/v1/structure".to_owned(),
        format!("/api/v1/workspaces/{workspace}/audit-log?limit=200"),
        format!("/api/v1/workspaces/{workspace}/roles"),
        format!("/api/v1/channels/{}/rules", scene.voice.id),
    ] {
        let earlier = read(owner, path.clone(), 29).await;
        assert!(!earlier.contains(&"play_sounds".to_owned()), "{path}");
        let current = read(owner, path.clone(), 30).await;
        assert!(current.contains(&"play_sounds".to_owned()), "{path}");
    }
    let account = read(ann, "/api/v1/account".to_owned(), 29).await;
    assert_eq!(account, ["use_soundboard"]);

    let write = async |method: Method, path: &str, body: Value| {
        let answer: Value = as_reader(server, owner, method, path, Some(body), Some(29))
            .await
            .ok(StatusCode::OK);
        assert!(!answer.to_string().contains("play_sounds"), "{answer}");
    };
    write(
        Method::PATCH,
        &role_path,
        json!({ "permissions": ["mute_members"] }),
    )
    .await;
    let stored: i64 = sqlx::query_scalar("select permissions from workspace_roles where id = $1")
        .bind(role)
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(stored, PLAY_SOUNDS | 1 << W::MuteMembers as u8);
    write(
        Method::PUT,
        &rule_path,
        json!({ "allow": [], "deny": ["speak"] }),
    )
    .await;
    let rule: (i64, i64) = sqlx::query_as(
        "select allow, deny from channel_person_overrides where channel_id = $1 and account_id = $2",
    )
    .bind(scene.voice.id)
    .bind(ann.account_id)
    .fetch_one(&server.db)
    .await
    .unwrap();
    assert_eq!(rule, (PLAY_SOUNDS, 1 << W::Speak as u8));

    server.traffic(owner, &mut old).await;
    assert!(old.raw.iter().any(|text| text.contains("mute_members")));
    assert!(!old.raw.iter().any(|text| text.contains("play_sounds")));

    // A writer of this revision replaces the whole list.
    server
        .patch(owner, &role_path, &json!({ "permissions": [] }))
        .await
        .ok::<WorkspaceRole>(StatusCode::OK);
    let current: Vec<WorkspaceRole> = server
        .get(owner, &format!("/api/v1/workspaces/{workspace}/roles"))
        .await
        .ok(StatusCode::OK);
    let current = current.iter().find(|held| held.id == role).unwrap();
    assert!(current.permissions.is_empty());
}

/// The upgrade from release 0.5.0, whose newest migration is 69: exactly the accounts that
/// held `use_soundboard` play sounds, in each workspace that they are a member of, through
/// one new role at the bottom of the role order; everything else of the roles and rules stays.
#[tokio::test]
async fn the_upgrade_from_0_5_0_gives_play_sounds_to_exactly_the_holders_of_use_soundboard() {
    let scene = Scene::start().await;
    let (server, owner) = (&scene.server, &scene.owner);
    let main = scene.workspace_id;
    let second = other_workspace(server, owner).await;
    let empty = other_workspace(server, owner).await;
    let by_role = &scene.ann;
    let without = &scene.ben;
    let by_person = server.join_into(owner, "Person", &[main, second]).await;
    let denied = server.join_into(owner, "Denied", &[main, second]).await;
    let only_second = server.join_into(owner, "Second", &[second]).await;
    let administrator = server.join_into(owner, "Administrator", &[main]).await;
    let banned = server.join_into(owner, "Banned", &[main]).await;
    let manager = server.join_into(owner, "Manager", &[main, empty]).await;

    let players = server
        .grant_server(owner, by_role, &[ServerPermission::CreateInvites])
        .await;
    for member in [&denied, &only_second, &banned] {
        server
            .put_empty(
                owner,
                &format!(
                    "/api/v1/accounts/{}/server-roles/{players}",
                    member.account_id
                ),
            )
            .await
            .empty(StatusCode::NO_CONTENT);
    }
    server
        .grant_server(owner, &administrator, &[ServerPermission::Administrator])
        .await;
    server
        .grant_server(owner, &manager, &[ServerPermission::ManageSoundboard])
        .await;
    // An existing role that has the name of the new one, held by a member who gets no more.
    let named = server
        .grant_workspace(owner, without, main, &[W::RecordCalls])
        .await;
    server
        .patch(
            owner,
            &format!("/api/v1/workspaces/{main}/roles/{named}"),
            &json!({ "name": "soundboard" }),
        )
        .await
        .ok::<WorkspaceRole>(StatusCode::OK);
    done(
        &server
            .put_empty(
                owner,
                &format!("/api/v1/accounts/{}/ban", banned.account_id),
            )
            .await,
    );

    // The state of release 0.5.0.
    sqlx::raw_sql(crate::upgrades::PLAY_SOUNDS_UNDO)
        .execute(&server.db)
        .await
        .unwrap();
    sqlx::query("delete from _sqlx_migrations where version >= 70")
        .execute(&server.db)
        .await
        .unwrap();
    sqlx::query("update server_roles set permissions = permissions | 64 where id = $1")
        .bind(players)
        .execute(&server.db)
        .await
        .unwrap();
    for (member, allow, deny) in [(&by_person, 64_i64, 0_i64), (&denied, 16, 64 | 2)] {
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
    let epoch = async || -> Uuid {
        sqlx::query_scalar("select epoch from event_stream")
            .fetch_one(&server.db)
            .await
            .unwrap()
    };
    let roles = async || -> Vec<(Uuid, String, i64, i32)> {
        sqlx::query_as(
            "select id, name, permissions, position from workspace_roles
             where permissions & 2147483648 = 0 order by workspace_id, position",
        )
        .fetch_all(&server.db)
        .await
        .unwrap()
    };
    let (epoch_before, roles_before) = (epoch().await, roles().await);

    crate::upgrades::migrate_as_a_start(server, &bootstrap::MIGRATIONS)
        .await
        .unwrap();

    assert_ne!(epoch().await, epoch_before);
    let kept: Vec<_> = roles_before
        .into_iter()
        .map(|(id, name, permissions, position)| {
            let shifted = if position == 0 { 0 } else { position + 1 };
            (id, name, permissions, shifted)
        })
        .collect();
    assert_eq!(roles().await, kept);
    let mut created: Vec<(Uuid, String, i64, i32)> = sqlx::query_as(
        "select workspace_id, name, permissions, position from workspace_roles
         where permissions & 2147483648 <> 0 order by name",
    )
    .fetch_all(&server.db)
    .await
    .unwrap();
    created.sort_by(|one, other| one.1.cmp(&other.1));
    assert_eq!(
        created,
        [
            (second.as_uuid(), "Soundboard".to_owned(), PLAY_SOUNDS, 1),
            (main.as_uuid(), "Soundboard 2".to_owned(), PLAY_SOUNDS, 1),
        ]
    );
    let mut held: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select h.workspace_id, h.account_id from member_roles h
         join workspace_roles r on r.id = h.role_id where r.permissions & 2147483648 <> 0",
    )
    .fetch_all(&server.db)
    .await
    .unwrap();
    held.sort();
    let mut expected: Vec<(Uuid, Uuid)> = [
        (main, by_role),
        (main, &by_person),
        (main, &banned),
        (second, &by_person),
        (second, &only_second),
    ]
    .into_iter()
    .map(|(workspace, member)| (workspace.as_uuid(), member.account_id.as_uuid()))
    .collect();
    expected.extend(
        sqlx::query_scalar::<_, Uuid>(
            "select account_id from workspace_members where workspace_id = $1 and account_id = $2",
        )
        .bind(main)
        .bind(only_second.account_id)
        .fetch_optional(&server.db)
        .await
        .unwrap()
        .map(|account| (main.as_uuid(), account)),
    );
    expected.sort();
    assert_eq!(held, expected);

    // The server permission is stored nowhere, and what stood next to it is kept.
    let bits: i64 = sqlx::query_scalar("select permissions from server_roles where id = $1")
        .bind(players)
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(bits, 1 << ServerPermission::CreateInvites as u8);
    let rules: Vec<(Uuid, i64, i64)> =
        sqlx::query_as("select account_id, allow, deny from server_person_overrides")
            .fetch_all(&server.db)
            .await
            .unwrap();
    assert_eq!(rules, [(denied.account_id.as_uuid(), 16, 2)]);
    for refused in [
        "update server_roles set permissions = permissions | 64",
        "update server_person_overrides set allow = allow | 64",
    ] {
        assert!(sqlx::query(refused).execute(&server.db).await.is_err());
    }

    for (member, expected) in [
        (by_role, true),
        (&by_person, true),
        (&only_second, true),
        (without, false),
        (&denied, false),
    ] {
        assert_eq!(reads(server, member).await, expected);
    }
    // The manager reads the sounds and plays none.
    assert!(!account_states(server, &manager).await);
    server
        .get(&manager, "/api/v1/server/sounds")
        .await
        .ok::<Value>(StatusCode::OK);
    for (member, expected) in [
        (by_role, true),
        (&by_person, true),
        (without, false),
        (&denied, false),
        (&manager, false),
        (&administrator, true),
        (owner, true),
    ] {
        plays_in(server, member, scene.voice.id, expected).await;
    }
    let room = server.voice(owner, second, "room").await;
    for (member, expected) in [(&by_person, true), (&only_second, true), (&denied, false)] {
        plays_in(server, member, room.id, expected).await;
    }
}

/// The administration of release 0.5.0 sends a name without permissions, or one permission,
/// and its command line sends the whole list. Each save of another change succeeds, and so
/// does a switch off that a state from before the upgrade still offers (ADR 0312).
#[tokio::test]
async fn an_administrator_with_release_0_5_0_saves_every_other_change() {
    let server = TestServer::start().await;
    let owner = server.owner().await;
    let member = server.join(&owner, "Member").await;
    let role = server
        .grant_server(
            &owner,
            &member,
            &[
                ServerPermission::CreateInvites,
                ServerPermission::ManageSoundboard,
            ],
        )
        .await;
    let role_path = format!("/api/v1/server-roles/{role}");
    let one = format!("{role_path}/permissions");
    let person = format!("/api/v1/accounts/{}/server-permissions", member.account_id);
    let send = async |method: Method, path: &str, body: Option<Value>| {
        let answer = as_reader(&server, &owner, method, path, body, Some(29)).await;
        done(&answer);
        answer.text()
    };

    let listed: Value =
        serde_json::from_str(&send(Method::GET, "/api/v1/server-roles", None).await).unwrap();
    assert!(!listed.to_string().contains("use_soundboard"), "{listed}");
    let shown = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(role))
        .unwrap();
    for (method, path, body) in [
        (Method::PATCH, &role_path, json!({ "name": "Renamed" })),
        (
            Method::PATCH,
            &role_path,
            json!({ "name": "Whole", "permissions": shown["permissions"] }),
        ),
        (
            Method::PATCH,
            &one,
            json!({ "permission": "ban_members", "enabled": true }),
        ),
        (
            Method::PATCH,
            &one,
            json!({ "permission": "use_soundboard", "enabled": false }),
        ),
        (
            Method::PUT,
            &person,
            json!({ "allow": ["ban_members"], "deny": [] }),
        ),
        (
            Method::PATCH,
            &person,
            json!({ "permission": "use_soundboard", "state": "inherit" }),
        ),
    ] {
        send(method, path, Some(body)).await;
    }
    let (name, permissions): (String, i64) =
        sqlx::query_as("select name, permissions from server_roles where id = $1")
            .bind(role)
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert_eq!(name, "Whole");
    let expected = [
        ServerPermission::CreateInvites,
        ServerPermission::ManageSoundboard,
        ServerPermission::BanMembers,
    ];
    assert_eq!(
        permissions,
        expected.iter().map(|held| 1 << *held as u8).sum::<i64>()
    );
}

/// A client of release 0.5.0 reads one value for the server. For an account that plays in
/// one workspace only, the value is stated in the calls of the others as well: there the
/// media server withholds the track, by which that client disables its soundboard, and the
/// play route refuses (ADR 0312).
#[tokio::test]
async fn a_client_of_release_0_5_0_in_a_workspace_that_does_not_give_it_is_withheld_the_track() {
    let scene = Scene::start().await;
    let (server, owner) = (&scene.server, &scene.owner);
    let elsewhere = other_workspace(server, owner).await;
    let there = server.voice(owner, elsewhere, "there").await;
    let cid = server
        .join_into(owner, "Cid", &[scene.workspace_id, elsewhere])
        .await;
    server
        .grant_workspace(owner, &cid, elsewhere, &[W::PlaySounds])
        .await;
    let account: Value = as_reader(server, &cid, Method::GET, "/api/v1/account", None, Some(29))
        .await
        .ok(StatusCode::OK);
    assert_eq!(account["server_permissions"], json!(["use_soundboard"]));
    plays_in(server, &cid, there.id, true).await;
    plays_in(server, &cid, scene.voice.id, false).await;
}

/// Bit 31 passes through each stored set of a workspace, as an allow and as a deny, with every
/// other bit set too.
#[tokio::test]
async fn every_stored_set_of_a_workspace_holds_the_last_bit() {
    let scene = Scene::start().await;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    let workspace = scene.workspace_id;
    let role = server.grant_workspace(owner, ann, workspace, W::ALL).await;
    let category = server.category(owner, workspace, "Rooms", 0).await;
    let whole = 4_294_967_295_i64;
    let stored: i64 = sqlx::query_scalar("select permissions from workspace_roles where id = $1")
        .bind(role)
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(stored, whole);
    let channel = format!("/api/v1/channels/{}/rules", scene.voice.id);
    let category = format!(
        "/api/v1/workspaces/{workspace}/categories/{}/rules",
        category.id
    );
    for (path, table) in [
        (format!("{channel}/roles/{role}"), "channel_overrides"),
        (
            format!("{channel}/people/{}", ann.account_id),
            "channel_person_overrides",
        ),
        (format!("{category}/roles/{role}"), "category_overrides"),
        (
            format!("{category}/people/{}", ann.account_id),
            "category_person_overrides",
        ),
    ] {
        for (allow, deny, expected) in [
            (W::ALL, &[] as &[W], (whole, 0)),
            (&[], &[W::PlaySounds], (0, PLAY_SOUNDS)),
        ] {
            let body = json!({ "allow": allow, "deny": deny });
            let answer: Value = server.put(owner, &path, &body).await.ok(StatusCode::OK);
            let held = |field: &str| answer[field].as_array().unwrap().len();
            assert_eq!(
                (held("allow"), held("deny")),
                (allow.len(), deny.len()),
                "{table}"
            );
            let sets: Vec<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "select allow, deny from {table}"
            )))
            .fetch_all(&server.db)
            .await
            .unwrap();
            assert!(sets.contains(&expected), "{table}: {sets:?}");
        }
    }
}
