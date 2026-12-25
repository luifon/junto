//! ADR 0005: the server does not migrate its database while a recording runs.

use junto_protocol::recording::RecordingState;
use junto_server::bootstrap::{self, StartError};

use crate::recordings_support::Studio;

#[tokio::test]
async fn the_host_command_tells_whether_a_recording_runs() {
    let studio = Studio::open().await;
    let server = &studio.scene.server;
    let free = server.host_command(&["check-upgrade"]).await;
    assert!(free.success, "{}", free.stderr);
    assert!(free.stdout.contains("No recording runs"), "{}", free.stdout);

    let started = studio.record().await;
    let busy = server.host_command(&["check-upgrade"]).await;
    assert_eq!(busy.code, Some(3), "{}", busy.stderr);
    assert!(busy.stdout.contains("1 recording(s)"), "{}", busy.stdout);

    // A recording whose files are processed does not run.
    let stopped = studio.stop(started.id).await;
    assert_eq!(stopped.recording.state, RecordingState::Processing);
    assert!(server.host_command(&["check-upgrade"]).await.success);
}

#[tokio::test]
async fn the_server_does_not_migrate_while_a_recording_runs() {
    let studio = Studio::open().await;
    let server = &studio.scene.server;
    let database = server.database_with(|_| {}).await;
    let now = server.clock.now();
    let migrations = || async {
        sqlx::query_scalar::<_, i64>("select count(*) from _sqlx_migrations")
            .fetch_one(&server.db)
            .await
            .unwrap()
    };

    // A server of the same version starts during a recording: no migration waits.
    let started = studio.record().await;
    assert!(
        bootstrap::start(
            &database,
            "Acme",
            &junto_server::config::Limits::default(),
            now
        )
        .await
        .is_ok()
    );

    let future = later_version(&["create table recording_guard_probe (id bigint)"]).await;
    let applied = migrations().await;
    let refused = bootstrap::migrate(&database, &future).await;
    assert!(matches!(refused, Err(StartError::RecordingRuns)));
    assert_eq!(migrations().await, applied);
    let message = StartError::RecordingRuns.to_string();
    assert!(message.contains("No migration runs while a recording runs"));

    let stopped = studio.stop(started.id).await;
    assert_eq!(stopped.recording.state, RecordingState::Processing);
    bootstrap::migrate(&database, &future).await.unwrap();
    assert_eq!(migrations().await, applied + 1);
    let applied: bool =
        sqlx::query_scalar("select to_regclass('recording_guard_probe') is not null")
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert!(applied);
}

/// A server with a recorder checks at its start that the programs that read the files of
/// recordings run, so that a missing program is no failure of a recording later.
#[tokio::test]
async fn a_server_with_a_recorder_does_not_start_without_ffmpeg() {
    use junto_server::config::{MediaSecret, MediaSettings};

    let server = crate::support::TestServer::start().await;
    let mut config = crate::support::test_config();
    config.media = Some(MediaSettings {
        api_url: "http://127.0.0.1:9".to_owned(),
        client_url: "ws://127.0.0.1:9".to_owned(),
        api_key: "key".to_owned(),
        api_secret: MediaSecret::new("media-server-secret".to_owned()),
        request_timeout: time::Duration::seconds(1),
    });
    let mut recorder = crate::support::recorder_settings();
    recorder.ffprobe = "/nonexistent/ffprobe".into();
    config.recorder = Some(recorder);
    let database = server.database_with(|_| {}).await;
    let clock = server.clock.clone();
    let refused = junto_server::prepare(database, config.clone(), clock.clone()).await;
    let Err(StartError::MediaTools(reason)) = refused else {
        panic!("the server started without ffprobe");
    };
    assert!(reason.contains("/nonexistent/ffprobe"), "{reason}");

    config.recorder = Some(crate::support::recorder_settings());
    let database = server.database_with(|_| {}).await;
    assert!(junto_server::prepare(database, config, clock).await.is_ok());
}

/// The table of the rules of single members in a workspace as migrations 42 and 43 left it.
pub(crate) const WORKSPACE_PERSON_RULES: &str = "create table workspace_person_overrides (
    workspace_id uuid not null references workspaces(id) on delete cascade,
    account_id uuid not null references accounts(id) on delete cascade,
    allow bigint not null check (allow between 0 and 2147483647),
    deny bigint not null check (deny between 0 and 2147483647),
    primary key (workspace_id, account_id),
    check (allow & deny = 0),
    check (allow | deny <> 0)
)";

/// The newest migration of the last release (0.2.1).
const RELEASED_SCHEMA: i64 = 58;

/// Migration 70 undone on a database without `play_sounds`: the server permission
/// `use_soundboard`, bit 6, is stored again.
pub(crate) const PLAY_SOUNDS_UNDO: &str = "alter table server_roles \
         drop constraint server_roles_no_use_soundboard; \
     alter table server_person_overrides \
         drop constraint server_person_overrides_no_use_soundboard; \
     alter table workspace_roles \
         drop constraint workspace_roles_permissions_check, \
         add constraint workspace_roles_permissions_check \
             check (permissions between 0 and 2147483647); \
     do $$ declare rules text; begin \
         foreach rules in array array['channel_overrides', 'category_overrides', \
             'channel_person_overrides', 'category_person_overrides'] loop \
             execute format('alter table %1$I drop constraint %1$s_allow_check, \
                 drop constraint %1$s_deny_check, \
                 add constraint %1$s_allow_check check (allow between 0 and 2147483647), \
                 add constraint %1$s_deny_check check (deny between 0 and 2147483647)', rules); \
         end loop; end $$";

