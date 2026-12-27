//! The soundboard of the server (ADR 0524) and its permissions (ADR 0312).

use junto_protocol::audit::AuditPage;
use junto_protocol::error::ErrorCode;
use junto_protocol::roles::ServerRole;
use junto_protocol::soundboard::{self, MOST_SOUNDS, ServerSound};
use junto_protocol::{ServerPermission, ServerPermissions, WorkspacePermission};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::support::{Member, Reply, Scratch, TestServer};

pub struct Board {
    pub directory: Scratch,
    pub server: TestServer,
    pub owner: Member,
}

impl Board {
    pub async fn open() -> Self {
        Self::open_with(|_| {}).await
    }

    pub async fn open_with(configure: impl FnOnce(&mut junto_server::config::Config)) -> Self {
        let directory = Scratch::new();
        let root = directory.0.clone();
        let server = TestServer::start_with(move |config| {
            config.attachments_directory = Some(root);
            config.limits.recordings.reserve_bytes = 0;
            configure(config);
        })
        .await;
        let owner = server.owner().await;
        Self {
            directory,
            server,
            owner,
        }
    }

    pub async fn add(
        &self,
        member: &Member,
        name: &str,
        emoji: Option<&str>,
        bytes: Vec<u8>,
    ) -> Reply {
        let mut path = format!("/api/v1/server/sounds?name={}", encoded(name));
        if let Some(emoji) = emoji {
            path.push_str(&format!("&emoji={}", encoded(emoji)));
        }
        TestServer::reply(
            reqwest::Client::new()
                .post(format!("{}{path}", self.server.base))
                .bearer_auth(&member.token)
                .header("content-type", soundboard::MEDIA_TYPE)
                .body(bytes),
        )
        .await
    }

    pub async fn added(&self, member: &Member, name: &str, samples: usize) -> ServerSound {
        self.add(member, name, Some("🎺"), tone(samples))
            .await
            .ok(StatusCode::CREATED)
    }

    pub async fn download(&self, member: &Member, sound: &ServerSound) -> Reply {
        self.server
            .get(member, &format!("/api/v1/server/sounds/{}/file", sound.id))
            .await
    }
}

fn of(permissions: &[ServerPermission]) -> ServerPermissions {
    permissions.iter().copied().collect()
}

fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

pub fn tone(samples: usize) -> Vec<u8> {
    let samples: Vec<i16> = (0..samples)
        .map(|index| if index % 48 < 24 { 4_000 } else { -4_000 })
        .collect();
    soundboard::encode(&samples)
}

fn at_rate(rate: u32) -> Vec<u8> {
    let mut bytes = tone(4_410);
    bytes[24..28].copy_from_slice(&rate.to_le_bytes());
    bytes[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    bytes
}

fn mp3() -> Vec<u8> {
    let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
    for _ in 0..40 {
        bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
        bytes.extend_from_slice(&[0; 413]);
    }
    bytes
}

async fn names(server: &TestServer, member: &Member) -> Vec<String> {
    let sounds: Vec<ServerSound> = server
        .get(member, "/api/v1/server/sounds")
        .await
        .ok(StatusCode::OK);
    sounds.into_iter().map(|sound| sound.name).collect()
}

/// The names of the sounds, sorted: sounds added at one time of the test clock have no
/// order of addition among them. Two reads give the same order.
async fn sorted_names(server: &TestServer, member: &Member) -> Vec<String> {
    let listed = names(server, member).await;
    assert_eq!(names(server, member).await, listed);
    let mut sorted = listed;
    sorted.sort();
    sorted
}

async fn audit_actions(server: &TestServer, owner: &Member) -> Vec<&'static str> {
    let page: AuditPage = server
        .get(owner, "/api/v1/audit-log?limit=200")
        .await
        .ok(StatusCode::OK);
    page.entries
        .iter()
        .map(|entry| entry.event.action())
        .filter(|action| action.starts_with("server_sound"))
        .collect()
}

