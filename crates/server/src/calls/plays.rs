//! The sound of a soundboard that a member of a call plays now (ADR 0524): one per member, in
//! `call_sound_plays`. The row is not part of the participant and no change of it is
//! announced.

use std::collections::HashSet;

use junto_protocol::ServerPermissions;
use junto_protocol::ids::{AccountId, CallId, SoundPlayId};
use junto_protocol::soundboard::{PlayingSound, SoundKind};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::error::{ApiError, ApiResult};
use crate::media::{Publishing, TrackSource};
use crate::state::AppState;

/// The time limit of the read of [`holders`], the wait for its connection included.
pub const HOLDERS_TIME_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The accounts of a call that hold `use_soundboard`, as one room check read them.
pub enum Holders {
    Read(HashSet<AccountId>),
    /// The read failed or took too long: nobody gets the track of the soundboard.
    Unread,
}

impl Holders {
    /// Adds the source `unknown`, the track of the soundboard, to what an account that may
    /// send the microphone may publish, when it holds `use_soundboard`.
    pub fn add_to(&self, wanted: &mut Publishing, account_id: AccountId) {
        let holds = match self {
            Self::Read(holders) => holders.contains(&account_id),
            Self::Unread => false,
        };
        if holds && wanted.sources.contains(&TrackSource::Microphone) {
            wanted.sources.insert(TrackSource::Unknown);
        }
    }
}

/// Whether each active account that is a member of the call, or is moved into it, is the
/// owner, the permission bits of its server roles, and its person rule of the server.
type Standing = (AccountId, bool, Vec<i64>, Option<i64>, Option<i64>);

/// Reads who of a call holds `use_soundboard`: one statement on a connection of its own,
/// outside every transaction of the room check, within [`HOLDERS_TIME_LIMIT`] (ADR 0524).
pub async fn holders(app: &AppState, call_id: CallId) -> Holders {
    let read = tokio::time::timeout(HOLDERS_TIME_LIMIT, async {
        let mut connection = app.database.pool().acquire().await?;
        sqlx::query_as::<_, Standing>(
            "select a.id, coalesce(s.owner_account_id = a.id, false),
                    array(select r.permissions from account_server_roles x
                          join server_roles r on r.id = x.role_id
                          where x.account_id = a.id),
                    o.allow, o.deny
             from accounts a
             cross join server_state s
             left join server_person_overrides o on o.account_id = a.id
             where a.status = 'active'
               and a.id in (select account_id from call_members where call_id = $1
                            union
                            select account_id from call_moves where to_call_id = $1)",
        )
        .bind(call_id)
        .fetch_all(&mut *connection)
        .await
    })
    .await;
    let standings = match read {
        Ok(Ok(standings)) => standings,
        Ok(Err(error)) => {
            tracing::warn!(call = %call_id, %error, "{UNREAD}");
            return Holders::Unread;
        }
        Err(_) => {
            tracing::warn!(call = %call_id, "{UNREAD}: the read took too long");
            return Holders::Unread;
        }
    };
    let mut unknown = None;
    let held = standings
        .into_iter()
        .filter(|standing| match holds(standing) {
            Some(holds) => holds,
            None => {
                unknown = Some(standing.0);
                false
            }
        })
        .map(|standing| standing.0)
        .collect();
    if let Some(account_id) = unknown {
        tracing::warn!(
            account = %account_id,
            "unknown server permission bits; the account gets no track of the soundboard"
        );
    }
    Holders::Read(held)
}

const UNREAD: &str = "use_soundboard could not be read; nobody in the call gets the track of the \
                      soundboard";

/// Whether one account holds `use_soundboard`, or `None` when its stored permission bits are
/// unknown to the server.
fn holds((_, owner, roles, allow, deny): &Standing) -> Option<bool> {
    let stored = |bits: i64| {
        u64::try_from(bits)
            .ok()
            .and_then(ServerPermissions::from_bits)
    };
    let actor = junto_authz::Actor {
        position: if *owner {
            junto_authz::Position::Owner
        } else {
            junto_authz::Position::Member
        },
        server_roles: roles
            .iter()
            .map(|bits| stored(*bits))
            .collect::<Option<_>>()?,
        server_override: match (allow, deny) {
            (Some(allow), Some(deny)) => {
                junto_authz::ServerOverride::new(stored(*allow)?, stored(*deny)?).ok()?
            }
            _ => Default::default(),
        },
    };
    let soundboard = junto_authz::Request::Server(junto_authz::ServerPermission::UseSoundboard);
    Some(junto_authz::authorize(&actor, &soundboard).is_allowed())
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