/// Migrations 70 to 67 undone, the newest first.
const SOUNDBOARD_UNDO: [&str; 4] = [
    PLAY_SOUNDS_UNDO,
    // 69: the sounds that members of calls play.
    "drop table call_sound_plays",
    // 68: the sounds of the soundboard of the server.
    "drop table server_sounds",
    // 67: the server permissions of the soundboard, bits 6 and 7.
    "alter table server_roles drop constraint server_roles_permissions_check; \
     alter table server_roles add constraint server_roles_permissions_check \
         check (permissions between 0 and 63); \
     alter table server_person_overrides \
         drop constraint server_person_overrides_allow_check, \
         drop constraint server_person_overrides_deny_check, \
         add constraint server_person_overrides_allow_check check (allow between 0 and 63), \
         add constraint server_person_overrides_deny_check check (deny between 0 and 63)",
];

/// The migration that widens the checks of the server permissions keeps every stored mask, and
/// the permission to manage the soundboard works on the upgraded database (ADR 0312).
#[tokio::test]
async fn the_upgrade_to_the_soundboard_keeps_the_stored_permission_masks() {
    use junto_protocol::ServerPermission;
    use junto_protocol::error::ErrorCode;
    use junto_protocol::roles::ServerRole;
    use junto_protocol::soundboard::ServerSound;
    use reqwest::StatusCode;
    use serde_json::json;

    let board = crate::soundboard::Board::open().await;
    let (server, owner) = (&board.server, &board.owner);
    let member = server.join(owner, "Member").await;
    let other = server.join(owner, "Other").await;
    let role = server
        .grant_server(owner, &member, &[ServerPermission::CreateInvites])
        .await;
    for statement in SOUNDBOARD_UNDO {
        sqlx::raw_sql(statement).execute(&server.db).await.unwrap();
    }
    sqlx::query("delete from _sqlx_migrations where version >= 67")
        .execute(&server.db)
        .await
        .unwrap();
    // create_invites, approve_join_requests and view_server_audit_log; a rule that allows
    // create_workspace and ban_members and denies create_invites.
    let (role_bits, allow_bits, deny_bits) = (0b10_1100_i64, 0b01_0010_i64, 0b00_0100_i64);
    sqlx::query("update server_roles set permissions = $2 where id = $1")
        .bind(role)
        .bind(role_bits)
        .execute(&server.db)
        .await
        .unwrap();
    sqlx::query(
        "insert into server_person_overrides (account_id, allow, deny) values ($1, $2, $3)",
    )
    .bind(member.account_id)
    .bind(allow_bits)
    .bind(deny_bits)
    .execute(&server.db)
    .await
    .unwrap();
    let wider = sqlx::query("update server_roles set permissions = 64 where id = $1")
        .bind(role)
        .execute(&server.db)
        .await;
    assert!(wider.is_err(), "the schema before migration 67 holds bit 6");
    let masks = || async {
        let role_bits: i64 =
            sqlx::query_scalar("select permissions from server_roles where id = $1")
                .bind(role)
                .fetch_one(&server.db)
                .await
                .unwrap();
        let (allow, deny): (i64, i64) =
            sqlx::query_as("select allow, deny from server_person_overrides where account_id = $1")
                .bind(member.account_id)
                .fetch_one(&server.db)
                .await
                .unwrap();
        (role_bits, allow, deny)
    };

    migrate_as_a_start(server, &bootstrap::MIGRATIONS)
        .await
        .unwrap();
    assert_eq!(masks().await, (role_bits, allow_bits, deny_bits));

    let updated: ServerRole = server
        .patch(
            owner,
            &format!("/api/v1/server-roles/{role}"),
            &json!({ "permissions": [
                "create_invites", "approve_join_requests", "view_server_audit_log",
                "manage_soundboard",
            ] }),
        )
        .await
        .ok(StatusCode::OK);
    assert!(
        updated
            .permissions
            .contains(&ServerPermission::ManageSoundboard)
    );
    server
        .put(
            owner,
            &format!("/api/v1/accounts/{}/server-permissions", member.account_id),
            &json!({ "allow": ["create_workspace", "ban_members", "manage_soundboard"],
                     "deny": ["create_invites"] }),
        )
        .await
        .ok::<serde_json::Value>(StatusCode::OK);
    assert_eq!(
        masks().await,
        (role_bits | 1 << 7, allow_bits | 1 << 7, deny_bits)
    );

    let sound: ServerSound = board
        .add(&member, "Bell", None, crate::soundboard::tone(480))
        .await
        .ok(StatusCode::CREATED);
    let listed: Vec<ServerSound> = server
        .get(&member, "/api/v1/server/sounds")
        .await
        .ok(StatusCode::OK);
    assert_eq!(listed, [sound]);
    server
        .get(&other, "/api/v1/server/sounds")
        .await
        .error(ErrorCode::Forbidden);
    board
        .add(&other, "Gong", None, crate::soundboard::tone(480))
        .await
        .error(ErrorCode::Forbidden);
}