#[tokio::test]
async fn a_manager_adds_changes_and_removes_sounds_that_a_user_lists_and_downloads() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let manager = server.join(owner, "Manager").await;
    let user = server.join(owner, "User").await;
    let plain = server.join(owner, "Plain").await;
    server
        .grant_server(owner, &manager, &[ServerPermission::ManageSoundboard])
        .await;
    let workspace_id = server.default_workspace(owner).await.id;
    server
        .grant_workspace(
            owner,
            &user,
            workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;

    let bytes = tone(48_000);
    let sound: ServerSound = board
        .add(&manager, "  Fanfare ", Some("🎺"), bytes.clone())
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(sound.name, "Fanfare");
    assert_eq!(sound.emoji.as_deref(), Some("🎺"));
    assert_eq!(sound.duration_ms, 1_000);
    assert_eq!(sound.size as usize, bytes.len());
    assert_eq!(sound.sha256, junto_server::messages::uploads::hash(&bytes));
    assert!(board.directory.0.join(sound.id.to_string()).is_dir());

    // Files of another form, and names and emoji that the server does not take.
    for refused in [
        at_rate(44_100),
        mp3(),
        tone(soundboard::MOST_SAMPLES as usize + 1),
        Vec::new(),
    ] {
        board
            .add(&manager, "Other", None, refused)
            .await
            .error(ErrorCode::InvalidRequest);
    }
    let mut stereo = tone(4_800);
    stereo[22] = 2;
    board
        .add(&manager, "Other", None, stereo)
        .await
        .error(ErrorCode::InvalidRequest);
    for (name, emoji) in [("", None), ("a\nb", None), ("Other", Some("not one"))] {
        board
            .add(&manager, name, emoji, tone(10))
            .await
            .error(ErrorCode::InvalidRequest);
    }
    board
        .add(&manager, "FANFARE", None, tone(10))
        .await
        .error(ErrorCode::Conflict);
    // Who adds: `manage_soundboard` only.
    for member in [&user, &plain] {
        board
            .add(member, "Other", None, tone(10))
            .await
            .error(ErrorCode::Forbidden);
    }

    // Who reads: either permission.
    for member in [owner, &manager, &user] {
        assert_eq!(names(server, member).await, ["Fanfare"]);
    }
    let downloaded = board.download(&user, &sound).await;
    assert_eq!(downloaded.status, StatusCode::OK);
    assert_eq!(downloaded.bytes(), bytes.as_slice());
    assert_eq!(downloaded.header("content-type"), Some("audio/wav"));
    assert_eq!(
        junto_server::messages::uploads::hash(downloaded.bytes()),
        sound.sha256
    );
    server
        .get(&plain, "/api/v1/server/sounds")
        .await
        .error(ErrorCode::Forbidden);
    board
        .download(&plain, &sound)
        .await
        .error(ErrorCode::Forbidden);

    // A change from an outdated read is refused.
    let path = format!("/api/v1/server/sounds/{}", sound.id);
    let changed: ServerSound = server
        .patch(
            &manager,
            &path,
            &json!({ "name": "Trumpet", "replaces": { "name": "Fanfare", "emoji": "🎺" } }),
        )
        .await
        .ok(StatusCode::OK);
    assert_eq!(changed.name, "Trumpet");
    assert_eq!(changed.sha256, sound.sha256);
    server
        .patch(
            &manager,
            &path,
            &json!({ "emoji": null, "replaces": { "name": "Fanfare", "emoji": "🎺" } }),
        )
        .await
        .error(ErrorCode::Conflict);
    let cleared: ServerSound = server
        .patch(&manager, &path, &json!({ "emoji": null }))
        .await
        .ok(StatusCode::OK);
    assert_eq!(cleared.emoji, None);
    server
        .patch(&user, &path, &json!({ "name": "Mine" }))
        .await
        .error(ErrorCode::Forbidden);

    server
        .delete(&user, &path)
        .await
        .error(ErrorCode::Forbidden);
    server
        .delete(&manager, &path)
        .await
        .empty(StatusCode::NO_CONTENT);
    server
        .delete(&manager, &path)
        .await
        .error(ErrorCode::NotFound);
    assert!(names(server, &user).await.is_empty());
    board
        .download(&user, &sound)
        .await
        .error(ErrorCode::NotFound);
    // The name of a removed sound is free.
    board.added(&manager, "Fanfare", 10).await;

    assert_eq!(
        audit_actions(server, owner).await,
        [
            "server_sound_added",
            "server_sound_removed",
            "server_sound_changed",
            "server_sound_changed",
            "server_sound_added",
        ]
    );

    // The events reach the holders of `play_sounds`.
    let audiences: Vec<(String, Value)> =
        sqlx::query_as("select kind, audience from events where kind like 'server_sound_%'")
            .fetch_all(&server.db)
            .await
            .unwrap();
    assert_eq!(audiences.len(), 5);
    for (_, audience) in audiences {
        assert_eq!(audience, json!({ "to": "sound_players" }),);
    }
}

