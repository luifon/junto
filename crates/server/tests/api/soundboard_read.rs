//! The soundboard permission of a room check (ADR 0524): the check decides `play_sounds`
//! from the access of each member that it loads anyway, in its own transaction, and makes no
//! read of its own. A check whose reads fail orders nothing, as on a server without the
//! soundboard: nobody is removed and no permission changes.
//!
//! The tests disturb the reads of the person rules of the server: the table becomes a view
//! whose extra row calls a function, which logs each read and refuses it on demand: every
//! read (`fails`), or the read of a number and the reads after it in one transaction (`3`
//! refuses from the third read on).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use junto_protocol::WorkspacePermission;
use junto_protocol::call::CallJoin;
use junto_protocol::ids::{AccountId, ChannelId};
use junto_protocol::structure::Channel;
use junto_server::calls::admission::Outcome;
use junto_server::media::{Publishing, TrackKind, TrackSource};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::calls_support::{Scene, Seat};
use crate::support::{Member, TestServer};

const DISTURBANCE: [&str; 6] = [
    "alter table server_person_overrides rename to server_person_overrides_kept",
    "create table permission_read_mode (mode text not null)",
    "insert into permission_read_mode values ('none')",
    "create table permission_read_log (
         id bigserial primary key, pid integer not null, began text not null,
         alone boolean not null)",
    "create sequence permission_read_refusals",
    "create function permission_read_seen() returns uuid language plpgsql volatile as $$
     declare
         chosen text;
         statement text := statement_timestamp()::text;
         nth integer;
     begin
         if current_setting('junto_test.read', true) is not distinct from statement then
             return null;
         end if;
         perform set_config('junto_test.read', statement, false);
         nth := coalesce(nullif(current_setting('junto_test.nth', true), '')::integer, 0) + 1;
         perform set_config('junto_test.nth', nth::text, true);
         select mode into chosen from permission_read_mode;
         if chosen = 'fails' or (chosen ~ '^[0-9]+$' and nth >= chosen::integer) then
             if current_setting('transaction_read_only') = 'off' then
                 perform nextval('permission_read_refusals');
             end if;
             raise exception 'refused read';
         end if;
         if current_setting('transaction_read_only') = 'off' then
             insert into permission_read_log (pid, began, alone)
             select pg_backend_pid(), transaction_timestamp()::text, not exists (
                 select 1 from pg_locks
                 where pid = pg_backend_pid() and relation = 'calls'::regclass
                     and mode = 'AccessShareLock');
         end if;
         return null;
     end $$",
];

const VIEW: &str = "create view server_person_overrides as
    select account_id, allow, deny from server_person_overrides_kept
    union all
    select permission_read_seen(), 0::bigint, 0::bigint";

/// Puts the function in front of every read of the person rules of the server, which
/// `Access::load` makes for each member in each room check.
async fn disturb(server: &TestServer) {
    for statement in DISTURBANCE.into_iter().chain([VIEW]) {
        sqlx::query(statement).execute(&server.db).await.unwrap();
    }
}

/// How many reads the function refused in a transaction that can write, as the room check
/// runs: the sequence keeps its count when the transaction of the refused read rolls back.
async fn refusals(server: &TestServer) -> i64 {
    sqlx::query_scalar(
        "select case when is_called then last_value else 0 end from permission_read_refusals",
    )
    .fetch_one(&server.db)
    .await
    .unwrap()
}

async fn set_mode(server: &TestServer, mode: &str) {
    sqlx::query("update permission_read_mode set mode = $1")
        .bind(mode)
        .execute(&server.db)
        .await
        .unwrap();
}