/// The migrations after the last release are undone, the newest first, with their
/// bookkeeping: the database of `server` then has the schema of the last release, and a start
/// applies every newer migration in order.
pub(crate) async fn forget_the_migrations_after_the_release(
    server: &crate::support::TestServer,
) -> i64 {
    let undo = [
        // 65: a group may have no name.
        "alter table conversations drop constraint conversation_kind; \
         alter table conversations add constraint conversation_kind check ( \
             (name is null and low_account_id is not null and high_account_id is not null) \
             or (name is not null and char_length(name) between 1 and 80 \
                 and low_account_id is null and high_account_id is null))",
        // 64: the comment of a forward, which the search vector of a message reads.
        "drop index messages_search; \
         alter table messages drop column search_vector; \
         alter table messages drop column comment; \
         alter table messages add column search_vector tsvector generated always as \
             (to_tsvector('simple', coalesce(message_search_text(document), ''))) stored; \
         create index messages_search on messages using gin(search_vector)",
        // 63: the missing sound and the joined job of a recording segment.
        "alter table recording_segments drop column job_joined, \
         drop column missing_sound_from, drop column missing_sound_until",
        // 62: the default language of the recordings of the server.
        "alter table server_state drop column recording_language",
        // 61: the relays of the link of a new device.
        "drop table device_link_relays",
        // 60: the status text of an account.
        "drop index accounts_status_text_until; \
         alter table accounts drop constraint accounts_status_text_shape, \
         drop column status_text, drop column status_text_until",
        // 59: the rules of single members in a workspace, which it removed (ADR 0301).
        WORKSPACE_PERSON_RULES,
    ];
    for statement in SOUNDBOARD_UNDO.into_iter().chain(undo) {
        sqlx::raw_sql(statement).execute(&server.db).await.unwrap();
    }
    sqlx::query("delete from _sqlx_migrations where version > $1")
        .bind(RELEASED_SCHEMA)
        .execute(&server.db)
        .await
        .unwrap();
    let version: i64 = sqlx::query_scalar("select max(version) from _sqlx_migrations")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(version, RELEASED_SCHEMA);
    version
}

/// ADR 0018: before a migration, the server copies its database on the same PostgreSQL
/// server, and it keeps one copy.
#[tokio::test]
async fn the_server_copies_the_database_before_a_migration() {
    use junto_server::bootstrap::{
        MigrationCopied, MigrationCopy, copy_before_migration, copy_name,
    };
    use sqlx::{ConnectOptions, Connection};

    let mut server = crate::support::TestServer::start().await;
    server.owner().await;
    let options = options_of(&server);
    let name = name_of(&server).await;
    let copies = || databases_from(format!("{name}_before_"));

    // A database of the current version is not copied.
    let current = copy_before_migration(&options, MigrationCopy::Database).await;
    assert_eq!(current.unwrap(), MigrationCopied::Nothing);

    let version = forget_the_migrations_after_the_release(&server).await;
    let off = copy_before_migration(&options, MigrationCopy::None).await;
    assert_eq!(off.unwrap(), MigrationCopied::Nothing);
    // The server of the test is connected to the database: PostgreSQL makes no copy, and
    // the error says what the copy needs.
    let refused = copy_before_migration(&options, MigrationCopy::Database).await;
    let Err(StartError::MigrationCopy(reason)) = &refused else {
        panic!("{refused:?}");
    };
    assert!(reason.contains("accessed by other users"), "{reason}");
    let message = refused.unwrap_err().to_string();
    assert!(
        message.contains("no other program is connected"),
        "{message}"
    );
    assert!(message.contains("JUNTO_MIGRATION_COPY=none"), "{message}");
    assert!(copies().await.is_empty());

    server.stop().await;
    server.state.database.close().await;
    let expected = copy_name(&name, version);
    let made = copy_before_migration(&options, MigrationCopy::Database).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(expected.clone()));
    assert_eq!(copies().await, std::slice::from_ref(&expected));
    // The migration has not run: a second start keeps the copy and makes no other one.
    let kept = copy_before_migration(&options, MigrationCopy::Database).await;
    let unfinished = MigrationCopied::Unfinished(Some(expected.clone()));
    assert_eq!(kept.unwrap(), unfinished);
    assert_eq!(copies().await, std::slice::from_ref(&expected));
    let mut copy = options.clone().database(&expected).connect().await.unwrap();
    let (owners, migrations): (i64, i64) = sqlx::query_as(
        "select (select count(*) from server_state where owner_account_id is not null),
                (select max(version) from _sqlx_migrations)",
    )
    .fetch_one(&mut copy)
    .await
    .unwrap();
    assert_eq!((owners, migrations), (1, version));
    copy.close().await.unwrap();

    // The next copy deletes neither a database with another name that starts in the same
    // way, nor the copy that the server of that database made.
    let foreign = format!("{name}_before_x");
    let long = format!("{name}_before_a_long_name");
    for database in [&foreign, &long] {
        maintain(&[format!("create database {database} template {name}")]).await;
    }
    let foreign_options = options.clone().database(&foreign);
    let foreign_copy = copy_name(&foreign, version);
    let made = copy_before_migration(&foreign_options, MigrationCopy::Database).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(foreign_copy.clone()));
    copy_before_migration(&options, MigrationCopy::Database)
        .await
        .unwrap();
    assert_eq!(
        copies().await,
        [
            expected.clone(),
            long.clone(),
            foreign.clone(),
            foreign_copy.clone()
        ]
    );
    // PostgreSQL would cut the name of the copy of a database with a long name: no copy
    // is made, and the server does not start.
    let long_options = options.clone().database(&long);
    let refused = copy_before_migration(&long_options, MigrationCopy::Database).await;
    let Err(StartError::MigrationCopy(reason)) = &refused else {
        panic!("{refused:?}");
    };
    assert!(reason.contains("longer than"), "{reason}");
    assert_eq!(copies().await.len(), 4);

    delete_databases(&[expected, foreign, foreign_copy, long]).await;
}

fn options_of(server: &crate::support::TestServer) -> sqlx::postgres::PgConnectOptions {
    std::str::FromStr::from_str(&server.database_url()).unwrap()
}