#[tokio::test]
async fn the_soundboard_holds_at_most_fifty_sounds_and_removed_files_leave_the_disk() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let mut sounds = Vec::new();
    for index in 0..MOST_SOUNDS {
        sounds.push(board.added(owner, &format!("Sound {index}"), 10).await);
    }
    board
        .add(owner, "One more", None, tone(10))
        .await
        .error(ErrorCode::LimitReached);
    let removed = &sounds[0];
    server
        .delete(owner, &format!("/api/v1/server/sounds/{}", removed.id))
        .await
        .empty(StatusCode::NO_CONTENT);
    board.added(owner, "One more", 10).await;

    let directory = board.directory.0.join(removed.id.to_string());
    assert!(directory.is_dir());
    server.clock.advance(time::Duration::minutes(2));
    junto_server::maintenance::run_once(&server.state)
        .await
        .unwrap();
    assert!(!directory.exists());
    assert_eq!(server.count("server_sounds").await, MOST_SOUNDS as i64);
}

#[tokio::test]
async fn a_member_without_the_permissions_has_no_soundboard_and_an_administrator_has_both() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let administrator = server.join(owner, "Administrator").await;
    server
        .grant_server(owner, &administrator, &[ServerPermission::Administrator])
        .await;
    let member = server.join(owner, "Member").await;
    let sound = board.added(&administrator, "Bell", 480).await;
    assert_eq!(names(server, &administrator).await, ["Bell"]);
    server
        .get(&member, "/api/v1/server/sounds")
        .await
        .error(ErrorCode::Forbidden);
    board
        .download(&member, &sound)
        .await
        .error(ErrorCode::Forbidden);

    // No role holds the two permissions on a new server.
    let roles: Vec<ServerRole> = server
        .get(owner, "/api/v1/server-roles")
        .await
        .ok(StatusCode::OK);
    let soundboard = of(&[
        ServerPermission::UseSoundboard,
        ServerPermission::ManageSoundboard,
    ]);
    for role in roles {
        assert_eq!(
            role.permissions
                .iter()
                .copied()
                .collect::<ServerPermissions>()
                .intersection(soundboard),
            ServerPermissions::EMPTY
        );
    }
}

