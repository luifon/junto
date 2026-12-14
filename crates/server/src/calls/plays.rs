//! The soundboard of a call (ADR 0524): the grant of its track, and the sound that a member
//! plays now, one per member, in `call_sound_plays`. The row is not part of the participant
//! and no change of it is announced.

use junto_authz::{Request, ServerPermission};
use junto_protocol::ids::{AccountId, CallId, SoundPlayId};
use junto_protocol::soundboard::{PlayingSound, SoundKind};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::access::Access;
use crate::error::{ApiError, ApiResult};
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

/// Ends the play of `account_id` in a call, or only the play `play_id`. Returns whether one
/// ended.
pub async fn end(
    connection: &mut PgConnection,
    call_id: CallId,
    account_id: AccountId,
    play_id: Option<SoundPlayId>,
) -> ApiResult<bool> {
    let removed = sqlx::query(
        "delete from call_sound_plays
         where call_id = $1 and account_id = $2 and ($3::uuid is null or play_id = $3)",
    )
    .bind(call_id)
    .bind(account_id)
    .bind(play_id)
    .execute(connection)
    .await?
    .rows_affected();
    Ok(removed > 0)
}

/// Ends every play: at the start of the server, because a sound plays only on the device
/// that sends it.
pub async fn end_every(connection: &mut PgConnection) -> ApiResult<u64> {
    Ok(sqlx::query("delete from call_sound_plays")
        .execute(connection)
        .await?
        .rows_affected())
}