async fn name_of(server: &crate::support::TestServer) -> String {
    sqlx::query_scalar("select current_database()::text")
        .fetch_one(&server.db)
        .await
        .unwrap()
}

/// Runs statements on the database server, outside the database of a test.
async fn maintain(statements: &[String]) {
    let admin = std::str::FromStr::from_str(&crate::support::unused_database_url()).unwrap();
    maintain_on(admin, statements).await.unwrap();
}

async fn maintain_on(
    admin: sqlx::postgres::PgConnectOptions,
    statements: &[String],
) -> Result<(), sqlx::Error> {
    use sqlx::{ConnectOptions, Connection};
    let mut connection = admin.connect().await?;
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
            .execute(&mut connection)
            .await?;
    }
    connection.close().await
}

/// The databases whose names start with `prefix`, each with its comment, in the order of
/// their names.
async fn commented_from(prefix: String) -> Vec<(String, Option<String>)> {
    use sqlx::{ConnectOptions, Connection};

    let admin: sqlx::postgres::PgConnectOptions =
        std::str::FromStr::from_str(&crate::support::unused_database_url()).unwrap();
    let mut connection = admin.connect().await.unwrap();
    let found = sqlx::query_as(
        "select datname::text, shobj_description(d.oid, 'pg_database') from pg_database d
         where starts_with(datname::text, $1) order by datname::text collate \"C\"",
    )
    .bind(prefix)
    .fetch_all(&mut connection)
    .await
    .unwrap();
    connection.close().await.unwrap();
    found
}

async fn databases_from(prefix: String) -> Vec<String> {
    let found = commented_from(prefix).await;
    found.into_iter().map(|(name, _)| name).collect()
}

async fn delete_databases(names: &[String]) {
    let statements: Vec<String> = names
        .iter()
        .map(|name| format!("drop database {name}"))
        .collect();
    maintain(&statements).await;
}

/// The migrations of a version of the server that follows this one: the migrations of this
/// version, and `further` ones after them, each with its SQL text.
async fn later_version(further: &[&str]) -> sqlx::migrate::Migrator {
    let directory = std::env::temp_dir().join(format!("junto-migration-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    let own = crate::support::package_directory().join("migrations");
    for entry in std::fs::read_dir(own).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), directory.join(entry.file_name())).unwrap();
    }
    for (index, sql) in further.iter().enumerate() {
        let version = LATER + i64::try_from(index).unwrap();
        std::fs::write(directory.join(format!("{version}_later.sql")), sql).unwrap();
    }
    let migrator = sqlx::migrate::Migrator::new(directory.clone()).await;
    std::fs::remove_dir_all(&directory).unwrap();
    migrator.unwrap()
}

/// The first migration of [`later_version`].
const LATER: i64 = 99_990_001;

/// Applies `migrations` as a start of the server does, on a connection that is closed
/// afterwards.
pub(crate) async fn migrate_as_a_start(
    server: &crate::support::TestServer,
    migrations: &sqlx::migrate::Migrator,
) -> Result<(), StartError> {
    let database = server.database_with(|_| {}).await;
    let migrated = bootstrap::migrate(&database, migrations).await;
    database.close().await;
    migrated
}

async fn newest_migration_of(options: &sqlx::postgres::PgConnectOptions) -> i64 {
    use sqlx::{ConnectOptions, Connection};

    let mut connection = options.connect().await.unwrap();
    let newest = sqlx::query_scalar("select max(version) from _sqlx_migrations")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    newest
}

/// The comment of a copy of the database `name`. The scripts of a deployment find a copy
/// by this text.
fn comment_of_a_copy(name: &str) -> Option<String> {
    Some(format!(
        "junto: copy of the database {name} before a migration"
    ))
}

/// The comment of the database `name`.
async fn comment_of(name: &str) -> Option<String> {
    let mut found = commented_from(name.to_owned()).await;
    found.retain(|(database, _)| database == name);
    assert_eq!(found.len(), 1, "{name}");
    found.remove(0).1
}

/// The line in the comment of a database while its upgrade has not applied every
/// migration, with the copy `copy` from before the upgrade.
fn unfinished_line(copy: &str) -> String {
    format!(
        "junto: an upgrade of this database has not finished. {copy} is the copy from before \
         the upgrade"
    )
}

