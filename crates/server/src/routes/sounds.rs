//! The soundboard of the server (ADR 0524).

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use junto_authz::{Request, ServerPermission};
use junto_protocol::audit::AuditEvent;
use junto_protocol::error::ErrorCode;
use junto_protocol::events::Event;
use junto_protocol::ids::SoundId;
use junto_protocol::soundboard::{
    self, AddServerSound, ChangeServerSound, LARGEST_FILE_BYTES, MOST_SOUNDS, ServerSound,
};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::access::Access;
use crate::audit::{self, About};
use crate::error::{ApiError, ApiResult};
use crate::events;
use crate::extract::{ApiJson, ApiPath, ApiQuery, Bearer};
use crate::messages::uploads;
use crate::recordings::files;
use crate::state::AppState;
use crate::{read, transact};

/// The name of the file of a sound in its directory.
pub const SOUND_FILE: &str = "sound.wav";

type Row = (SoundId, String, Option<String>, i32, i32, String);

fn sound((id, name, emoji, duration_ms, size, sha256): Row) -> ApiResult<ServerSound> {
    let count = |value: i32| u32::try_from(value).map_err(|error| ApiError::internal(&error));
    Ok(ServerSound {
        id,
        name,
        emoji,
        duration_ms: count(duration_ms)?,
        size: count(size)?,
        sha256,
    })
}

fn place(id: SoundId) -> files::Place {
    files::Place::sound(id)
}

fn emoji(text: Option<&str>) -> ApiResult<Option<String>> {
    text.map(|text| {
        junto_protocol::emoji::canonical(text)
            .map(str::to_owned)
            .ok_or_else(|| ApiError::invalid("the emoji of a sound is one standard emoji"))
    })
    .transpose()
}

fn name(text: &str) -> ApiResult<String> {
    soundboard::name(text).map_err(|error| ApiError::invalid(error.to_string()))
}

/// The unique index of the names of the sounds that are not removed (migration 0068).
const NAME_INDEX: &str = "server_sounds_name";

fn name_taken() -> ApiError {
    ApiError::conflict("the soundboard has a sound of this name already")
}

async fn require_unique(
    connection: &mut PgConnection,
    name: &str,
    other_than: Option<SoundId>,
) -> ApiResult<()> {
    let names: Vec<(SoundId, String)> =
        sqlx::query_as("select id, name from server_sounds where removed_at is null")
            .fetch_all(connection)
            .await?;
    if names
        .iter()
        .any(|(id, held)| Some(*id) != other_than && soundboard::same_name(held, name))
    {
        return Err(name_taken());
    }
    Ok(())
}

/// The error of a statement that stores a name. PostgreSQL's `lower` differs from Rust's for
/// some characters, so the index can refuse a name that [`require_unique`] let pass.
fn storing_name(error: sqlx::Error) -> ApiError {
    let taken = error.as_database_error().is_some_and(|database| {
        database.is_unique_violation() && database.constraint() == Some(NAME_INDEX)
    });
    if taken { name_taken() } else { error.into() }
}

/// Requires `play_sounds` in a workspace or voice channel of the caller, or
/// `manage_soundboard` (ADR 0312).
async fn require_reader(
    connection: &mut PgConnection,
    bearer: &Bearer,
    now: OffsetDateTime,
) -> ApiResult<()> {
    let access = Access::open(connection, bearer, now).await?;
    let plays = access.plays_sounds(connection).await?;
    access.require(Request::ReadSoundboard(plays))
}

/// The sounds of the soundboard of the server, oldest first. The caller holds the workspace
/// permission `play_sounds` in a workspace or a voice channel, or `manage_soundboard`.
#[utoipa::path(
    get,
    path = "/api/v1/server/sounds",
    tag = "soundboard",
    security(("session" = [])),
    responses((status = 200, body = [ServerSound]), ApiError)
)]
pub async fn list_sounds(
    State(app): State<AppState>,
    bearer: Bearer,
) -> ApiResult<Json<Vec<ServerSound>>> {
    let now = app.now();
    read!(app, |connection| {
        require_reader(connection, &bearer, now).await?;
        let rows: Vec<Row> = sqlx::query_as(
            "select id, name, emoji, duration_ms, size, sha256 from server_sounds
             where removed_at is null order by added_at, id",
        )
        .fetch_all(connection)
        .await?;
        rows.into_iter().map(sound).collect::<ApiResult<Vec<_>>>()
    })
    .map(Json)
}

