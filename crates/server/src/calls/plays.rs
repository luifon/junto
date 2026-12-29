//! The soundboard of a call (ADR 0524): the grant of its track, and the sound that a member
//! plays now, one per member, in `call_sound_plays`. The row is not part of the participant.
//! A play is announced by `call_sound_started`, and its end by `call_sound_ended` when the
//! stop route, the timer of the play or the sweep of a later play removes its row.

use junto_authz::{Request, WorkspacePermission};
use junto_protocol::events::Event;
use junto_protocol::ids::{AccountId, CallId, SoundPlayId};
use junto_protocol::soundboard::{PlayingSound, SoundKind};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::access::Access;
use crate::calls::admission::Standing;
use crate::calls::store::{self, By, CallRow};
use crate::error::{ApiError, ApiResult};
use crate::events;
use crate::media::{Publishing, TrackSource};

/// Adds the source `unknown`, the track of the soundboard, to what a member that may send the
/// microphone may publish, when it may play sounds at the place of its call (ADR 0524).
pub async fn add_soundboard(
    connection: &mut PgConnection,
    wanted: &mut Publishing,
    access: &Access,
    standing: &Standing,
) -> ApiResult<()> {
    if wanted.sources.contains(&TrackSource::Microphone)
        && access.allows(play_request(connection, access, standing).await?)
    {
        wanted.sources.insert(TrackSource::Unknown);
    }
    Ok(())
}

/// The request that the permission function decides for a sound that the account of `access`
/// plays in a call where it has `standing`: `play_sounds` in the channel of the call, without
/// a statement of its own, and in any workspace or voice channel for a direct or group call
/// (ADR 0312).
pub async fn play_request<'a>(
    connection: &mut PgConnection,
    access: &Access,
    standing: &'a Standing,
) -> ApiResult<Request<'a>> {
    Ok(match standing {
        Standing::InChannel(scope) => Request::Channel {
            scope,
            permission: WorkspacePermission::PlaySounds,
        },
        Standing::OutsideChannel => {
            Request::PlaySoundsOutsideChannel(access.plays_sounds(connection).await?)
        }
    })
}

/// The time after the end of a sound at which the server ends its play, for the frames that
/// are still on their way.
pub const END_MARGIN: Duration = Duration::milliseconds(370);

pub(crate) fn stored(kind: SoundKind) -> ApiResult<&'static str> {
    match kind {
        SoundKind::User => Ok("user"),
        SoundKind::Server => Ok("server"),
        SoundKind::Unknown => Err(ApiError::invalid("the kind of a sound is user or server")),
    }
}

/// Stores the play of `account_id` in place of the one it has.
pub async fn start(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call_id: CallId,
    account_id: AccountId,
    sound: &PlayingSound,
    ends_at: OffsetDateTime,
) -> ApiResult<()> {
    sqlx::query(
        "insert into call_sound_plays
             (call_id, account_id, play_id, kind, sound_id, emoji, started_at, ends_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8)
         on conflict (call_id, account_id) do update
             set play_id = excluded.play_id, kind = excluded.kind,
                 sound_id = excluded.sound_id, emoji = excluded.emoji,
                 started_at = excluded.started_at, ends_at = excluded.ends_at",
    )
    .bind(call_id)
    .bind(account_id)
    .bind(sound.play_id)
    .bind(stored(sound.kind)?)
    .bind(sound.sound_id)
    .bind(&sound.emoji)
    .bind(now)
    .bind(ends_at)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn announce_start(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call: &CallRow,
    account_id: AccountId,
    sound: &PlayingSound,
    duration_ms: u32,
) -> ApiResult<()> {
    let started = Event::CallSoundStarted {
        call_id: call.id,
        place: call.place,
        account_id,
        sound: sound.clone(),
        duration_ms,
    };
    events::publish(connection, now, &started).await
}

/// Ends the play `play_id` of `account_id` in a call and announces its end. Returns whether
/// it ended: a play that has ended or was replaced already changes nothing.
pub async fn end(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call_id: CallId,
    account_id: AccountId,
    play_id: SoundPlayId,
) -> ApiResult<bool> {
    let removed = sqlx::query(
        "delete from call_sound_plays
         where call_id = $1 and account_id = $2 and play_id = $3",
    )
    .bind(call_id)
    .bind(account_id)
    .bind(play_id)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if removed == 0 {
        return Ok(false);
    }
    announce_ends(connection, now, call_id, &[(account_id, play_id)]).await?;
    Ok(true)
}

/// Ends every play of a call whose time has passed, and announces each end.
pub async fn end_expired(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call_id: CallId,
) -> ApiResult<()> {
    let ended: Vec<(AccountId, SoundPlayId)> = sqlx::query_as(
        "delete from call_sound_plays where call_id = $1 and ends_at <= $2
         returning account_id, play_id",
    )
    .bind(call_id)
    .bind(now)
    .fetch_all(&mut *connection)
    .await?;
    if ended.is_empty() {
        return Ok(());
    }
    announce_ends(connection, now, call_id, &ended).await
}

async fn announce_ends(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call_id: CallId,
    ended: &[(AccountId, SoundPlayId)],
) -> ApiResult<()> {
    let Some(call) = store::call(&mut *connection, By::Id(call_id), false).await? else {
        return Ok(());
    };
    for &(account_id, play_id) in ended {
        let event = Event::CallSoundEnded {
            call_id,
            place: call.place,
            account_id,
            play_id,
        };
        events::publish(&mut *connection, now, &event).await?;
    }
    Ok(())
}

/// The identifier of the transaction of `connection`, which the timer of a play gives to
/// [`transaction_status`].
pub async fn transaction_id(connection: &mut PgConnection) -> ApiResult<i64> {
    Ok(
        sqlx::query_scalar("select pg_current_xact_id()::text::bigint")
            .fetch_one(connection)
            .await?,
    )
}

/// What became of a transaction that stored a play.
pub enum Outcome {
    Committed,
    Running,
    /// It rolled back, or PostgreSQL no longer knows it.
    NotCommitted,
}

/// What became of the transaction `transaction_id`. PostgreSQL answers `in progress` until
/// the transaction has left the list of running transactions, so a transaction that it
/// answers `committed` for is seen by every snapshot taken after the answer.
pub async fn transaction_status(
    connection: &mut PgConnection,
    transaction_id: i64,
) -> ApiResult<Outcome> {
    let status: Option<String> = sqlx::query_scalar("select pg_xact_status($1::text::xid8)")
        .bind(transaction_id)
        .fetch_one(connection)
        .await?;
    Ok(match status.as_deref() {
        Some("committed") => Outcome::Committed,
        Some("in progress") => Outcome::Running,
        _ => Outcome::NotCommitted,
    })
}

/// The stored play `play_id`: its call, its account and its end.
pub async fn stored_end(
    connection: &mut PgConnection,
    play_id: SoundPlayId,
) -> ApiResult<Option<(CallId, AccountId, OffsetDateTime)>> {
    Ok(sqlx::query_as(
        "select call_id, account_id, ends_at from call_sound_plays where play_id = $1",
    )
    .bind(play_id)
    .fetch_optional(connection)
    .await?)
}

/// Ends every play: at the start of the server, because a sound plays only on the device
/// that sends it.
pub async fn end_every(connection: &mut PgConnection) -> ApiResult<u64> {
    Ok(sqlx::query("delete from call_sound_plays")
        .execute(connection)
        .await?
        .rows_affected())
}