/// ADR 0018: the copy of the state before an upgrade stays until a start has applied every
/// migration. A start after a migration that failed makes no copy of the database that is
/// migrated in part.
#[tokio::test]
async fn the_copy_before_an_upgrade_stays_until_a_start_has_applied_every_migration() {
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before, copy_name};

    const FIRST: &str = "create table later_first ()";
    let mut server = crate::support::TestServer::start().await;
    server.owner().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;
    let copies = || commented_from(format!("{name}_before_"));
    // The comment that the database had stays below the line of the server.
    maintain(&[format!("comment on database {name} is 'of the operator'")]).await;

    // The next version has two migrations. The first is applied and the second fails.
    let failing = later_version(&[FIRST, "select 1 / 0"]).await;
    let before = copy_name(&name, newest);
    let made = copy_before(&options, MigrationCopy::Database, &failing).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(before.clone()));
    let unfinished = Some(format!("{}\nof the operator", unfinished_line(&before)));
    assert_eq!(comment_of(&name).await, unfinished);
    let failed = migrate_as_a_start(&server, &failing).await;
    assert!(
        matches!(failed, Err(StartError::Migration(_))),
        "{failed:?}"
    );
    assert_eq!(newest_migration_of(&options).await, LATER);

    // The next start finds that the upgrade did not finish: it keeps the copy, which holds
    // the schema of the version before, and copies nothing.
    let kept = copy_before(&options, MigrationCopy::Database, &failing).await;
    let same = MigrationCopied::Unfinished(Some(before.clone()));
    assert_eq!(kept.unwrap(), same);
    assert_eq!(copies().await, [(before.clone(), comment_of_a_copy(&name))]);
    let of_copy = options.clone().database(&before);
    assert_eq!(newest_migration_of(&of_copy).await, newest);
    assert_eq!(comment_of(&name).await, unfinished);

    // A version with a corrected second migration ends the same upgrade.
    let corrected = later_version(&[FIRST, "create table later_second ()"]).await;
    let kept = copy_before(&options, MigrationCopy::Database, &corrected).await;
    assert_eq!(kept.unwrap(), same);
    migrate_as_a_start(&server, &corrected).await.unwrap();
    assert_eq!(comment_of(&name).await.as_deref(), Some("of the operator"));
    assert_eq!(copies().await, [(before.clone(), comment_of_a_copy(&name))]);
    let current = copy_before(&options, MigrationCopy::Database, &corrected).await;
    assert_eq!(current.unwrap(), MigrationCopied::Nothing);

    // The upgrade after a finished one replaces the copy.
    let third = later_version(&[
        FIRST,
        "create table later_second ()",
        "create table later_third ()",
    ])
    .await;
    let after = copy_name(&name, LATER + 1);
    let made = copy_before(&options, MigrationCopy::Database, &third).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(after.clone()));
    assert_eq!(copies().await, [(after.clone(), comment_of_a_copy(&name))]);

    delete_databases(&[after]).await;
}

/// While an upgrade has not finished, the server makes no copy, also when the copy from
/// before the upgrade is no longer there: the database can be migrated in part.
#[tokio::test]
async fn no_copy_is_made_of_a_database_whose_upgrade_did_not_finish() {
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before, copy_name};

    let mut server = crate::support::TestServer::start().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;

    let failing = later_version(&["create table later_first ()", "select 1 / 0"]).await;
    let before = copy_name(&name, newest);
    let made = copy_before(&options, MigrationCopy::Database, &failing).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(before.clone()));
    assert_eq!(comment_of(&name).await, Some(unfinished_line(&before)));
    assert!(migrate_as_a_start(&server, &failing).await.is_err());
    delete_databases(&[before]).await;

    let none = copy_before(&options, MigrationCopy::Database, &failing).await;
    assert_eq!(none.unwrap(), MigrationCopied::Unfinished(None));
    assert!(databases_from(format!("{name}_before_")).await.is_empty());
    assert!(databases_from(format!("{name}_making_")).await.is_empty());
}

/// ADR 0018: the copy is created under another name and gets the name of a copy when it
/// has its comment. A start removes what a stopped start left under that other name.
#[tokio::test]
async fn a_start_removes_the_copy_that_a_stopped_start_did_not_finish() {
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before, copy_name};

    let mut server = crate::support::TestServer::start().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;
    let comment = comment_of_a_copy(&name).unwrap();

    // A start that was stopped after it created the database, which the comment of the
    // database of the server names, and one that was stopped after it wrote the comment.
    let created = format!("{name}_making_{newest}");
    let commented = format!("{name}_making_{}", newest - 1);
    // Databases that nothing tells as left by a start of this server on this database: a
    // comment of another program, and no comment under a name that this start does not
    // create.
    let other_comment = format!("{name}_making_{}", newest - 2);
    let other_number = format!("{name}_making_{}", newest - 3);
    let other_name = format!("{name}_making_x");
    let all = [
        &created,
        &commented,
        &other_comment,
        &other_number,
        &other_name,
    ];
    let mut statements: Vec<String> = all
        .iter()
        .map(|database| format!("create database {database} template {name}"))
        .collect();
    statements.extend([
        format!("comment on database {commented} is '{comment}'"),
        format!("comment on database {other_comment} is 'of another program'"),
        format!("comment on database {name} is 'junto: the server makes the copy {created}'"),
    ]);
    maintain(&statements).await;

    let later = later_version(&["create table later_first ()"]).await;
    let copy = copy_name(&name, newest);
    let made = copy_before(&options, MigrationCopy::Database, &later).await;
    assert_eq!(made.unwrap(), MigrationCopied::Made(copy.clone()));
    assert_eq!(
        commented_from(format!("{name}_making_")).await,
        [
            (other_number.clone(), None),
            (other_comment.clone(), Some("of another program".to_owned())),
            (other_name.clone(), None),
        ]
    );
    assert_eq!(
        commented_from(format!("{name}_before_")).await,
        [(copy.clone(), Some(comment))]
    );

    delete_databases(&[copy, other_comment, other_number, other_name]).await;
}