/// The file of one sound, in the canonical form. The caller holds the workspace
/// permission `play_sounds` in a workspace or a voice channel, or `manage_soundboard`.
#[utoipa::path(
    get,
    path = "/api/v1/server/sounds/{sound_id}/file",
    tag = "soundboard",
    params(("sound_id" = SoundId, Path)),
    security(("session" = [])),
    responses((status = 200, content((inline(super::recordings::FileBytes) = "audio/wav"))), ApiError)
)]
pub async fn download_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(id): ApiPath<SoundId>,
) -> ApiResult<Response> {
    let now = app.now();
    let held = read!(app, |connection| {
        require_reader(connection, &bearer, now).await?;
        let row: Option<Row> = sqlx::query_as(
            "select id, name, emoji, duration_ms, size, sha256 from server_sounds
             where id = $1 and removed_at is null",
        )
        .bind(id)
        .fetch_optional(connection)
        .await?;
        row.map(sound).transpose()?.ok_or_else(ApiError::not_found)
    })?;
    let root = uploads::root(&app)?.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || {
        let mut file = files::open(&root, &place(id).with(SOUND_FILE))?;
        let mut bytes = Vec::with_capacity(LARGEST_FILE_BYTES);
        file.by_ref()
            .take(LARGEST_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    })
    .await
    .map_err(|error| ApiError::internal(&error))?
    .map_err(|error| ApiError::internal(&error))?;
    if uploads::hash(&bytes) != held.sha256 {
        return Err(ApiError::internal(&format_args!(
            "the file of the sound {id} differs from its SHA-256"
        )));
    }
    let header =
        |value: &str| HeaderValue::from_str(value).map_err(|error| ApiError::internal(&error));
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static(soundboard::MEDIA_TYPE),
        ),
        (header::ETAG, header(&format!("\"{}\"", held.sha256))?),
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-cache"),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((headers, bytes).into_response())
}

/// The routes of `/api/v1/server/sounds`. The body of an added sound is bounded by the
/// largest sound, by a layer of the add only (ADR 0524).
pub fn listed_and_added() -> utoipa_axum::router::UtoipaMethodRouter<AppState> {
    let (mut schemas, mut paths, listed) = utoipa_axum::routes!(list_sounds);
    let (added_schemas, added_paths, added) = utoipa_axum::routes!(add_sound);
    schemas.extend(added_schemas);
    paths.merge(added_paths);
    let added = added.route_layer(axum::middleware::from_fn(bounded_body));
    (schemas, paths, listed.merge(added))
}

/// Refuses a body larger than the largest sound, with the answer of the body middleware to a
/// body that is too large (ADR 0013). That middleware has read the whole body already.
async fn bounded_body(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let (parts, body) = request.into_parts();
    match axum::body::to_bytes(body, LARGEST_FILE_BYTES).await {
        Ok(bytes) => {
            next.run(axum::extract::Request::from_parts(parts, bytes.into()))
                .await
        }
        Err(_) => ApiError::invalid(format!(
            "the request body is larger than {LARGEST_FILE_BYTES} bytes"
        ))
        .into_response(),
    }
}

/// Adds a sound. The body is the file in the canonical form: RIFF WAVE, PCM, 48,000 Hz, one
/// channel, 16 bits, 1 to 480,000 samples, and no other chunk; anything else is refused. The
/// caller holds `manage_soundboard`.
#[utoipa::path(
    post,
    path = "/api/v1/server/sounds",
    tag = "soundboard",
    params(AddServerSound),
    request_body(content((inline(super::recordings::FileBytes) = "audio/wav"))),
    security(("session" = [])),
    responses((status = 201, body = ServerSound), ApiError)
)]
pub async fn add_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiQuery(query): ApiQuery<AddServerSound>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<ServerSound>)> {
    let now = app.now();
    crate::proof::limit(&app.attachment_writes, bearer.0, now)?;
    read!(app, |connection| {
        Access::open(connection, &bearer, now)
            .await?
            .require(Request::Server(ServerPermission::ManageSoundboard))
    })?;
    let name = name(&query.name)?;
    let emoji = emoji(query.emoji.as_deref())?;
    let canonical = soundboard::validate(&body).map_err(|error| {
        ApiError::invalid(format!(
            "a sound is a WAV file of the canonical form: {error}"
        ))
    })?;
    let root = uploads::root(&app)?.to_path_buf();
    let free = uploads::free(&app).await;
    let needed = app
        .storage_reserve_bytes()
        .saturating_add(body.len() as u64);
    if free.is_none_or(|free| free < needed) {
        return Err(ApiError::new(
            ErrorCode::StorageLow,
            "the server has too little free disk space for a new file operation",
        ));
    }
    let id = SoundId::generate();
    let held = ServerSound {
        id,
        name,
        emoji,
        duration_ms: canonical.duration_ms(),
        size: u32::try_from(body.len()).map_err(|error| ApiError::internal(&error))?,
        sha256: uploads::hash(&body),
    };
    crate::error::mark_possible_change();
    let written = root.clone();
    let stored = tokio::task::spawn_blocking(move || {
        files::create_synced_directory(&written, &place(id))?;
        files::write_new(&written, &place(id).with(SOUND_FILE), &body)
    })
    .await
    .map_err(|error| ApiError::internal(&error))
    .and_then(|written| written.map_err(|error| ApiError::internal(&error)));
    if let Err(error) = stored {
        discard(root, id).await;
        return Err(error);
    }
    let reached_commit = AtomicBool::new(false);
    let attempts = Attempts {
        app: &app,
        reached_commit: &reached_commit,
    };
    let added = async {
        transact!(attempts, |connection| {
            let access = Access::open(connection, &bearer, now).await?;
            access.require(Request::Server(ServerPermission::ManageSoundboard))?;
            add(connection, &access, now, &held).await?;
            reached_commit.store(true, Ordering::SeqCst);
            Ok(())
        })
    }
    .await;
    if let Err(error) = added {
        if reached_commit.load(Ordering::SeqCst) {
            tracing::warn!(
                sound = %id,
                "the file of a sound stays: its row may have committed although its commit ended with an error"
            );
        } else {
            discard(root, id).await;
        }
        return Err(error);
    }
    Ok((StatusCode::CREATED, Json(held)))
}

