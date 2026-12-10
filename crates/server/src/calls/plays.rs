//! The sound of a soundboard that a member of a call plays now (ADR 0524): one per member, in
//! `call_sound_plays`. Each end announces the participant again.

use junto_protocol::ids::{AccountId, CallId, SoundId, SoundPlayId};
use junto_protocol::soundboard::{PlayingSound, SoundKind};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::calls::store::{self, By, CallRow};
use crate::error::{ApiError, ApiResult};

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

pub(crate) fn read_kind(text: &str) -> ApiResult<SoundKind> {
    match text {
        "user" => Ok(SoundKind::User),
        "server" => Ok(SoundKind::Server),
        other => Err(ApiError::internal(&format_args!(
            "stored sound kind {other}"
        ))),
    }
}

/// The play of a member as the participant shows it.
pub(crate) fn playing(
    play_id: Option<SoundPlayId>,
    kind: Option<String>,
    sound_id: Option<SoundId>,
    emoji: Option<String>,
) -> ApiResult<Option<PlayingSound>> {
    let (Some(play_id), Some(kind)) = (play_id, kind) else {
        return Ok(None);
    };
    Ok(Some(PlayingSound {
        play_id,
        kind: read_kind(&kind)?,
        sound_id,
        emoji,
    }))
}

/// Stores the play of `account_id` in place of the one it has, and announces the participant.
pub async fn start(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call: &CallRow,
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
    .bind(call.id)
    .bind(account_id)
    .bind(sound.play_id)
    .bind(stored(sound.kind)?)
    .bind(sound.sound_id)
    .bind(&sound.emoji)
    .bind(now)
    .bind(ends_at)
    .execute(&mut *connection)
    .await?;
    store::announce_participant(connection, now, call, account_id).await
}

/// The call, the account and the stored end of the play `play_id`, when it is stored: for a
/// request whose commit ended with an error after it applied.
pub async fn committed_play(
    app: &crate::state::AppState,
    play_id: SoundPlayId,
) -> ApiResult<Option<(CallId, AccountId, OffsetDateTime)>> {
    crate::read!(app, |connection| {
        Ok(sqlx::query_as(
            "select call_id, account_id, ends_at from call_sound_plays where play_id = $1",
        )
        .bind(play_id)
        .fetch_optional(&mut *connection)
        .await?)
    })
}

/// Removes the play of `account_id` in a call, or only the play `play_id`, without an
/// announcement: for a caller that announces the participant itself. Returns whether one
/// was removed.
pub async fn remove(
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

/// Ends the play of `account_id`, or only the play `play_id`, and announces the participant
/// when one ended. Returns whether one ended.
pub async fn end(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call: &CallRow,
    account_id: AccountId,
    play_id: Option<SoundPlayId>,
) -> ApiResult<bool> {
    if !remove(&mut *connection, call.id, account_id, play_id).await? {
        return Ok(false);
    }
    store::announce_participant(connection, now, call, account_id).await?;
    Ok(true)
}

/// Ends the plays of the members of a call whose microphone is blocked.
pub async fn end_blocked(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    call_id: CallId,
) -> ApiResult<()> {
    let ended: Vec<AccountId> = sqlx::query_scalar(
        "delete from call_sound_plays p
         using call_microphone_blocks b
         where p.call_id = $1 and b.call_id = p.call_id and b.account_id = p.account_id
         returning p.account_id",
    )
    .bind(call_id)
    .fetch_all(&mut *connection)
    .await?;
    announce(
        connection,
        now,
        ended.into_iter().map(|account| (call_id, account)),
    )
    .await
}

/// Ends every play whose time has passed (`all` false), or every play (`all` true), and
/// announces each participant. Returns the number of plays that ended.
pub async fn end_due(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    all: bool,
) -> ApiResult<usize> {
    let ended: Vec<(CallId, AccountId)> = sqlx::query_as(
        "delete from call_sound_plays where $2 or ends_at <= $1
         returning call_id, account_id",
    )
    .bind(now)
    .bind(all)
    .fetch_all(&mut *connection)
    .await?;
    let count = ended.len();
    announce(connection, now, ended.into_iter()).await?;
    Ok(count)
}

async fn announce(
    connection: &mut PgConnection,
    now: OffsetDateTime,
    ended: impl Iterator<Item = (CallId, AccountId)>,
) -> ApiResult<()> {
    for (call_id, account_id) in ended {
        if let Some(call) = store::call(&mut *connection, By::Id(call_id), false).await? {
            store::announce_participant(&mut *connection, now, &call, account_id).await?;
        }
    }
    Ok(())
}