/// ADR 0018: a start that stops at any statement of the copy leaves a state from which the
/// next start makes one complete copy. The connection of the first start ends at the chosen
/// statement, before PostgreSQL runs it or after PostgreSQL ran it and before its answer
/// arrived, as when the process stops there.
#[tokio::test]
async fn a_start_after_a_start_that_stopped_at_any_statement_of_the_copy_makes_the_copy() {
    use crate::postgres_proxy::{Cut, PostgresProxy, Stop};
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before, copy_name};

    let mut server = crate::support::TestServer::start().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;
    let later = later_version(&["create table later_first ()"]).await;
    let copy = copy_name(&name, newest);
    let making = format!("{name}_making_{newest}");
    let proxy = PostgresProxy::start(options.clone()).await;
    // The copy and the comment of each case, removed after it, also after a failure.
    let left = Left::new(vec![
        format!("drop database if exists {making} with (force)"),
        format!("drop database if exists {copy} with (force)"),
        format!("comment on database {name} is null"),
    ]);

    let intent = format!("comment on database \"{name}\" is 'junto: the server makes");
    let of_copy = format!("comment on database \"{making}\"");
    let statements = [
        intent.as_str(),
        "create database",
        of_copy.as_str(),
        "alter database",
        "has not finished",
    ];
    for statement in statements {
        for cut in [Cut::Before, Cut::AfterAnswer] {
            let struck = proxy.arm(Stop::at(statement, cut));
            let stopped = copy_before(&proxy.options(), MigrationCopy::Database, &later).await;
            struck.wait().await;
            assert!(stopped.is_err(), "{statement} {cut:?}: {stopped:?}");

            let next = copy_before(&options, MigrationCopy::Database, &later).await;
            let expected = if statement == "has not finished" && cut == Cut::AfterAnswer {
                MigrationCopied::Unfinished(Some(copy.clone()))
            } else {
                MigrationCopied::Made(copy.clone())
            };
            assert_eq!(next.unwrap(), expected, "{statement} {cut:?}");
            assert!(
                databases_from(format!("{name}_making_")).await.is_empty(),
                "{statement} {cut:?}"
            );
            assert_eq!(
                commented_from(format!("{name}_before_")).await,
                [(copy.clone(), comment_of_a_copy(&name))],
                "{statement} {cut:?}"
            );
            assert_eq!(
                comment_of(&name).await,
                Some(unfinished_line(&copy)),
                "{statement} {cut:?}"
            );
            let of_copy = options.clone().database(&copy);
            assert_eq!(newest_migration_of(&of_copy).await, newest);

            maintain(&left.statements).await;
        }
    }
    assert_eq!(proxy.armed(), 0);
}

/// Statements on the database server that remove what a test left there. They run when the
/// value is dropped, so a test that fails leaves nothing either. They end within `limit`: a
/// database server that does not answer or a lock that is not released would otherwise hold
/// the test, also while it unwinds after a failure.
struct Left {
    statements: Vec<String>,
    admin: sqlx::postgres::PgConnectOptions,
    limit: std::time::Duration,
}

impl Left {
    fn new(statements: Vec<String>) -> Self {
        Self {
            statements,
            admin: std::str::FromStr::from_str(&crate::support::unused_database_url()).unwrap(),
            limit: std::time::Duration::from_secs(30),
        }
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        let statements = std::mem::take(&mut self.statements);
        let (admin, limit) = (self.admin.clone(), self.limit);
        // A drop cannot wait for a future on the runtime of its test, so the statements run on
        // a thread with its own runtime, which ends them at the limit. The wait has a margin
        // for the start of the thread and its runtime.
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ran = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        match tokio::time::timeout(limit, maintain_on(admin, &statements)).await {
                            Ok(ran) => ran.map_err(|error| error.to_string()),
                            Err(_) => Err(format!("they did not end within {limit:?}")),
                        }
                    })
                });
            let _ = done.send(ran);
        });
        let ran = ended
            .recv_timeout(limit + std::time::Duration::from_secs(5))
            .map_err(|_| format!("they did not end within {limit:?}"))
            .and_then(|ran| ran);
        if let Err(problem) = ran {
            eprintln!("the databases that a test of the copy left were not removed: {problem}");
        }
    }
}

/// The removal of what a test of the copy left ends after its limit when the database server
/// does not answer, also while the test unwinds after a failure.
#[test]
fn the_removal_after_a_failed_copy_test_ends_after_its_limit_when_postgres_does_not_answer() {
    // The listener accepts connections into its queue and never answers them.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let admin = sqlx::postgres::PgConnectOptions::new()
        .host("127.0.0.1")
        .port(silent.local_addr().unwrap().port())
        .username("postgres");
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _left = Left {
                statements: vec!["select 1".to_owned()],
                admin,
                limit: std::time::Duration::from_millis(200),
            };
            panic!("the test fails before its removal");
        }));
        let _ = done.send(failed.is_err());
    });
    let unwound = ended
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the removal ends after its limit");
    assert!(unwound, "the failure of the test stays a failure");
    drop(silent);
}

/// A database that has the name of the copy and not the comment of a copy is not a copy
/// that this server made: it stays, and the server does not start.
#[tokio::test]
async fn a_database_with_the_name_of_the_copy_and_without_its_comment_stops_the_start() {
    use junto_server::bootstrap::{MigrationCopy, copy_before, copy_name};

    let mut server = crate::support::TestServer::start().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;
    let copy = copy_name(&name, newest);
    maintain(&[format!("create database {copy} template {name}")]).await;

    let later = later_version(&["create table later_first ()"]).await;
    let refused = copy_before(&options, MigrationCopy::Database, &later).await;
    let Err(StartError::MigrationCopy(reason)) = &refused else {
        panic!("{refused:?}");
    };
    assert!(reason.contains(&copy), "{reason}");
    assert!(
        reason.contains("does not have the comment of a copy"),
        "{reason}"
    );
    assert_eq!(
        commented_from(format!("{name}_before_")).await,
        [(copy.clone(), None)]
    );
    assert!(databases_from(format!("{name}_making_")).await.is_empty());
    assert_eq!(comment_of(&name).await, None);

    delete_databases(&[copy]).await;
}

