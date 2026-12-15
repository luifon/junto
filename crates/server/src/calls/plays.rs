//! The soundboard of a call (ADR 0524): the grant of its track, and the sound that a member
//! plays now, one per member, in `call_sound_plays`. The row is not part of the participant.
//! A play is announced by `call_sound_started`, and its end by `call_sound_ended` when the
//! stop route, the timer of the play or the sweep of a later play removes its row.

use junto_authz::{Request, ServerPermission};
use junto_protocol::events::Event;
use junto_protocol::ids::{AccountId, CallId, SoundPlayId};
use junto_protocol::soundboard::{PlayingSound, SoundKind};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::access::Access;
use crate::calls::store::{self, By, CallRow};
use crate::error::{ApiError, ApiResult};
use crate::events;
use crate::media::{Publishing, TrackSource};

/// Adds the source `unknown`, the track of the soundboard, to what a member that may send the
/// microphone may publish, when its access holds `use_soundboard` (ADR 0524).
pub fn add_soundboard(wanted: &mut Publishing, access: &Access) {
    let soundboard = Request::Server(ServerPermission::UseSoundboard);
    if wanted.sources.contains(&TrackSource::Microphone) && access.allows(soundboard) {
        wanted.sources.insert(TrackSource::Unknown);
    }
}

/// The time after the end of a sound at which the server ends its play, for the frames that
/// are still on their way.
pub const END_MARGIN: Duration = Duration::milliseconds(250);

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

/// Announces the play that [`start`] stored.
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
