//! The read of `use_soundboard` of a room check (ADR 0524): one statement per room check on a
//! connection of its own, outside the transaction of the check, with a time limit. A read
//! that fails or takes too long gives nobody the track of the soundboard, and the orders of
//! the check are otherwise those of a server without the soundboard.
//!
//! The tests disturb only that read: the person rules of the server become a view whose
//! extra row calls a function, and the function refuses or delays a statement whose text
//! names `to_call_id`, which no other statement that reads the person rules does.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use junto_protocol::ServerPermission;
use junto_protocol::call::CallJoin;
use junto_protocol::ids::CallId;
use junto_server::calls::admission::Outcome;
use junto_server::calls::plays::{self, Holders};
use junto_server::media::{ParticipantKind, Publishing, TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::calls_support::{Scene, Seat, claims};
use crate::support::{Member, TestServer};

/// How the read of a room check goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    Works,
    Fails,
    /// The statement runs longer than the time limit of the read.
    Slow,
}

const DISTURBANCE: [&str; 6] = [
    "alter table server_person_overrides rename to server_person_overrides_kept",
    "create table soundboard_read_mode (mode text not null)",
    "insert into soundboard_read_mode values ('none')",
    "create sequence soundboard_reads",
    "create table soundboard_read_log (pid integer not null, alone boolean not null)",
    "create function soundboard_read_seen() returns uuid language plpgsql volatile as $$
     declare
         chosen text;
         statement text := statement_timestamp()::text;
     begin
         if current_query() not like '%to_call_id%' then
             return null;
         end if;
         if current_setting('junto_test.read', true) is not distinct from statement then
             return null;
         end if;
         perform set_config('junto_test.read', statement, false);
         perform nextval('soundboard_reads');
         insert into soundboard_read_log
         select pg_backend_pid(), not exists (
             select 1 from pg_locks
             where pid = pg_backend_pid() and relation = 'calls'::regclass
                 and mode = 'AccessShareLock');
         select mode into chosen from soundboard_read_mode;
         if chosen = 'fails' then
             raise exception 'refused read';
         elsif chosen = 'slow' then
             perform pg_sleep(2);
         end if;
         return null;
     end $$",
];

const VIEW: &str = "create view server_person_overrides as
    select account_id, allow, deny from server_person_overrides_kept
    union all
    select soundboard_read_seen(), 0::bigint, 0::bigint";