/// Each logged read of the person rules since [`disturb`]: its connection, the start of its
/// transaction, and whether that transaction held no lock of `calls`, which every
/// transaction of a room check reads first.
async fn read_log(server: &TestServer) -> Vec<(i32, String, bool)> {
    sqlx::query_as("select pid, began, alone from permission_read_log order by id")
        .fetch_all(&server.db)
        .await
        .unwrap()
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

/// A group conversation of people who hold no server permission, and the owner.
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
            .chain([owner.account_id])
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

    async fn join(&self, member: &Member) -> CallJoin {
        self.server
            .post(member, &self.join_path, &json!({}))
            .await
            .ok(StatusCode::OK)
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

/// The call of `seats` holds what it held before: every participant is in the room with the
/// permission that it had, every member is still in the record, and the rows that a room check
/// can write are the rows of `kept`.
async fn unchanged(
    server: &TestServer,
    seats: &[&Seat],
    before: &[Option<Vec<&'static str>>],
    kept: &Rows,
) {
    let now: Vec<_> = seats.iter().map(|seat| granted(server, seat)).collect();
    assert_eq!(now, before);
    assert_eq!(&record(server).await, kept);
    for seat in seats {
        assert!(
            server
                .fake()
                .identities(&seat.room)
                .contains(&seat.identity)
        );
    }
    let members = i64::try_from(seats.len()).unwrap();
    assert_eq!(server.count("call_members").await, members);
}

const NOTHING: Outcome = Outcome::Checked {
    removed: 0,
    updated: 0,
};

fn no_orders() -> Orders {
    Orders {
        removals: BTreeSet::new(),
        updates: BTreeSet::new(),
    }
}

/// A room check whose read of the permissions of a member fails orders nothing, as on a
/// server without the soundboard: a holder who has `unknown` and publishes the track of the
/// soundboard keeps both, a person without the permission keeps what it has, and nobody is
/// removed, over several failed checks. The first check that succeeds orders nothing. A call
/// without a holder gives the same.
#[tokio::test]
async fn a_failed_read_of_the_permissions_leaves_the_call_as_it_was() {
    for holder in [true, false] {
        let scene = Scene::start().await;
        let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
        if holder {
            server
                .grant_workspace(
                    &scene.owner,
                    ann,
                    scene.workspace_id,
                    &[WorkspacePermission::PlaySounds],
                )
                .await;
        }
        let first = server.enter_call(ann, scene.voice.id).await;
        let second = server.enter_call(ben, scene.voice.id).await;
        server.check().await;
        let soundboard = if holder {
            &WITH_SOUNDBOARD[..]
        } else {
            &OPEN[..]
        };
        assert_eq!(granted(server, &first), Some(soundboard.to_vec()));
        if holder {
            assert!(server.fake().publish(
                &first.room,
                &first.identity,
                TrackKind::Audio,
                TrackSource::Unknown
            ));
        }
        let before = [Some(soundboard.to_vec()), Some(OPEN.to_vec())];
        let names = HashMap::from([
            (first.identity.clone(), "ann".to_owned()),
            (second.identity.clone(), "ben".to_owned()),
        ]);
        disturb(server).await;
        set_mode(server, "fails").await;
        let kept = record(server).await;
        for failed in 1..=3 {
            server.clock.advance(time::Duration::seconds(2));
            let refused = refusals(server).await;
            let (orders, outcome, _) = one_check(server, &names).await;
            assert_eq!(orders, no_orders(), "{holder}");
            assert_eq!(outcome, NOTHING, "{holder}");
            unchanged(server, &[&first, &second], &before, &kept).await;
            assert!(refusals(server).await > refused, "{holder}");
            assert!(server.state.calls.is_failing(&first.room), "{holder}");
            let failing = u32::from(failed >= server.state.config.limits.calls.failing_after);
            assert_eq!(server.state.calls.failing_rooms(), failing, "{holder}");
        }
        let tracks = server
            .fake()
            .participants(&first.room)
            .into_iter()
            .find(|participant| participant.identity == first.identity)
            .map(|participant| participant.tracks.len());
        assert_eq!(tracks, Some(usize::from(holder)));

        set_mode(server, "none").await;
        let (orders, outcome, _) = one_check(server, &names).await;
        assert_eq!(orders, no_orders(), "{holder}");
        assert_eq!(outcome, NOTHING, "{holder}");
        unchanged(server, &[&first, &second], &before, &kept).await;
        assert!(!server.state.calls.is_failing(&first.room), "{holder}");
    }
}

/// The tables that a room check writes: the calls and their members, and, at the first
/// observation of a member, the notes of the call, their lines in the history of the channel
/// with the head of the history and the readers of the lines of the call, and the events with
/// their receivers.
const WRITTEN: [&str; 9] = [
    "calls",
    "call_members",
    "call_notes",
    "messages",
    "message_places",
    "call_message_privacy",
    "call_message_members",
    "events",
    "event_receivers",
];

/// The rows of each table of [`WRITTEN`], as text.
type Rows = BTreeMap<&'static str, Vec<String>>;

async fn record(server: &TestServer) -> Rows {
    let mut rows = Rows::new();
    for table in WRITTEN {
        let query = format!("select written::text from {table} written order by 1");
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&server.db)
            .await
            .unwrap();
        rows.insert(table, found);
    }
    rows
}

/// The reads of the person rules of the server in a room check, for each member of a call of
/// a channel who is in the room: `still_allowed` and `allowed_publishing` each load the
/// access of the member. A member who is not in the room is read once, by `still_allowed`.
const READS_PER_MEMBER: usize = 2;

/// Three room checks whose read of the permissions of the second member fails, at the read
/// `refused` of the check: each reaches the refused read, orders nothing and leaves the
/// record as it was; the room fails.
async fn three_checks_failing_at_the_second_member(
    server: &TestServer,
    names: &HashMap<String, String>,
    room: &str,
    refused: usize,
) {
    set_mode(server, &refused.to_string()).await;
    let kept = record(server).await;
    for _ in 0..3 {
        let before = refusals(server).await;
        let (orders, outcome, _) = one_check(server, names).await;
        assert_eq!(orders, no_orders());
        assert_eq!(outcome, NOTHING);
        assert_eq!(refusals(server).await, before + 1);
        assert!(server.state.calls.is_failing(room));
        assert_eq!(record(server).await, kept);
    }
    assert_eq!(server.state.calls.failing_rooms(), 1);
    set_mode(server, "none").await;
}

/// A room check whose first read of the second member fails, after the check wrote the start
/// of the absence of the first member, who left the room, writes nothing and orders nothing,
/// over three failed checks; the holder, the second member, keeps `unknown` and its track.
/// The first check that succeeds orders nothing and writes the absence.
#[tokio::test]
async fn a_read_that_fails_after_a_write_for_an_earlier_member_leaves_the_call_as_it_was() {
    let scene = Scene::start().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server
        .grant_workspace(
            &scene.owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let first = server.enter_call(ben, scene.voice.id).await;
    server.clock.advance(time::Duration::seconds(1));
    let second = server.enter_call(ann, scene.voice.id).await;
    server.check().await;
    assert_eq!(granted(server, &second), Some(WITH_SOUNDBOARD.to_vec()));
    assert!(server.fake().publish(
        &second.room,
        &second.identity,
        TrackKind::Audio,
        TrackSource::Unknown
    ));
    let names = HashMap::from([
        (first.identity.clone(), "ben".to_owned()),
        (second.identity.clone(), "ann".to_owned()),
    ]);
    disturb(server).await;
    assert_eq!(one_check(server, &names).await.0, no_orders());
    let log = read_log(server).await;
    assert_eq!(log.len(), 2 * READS_PER_MEMBER, "{log:#?}");

    server.fake().leave(&first.room, &first.identity);
    let absent = "select absent_since is not null from call_members where account_id = $1";
    let absent = async || -> bool {
        sqlx::query_scalar(absent)
            .bind(ben.account_id)
            .fetch_one(&server.db)
            .await
            .unwrap()
    };
    three_checks_failing_at_the_second_member(server, &names, &first.room, 2).await;
    assert!(!absent().await);
    assert_eq!(granted(server, &second), Some(WITH_SOUNDBOARD.to_vec()));
    let tracks = server
        .fake()
        .participants(&second.room)
        .into_iter()
        .find(|participant| participant.identity == second.identity)
        .map(|participant| participant.tracks.len());
    assert_eq!(tracks, Some(1));

    let (orders, outcome, _) = one_check(server, &names).await;
    assert_eq!(orders, no_orders());
    assert_eq!(outcome, NOTHING);
    assert!(absent().await);
    assert!(!server.state.calls.is_failing(&first.room));
    assert_eq!(server.count("call_members").await, 2);
}

/// A room check whose first read of the second member fails, after the check staged the update
/// that gives `unknown` to the first member, a holder who just joined, and the write of its
/// connection, sends no update and writes nothing, over three failed checks: no note of the
/// call and no event. The first check that succeeds sends that update and writes the notes and
/// the events of the first observation of both members, as a server without the soundboard.
#[tokio::test]
async fn a_read_that_fails_after_an_order_for_an_earlier_member_sends_no_order() {
    let scene = Scene::start().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server
        .grant_workspace(
            &scene.owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let first = server.connect(server.join_call(ann, scene.voice.id).await);
    server.clock.advance(time::Duration::seconds(1));
    let second = server.connect(server.join_call(ben, scene.voice.id).await);
    let names = HashMap::from([
        (first.identity.clone(), "ann".to_owned()),
        (second.identity.clone(), "ben".to_owned()),
    ]);
    disturb(server).await;
    let refused = READS_PER_MEMBER + 1;
    three_checks_failing_at_the_second_member(server, &names, &first.room, refused).await;
    for seat in [&first, &second] {
        assert_eq!(granted(server, seat), Some(OPEN.to_vec()));
    }
    let connected = "select count(*) from call_members where connected_at is not null";
    let connected = async || -> i64 {
        sqlx::query_scalar(connected)
            .fetch_one(&server.db)
            .await
            .unwrap()
    };
    assert_eq!(connected().await, 0);
    let position = last_position(server).await;
    assert_eq!(notes_and_events(server, position).await, (vec![], vec![]));
    let channel = scene.voice.id;
    let head = history_head(server, channel).await;
    assert_eq!(
        lines_after(server, channel, head).await,
        Vec::<String>::new()
    );

    let (orders, _, _) = one_check(server, &names).await;
    assert_eq!(
        orders,
        Orders {
            removals: BTreeSet::new(),
            updates: BTreeSet::from([("ann".to_owned(), WITH_SOUNDBOARD.to_vec())]),
        }
    );
    assert_eq!(connected().await, 2);
    assert_eq!(read_log(server).await.len(), 2 * READS_PER_MEMBER);
    let (ann, ben) = (ann.account_id, ben.account_id);
    let call = first.join.call.id;
    assert_eq!(second.join.call.id, call);
    assert_eq!(
        notes_and_events(server, position).await,
        (
            vec![
                format!("call_started {ann}"),
                format!("person_joined {ben}")
            ],
            vec![
                "message_changed - - 0".to_owned(),
                format!("call_started {call} - 0"),
                format!("call_participant_joined {call} {ann} 0"),
                "message_changed - - 0".to_owned(),
                format!("call_participant_joined {call} {ben} 0"),
            ]
        )
    );
    assert_eq!(
        lines_after(server, channel, head).await,
        [
            format!("{} call_started {ann} true", head + 1),
            format!("{} person_joined {ben} true", head + 2),
        ]
    );
    assert_eq!(history_head(server, channel).await, head + 2);
    assert_eq!(
        readers_of_lines(server, channel).await,
        [shown_to(&[ann, ben])]
    );
}

async fn last_position(server: &TestServer) -> i64 {
    sqlx::query_scalar("select coalesce(max(position), 0) from events")
        .fetch_one(&server.db)
        .await
        .unwrap()
}

/// The head of the history of `channel`: the position of its last line, 0 before the first.
async fn history_head(server: &TestServer, channel: ChannelId) -> i64 {
    sqlx::query_scalar(
        "select coalesce((select head from message_places where channel_id = $1), 0)",
    )
    .bind(channel)
    .fetch_one(&server.db)
    .await
    .unwrap()
}

/// Each line of the history of `channel` after the position `after`, in its order: its
/// position, the kind and the account of the note of a call that has its identifier, and
/// whether the line shows that note of that call, at its time, to everyone who reads the
/// channel, in the history of the channel and not in a thread. A line without a note is `-`.
async fn lines_after(server: &TestServer, channel: ChannelId, after: i64) -> Vec<String> {
    sqlx::query_scalar(
        "select line.position || ' ' || coalesce(note.kind || ' '
                || coalesce(note.account_id::text, '-') || ' '
                || (line.system->>'action' = note.kind
                    and line.system->>'actor_id' is not distinct from note.account_id::text
                    and line.call_id = note.call_id and line.created_at = note.occurred_at
                    and line.readers is null and line.thread_root is null)::text, '-')
         from messages line
         join message_places place on place.id = line.place_id
         left join call_notes note on note.id = line.id
         where place.channel_id = $1 and line.position > $2
         order by line.position",
    )
    .bind(channel)
    .bind(after)
    .fetch_all(&server.db)
    .await
    .unwrap()
}

/// Whether the lines of each call of `channel` are hidden, and who may read them then.
async fn readers_of_lines(server: &TestServer, channel: ChannelId) -> Vec<String> {
    sqlx::query_scalar(
        "select hidden::text || ' ' || readers::text from call_message_privacy
         where channel_id = $1 order by call_id",
    )
    .bind(channel)
    .fetch_all(&server.db)
    .await
    .unwrap()
}

/// The privacy of the lines of a call that hides nobody, inside which are `accounts`.
fn shown_to(accounts: &[AccountId]) -> String {
    let mut accounts: Vec<_> = accounts.iter().map(ToString::to_string).collect();
    accounts.sort();
    format!("false {{{}}}", accounts.join(","))
}

/// Every note of a call, by its kind and its account, and every event after `position`, by
/// its kind, its call, the account of its participant and the number of its receivers, in
/// their order.
async fn notes_and_events(server: &TestServer, position: i64) -> (Vec<String>, Vec<String>) {
    let notes = sqlx::query_scalar(
        "select kind || ' ' || coalesce(account_id::text, '-') from call_notes
         order by occurred_at, kind, account_id",
    )
    .fetch_all(&server.db)
    .await
    .unwrap();
    let events = sqlx::query_scalar(
        "select kind || ' ' || coalesce(payload->>'call_id', '-') || ' '
                || coalesce(payload->'participant'->>'account_id', '-') || ' '
                || (select count(*) from event_receivers where event_id = events.id)
         from events where position > $1 order by position, ordinal",
    )
    .bind(position)
    .fetch_all(&server.db)
    .await
    .unwrap();
    (notes, events)
}

/// A holder who joins and whose first room checks fail stays in the call with the permission
/// of the join token, which has no `unknown`, and gets `unknown` at the first check that
/// succeeds. A join into a room whose last check failed is refused, as on a server without
/// the soundboard, so the checks fail after the join.
#[tokio::test]
async fn a_holder_who_joins_while_the_checks_fail_gets_unknown_at_the_first_good_check() {
    let scene = Scene::start().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server
        .grant_workspace(
            &scene.owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let other = server.enter_call(ben, scene.voice.id).await;
    let seat = server.connect(server.join_call(ann, scene.voice.id).await);
    disturb(server).await;
    set_mode(server, "fails").await;
    let names = HashMap::from([
        (seat.identity.clone(), "ann".to_owned()),
        (other.identity.clone(), "ben".to_owned()),
    ]);
    let kept = record(server).await;
    for _ in 0..3 {
        let (orders, outcome, _) = one_check(server, &names).await;
        assert_eq!(orders, no_orders());
        assert_eq!(outcome, NOTHING);
        unchanged(
            server,
            &[&seat, &other],
            &[Some(OPEN.to_vec()), Some(OPEN.to_vec())],
            &kept,
        )
        .await;
    }

    let channel = scene.voice.id;
    let position = last_position(server).await;
    let head = history_head(server, channel).await;
    let (ann, ben) = (ann.account_id, ben.account_id);
    let call = other.join.call.id;
    assert_eq!(seat.join.call.id, call);
    let started = format!("call_started {ben}");
    assert_eq!(
        notes_and_events(server, position).await,
        (vec![started.clone()], vec![])
    );
    assert_eq!(
        lines_after(server, channel, head).await,
        Vec::<String>::new()
    );

    set_mode(server, "none").await;
    let (orders, _, _) = one_check(server, &names).await;
    assert_eq!(
        orders,
        Orders {
            removals: BTreeSet::new(),
            updates: BTreeSet::from([("ann".to_owned(), WITH_SOUNDBOARD.to_vec())]),
        }
    );
    assert_eq!(granted(server, &seat), Some(WITH_SOUNDBOARD.to_vec()));
    assert_eq!(
        notes_and_events(server, position).await,
        (
            vec![started, format!("person_joined {ann}")],
            vec![
                "message_changed - - 0".to_owned(),
                format!("call_participant_joined {call} {ann} 0"),
            ]
        )
    );
    assert_eq!(
        lines_after(server, channel, head).await,
        [format!("{} person_joined {ann} true", head + 1)]
    );
    assert_eq!(history_head(server, channel).await, head + 1);
    assert_eq!(
        readers_of_lines(server, channel).await,
        [shown_to(&[ann, ben])]
    );
}

/// A room check of a call with holders decides `play_sounds` without a statement of its
/// own: each read of the person rules of the server is one of the reads of the access of a
/// member, in the one transaction of the check, on its connection.
#[tokio::test]
async fn a_room_check_with_holders_reads_the_permissions_only_in_its_transaction() {
    let scene = Scene::start().await;
    let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
    server
        .grant_workspace(
            &scene.owner,
            ann,
            scene.workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    channel_rule(server, &scene.voice, ben, SOUNDBOARD_BIT, 0).await;
    let seats = [
        server.enter_call(ann, scene.voice.id).await,
        server.enter_call(ben, scene.voice.id).await,
    ];
    server.check().await;
    for seat in &seats {
        assert_eq!(granted(server, seat), Some(WITH_SOUNDBOARD.to_vec()));
    }
    disturb(server).await;
    for _ in 0..3 {
        assert_eq!(server.check().await, NOTHING);
    }
    let log = read_log(server).await;
    assert!(log.iter().all(|(_, _, alone)| !alone), "{log:#?}");
    let mut transactions: HashMap<(i32, String), usize> = HashMap::new();
    for (pid, began, _) in &log {
        *transactions.entry((*pid, began.clone())).or_default() += 1;
    }
    assert_eq!(transactions.len(), 3, "{log:#?}");
    let reads: BTreeSet<_> = transactions.values().collect();
    assert_eq!(reads.len(), 1, "{log:#?}");
}

/// The statements of the database of `server` that `pg_stat_statements` counted on every
/// connection, by their text, without the statements that read the counts.
async fn statements(server: &TestServer) -> BTreeMap<String, i64> {
    sqlx::query_as::<_, (String, i64)>(
        "select query, sum(calls)::bigint from pg_stat_statements
         where dbid = (select oid from pg_database where datname = current_database())
             and query not like '%pg_stat_%'
         group by query",
    )
    .fetch_all(&server.db)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

/// The counts of [`statements`] once the work that a check started has ended: every
/// transaction that began has ended, and the counts stay the same for 200 ms.
async fn settled(server: &TestServer) -> BTreeMap<String, i64> {
    let started = Instant::now();
    let mut last = statements(server).await;
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let now = statements(server).await;
        let count = |kind: &dyn Fn(&str) -> bool| -> i64 {
            now.iter()
                .filter(|(query, _)| kind(&query.to_lowercase()))
                .map(|(_, calls)| calls)
                .sum()
        };
        let begun = count(&|query| query.starts_with("begin"));
        let ended = count(&|query| query == "commit" || query == "rollback");
        if now == last && begun == ended {
            return now;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the statements did not settle: {now:#?}"
        );
        last = now;
    }
}

/// The read of a page of `events` by the event watcher of the server
/// (`events::watcher::advance`), by its whole text as `pg_stat_statements` keeps it, with its
/// constants numbered after its parameters and its spaces made single. The watcher reads after
/// each commit that can write and on a timer of its own, so a sample can hold any number of
/// its rounds. Each round is one read-only transaction with this one statement: the watcher
/// also reads the receivers of the notifications of a page, but the checks of the samples
/// write no event, so each of its pages there is empty.
const WATCHER_PAGE: &str = "select id, position, ordinal, class, kind, audience_account_id as \
    addressed_to, revalidates_account_id as revalidates, audience->>$4 as audience_kind, \
    audience->>$5 as low, audience->>$6 as high from events where (position, ordinal) > ($1, $3) \
    order by position, ordinal limit $2";
const WATCHER_BEGIN: &str = "begin isolation level serializable read only";

fn spaced(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The counts of `added` without the work of the event watcher: its reads of a page, by their
/// whole text, and for each of them one read-only `begin` and one `commit`. Every other
/// statement keeps its count, also one that shares a part of its text with the watcher's, and
/// a read-only transaction that is not the watcher's.
fn without_the_watcher(added: BTreeMap<String, i64>) -> BTreeMap<String, i64> {
    let rounds: i64 = added
        .iter()
        .filter(|(query, _)| spaced(query) == WATCHER_PAGE)
        .map(|(_, calls)| calls)
        .sum();
    added
        .into_iter()
        .filter(|(query, _)| spaced(query) != WATCHER_PAGE)
        .map(|(query, calls)| {
            let lowered = query.to_lowercase();
            let watcher = if lowered == WATCHER_BEGIN || lowered == "commit" {
                rounds
            } else {
                0
            };
            assert!(
                calls >= watcher,
                "{query}: {calls} for {rounds} reads of the watcher"
            );
            (query, calls - watcher)
        })
        .filter(|(_, calls)| *calls > 0)
        .collect()
}

/// Waits until the event watcher of `server` has read a page of `events`. Its first round
/// after a start reads the state of the log instead, by another statement; every later round
/// reads a page.
async fn watcher_ready(server: &TestServer) {
    let started = Instant::now();
    loop {
        let counted = statements(server).await;
        if counted.keys().any(|query| spaced(query) == WATCHER_PAGE) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the event watcher read no page: {counted:#?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The statements of one room check on every connection of the database, by their text and
/// number, with the work that it started, without the work of the event watcher.
async fn statements_of_a_check(server: &TestServer) -> BTreeMap<String, i64> {
    let before = settled(server).await;
    assert_eq!(server.check().await, NOTHING);
    let added = settled(server)
        .await
        .into_iter()
        .filter_map(|(query, calls)| {
            let added = calls - before.get(&query).copied().unwrap_or(0);
            assert!(added >= 0, "the statement statistics lost {query}");
            (added > 0).then_some((query, added))
        })
        .collect();
    without_the_watcher(added)
}

/// The cost rule of the soundboard (ADR 0524): a room check of a call whose two members hold
/// `play_sounds`, by a role and by a person rule, makes the same statements, each the same
/// number of times, on every connection of the database, as the check of the same call
/// before they held it. A statement of its own, also one in a transaction of its own or on
/// another connection, would add to the counts. One server process uses the database while
/// the counts are taken, its event watcher has ended its first round after the start, and the
/// statements of the watcher are left out by their whole text, so the comparison does not
/// depend on when the watcher reads.
#[tokio::test]
async fn a_room_check_with_holders_makes_the_statements_of_one_without_holders() {
    let Scene {
        server: first,
        owner,
        ann,
        ben,
        voice,
        workspace_id,
    } = Scene::start().await;
    let seats = [
        first.enter_call(&ann, voice.id).await,
        first.enter_call(&ben, voice.id).await,
    ];
    let name: String = sqlx::query_scalar("select current_database()")
        .fetch_one(&first.db)
        .await
        .unwrap();
    for statement in [
        "create extension if not exists pg_stat_statements".to_owned(),
        format!("alter database {name} set pg_stat_statements.track = 'top'"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&first.db)
            .await
            .unwrap();
    }
    // The connections of a new process on the database are opened with the counts on.
    let server = &first.restart().await;
    drop(first);
    watcher_ready(server).await;
    let evictions = server.statement_evictions().await;
    for _ in 0..2 {
        server.check().await;
    }
    let without = statements_of_a_check(server).await;
    for _ in 0..2 {
        assert_eq!(statements_of_a_check(server).await, without);
    }
    assert!(
        without.contains_key("select allow,deny from server_person_overrides where account_id=$1")
    );

    server
        .grant_workspace(
            &owner,
            &ann,
            workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    channel_rule(server, &voice, &ben, SOUNDBOARD_BIT, 0).await;
    server.check().await;
    for seat in &seats {
        assert_eq!(granted(server, seat), Some(WITH_SOUNDBOARD.to_vec()));
    }
    for _ in 0..3 {
        assert_eq!(statements_of_a_check(server).await, without);
    }
    server.require_no_statement_eviction(evictions).await;
}

async fn channel_rule(
    server: &TestServer,
    channel: &Channel,
    member: &Member,
    allow: i64,
    deny: i64,
) {
    sqlx::query(
        "insert into channel_person_overrides (channel_id, workspace_id, account_id, allow, deny)
         values ($1, $2, $3, $4, $5)",
    )
    .bind(channel.id)
    .bind(channel.workspace_id)
    .bind(member.account_id)
    .bind(allow)
    .bind(deny)
    .execute(&server.db)
    .await
    .unwrap();
}

const SOUNDBOARD_BIT: i64 = 1 << WorkspacePermission::PlaySounds as u8;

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
            .grant_workspace(
                owner,
                member,
                scene.workspace_id,
                &[WorkspacePermission::PlaySounds],
            )
            .await;
    }
    channel_rule(server, &scene.voice, ben, SOUNDBOARD_BIT, 0).await;
    channel_rule(server, &scene.voice, &cid, 0, SOUNDBOARD_BIT).await;
    let speak = 1_i64 << WorkspacePermission::Speak as u8;
    channel_rule(server, &scene.voice, &dee, 0, speak).await;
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

/// Holders get `unknown` in a group call and in a direct call, which have no channel: by a
/// role, by a person rule and as the owner; a person without the permission does not. Each
/// of the four joins each kind of call.
#[tokio::test]
async fn the_room_check_gives_unknown_to_holders_in_a_group_call_and_a_direct_call() {
    let group = Group::start(&["ann", "ben", "cid"]).await;
    let server = &group.server;
    let (ann, ben, cid) = (
        group.person("ann"),
        group.person("ben"),
        group.person("cid"),
    );
    let workspace_id = server.default_workspace(&group.owner).await.id;
    server
        .grant_workspace(
            &group.owner,
            ann,
            workspace_id,
            &[WorkspacePermission::PlaySounds],
        )
        .await;
    let voice = server.voice(&group.owner, workspace_id, "lounge").await;
    channel_rule(server, &voice, ben, SOUNDBOARD_BIT, 0).await;
    let everyone = [&group.owner, ann, ben, cid];
    let mut seats = Vec::new();
    for member in everyone {
        seats.push(server.connect(group.join(member).await));
    }
    server.check().await;
    let expected = [
        Some(WITH_SOUNDBOARD.to_vec()),
        Some(WITH_SOUNDBOARD.to_vec()),
        Some(WITH_SOUNDBOARD.to_vec()),
        Some(OPEN.to_vec()),
    ];
    let in_group: Vec<_> = seats.iter().map(|seat| granted(server, seat)).collect();
    assert_eq!(in_group, expected);

    for member in everyone {
        server.leave_call(member).await;
    }
    let seats = [
        server.enter_direct(&group.owner, cid).await,
        server.enter_direct(ann, ben).await,
        server.enter_direct(ben, ann).await,
        server.enter_direct(cid, &group.owner).await,
    ];
    let in_direct: Vec<_> = seats.iter().map(|seat| granted(server, seat)).collect();
    assert_eq!(in_direct, expected);
    assert_eq!(seats[0].room, seats[3].room);
    assert_eq!(seats[1].room, seats[2].room);
}