/// The database of the add of a sound. Each attempt starts without its commit reached, so an
/// attempt that gets no connection or cannot begin, after one whose commit was refused,
/// deletes the directory (ADR 0524).
struct Attempts<'a> {
    app: &'a AppState,
    reached_commit: &'a AtomicBool,
}

impl Attempts<'_> {
    async fn acquire_for_transaction(
        &self,
        attempt: &crate::database::Attempt,
    ) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, sqlx::Error> {
        self.reached_commit.store(false, Ordering::SeqCst);
        self.app.acquire_for_transaction(attempt).await
    }

    async fn finish<T>(
        &self,
        mode: crate::database::Mode,
        transaction: sqlx::Transaction<'_, sqlx::Postgres>,
        outcome: ApiResult<T>,
        attempt: &mut crate::database::Attempt,
    ) -> crate::database::Step<ApiResult<T>> {
        self.app.finish(mode, transaction, outcome, attempt).await
    }
}

/// Deletes the directory of a sound that was not added.
async fn discard(root: std::path::PathBuf, id: SoundId) {
    let removed = tokio::task::spawn_blocking(move || files::remove(&root, &place(id))).await;
    if !matches!(removed, Ok(Ok(()))) {
        tracing::warn!(sound = %id, "the file of a sound that was not added stays");
    }
}