fn directories(board: &Board) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&board.directory.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn stored_ids(server: &TestServer) -> Vec<String> {
    sqlx::query_scalar("select id::text from server_sounds order by id")
        .fetch_all(&server.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_sound_whose_time_limit_ends_before_its_commit_keeps_its_file_and_is_unavailable() {
    use crate::support::drive_until;

    let board = Board::open_with(|config| {
        config.limits.request_timeout = time::Duration::seconds(1);
    })
    .await;
    let (server, owner) = (&board.server, &board.owner);
    // The first transaction reads the access; the second would write the row.
    server.gate().arm(1);
    let mut adding = Box::pin(board.add(owner, "Bell", None, tone(480)));
    drive_until(&mut adding, server.gate().arrived()).await;
    adding.await.error(ErrorCode::Unavailable);
    server.gate().release();
    assert!(stored_ids(server).await.is_empty());
    assert_eq!(directories(&board).len(), 1);
}

#[tokio::test]
async fn a_sound_whose_commit_postgresql_refuses_keeps_its_directory_until_unnamed_files() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    // The trigger is deferred to the commit; a step of a sequence is not rolled back, so it
    // counts the commits that reached the trigger.
    for statement in [
        "create sequence refused_commits",
        "create function refuse_commit() returns trigger language plpgsql as $$
         begin
             perform nextval('refused_commits');
             raise exception 'refused at commit' using errcode = 'query_canceled';
         end $$",
        "create constraint trigger refuse_commit after insert on server_sounds
         deferrable initially deferred for each row execute function refuse_commit()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
    // A cancelled statement after the possible-change mark answers `unavailable`.
    board
        .add(owner, "Bell", None, tone(480))
        .await
        .error(ErrorCode::Unavailable);
    let (last, called): (i64, bool) =
        sqlx::query_as("select last_value, is_called from refused_commits")
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert_eq!((last, called), (1, true));
    assert!(stored_ids(server).await.is_empty());
    let kept = directories(&board);
    assert_eq!(kept.len(), 1, "{kept:?}");
    // The function of `junto-server unnamed-files --remove`, at a time after which it takes
    // the directory.
    let roots = junto_server::backup::Roots {
        attachments: Some(board.directory.0.clone()),
        recordings: None,
        recordings_elsewhere: false,
        exports: None,
    };
    let later = time::OffsetDateTime::now_utc()
        + junto_server::backup::UNNAMED_AGE
        + time::Duration::hours(1);
    let mut lines = Vec::new();
    junto_server::backup::unnamed(
        &server.database_with(|_| {}).await,
        later,
        &roots,
        true,
        |line| lines.push(line.to_string()),
    )
    .await
    .unwrap();
    assert_eq!(lines, [format!("removed attachments/{}", kept[0])]);
    assert!(directories(&board).is_empty(), "{:?}", directories(&board));
}

#[tokio::test]
async fn a_name_that_only_the_index_of_names_refuses_is_a_conflict() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    // PostgreSQL lowers some names otherwise than Rust: under a libc locale "ΟΣ" becomes "οσ",
    // not "ος". An index that also folds "ς" to "σ" gives that difference under every locale.
    for statement in [
        "drop index server_sounds_name",
        "create unique index server_sounds_name on server_sounds
         (lower(translate(name, 'ς', 'σ'))) where removed_at is null",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
    board.added(owner, "οσ", 480).await;
    board
        .add(owner, "ος", None, tone(480))
        .await
        .error(ErrorCode::Conflict);
    let drum = board.added(owner, "Drum", 480).await;
    server
        .patch(
            owner,
            &format!("/api/v1/server/sounds/{}", drum.id),
            &json!({ "name": "ος" }),
        )
        .await
        .error(ErrorCode::Conflict);
    assert_eq!(sorted_names(server, owner).await, ["Drum", "οσ"]);
    assert_eq!(directories(&board), stored_ids(server).await);
}

#[tokio::test]
async fn a_sound_refused_inside_its_transaction_leaves_no_directory() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    board.added(owner, "Drum", 480).await;
    board
        .add(owner, "drum", None, tone(480))
        .await
        .error(ErrorCode::Conflict);
    assert_eq!(directories(&board), stored_ids(server).await);
}

#[tokio::test]
async fn the_body_of_an_added_sound_is_bounded_by_the_largest_sound() {
    let board = Board::open().await;
    let owner = &board.owner;
    let largest = tone(soundboard::MOST_SAMPLES as usize);
    assert_eq!(largest.len(), soundboard::LARGEST_FILE_BYTES);
    let mut larger = largest.clone();
    larger.push(0);
    let refused = board.add(owner, "Larger", None, larger).await;
    refused.error(ErrorCode::InvalidRequest);
    assert!(
        refused.text().contains(&format!(
            "the request body is larger than {} bytes",
            soundboard::LARGEST_FILE_BYTES
        )),
        "{}",
        refused.text()
    );
    // A body above the bound of every request gets the answer of that bound.
    let refused = board
        .add(owner, "Huge", None, vec![0; 3 * 1024 * 1024])
        .await;
    refused.error(ErrorCode::InvalidRequest);
    assert!(
        refused.text().contains(&format!(
            "the request body is larger than {} bytes",
            2 * 1024 * 1024
        )),
        "{}",
        refused.text()
    );
    let sound = board
        .added(owner, "Largest", soundboard::MOST_SAMPLES as usize)
        .await;
    assert_eq!(sound.size as usize, soundboard::LARGEST_FILE_BYTES);
    assert_eq!(sound.duration_ms, 10_000);
}

#[tokio::test]
async fn a_name_with_a_control_character_is_refused_when_added_and_when_changed() {
    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let sound = board.added(owner, "Bell", 480).await;
    let path = format!("/api/v1/server/sounds/{}", sound.id);
    for control in ['\u{0}', '\u{b}', '\u{c}'] {
        let name = format!("Be{control}ll");
        board
            .add(owner, &name, None, tone(480))
            .await
            .error(ErrorCode::InvalidRequest);
        server
            .patch(owner, &path, &json!({ "name": name }))
            .await
            .error(ErrorCode::InvalidRequest);
    }
    assert_eq!(names(server, owner).await, ["Bell"]);
    assert_eq!(directories(&board), stored_ids(server).await);
}

#[tokio::test]
async fn the_sound_events_reach_the_streams_of_the_holders_of_play_sounds() {
    use junto_protocol::events::{Event, Level};

    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let user = server.join(owner, "User").await;
    let manager = server.join(owner, "Manager").await;
    let plain = server.join(owner, "Plain").await;
    let workspace_id = server.default_workspace(owner).await.id;
    server
        .grant_workspace(
            owner,
            &user,
            workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    server
        .grant_server(owner, &manager, &[ServerPermission::ManageSoundboard])
        .await;
    let mut streams = Vec::new();
    for member in [&user, &manager, &plain] {
        streams.push(server.subscribed(member, Level::Full).await);
    }

    let sound = board.added(&manager, "Bell", 480).await;
    let path = format!("/api/v1/server/sounds/{}", sound.id);
    let changed: ServerSound = server
        .patch(&manager, &path, &json!({ "name": "Gong" }))
        .await
        .ok(StatusCode::OK);
    server
        .delete(&manager, &path)
        .await
        .empty(StatusCode::NO_CONTENT);

    let sounds = |events: Vec<(u64, Event)>| -> Vec<Event> {
        events
            .into_iter()
            .map(|(_, event)| event)
            .filter(|event| event.name().starts_with("server_sound"))
            .collect()
    };
    let mut received = Vec::new();
    for (member, stream) in [&user, &manager, &plain].into_iter().zip(&mut streams) {
        received.push(sounds(server.traffic(member, stream).await));
    }
    assert_eq!(
        received[0],
        [
            Event::ServerSoundAdded {
                sound: sound.clone()
            },
            Event::ServerSoundChanged { sound: changed },
            Event::ServerSoundRemoved { sound_id: sound.id },
        ]
    );
    assert!(received[1].is_empty(), "{:?}", received[1]);
    assert!(received[2].is_empty(), "{:?}", received[2]);
}

#[tokio::test]
async fn overlapping_adds_and_changes_to_one_name_give_one_sound_and_a_conflict() {
    use crate::support::drive_until;

    let board = Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    for (first, second) in [("Bell", "Bell"), ("Gong", "GONG")] {
        // The first add is held before its commit, after its read of the access; the second
        // read the soundboard before that commit and waits for its lock.
        server.gate().arm(1);
        let mut adding = Box::pin(board.add(owner, first, None, tone(480)));
        drive_until(&mut adding, server.gate().arrived()).await;
        let mut other = Box::pin(board.add(owner, second, None, tone(480)));
        drive_until(&mut other, server.until_blocked()).await;
        server.gate().release();
        adding.await.ok::<ServerSound>(StatusCode::CREATED);
        other.await.error(ErrorCode::Conflict);
    }
    assert_eq!(sorted_names(server, owner).await, ["Bell", "Gong"]);
    assert_eq!(directories(&board), stored_ids(server).await);

    let drum = board.added(owner, "Drum", 480).await;
    let horn = board.added(owner, "Horn", 480).await;
    let (drum_path, horn_path) = (
        format!("/api/v1/server/sounds/{}", drum.id),
        format!("/api/v1/server/sounds/{}", horn.id),
    );
    let (upper, lower) = (json!({ "name": "Cymbal" }), json!({ "name": "cymbal" }));
    server.gate().arm(0);
    let mut renaming = Box::pin(server.patch(owner, &drum_path, &upper));
    drive_until(&mut renaming, server.gate().arrived()).await;
    let mut other = Box::pin(server.patch(owner, &horn_path, &lower));
    drive_until(&mut other, server.until_blocked()).await;
    server.gate().release();
    renaming.await.ok::<ServerSound>(StatusCode::OK);
    other.await.error(ErrorCode::Conflict);
    assert_eq!(
        sorted_names(server, owner).await,
        ["Bell", "Cymbal", "Gong", "Horn"]
    );
}

/// An add of a sound through `server` with `token`, or without a session when it is `None`.
async fn add_through(server: &TestServer, token: Option<&str>) -> Reply {
    let mut request = reqwest::Client::new()
        .post(format!("{}/api/v1/server/sounds?name=Bell", server.base))
        .header("content-type", soundboard::MEDIA_TYPE)
        .body(tone(480));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    TestServer::reply(request).await
}

/// After a COMMIT that PostgreSQL refuses with a serialization failure, the add runs again;
/// an attempt that then cannot begin its transaction did not reach its commit, so the
/// directory of the sound is deleted at once (ADR 0524).
#[tokio::test]
async fn a_retry_of_an_add_that_cannot_begin_deletes_the_directory_of_the_sound() {
    use crate::postgres_proxy::{Cut, PostgresProxy, Stop};
    use crate::support::drive_until;

    let board = Board::open().await;
    for statement in [
        "create sequence refused_commits",
        "create function refuse_commit() returns trigger language plpgsql as $$
         begin
             perform nextval('refused_commits');
             raise exception 'refused at commit' using errcode = 'serialization_failure';
         end $$",
        "create constraint trigger refuse_commit after insert on server_sounds
         deferrable initially deferred for each row execute function refuse_commit()",
    ] {
        sqlx::query(statement)
            .execute(&board.server.db)
            .await
            .unwrap();
    }
    let proxy = PostgresProxy::start(board.server.database_options()).await;
    let server = board.server.through(&proxy).await;
    // The first transaction reads the access; the second writes the row.
    server.gate().arm(1);
    let mut adding = Box::pin(add_through(&server, Some(&board.owner.token)));
    drive_until(&mut adding, server.gate().arrived()).await;
    let struck = proxy.arm(Stop::at(
        "begin isolation level serializable read write",
        Cut::Before,
    ));
    server.gate().release();
    let reply = adding.await;
    struck.wait().await;
    assert!(!reply.status.is_success(), "{}", reply.text());
    let (last, called): (i64, bool) =
        sqlx::query_as("select last_value, is_called from refused_commits")
            .fetch_one(&board.server.db)
            .await
            .unwrap();
    assert_eq!((last, called), (1, true));
    assert!(stored_ids(&board.server).await.is_empty());
    assert!(directories(&board).is_empty(), "{:?}", directories(&board));
}

/// The bound of the body of an added sound is not on the list: a list request with a larger
/// body reaches the list, which refuses a request without a session.
#[tokio::test]
async fn the_list_of_sounds_has_no_bound_of_the_body() {
    use tower::ServiceExt;

    let board = Board::open().await;
    let (_, _, routes) = junto_server::routes::sounds::listed_and_added();
    let router = axum::Router::new()
        .route("/api/v1/server/sounds", routes)
        .with_state(board.server.state.clone());
    let body = vec![0_u8; soundboard::LARGEST_FILE_BYTES + 1];
    for (method, expected) in [
        (axum::http::Method::GET, StatusCode::UNAUTHORIZED),
        (axum::http::Method::POST, StatusCode::BAD_REQUEST),
    ] {
        let request = axum::http::Request::builder()
            .method(method.clone())
            .uri("/api/v1/server/sounds")
            .body(axum::body::Body::from(body.clone()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected, "{method}");
    }
}

/// An add of a sound without a session, or with a token that names none, of the form of a
/// session token or not, creates no directory.
#[tokio::test]
async fn an_add_without_a_session_creates_no_directory() {
    let board = Board::open().await;
    let owner = &board.owner.token;
    let last = if owner.ends_with('A') { "B" } else { "A" };
    let unknown_session = format!("{}{last}", &owner[..owner.len() - 1]);
    for token in [
        None,
        Some("bogus-token-of-no-session"),
        Some(unknown_session.as_str()),
    ] {
        let reply = add_through(&board.server, token).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.text());
        assert!(directories(&board).is_empty(), "{:?}", directories(&board));
    }
    assert!(stored_ids(&board.server).await.is_empty());
}