/// A database under the name that the copy is created as, which the server did not record
/// as the copy that it makes, is the database of somebody else: it stays, and the server
/// does not start.
#[tokio::test]
async fn a_database_that_the_server_did_not_record_is_not_deleted_as_a_left_copy() {
    use junto_server::bootstrap::{MigrationCopy, copy_before};

    let mut server = crate::support::TestServer::start().await;
    let (options, name) = (options_of(&server), name_of(&server).await);
    let newest = newest_migration_of(&options).await;
    server.stop().await;
    server.state.database.close().await;
    let making = format!("{name}_making_{newest}");
    maintain(&[format!("create database {making} template {name}")]).await;

    let later = later_version(&["create table later_first ()"]).await;
    let refused = copy_before(&options, MigrationCopy::Database, &later).await;
    let Err(StartError::MigrationCopy(reason)) = &refused else {
        panic!("{refused:?}");
    };
    assert!(reason.contains(&making), "{reason}");
    assert!(reason.contains("did not record"), "{reason}");
    assert_eq!(
        databases_from(format!("{name}_making_")).await,
        std::slice::from_ref(&making)
    );
    assert!(databases_from(format!("{name}_before_")).await.is_empty());
    assert_eq!(comment_of(&name).await, None);

    delete_databases(&[making]).await;
}

#[tokio::test]
async fn no_copy_is_made_while_a_recording_runs() {
    use junto_server::bootstrap::{MigrationCopy, copy_before_migration};

    let studio = Studio::open().await;
    let server = &studio.scene.server;
    studio.record().await;
    forget_the_migrations_after_the_release(server).await;
    let options = options_of(server);
    let refused = copy_before_migration(&options, MigrationCopy::Database).await;
    assert!(
        matches!(refused, Err(StartError::RecordingRuns)),
        "{refused:?}"
    );
}

/// ADR 0005: a server does not start on a schema that is newer than the one it knows.
#[tokio::test]
async fn the_server_does_not_start_on_a_newer_schema() {
    let server = crate::support::TestServer::start().await;
    let database = server.database_with(|_| {}).await;
    sqlx::query(
        "insert into _sqlx_migrations (version, description, success, checksum, execution_time)
         values (99990101, 'of a later version', true, '\\x00', 0)",
    )
    .execute(&server.db)
    .await
    .unwrap();
    let refused = bootstrap::start(
        &database,
        "Acme",
        &junto_server::config::Limits::default(),
        server.clock.now(),
    )
    .await;
    let Err(error @ StartError::NewerSchema(99_990_101)) = refused else {
        panic!("the server started on a newer schema");
    };
    assert!(error.to_string().contains("newer version of the server"));
}

#[tokio::test]
async fn an_interrupted_first_start_resumes_without_a_copy_with_an_old_connection() {
    use junto_server::bootstrap::{MigrationCopy, copy_before};
    use sqlx::{ConnectOptions, Connection};
    let name = format!("junto_initial_{}", uuid::Uuid::new_v4().simple());
    maintain(&[format!("create database {name}")]).await;
    let admin: sqlx::postgres::PgConnectOptions =
        crate::support::unused_database_url().parse().unwrap();
    let options = admin.database(&name);
    maintain(&[format!("comment on database {name} is 'operator comment'")]).await;
    let migrations = &bootstrap::MIGRATIONS;
    copy_before(&options, MigrationCopy::Database, migrations)
        .await
        .unwrap();
    assert!(
        comment_of(&name)
            .await
            .unwrap()
            .starts_with("junto: initial installation")
    );
    let mut first = options.connect().await.unwrap();
    // Apply the first migration, then end this start before the second migration. Its
    // connection remains present just as an ended process's pending statement can.
    let one = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(vec![migrations.iter().next().unwrap().clone()]),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    one.run(&mut first).await.unwrap();
    let resumed = copy_before(&options, MigrationCopy::Database, migrations).await;
    assert!(
        resumed.is_ok(),
        "interrupted initial installation must not copy: {resumed:?}"
    );
    let limits = crate::support::test_config().limits;
    let next = junto_server::database::Database::connect(
        options.clone(),
        2,
        &limits.database,
        &limits.stream.pool(),
    )
    .await
    .unwrap();
    let started = bootstrap::start(
        &next,
        "Server",
        &junto_server::config::Limits::default(),
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    assert!(started.owner_code.is_some());
    assert_eq!(comment_of(&name).await.as_deref(), Some("operator comment"));
    assert!(databases_from(format!("{name}_before_")).await.is_empty());
    next.close().await;
    first.close().await.unwrap();
    delete_databases(&[name]).await;
}

#[tokio::test]
async fn a_needed_copy_waits_for_an_ended_servers_connection() {
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before_migration};
    use sqlx::{ConnectOptions, Connection};
    let mut server = crate::support::TestServer::start().await;
    let options = options_of(&server);
    forget_the_migrations_after_the_release(&server).await;
    server.stop().await;
    server.state.database.close().await;
    let old = options.connect().await.unwrap();
    let copying = copy_before_migration(&options, MigrationCopy::Database);
    let disconnect = async {
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        old.close().await.unwrap();
    };
    let (copied, ()) = tokio::join!(copying, disconnect);
    let MigrationCopied::Made(name) =
        copied.expect("copy retries after PostgreSQL's first five-second wait")
    else {
        panic!("no copy")
    };
    delete_databases(&[name]).await;
}