async fn add(
    connection: &mut PgConnection,
    access: &Access,
    now: OffsetDateTime,
    held: &ServerSound,
) -> ApiResult<()> {
    sqlx::query("lock table server_sounds in exclusive mode")
        .execute(&mut *connection)
        .await?;
    let count: i64 =
        sqlx::query_scalar("select count(*) from server_sounds where removed_at is null")
            .fetch_one(&mut *connection)
            .await?;
    if count >= MOST_SOUNDS as i64 {
        return Err(ApiError::limit_reached(format!(
            "the soundboard has {MOST_SOUNDS} sounds, which is the most that it holds"
        )));
    }
    require_unique(connection, &held.name, None).await?;
    sqlx::query(
        "insert into server_sounds
             (id, name, emoji, duration_ms, size, sha256, added_by, added_at, changed_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
    )
    .bind(held.id)
    .bind(&held.name)
    .bind(&held.emoji)
    .bind(i32::try_from(held.duration_ms).map_err(|error| ApiError::internal(&error))?)
    .bind(i32::try_from(held.size).map_err(|error| ApiError::internal(&error))?)
    .bind(&held.sha256)
    .bind(access.account_id)
    .bind(now)
    .execute(&mut *connection)
    .await
    .map_err(storing_name)?;
    audit::record(
        connection,
        now,
        Some(access.account_id),
        About::Server,
        &AuditEvent::ServerSoundAdded {
            sound_id: held.id,
            name: held.name.clone(),
            emoji: held.emoji.clone(),
            duration_ms: held.duration_ms,
            sha256: held.sha256.clone(),
        },
    )
    .await?;
    let event = Event::ServerSoundAdded {
        sound: held.clone(),
    };
    events::publish(connection, now, &event).await
}

/// Changes the name or the emoji of a sound. With `replaces`, a sound whose name or emoji
/// differs from it is not changed, and the answer is `conflict`. The caller holds
/// `manage_soundboard`.
#[utoipa::path(
    patch,
    path = "/api/v1/server/sounds/{sound_id}",
    tag = "soundboard",
    params(("sound_id" = SoundId, Path)),
    request_body = ChangeServerSound,
    security(("session" = [])),
    responses((status = 200, body = ServerSound), ApiError)
)]
pub async fn change_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(id): ApiPath<SoundId>,
    ApiJson(body): ApiJson<ChangeServerSound>,
) -> ApiResult<Json<ServerSound>> {
    let now = app.now();
    let new_name = body.name.as_deref().map(name).transpose()?;
    let new_emoji = body
        .emoji
        .as_ref()
        .map(|emoji_text| emoji(emoji_text.as_deref()))
        .transpose()?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::Server(ServerPermission::ManageSoundboard))?;
        sqlx::query("lock table server_sounds in exclusive mode")
            .execute(&mut *connection)
            .await?;
        let row: Option<Row> = sqlx::query_as(
            "select id, name, emoji, duration_ms, size, sha256 from server_sounds
             where id = $1 and removed_at is null",
        )
        .bind(id)
        .fetch_optional(&mut *connection)
        .await?;
        let old = row
            .map(sound)
            .transpose()?
            .ok_or_else(ApiError::not_found)?;
        if let Some(read) = &body.replaces
            && (read.name != old.name || read.emoji != old.emoji)
        {
            return Err(ApiError::conflict(
                "the sound has another name or emoji than the one in \"replaces\"",
            ));
        }
        let changed = ServerSound {
            name: new_name.clone().unwrap_or_else(|| old.name.clone()),
            emoji: new_emoji.clone().unwrap_or_else(|| old.emoji.clone()),
            ..old.clone()
        };
        if changed == old {
            return Ok(changed);
        }
        require_unique(&mut *connection, &changed.name, Some(id)).await?;
        sqlx::query(
            "update server_sounds set name = $2, emoji = $3, changed_at = $4 where id = $1",
        )
        .bind(id)
        .bind(&changed.name)
        .bind(&changed.emoji)
        .bind(now)
        .execute(&mut *connection)
        .await
        .map_err(storing_name)?;
        audit::record(
            connection,
            now,
            Some(access.account_id),
            About::Server,
            &AuditEvent::ServerSoundChanged {
                sound_id: id,
                name: changed.name.clone(),
                emoji: changed.emoji.clone(),
            },
        )
        .await?;
        let event = Event::ServerSoundChanged {
            sound: changed.clone(),
        };
        events::publish(connection, now, &event).await?;
        Ok(changed)
    })
    .map(Json)
}

/// Removes a sound. Its file is deleted later, after a backup that runs (ADR 0018). The
/// caller holds `manage_soundboard`.
#[utoipa::path(
    delete,
    path = "/api/v1/server/sounds/{sound_id}",
    tag = "soundboard",
    params(("sound_id" = SoundId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn remove_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(id): ApiPath<SoundId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::Server(ServerPermission::ManageSoundboard))?;
        let name: Option<String> = sqlx::query_scalar(
            "update server_sounds set removed_at = $2
             where id = $1 and removed_at is null returning name",
        )
        .bind(id)
        .bind(now)
        .fetch_optional(&mut *connection)
        .await?;
        let name = name.ok_or_else(ApiError::not_found)?;
        audit::record(
            connection,
            now,
            Some(access.account_id),
            About::Server,
            &AuditEvent::ServerSoundRemoved { sound_id: id, name },
        )
        .await?;
        events::publish(connection, now, &Event::ServerSoundRemoved { sound_id: id }).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes the files of removed sounds and then their rows, unless a backup runs.
pub async fn cleanup(app: &AppState) -> ApiResult<()> {
    let Some(root) = app.config.attachments_directory.clone() else {
        return Ok(());
    };
    let now = app.now();
    let removed: Option<Vec<SoundId>> = transact!(app, |connection| {
        if crate::backup::held(&mut *connection, now).await? {
            return Ok(None);
        }
        Ok(Some(
            sqlx::query_scalar(
                "select id from server_sounds where removed_at < $1
                 order by removed_at, id limit $2",
            )
            .bind(now - time::Duration::minutes(1))
            .bind(i64::from(app.config.limits.maintenance_batch))
            .fetch_all(connection)
            .await?,
        ))
    })?;
    for id in removed.unwrap_or_default() {
        let within = root.clone();
        let deleted = tokio::task::spawn_blocking(move || files::remove(&within, &place(id)))
            .await
            .map_err(|error| ApiError::internal(&error))?;
        if let Err(error) = deleted {
            tracing::warn!(sound = %id, %error, "the removal of the file of a sound will be retried");
            continue;
        }
        transact!(app, |connection| {
            sqlx::query("delete from server_sounds where id = $1 and removed_at is not null")
                .bind(id)
                .execute(connection)
                .await?;
            Ok(())
        })?;
    }
    Ok(())
}