/// Puts the function in front of the read of `use_soundboard`. Every other reader of the
/// person rules of the server reads them as before.
async fn disturb(server: &TestServer) {
    for statement in DISTURBANCE.into_iter().chain([VIEW]) {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
}

async fn set_mode(server: &TestServer, mode: &str) {
    sqlx::query("update soundboard_read_mode set mode = $1")
        .bind(mode)
        .execute(&server.db)
        .await
        .unwrap();
}

/// The reads of `use_soundboard` since [`disturb`].
async fn reads(server: &TestServer) -> i64 {
    sqlx::query_scalar(
        "select case when is_called then last_value else 0 end from soundboard_reads",
    )
    .fetch_one(&server.db)
    .await
    .unwrap()
}

/// Whether each read since [`disturb`] ran in a transaction that held no lock of `calls`,
/// which every transaction of a room check reads first. A predicate lock can outlive its
/// transaction, so only the lock of a read counts.
async fn read_alone(server: &TestServer) -> Vec<bool> {
    sqlx::query_scalar("select alone from soundboard_read_log")
        .fetch_all(&server.db)
        .await
        .unwrap()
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

const UNREAD: &str = "use_soundboard could not be read";

fn assert_one_warning(lines: &[String]) {
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(" WARN "), "{lines:#?}");
    assert!(lines[0].contains(UNREAD), "{lines:#?}");
}

/// The orders of one room check, by the names of the people.
#[derive(Debug, PartialEq, Eq)]
struct Orders {
    removals: BTreeSet<String>,
    updates: BTreeSet<(String, Vec<&'static str>)>,
}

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

/// Runs one room check and returns its orders, its outcome and its duration.
async fn one_check(
    server: &TestServer,
    names: &HashMap<String, String>,
) -> (Orders, Outcome, Duration) {
    let name = |identity: &str| names.get(identity).cloned().unwrap_or_default();
    let (removed, updated) = (server.fake().removed().len(), server.fake().updated().len());
    let started = Instant::now();
    let outcome = server.check().await;
    let took = started.elapsed();
    let orders = Orders {
        removals: server.fake().removed()[removed..]
            .iter()
            .map(|(_, identity)| name(identity))
            .collect(),
        updates: server.fake().updated()[updated..]
            .iter()
            .map(|(_, identity, publishing)| (name(identity), names_of(publishing)))
            .collect(),
    };
    (orders, outcome, took)
}

/// A group conversation of people who hold no server permission, without the owner.
struct Group {
    server: TestServer,
    owner: Member,
    people: Vec<(String, Member)>,
    join_path: String,
}

impl Group {
    async fn start(names: &[&str]) -> Self {
        let server = TestServer::start_for_calls().await;
        let owner = server.owner().await;
        let mut people = Vec::new();
        for name in names {
            people.push(((*name).to_owned(), server.join(&owner, name).await));
        }
        let others: Vec<_> = people[1..]
            .iter()
            .map(|(_, person)| person.account_id)
            .collect();
        let group: Value = server
            .post(
                &people[0].1,
                "/api/v1/group-conversations",
                &json!({ "name": "Planning", "account_ids": others }),
            )
            .await
            .ok(StatusCode::CREATED);
        let id = group["id"].as_str().expect("the identifier of the group");
        let join_path = format!("/api/v1/group-conversations/{id}/call/join");
        Self {
            server,
            owner,
            people,
            join_path,
        }
    }

    fn person(&self, name: &str) -> &Member {
        &self
            .people
            .iter()
            .find(|(own, _)| own == name)
            .expect("a person of the group")
            .1
    }

    async fn join(&self, name: &str) -> CallJoin {
        self.server
            .post(self.person(name), &self.join_path, &json!({}))
            .await
            .ok(StatusCode::OK)
    }
}

/// The call of a group of four people with a stranger in the room and one person whose
/// permission in the media server differs from what the person may publish. Nobody was
/// checked yet, so the check sets `connected_at` of all four. Returns the room and the names
/// of the identities.
async fn crowded_call(group: &Group, names: &mut HashMap<String, String>) -> String {
    let mut room = String::new();
    for name in ["ann", "ben", "cid", "dee"] {
        let seat = group.server.connect(group.join(name).await);
        names.insert(seat.identity.clone(), name.to_owned());
        room = seat.room;
    }
    let fake = group.server.fake();
    fake.enter(&room, "stranger", ParticipantKind::Standard, None);
    names.insert("stranger".to_owned(), "stranger".to_owned());
    let cid = names
        .iter()
        .find(|(_, name)| *name == "cid")
        .map(|(identity, _)| identity.clone())
        .unwrap();
    fake.enter(
        &room,
        &cid,
        ParticipantKind::Standard,
        Some(Publishing::pictures_only()),
    );
    room
}

/// The orders of the crowded call on a server without the soundboard: the same test on
/// `main` expects them.
fn orders_of_main() -> Orders {
    Orders {
        removals: BTreeSet::from(["stranger".to_owned()]),
        updates: BTreeSet::from([("cid".to_owned(), OPEN.to_vec())]),
    }
}

/// Runs one room check with the read as `read` goes.
async fn check_with(
    server: &TestServer,
    read: Read,
    names: &HashMap<String, String>,
) -> (Orders, Outcome, Duration, Vec<String>) {
    match read {
        Read::Works => {}
        Read::Fails => {
            disturb(server).await;
            set_mode(server, "fails").await;
        }
        Read::Slow => {
            disturb(server).await;
            set_mode(server, "slow").await;
        }
    }
    let ((orders, outcome, took), lines) = logged(one_check(server, names)).await;
    let limit = server.state.config.limits.calls.room_check_time_limit;
    assert!(took < limit.unsigned_abs(), "{read:?}: {took:?}");
    if read == Read::Slow {
        assert!(took >= plays::HOLDERS_TIME_LIMIT, "{read:?}: {took:?}");
    }
    if read == Read::Works {
        assert!(lines.is_empty(), "{lines:#?}");
    } else {
        assert_one_warning(&lines);
    }
    (orders, outcome, took, lines)
}

/// A call in which nobody holds `use_soundboard` gets exactly the orders of a server without
/// the soundboard, whether the read works, fails or takes too long.
#[tokio::test]
async fn a_call_without_holders_gets_the_orders_of_main_whatever_the_read_does() {
    for read in [Read::Works, Read::Fails, Read::Slow] {
        let group = Group::start(&["ann", "ben", "cid", "dee"]).await;
        let mut names = HashMap::new();
        crowded_call(&group, &mut names).await;
        let (orders, outcome, _, _) = check_with(&group.server, read, &names).await;
        assert_eq!(orders, orders_of_main(), "{read:?}");
        assert_eq!(
            outcome,
            Outcome::Checked {
                removed: 1,
                updated: 1
            },
            "{read:?}"
        );
        assert_eq!(
            group
                .server
                .count("call_members where connected_at is null")
                .await,
            0
        );
    }
}

/// A room check with a removal, people seen for the first time and a person without the
/// permission, while the read fails or takes too long: the orders are those of a server
/// without the soundboard, and the holder who had `unknown` gets an update without it.
#[tokio::test]
async fn a_failed_read_in_a_check_with_removals_gives_the_orders_of_main() {
    for read in [Read::Fails, Read::Slow] {
        let group = Group::start(&["ann", "ben", "cid", "dee", "eve"]).await;
        let server = &group.server;
        server
            .grant_server(
                &group.owner,
                group.person("eve"),
                &[ServerPermission::UseSoundboard],
            )
            .await;
        let mut names = HashMap::new();
        let eve = server.connect(group.join("eve").await);
        names.insert(eve.identity.clone(), "eve".to_owned());
        let (orders, _, _) = one_check(server, &names).await;
        assert_eq!(
            orders.updates,
            BTreeSet::from([("eve".to_owned(), WITH_SOUNDBOARD.to_vec())])
        );
        crowded_call(&group, &mut names).await;

        let (orders, _, _, _) = check_with(server, read, &names).await;
        let mut expected = orders_of_main();
        expected.updates.insert(("eve".to_owned(), OPEN.to_vec()));
        assert_eq!(orders, expected, "{read:?}");
        assert_eq!(
            server
                .count("call_members where connected_at is null")
                .await,
            0
        );
    }
}

/// The token of a holder who joins while the read fails or takes too long is the token of a
/// server without the soundboard, and so is the room check then. The first room check after
/// the read works again gives the holder `unknown`.
#[tokio::test]
async fn a_holder_who_joins_while_the_read_fails_gets_unknown_at_the_first_good_check() {
    for mode in ["fails", "slow"] {
        let scene = Scene::start().await;
        let (server, ann) = (&scene.server, &scene.ann);
        server
            .grant_server(&scene.owner, ann, &[ServerPermission::UseSoundboard])
            .await;
        disturb(server).await;
        set_mode(server, mode).await;
        let join = server.join_call(ann, scene.voice.id).await;
        assert_eq!(claims(&join)["video"]["canPublishSources"], json!(OPEN));
        let seat = server.connect(join);
        let names = HashMap::from([(seat.identity.clone(), "ann".to_owned())]);
        let (orders, _, _) = one_check(server, &names).await;
        assert_eq!(orders.updates, BTreeSet::new(), "{mode}");
        assert_eq!(granted(server, &seat), Some(OPEN.to_vec()), "{mode}");

        set_mode(server, "none").await;
        let (orders, _, _) = one_check(server, &names).await;
        assert_eq!(
            orders.updates,
            BTreeSet::from([("ann".to_owned(), WITH_SOUNDBOARD.to_vec())]),
            "{mode}"
        );
    }
}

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

/// A conflict in the transaction of a room check while the read fails: the transaction runs
/// a second time and commits, and the read ran once.
#[tokio::test]
async fn a_conflict_while_the_read_fails_runs_the_transaction_again_and_not_the_read() {
    let scene = Scene::start().await;
    let (server, ann) = (&scene.server, &scene.ann);
    server
        .grant_server(&scene.owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    let seat = server.connect(server.join_call(ann, scene.voice.id).await);
    disturb(server).await;
    set_mode(server, "fails").await;
    for statement in [
        "create sequence apply_attempts",
        "create function conflict_once() returns trigger language plpgsql as $$
         begin
             if nextval('apply_attempts') = 1 then
                 raise exception 'forced conflict' using errcode = 'serialization_failure';
             end if;
             return new;
         end $$",
        "create trigger conflict_once after update on call_members
         for each row execute function conflict_once()",
    ] {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
    let names = HashMap::from([(seat.identity.clone(), "ann".to_owned())]);
    let ((orders, outcome, _), lines) = logged(one_check(server, &names)).await;
    let attempts: i64 = sqlx::query_scalar("select last_value from apply_attempts")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(reads(server).await, 1);
    assert_one_warning(&lines);
    assert_eq!(
        outcome,
        Outcome::Checked {
            removed: 0,
            updated: 0
        }
    );
    assert_eq!(orders.updates, BTreeSet::new());
    assert_eq!(
        server
            .count("call_members where connected_at is null")
            .await,
        0
    );
    assert_eq!(
        server.occupants(&scene.owner, scene.voice.id).await,
        [ann.account_id]
    );
}

/// A holder whose read fails loses `unknown` (ADR 0524). When the media server still lists the
/// track of the soundboard of that holder at the next check, and the read still fails, the
/// check removes the holder from the room: what the holder publishes is not allowed then.
#[tokio::test]
async fn a_listed_soundboard_track_after_a_failed_read_removes_the_holder_at_the_next_failed_read()
{
    let scene = Scene::start().await;
    let (server, ann) = (&scene.server, &scene.ann);
    server
        .grant_server(&scene.owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    let seat = server.enter_call(ann, scene.voice.id).await;
    assert_eq!(granted(server, &seat), Some(WITH_SOUNDBOARD.to_vec()));
    assert!(server.fake().publish(
        &seat.room,
        &seat.identity,
        TrackKind::Audio,
        TrackSource::Unknown
    ));
    disturb(server).await;
    set_mode(server, "fails").await;
    let names = HashMap::from([(seat.identity.clone(), "ann".to_owned())]);
    let (first, _, _) = one_check(server, &names).await;
    assert_eq!(
        first.updates,
        BTreeSet::from([("ann".to_owned(), OPEN.to_vec())])
    );
    assert_eq!(first.removals, BTreeSet::new());

    server.fake().force_track(
        &seat.room,
        &seat.identity,
        TrackKind::Audio,
        TrackSource::Unknown,
    );
    let (second, _, _) = one_check(server, &names).await;
    assert_eq!(second.updates, BTreeSet::new());
    assert_eq!(second.removals, BTreeSet::from(["ann".to_owned()]));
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

/// An account whose stored server permission bits the server does not know holds no
/// `use_soundboard`; the read logs one warning and the other holders keep the permission.
#[tokio::test]
async fn an_account_with_unknown_permission_bits_holds_no_soundboard() {
    let group = Group::start(&["ann", "ben", "cid"]).await;
    let server = &group.server;
    let (ann, ben) = (group.person("ann"), group.person("ben"));
    server
        .grant_server(&group.owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    let role = server
        .grant_server(&group.owner, ben, &[ServerPermission::UseSoundboard])
        .await;
    let call_id: CallId = group.join("ann").await.call.id;
    group.join("ben").await;
    for statement in [
        "alter table server_roles drop constraint server_roles_permissions_check",
        "update server_roles set permissions = permissions | (1::bigint << 40) where id = $1",
    ] {
        sqlx::query(statement)
            .bind(role)
            .execute(&server.db)
            .await
            .unwrap();
    }
    let (holders, lines) = logged(plays::holders(&server.state, call_id)).await;
    let Holders::Read(holders) = holders else {
        panic!("the read failed: {lines:#?}");
    };
    assert_eq!(holders, [ann.account_id].into_iter().collect());
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains(" WARN "), "{lines:#?}");
    assert!(
        lines[0].contains("unknown server permission bits"),
        "{lines:#?}"
    );
}

/// The read runs once per room check, on a connection that is not in the transaction of the
/// check: it holds no lock of `calls`, which that transaction reads first.
#[tokio::test]
async fn the_read_runs_once_per_check_outside_the_transaction_of_the_check() {
    let scene = Scene::start().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server
        .grant_server(&scene.owner, ann, &[ServerPermission::UseSoundboard])
        .await;
    server.enter_call(ann, scene.voice.id).await;
    server.enter_call(ben, scene.voice.id).await;
    disturb(server).await;
    for _ in 0..3 {
        server.check().await;
    }
    assert_eq!(reads(server).await, 3);
    assert_eq!(read_alone(server).await, [true, true, true]);
}