#[tokio::test]
async fn a_mark_on_a_database_with_data_does_not_skip_the_copy() {
    use junto_server::bootstrap::{MigrationCopied, MigrationCopy, copy_before_migration};
    let mut server = crate::support::TestServer::start().await;
    let owner = server.owner().await;
    server.join(&owner, "Stored member").await;
    forget_the_migrations_after_the_release(&server).await;
    let name = name_of(&server).await;
    let options = options_of(&server);
    server.stop().await;
    server.state.database.close().await;
    maintain(&[format!("comment on database {name} is 'junto: initial installation of this database has not finished\\noperator comment'").replace("\\n", "\n")]).await;
    let result = copy_before_migration(&options, MigrationCopy::Database)
        .await
        .unwrap();
    let MigrationCopied::Made(copy) = result else {
        panic!("installed data needs a copy: {result:?}");
    };
    assert!(
        !comment_of(&name)
            .await
            .unwrap()
            .contains("initial installation")
    );
    assert!(
        comment_of(&name)
            .await
            .unwrap()
            .ends_with("operator comment")
    );
    delete_databases(&[copy]).await;
}

#[test]
fn an_unrelated_copy_failure_does_not_claim_a_busy_source_retry() {
    let message =
        StartError::MigrationCopy("permission denied to create database".into()).to_string();
    assert!(!message.contains("30 seconds"));
    assert!(!message.contains("Stop the old server"));
    assert!(message.contains("Nothing was migrated"));
}

#[tokio::test]
async fn initial_installation_continuation_is_reported() {
    use junto_server::bootstrap::{MigrationCopy, copy_before_migration};
    let name = format!("junto_initial_{}", uuid::Uuid::new_v4().simple());
    maintain(&[format!("create database {name}")]).await;
    let admin: sqlx::postgres::PgConnectOptions =
        crate::support::unused_database_url().parse().unwrap();
    let options = admin.database(&name);
    copy_before_migration(&options, MigrationCopy::Database)
        .await
        .unwrap();
    let continued = copy_before_migration(&options, MigrationCopy::Database)
        .await
        .unwrap();
    delete_databases(&[name]).await;
    assert_eq!(
        format!("{continued:?}"),
        "Initial",
        "the host needs a distinct continuation result to log"
    );
    // The line holds for a first start as well as for a start after an unfinished one.
    assert_eq!(
        continued.log_line(),
        "no installed server state exists: the migrations are applied without a migration copy"
    );
}

#[tokio::test]
async fn a_copy_that_stays_blocked_ends_with_the_instruction() {
    use junto_server::bootstrap::{MigrationCopy, copy_before_with_retry};
    use sqlx::{ConnectOptions, Connection};
    let mut server = crate::support::TestServer::start().await;
    let options = options_of(&server);
    forget_the_migrations_after_the_release(&server).await;
    server.stop().await;
    server.state.database.close().await;
    let old = options.connect().await.unwrap();
    let started = std::time::Instant::now();
    let result = copy_before_with_retry(
        &options,
        MigrationCopy::Database,
        &bootstrap::MIGRATIONS,
        std::time::Duration::from_secs(1),
    )
    .await;
    old.close().await.unwrap();
    let error = result.unwrap_err();
    assert!(matches!(error, StartError::MigrationCopy(_)));
    let message = error.to_string();
    assert!(message.contains("Stop the old server"), "{message}");
    assert!(message.contains("Nothing was migrated"), "{message}");
    assert!(message.contains("retry window of 1 seconds"), "{message}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "one-second retry window plus PostgreSQL's five-second attempt must end"
    );
}

/// The identifiers and the owner code of a first start are made inside its transaction. A
/// start whose first attempts lose leaves nothing of them: the result names the rows of the
/// attempt that committed, and the owner code is the one whose hash is stored (ADR 0009).
#[tokio::test]
async fn a_first_start_that_runs_again_gives_one_consistent_result() {
    use junto_server::secrets::{CodePurpose, hash_code};
    let name = format!("junto_retried_{}", uuid::Uuid::new_v4().simple());
    maintain(&[format!("create database {name}")]).await;
    let admin: sqlx::postgres::PgConnectOptions =
        crate::support::unused_database_url().parse().unwrap();
    let options = admin.database(&name);
    let limits = crate::support::test_config().limits;
    let database = junto_server::database::Database::connect(
        options,
        2,
        &limits.database,
        &limits.stream.pool(),
    )
    .await
    .unwrap();
    bootstrap::migrate(&database, &bootstrap::MIGRATIONS)
        .await
        .unwrap();
    database.commit_gate().lose_next(2);
    let started = bootstrap::start(
        &database,
        "Server",
        &junto_server::config::Limits::default(),
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    assert_eq!(
        database.commit_gate().losses_left(),
        0,
        "the first start did not run again"
    );
    let (server_id, workspace_id, hash): (uuid::Uuid, uuid::Uuid, Vec<u8>) =
        sqlx::query_as("select server_id, default_workspace_id, owner_code_hash from server_state")
            .fetch_one(database.pool())
            .await
            .unwrap();
    assert_eq!(server_id, started.server_id.as_uuid());
    let code = started.owner_code.unwrap();
    assert_eq!(hash, hash_code(CodePurpose::Owner, code.expose()));
    for (table, rows) in [
        ("workspaces", 1),
        ("workspace_roles", 1),
        ("channels", 3),
        ("workspace_afk", 1),
        ("server_state", 1),
    ] {
        let counted: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from {table}")))
                .fetch_one(database.pool())
                .await
                .unwrap();
        assert_eq!(counted, rows, "{table}");
    }
    let in_workspace: i64 = sqlx::query_scalar(
        "select count(*) from channels c join workspace_roles r using (workspace_id)
         where workspace_id = $1",
    )
    .bind(workspace_id)
    .fetch_one(database.pool())
    .await
    .unwrap();
    assert_eq!(in_workspace, 3);
    database.close().await;
    delete_databases(&[name]).await;
}
