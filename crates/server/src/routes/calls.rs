//! The routes of calls (ADR 0501 to ADR 0514). Each changes the server's record of a call in
//! one transaction; the admission check carries the change to the media server.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use junto_authz::{ChannelScope, Participation, Request, WorkspacePermission};
use junto_protocol::audit::AuditEvent;
use junto_protocol::call::{
    AnswerEntryRequest, CallInvitation, CallJoin, CallJoinQuery, CallMove, CallPlace, ChannelCall,
    DirectMute, EndScreenShareQuery, EntryOutcome, EntryRequest, InvitationOutcome, InviteToCall,
    LeaveCallQuery, LeaveReason, MAX_SHARES, MeetingEnd, MoveOutcome, MoveParticipant,
    MuteDirectConversation, OwnCallState, OwnCallView, ReportCallState, ReportScreenShare,
    ReportWatching, SetVoiceChannelStatus, ShareAudio, ShareShows, UpdateCallSettings, ViewerQuery,
};
use junto_protocol::error::ErrorCode;
use junto_protocol::events::{Cursor, Event};
use junto_protocol::ids::{
    AccountId, CallInvitationId, CallMoveId, ChannelId, EntryRequestId, SoundPlayId,
};
use junto_protocol::soundboard::{
    LONGEST_SECONDS, PlaySound, PlayingSound, SoundKind, SoundPlayed,
};
use junto_protocol::structure::{Channel, ChannelKind};
use sqlx::{AssertSqlSafe, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::access::{Access, ChannelRecord};
use crate::audit::{self, About};
use crate::calls::admission::{may_be_at, standing_at};
use crate::calls::entry::{self, Fresh, Pass, not_in_call};
use crate::calls::plays;
use crate::calls::store::{
    self, By, CallRow, INVITATION_COLUMNS, MOVE_COLUMNS, MemberRow, MoveRow,
};
use crate::db::StoredText;
use crate::error::{ApiError, ApiResult};
use crate::events;
use crate::extract::{ApiJson, ApiPath, ApiQuery, Bearer};
use crate::media::TrackSource;
use crate::proof;
use crate::state::{AppState, WeakState};
use crate::{read, transact};

/// A voice channel that the caller may see.
pub(super) struct Voice {
    pub(super) record: ChannelRecord,
    pub(super) scope: ChannelScope,
    pub(super) place: CallPlace,
}

impl Voice {
    pub(super) fn about(&self) -> About {
        About::Channel(self.record.channel.workspace_id, self.record.channel.id)
    }
}

/// A visible, open voice channel for a change. Entry separately requires connect;
/// an archived voice channel has no call and takes no change (ADR 0410).
pub(super) async fn voice(
    connection: &mut PgConnection,
    access: &Access,
    channel_id: ChannelId,
) -> ApiResult<Voice> {
    let voice = seen_voice(connection, access, channel_id).await?;
    voice.record.require_open()?;
    Ok(voice)
}

/// A voice channel that the caller sees, archived or not, for a route that only reads.
async fn seen_voice(
    connection: &mut PgConnection,
    access: &Access,
    channel_id: ChannelId,
) -> ApiResult<Voice> {
    let (record, scope) = access.channel(connection, channel_id).await?;
    access.require(Request::Channel {
        scope: &scope,
        permission: WorkspacePermission::ViewChannel,
    })?;
    if record.channel.kind != ChannelKind::Voice {
        return Err(ApiError::conflict("calls take place in voice channels"));
    }
    let place = CallPlace::Channel {
        workspace_id: record.channel.workspace_id,
        channel_id,
    };
    Ok(Voice {
        record,
        scope,
        place,
    })
}

/// The call of a voice channel, locked for a change, and the member row of the caller, who
/// is inside it (ADR 0517). A caller with a seat that the admission check has not seen is
/// not inside.
pub(super) async fn inside(
    connection: &mut PgConnection,
    access: &Access,
    voice: &Voice,
) -> ApiResult<(CallRow, MemberRow)> {
    let call = store::call(&mut *connection, By::Place(voice.place), true)
        .await?
        .ok_or_else(not_in_call)?;
    let member = store::member_of(&mut *connection, access.account_id, true)
        .await?
        .filter(|member| member.call_id == call.id)
        .ok_or_else(not_in_call)?;
    if !store::is_inside(connection, call.id, access.account_id).await? {
        return Err(not_in_call());
    }
    Ok((call, member))
}

/// The call of a voice channel, locked for a change, and one member of it, for a moderator.
///
/// A moderator who may not read who is inside gets `not_in_call` for every account, so that
/// the answer does not tell who is inside (ADR 0504, ADR 0517).
async fn member_in(
    connection: &mut PgConnection,
    access: &Access,
    voice: &Voice,
    account_id: AccountId,
) -> ApiResult<(CallRow, MemberRow)> {
    let call = moderated(&mut *connection, access, voice).await?;
    let call = call.ok_or_else(ApiError::not_found)?;
    let member = store::member_of(connection, account_id, true)
        .await?
        .filter(|member| member.call_id == call.id)
        .ok_or_else(ApiError::not_found)?;
    Ok((call, member))
}

/// The call of a voice channel, locked for a change, for a caller who changes what another
/// person in it may do. `None` when the channel has no call.
///
/// The answer must not tell who is inside. A caller who may not read that gets
/// `not_in_call`, whether or not the channel has a call: when the call hides who is inside
/// and the caller is not inside it, and when the channel has no call and its setting hides
/// who is inside.
async fn moderated(
    connection: &mut PgConnection,
    access: &Access,
    voice: &Voice,
) -> ApiResult<Option<CallRow>> {
    let call = store::call(&mut *connection, By::Place(voice.place), true).await?;
    let reads = match &call {
        Some(call) => store::reads(connection, call, access.account_id).await?,
        None => !voice.record.channel.hides_occupants,
    };
    if !reads {
        return Err(not_in_call());
    }
    Ok(call)
}

/// The call that the caller's account is in, when the calling device is the one in it and
/// the account may still be at the place of the call. A member row alone is not enough: it
/// can outlive the access until the next admission check.
pub(super) async fn own(
    connection: &mut PgConnection,
    access: &Access,
) -> ApiResult<(CallRow, MemberRow)> {
    let member = store::member_of(&mut *connection, access.account_id, true)
        .await?
        .filter(|member| {
            member.device_id == access.device_id && member.session_id == access.session_id
        })
        .ok_or_else(not_in_call)?;
    let call = store::call(&mut *connection, By::Id(member.call_id), true)
        .await?
        .ok_or_else(not_in_call)?;
    if !may_be_at(connection, access, &call.place).await? {
        return Err(not_in_call());
    }
    Ok((call, member))
}

/// The call that the caller's account is in. An account that may no longer be at the place
/// of its call gets no call.
#[utoipa::path(
    get,
    path = "/api/v1/call",
    tag = "calls",
    security(("session" = [])),
    responses((status = 200, body = OwnCallView), ApiError)
)]
pub async fn get_own_call(
    State(app): State<AppState>,
    bearer: Bearer,
) -> ApiResult<Json<OwnCallView>> {
    let now = app.now();
    read!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let log = events::log::state(connection).await?;
        let cursor = Some(log.cursor(log.head)?);
        let Some(member) = store::member_of(connection, access.account_id, false).await? else {
            return Ok(OwnCallView { cursor, call: None });
        };
        let Some(call) = store::call(connection, By::Id(member.call_id), false).await? else {
            return Ok(OwnCallView { cursor, call: None });
        };
        if !may_be_at(connection, &access, &call.place).await? {
            return Ok(OwnCallView { cursor, call: None });
        }
        Ok(OwnCallView {
            cursor,
            call: Some(OwnCallState {
                listen_only: super::afk::is_afk(connection, &call.place).await?,
                inside: Some(store::is_inside(connection, call.id, access.account_id).await?),
                meeting_grant: store::meeting_grant(connection, &call, access.account_id).await?,
                own: member.own_call(&call),
                entry_requests: store::entry_requests(connection, now, &call, access.account_id)
                    .await?,
                call: store::view_for(connection, &call, access.account_id).await?,
            }),
        })
    })
    .map(Json)
}

/// Leaves the call that the caller's account is in, from whichever device. With `identity`,
/// the call is left only when the account holds its place with that identity, or with the
/// place that a completed move gave in place of it; otherwise nothing changes, and the
/// answer is the same.
#[utoipa::path(
    delete,
    path = "/api/v1/call",
    tag = "calls",
    params(LeaveCallQuery),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn leave_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiQuery(query): ApiQuery<LeaveCallQuery>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let left = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let identity = query.identity.as_deref();
        let left = LeaveReason::Left;
        let call = entry::leave(connection, now, access.account_id, identity, left).await?;
        Ok(call.map(|call| (access.account_id, call)))
    })?;
    if let Some((account_id, call)) = left {
        app.streams.calls().leave(account_id);
        app.calls.mark(call.room.as_str());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Reports the person's own microphone and sound settings, for the people who see the call.
#[utoipa::path(
    put,
    path = "/api/v1/call/state",
    tag = "calls",
    request_body = ReportCallState,
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn report_call_state(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiJson(body): ApiJson<ReportCallState>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.state_reports, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, member) = own(connection, &access).await?;
        if !body.muted
            && !store::may_publish(
                connection,
                &call,
                access.account_id,
                &[TrackSource::Microphone],
            )
            .await?
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "the microphone needs the permission to speak in the channel",
            ));
        }
        if (member.self_muted, member.self_deafened) != (body.muted, body.deafened) {
            sqlx::query(
                "update call_members set self_muted = $3, self_deafened = $4,
                     meeting_grant = meeting_grant and not ($5 and not $3)
                 where call_id = $1 and account_id = $2",
            )
            .bind(call.id)
            .bind(access.account_id)
            .bind(body.muted)
            .bind(body.deafened)
            .bind(member.self_muted)
            .execute(&mut *connection)
            .await?;
            store::announce_participant(connection, now, &call, access.account_id).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reports that the person shares a screen or a window in one slot, and which sound the
/// share sends. A person runs up to `MAX_SHARES` shares. The server shows a share for as
/// long as the media server lists its picture track (ADR 0510).
#[utoipa::path(
    put,
    path = "/api/v1/call/screen-share",
    tag = "calls",
    request_body = ReportScreenShare,
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn report_screen_share(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiJson(body): ApiJson<ReportScreenShare>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.state_reports, bearer.0, now)?;
    if body.slot >= MAX_SHARES {
        return Err(ApiError::invalid(format!(
            "a person runs at most {MAX_SHARES} shares: the slot is below {MAX_SHARES}"
        )));
    }
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, _) = own(connection, &access).await?;
        let mut sources = vec![TrackSource::ScreenShare];
        if body.audio != ShareAudio::None {
            sources.push(TrackSource::ScreenShareAudio);
        }
        if !store::may_publish(connection, &call, access.account_id, &sources).await? {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "sharing the screen needs the permission to share the screen in the channel",
            ));
        }
        let held: Option<(String, Option<String>, Option<Uuid>)> = sqlx::query_as(
            "select audio, kind, share_id from call_shares
             where call_id = $1 and account_id = $2 and slot = $3
             for update",
        )
        .bind(call.id)
        .bind(access.account_id)
        .bind(i16::from(body.slot))
        .fetch_optional(&mut *connection)
        .await?;
        let audio = body.audio.stored();
        // What the share shows, also an application; a client of 0.1.0 states `kind` only
        // (ADR 0737).
        let kind = ShareShows::stated(body.shows, body.kind).map(StoredText::stored);
        // A share with another identifier than the one of the slot is a new share: it
        // starts now (ADR 0510).
        let new = match &held {
            None => true,
            Some((_, _, held_id)) => body.share_id.is_some() && body.share_id != *held_id,
        };
        let same = held.as_ref().is_some_and(|(held_audio, held_kind, _)| {
            !new && held_audio == audio && held_kind.as_deref() == kind
        });
        if !same {
            sqlx::query(
                "insert into call_shares
                     (call_id, account_id, slot, share_id, kind, audio, started_at)
                 values ($1, $2, $3, $4, $5, $6, $7)
                 on conflict (call_id, account_id, slot)
                 do update set audio = excluded.audio, kind = excluded.kind,
                     share_id = coalesce(excluded.share_id, call_shares.share_id),
                     started_at = case when $8 then excluded.started_at
                                       else call_shares.started_at end,
                     seen_at = case when $8 then null else call_shares.seen_at end,
                     missing_since = case when $8 then null
                                          else call_shares.missing_since end",
            )
            .bind(call.id)
            .bind(access.account_id)
            .bind(i16::from(body.slot))
            .bind(body.share_id)
            .bind(kind)
            .bind(audio)
            .bind(now)
            .bind(new)
            .execute(&mut *connection)
            .await?;
            if new {
                let started = store::Note::ScreenShareStarted;
                store::note(connection, now, &call, started, Some(access.account_id)).await?;
                store::end_watches(connection, now, &call, access.account_id, body.slot).await?;
            }
            store::announce_participant(connection, now, &call, access.account_id).await?;
            app.calls.mark(call.room.as_str());
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reports that a share of the person ended, or every share without a slot. Meeting mode
/// that the person runs ends with the last share of the person.
#[utoipa::path(
    delete,
    path = "/api/v1/call/screen-share",
    tag = "calls",
    params(EndScreenShareQuery),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn end_screen_share(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiQuery(query): ApiQuery<EndScreenShareQuery>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.state_reports, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, _) = own(connection, &access).await?;
        let ended = sqlx::query(
            "delete from call_shares
             where call_id = $1 and account_id = $2 and ($3::smallint is null or slot = $3)",
        )
        .bind(call.id)
        .bind(access.account_id)
        .bind(query.slot.map(i16::from))
        .execute(&mut *connection)
        .await?
        .rows_affected();
        if ended > 0 {
            app.calls.mark(call.room.as_str());
            for _ in 0..ended {
                let ended = store::Note::ScreenShareEnded;
                store::note(connection, now, &call, ended, Some(access.account_id)).await?;
            }
            store::announce_participant(connection, now, &call, access.account_id).await?;
            store::end_meeting_without_share(connection, now, &call, access.account_id).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reports which share of another person in the call the person watches now, or none. The
/// sharer and the people who see the call read it on the participant (ADR 0502). A share of a
/// person who is not in the call, and the own share, are refused.
#[utoipa::path(
    put,
    path = "/api/v1/call/watching",
    tag = "calls",
    request_body = ReportWatching,
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn report_watching(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiJson(body): ApiJson<ReportWatching>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.state_reports, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, _) = own(connection, &access).await?;
        if let Some(watched) = body.watching {
            let sharer_inside = watched.account_id != access.account_id
                && store::is_inside(connection, call.id, watched.account_id).await?;
            if !sharer_inside || watched.slot >= MAX_SHARES {
                return Err(ApiError::invalid(
                    "the watched share belongs to another person in the call",
                ));
            }
        }
        let changed = sqlx::query(
            "update call_members set watching_account_id = $3, watching_slot = $4
             where call_id = $1 and account_id = $2
               and (watching_account_id is distinct from $3 or watching_slot <> $4)",
        )
        .bind(call.id)
        .bind(access.account_id)
        .bind(body.watching.map(|watched| watched.account_id))
        .bind(body.watching.map_or(0, |watched| i16::from(watched.slot)))
        .execute(&mut *connection)
        .await?
        .rows_affected();
        if changed > 0 {
            store::announce_participant(connection, now, &call, access.account_id).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_hand(app: &AppState, bearer: &Bearer, raised: bool) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, member) = own(connection, &access).await?;
        if member.hand_raised_at.is_some() != raised {
            sqlx::query(
                "update call_members set hand_raised_at = $3
                 where call_id = $1 and account_id = $2",
            )
            .bind(call.id)
            .bind(access.account_id)
            .bind(raised.then_some(now))
            .execute(&mut *connection)
            .await?;
            store::announce_participant(connection, now, &call, access.account_id).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Raises the person's hand in the call.
#[utoipa::path(
    put,
    path = "/api/v1/call/hand",
    tag = "calls",
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn raise_hand(State(app): State<AppState>, bearer: Bearer) -> ApiResult<StatusCode> {
    set_hand(&app, &bearer, true).await
}

/// Lowers the person's hand.
#[utoipa::path(
    delete,
    path = "/api/v1/call/hand",
    tag = "calls",
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn lower_hand(State(app): State<AppState>, bearer: Bearer) -> ApiResult<StatusCode> {
    set_hand(&app, &bearer, false).await
}

fn play_refused(message: &'static str) -> ApiError {
    ApiError::invalid(message)
}

/// The value of the play row for the sound that a play request names, and its duration in
/// milliseconds; no participant that the server sends shows it. A sound of the server takes
/// its emoji and duration from the soundboard.
async fn requested_sound(
    connection: &mut PgConnection,
    body: &PlaySound,
    play_id: SoundPlayId,
) -> ApiResult<(PlayingSound, u32)> {
    match body.kind {
        SoundKind::Server => {
            if body.duration_ms.is_some() {
                return Err(play_refused(
                    "a sound of the server has its own duration: the request states none",
                ));
            }
            let sound_id = body
                .sound_id
                .ok_or_else(|| play_refused("a sound of the server is named by its identifier"))?;
            let row: Option<(Option<String>, i32)> = sqlx::query_as(
                "select emoji, duration_ms from server_sounds where id = $1 and removed_at is null",
            )
            .bind(sound_id)
            .fetch_optional(connection)
            .await?;
            let (emoji, duration_ms) = row.ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    "the soundboard of the server has no such sound",
                )
            })?;
            let duration_ms =
                u32::try_from(duration_ms).map_err(|error| ApiError::internal(&error))?;
            let sound = PlayingSound {
                play_id,
                kind: SoundKind::Server,
                sound_id: Some(sound_id),
                emoji,
            };
            Ok((sound, duration_ms))
        }
        SoundKind::User => {
            if body.sound_id.is_some() {
                return Err(play_refused(
                    "a sound of the person has no identifier of the server",
                ));
            }
            let duration_ms = body
                .duration_ms
                .filter(|duration| (1..=LONGEST_SECONDS * 1000).contains(duration))
                .ok_or_else(|| {
                    play_refused(
                        "the duration of a sound of the person is 1 to 10,000 milliseconds",
                    )
                })?;
            let emoji = body
                .emoji
                .as_deref()
                .map(|text| {
                    junto_protocol::emoji::canonical(text)
                        .map(str::to_owned)
                        .ok_or_else(|| play_refused("the emoji of a sound is one standard emoji"))
                })
                .transpose()?;
            let sound = PlayingSound {
                play_id,
                kind: SoundKind::User,
                sound_id: None,
                emoji,
            };
            Ok((sound, duration_ms))
        }
        SoundKind::Unknown => Err(play_refused("the kind of a sound is user or server")),
    }
}

/// Plays a sound of a soundboard in the call of the caller (ADR 0524). Every play request of
/// a session counts toward a bound of the requests. The server then checks, in this order: that
/// the calling device is inside the call that the request names; the permission `play_sounds`
/// in the channel of the call, or, in a direct or group call, in any workspace or voice
/// channel of the account (ADR 0312); that the microphone of the account may be sent there (no block of a moderator or of
/// meeting mode, and the permission to speak in the channel); the sound; and at most 5 play
/// requests of the account in 10 seconds. A person who reported the microphone muted, or whose
/// device has no microphone, may play. The play is stored apart from the participant: no read
/// or snapshot of the call shows it, and no participant of the call states it. The event
/// `call_sound_started` announces it to the people who are told of the participants of the
/// call, and `call_sound_ended` its end when it is stopped or its time ends; a play that
/// replaces another, and the end of a play when the account leaves the call or the server
/// starts, are not announced as an end. The play request also ends, with their events, the
/// plays of the call whose time has passed. The answer has no `cursor`. The play lasts until
/// it is stopped, its time ends, the account leaves the call or plays another sound. The
/// client sends the sound on its own track only after this answer. A play is not audited, as
/// the other changes of the caller's own state in a call are not.
#[utoipa::path(
    post,
    path = "/api/v1/call/sound",
    tag = "calls",
    request_body = PlaySound,
    security(("session" = [])),
    responses((status = 200, body = SoundPlayed), ApiError)
)]
pub async fn play_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiJson(body): ApiJson<PlaySound>,
) -> ApiResult<Json<SoundPlayed>> {
    let now = app.now();
    proof::limit(&app.calls.sound_requests, bearer.0, now)?;
    let play_id = SoundPlayId::generate();
    let mut counted = false;
    let (storing, stored_in) = tokio::sync::watch::channel(None);
    let mut timer = Some(stored_in);
    let started = async {
        transact!(app, |connection| {
            let access = Access::open(connection, &bearer, now).await?;
            let (call, _) = own(connection, &access).await?;
            if call.id != body.call_id {
                return Err(ApiError::new(
                    ErrorCode::NotInCall,
                    "the device is in another call than the one that the play names",
                ));
            }
            if !store::is_inside(connection, call.id, access.account_id).await? {
                return Err(not_in_call());
            }
            let standing = standing_at(connection, &access, &call.place)
                .await?
                .ok_or_else(not_in_call)?;
            access.require(plays::play_request(connection, &access, &standing).await?)?;
            let publishing = store::publishing_of(connection, &call, access.account_id).await?;
            if !publishing.sources.contains(&TrackSource::Microphone) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "a sound needs a microphone that may be sent: it is blocked, or the channel \
                     does not allow the person to speak",
                ));
            }
            let (sound, duration_ms) = requested_sound(connection, &body, play_id).await?;
            if !counted {
                proof::limit(&app.calls.sound_plays, access.account_id, now)?;
                counted = true;
            }
            plays::end_expired(connection, app.now(), call.id).await?;
            let lasts = time::Duration::milliseconds(i64::from(duration_ms)) + plays::END_MARGIN;
            let ends_at = now + lasts;
            plays::start(connection, now, call.id, access.account_id, &sound, ends_at).await?;
            storing.send_replace(Some(plays::transaction_id(connection).await?));
            if let Some(stored_in) = timer.take() {
                tokio::spawn(end_play_after(app.downgrade(), stored_in, play_id));
            }
            plays::announce_start(
                connection,
                now,
                &call,
                access.account_id,
                &sound,
                duration_ms,
            )
            .await?;
            Ok(())
        })
    }
    .await;
    drop(storing);
    started?;
    Ok(Json(SoundPlayed {
        play_id,
        cursor: None,
    }))
}

const END_RETRIES: u32 = 3;
const END_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
const STATUS_CHECKS: u32 = 60;
const STATUS_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Ends a play at its stored end, unless something ended it before. It starts when the play
/// request has stored the play in a transaction attempt, and waits until the request has no
/// attempt running. It then asks PostgreSQL whether the transaction of the last attempt that
/// stored the play committed: a COMMIT that still runs, because the request was dropped while
/// it ran, is asked about again after a wait of one second; after 60 re-reads that report it
/// running, the timer logs one warning and stops; a transaction that did not commit stored no
/// play, which is not ended or announced. A failed read of the status and a failed end are
/// tried again after a wait of one second, at most 3 more times together, and then logged once
/// as a warning. The start of the server ends every play that this did not end, and the next
/// play in the call ends one whose time has passed.
async fn end_play_after(
    app: WeakState,
    mut stored_in: tokio::sync::watch::Receiver<Option<i64>>,
    play_id: SoundPlayId,
) {
    while stored_in.changed().await.is_ok() {}
    let Some(transaction) = *stored_in.borrow() else {
        return;
    };
    let (mut failures, mut checks) = (0, 0);
    loop {
        let error = match end_when_due(&app, transaction, play_id).await {
            Ok(Ending::Done) => return,
            Ok(Ending::Running) if checks == STATUS_CHECKS => {
                tracing::warn!("the transaction of a play of a soundboard did not end in time");
                return;
            }
            Ok(Ending::Running) => {
                checks += 1;
                tokio::time::sleep(STATUS_WAIT).await;
                continue;
            }
            Err(error) => error,
        };
        if failures == END_RETRIES {
            tracing::warn!(code = ?error.code(), "the end of a sound of a soundboard failed");
            return;
        }
        failures += 1;
        tokio::time::sleep(END_RETRY_WAIT).await;
    }
}

enum Ending {
    Done,
    Running,
}

async fn end_when_due(
    app: &WeakState,
    transaction: i64,
    play_id: SoundPlayId,
) -> ApiResult<Ending> {
    let Some(state) = app.upgrade() else {
        return Ok(Ending::Done);
    };
    let status = read!(state.background(), |connection| {
        plays::transaction_status(connection, transaction).await
    })?;
    match status {
        plays::Outcome::Committed => {}
        plays::Outcome::Running => return Ok(Ending::Running),
        plays::Outcome::NotCommitted => return Ok(Ending::Done),
    }
    let stored = read!(state.background(), |connection| {
        plays::stored_end(connection, play_id).await
    })?;
    let Some((call_id, account_id, ends_at)) = stored else {
        return Ok(Ending::Done);
    };
    let wait = std::time::Duration::try_from(ends_at - state.now()).unwrap_or_default();
    drop(state);
    tokio::time::sleep(wait).await;
    let Some(state) = app.upgrade() else {
        return Ok(Ending::Done);
    };
    let now = state.now();
    transact!(state.background(), |connection| {
        plays::end(connection, now, call_id, account_id, play_id).await
    })?;
    Ok(Ending::Done)
}

/// Stops a sound that the caller plays, and announces its end with `call_sound_ended`. A play
/// that has ended or was replaced already changes nothing and announces nothing.
#[utoipa::path(
    delete,
    path = "/api/v1/call/sound/{play_id}",
    tag = "calls",
    params(("play_id" = SoundPlayId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn stop_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(play_id): ApiPath<SoundPlayId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.sound_stops, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, _) = own(connection, &access).await?;
        plays::end(connection, now, call.id, access.account_id, play_id).await?;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the caller may see of the call in a voice channel: whether the channel is in use,
/// and who is inside unless the channel hides that from the people outside.
#[utoipa::path(
    get,
    path = "/api/v1/channels/{channel_id}/call",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 200, body = ChannelCall), ApiError)
)]
pub async fn get_channel_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<Json<ChannelCall>> {
    let now = app.now();
    read!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = seen_voice(connection, &access, channel_id).await?;
        visible_call(connection, &access, &voice.record.channel).await
    })
    .map(Json)
}

/// The call of a voice channel as the caller, who may see the channel, may see it.
pub async fn visible_call(
    connection: &mut PgConnection,
    access: &Access,
    channel: &Channel,
) -> ApiResult<ChannelCall> {
    store::channel_call(connection, channel, access.account_id).await
}

/// Changes the user limit of a voice channel and whether it hides who is inside.
#[utoipa::path(
    patch,
    path = "/api/v1/channels/{channel_id}/call/settings",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    request_body = UpdateCallSettings,
    security(("session" = [])),
    responses((status = 200, body = Channel), ApiError)
)]
pub async fn update_call_settings(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(body): ApiJson<UpdateCallSettings>,
) -> ApiResult<Json<Channel>> {
    check_call_settings(&app, &body)?;
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let channel = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        update_call_settings_in(connection, &access, now, channel_id, &body).await
    })?;
    Ok(Json(channel))
}

#[utoipa::path(
    put,
    path = "/api/v1/channels/{channel_id}/voice-status",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    request_body = SetVoiceChannelStatus,
    security(("session" = [])),
    responses((status = 200, body = Channel), ApiError)
)]
pub async fn set_voice_channel_status(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(body): ApiJson<SetVoiceChannelStatus>,
) -> ApiResult<Json<Channel>> {
    let status = body.status.trim().to_owned();
    if status.chars().count() > 500 || status.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "voice status is at most 500 characters on one line",
        ));
    }
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let channel = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::SetVoiceChannelStatus,
        })?;
        let in_channel = match store::call(connection, By::Place(voice.place), false).await? {
            Some(call) => store::is_inside(connection, call.id, access.account_id).await?,
            None => false,
        };
        if !in_channel {
            access.require(Request::Channel {
                scope: &voice.scope,
                permission: WorkspacePermission::ManageChannel,
            })?;
        }
        let mut channel = voice.record.channel.clone();
        if channel.voice_status == status {
            return as_read(connection, &access, channel).await;
        }
        channel.voice_status.clone_from(&status);
        sqlx::query("update channels set voice_status=$2 where id=$1")
            .bind(channel_id)
            .bind(&status)
            .execute(&mut *connection)
            .await?;
        audit::record(
            connection,
            now,
            Some(access.account_id),
            voice.about(),
            &AuditEvent::VoiceChannelStatusUpdated {
                status: status.clone(),
            },
        )
        .await?;
        events::publish(
            connection,
            now,
            &Event::ChannelUpdated {
                channel: channel.clone(),
            },
        )
        .await?;
        as_read(connection, &access, channel).await
    })?;
    Ok(Json(channel))
}

/// The channel with its position as the caller reads it: its place among the channels of
/// its group that the caller sees (ADR 0304).
async fn as_read(
    connection: &mut PgConnection,
    access: &Access,
    mut channel: Channel,
) -> ApiResult<Channel> {
    channel.position = access
        .channel_place(connection, channel.workspace_id, channel.id)
        .await?;
    Ok(channel)
}

/// Refuses a user limit outside the range of the server.
pub(crate) fn check_call_settings(app: &AppState, change: &UpdateCallSettings) -> ApiResult<()> {
    let largest = app.config.limits.calls.largest_user_limit;
    if let Some(Some(limit)) = change.user_limit
        && !(1..=largest).contains(&limit)
    {
        return Err(ApiError::invalid(format!(
            "user_limit is from 1 to {largest}"
        )));
    }
    Ok(())
}

/// Changes the settings of the call of a voice channel. `change` passed
/// [`check_call_settings`].
pub(crate) async fn update_call_settings_in(
    connection: &mut PgConnection,
    access: &Access,
    now: OffsetDateTime,
    channel_id: ChannelId,
    change: &UpdateCallSettings,
) -> ApiResult<Channel> {
    let voice = voice(connection, access, channel_id).await?;
    // A change of the user limit alone takes "set call user limit" in place of "manage
    // channel"; the hide setting takes "manage channel" (ADR 0514).
    let manage = Request::Channel {
        scope: &voice.scope,
        permission: WorkspacePermission::ManageChannel,
    };
    if change.hides_occupants.is_some() || access.allows(manage) {
        access.require(manage)?;
    } else {
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::SetCallUserLimit,
        })?;
    }
    let mut channel = voice.record.channel.clone();
    if let Some(user_limit) = change.user_limit {
        channel.user_limit = user_limit;
    }
    if let Some(hides_occupants) = change.hides_occupants {
        channel.hides_occupants = hides_occupants;
    }
    if channel == voice.record.channel {
        return as_read(connection, access, channel).await;
    }
    let limit = channel
        .user_limit
        .map(i32::try_from)
        .transpose()
        .map_err(|error| ApiError::internal(&error))?;
    sqlx::query("update channels set user_limit = $2, hides_occupants = $3 where id = $1")
        .bind(channel_id)
        .bind(limit)
        .bind(channel.hides_occupants)
        .execute(&mut *connection)
        .await?;
    let changed = AuditEvent::ChannelCallSettingsUpdated {
        user_limit: channel.user_limit,
        hides_occupants: channel.hides_occupants,
    };
    let actor = Some(access.account_id);
    audit::record(connection, now, actor, voice.about(), &changed).await?;
    let updated = Event::ChannelUpdated {
        channel: channel.clone(),
    };
    events::publish(connection, now, &updated).await?;
    as_read(connection, access, channel).await
}

/// Asks for the place of the caller in the call of a voice channel. The answer carries the
/// address of the media server and a join token that is valid for about one minute. The
/// caller needs sight of the channel; a lock or a full channel stops a caller whom nobody
/// inside has accepted. A call of the account on another device, or in another place, ends.
#[utoipa::path(
    post,
    path = "/api/v1/channels/{channel_id}/call/join",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), CallJoinQuery, ViewerQuery),
    security(("session" = [])),
    responses((status = 200, body = CallJoin), ApiError)
)]
pub async fn join_channel_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiQuery(query): ApiQuery<CallJoinQuery>,
    ApiQuery(viewer): ApiQuery<ViewerQuery>,
) -> ApiResult<Json<CallJoin>> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let fresh = Fresh::new(&app)?;
    let (entered, account_id) = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        app.calls.admitting()?;
        let limit = voice.record.channel.user_limit;
        let (place, none, renews) = (voice.place, Pass::None, query.renews.as_deref());
        let entered = entry::enter(
            connection, &app, now, &access, place, limit, &fresh, none, renews,
        )
        .await?;
        Ok((entered, access.account_id))
    })?;
    let media = app.calls.admitting()?.clone();
    app.streams.calls().enter(account_id, entered.key);
    join_answer(&app, &bearer, entered, media.as_ref(), now, true, &viewer)
        .await
        .map(Json)
}

/// Reads the answer of a route that gave a place, in a read transaction of its own after
/// the commit of that place: the call, the blocks, the publishing rights of the token and
/// the position of the event log are of one read (ADR 0519). An answer with a position
/// states that the seat exists at that position.
///
/// A caller whom this read refuses gets the refusal: the session has ended, or the caller
/// may no longer be at the place. When the seat or the call has ended since the commit, or
/// the server could not complete the read, the answer is the one that the transaction of
/// the place read, without a position: the place was made, and the caller was allowed to
/// have this answer then.
async fn join_answer(
    app: &AppState,
    bearer: &Bearer,
    entered: entry::Entered,
    media: &dyn crate::media::MediaServer,
    now: OffsetDateTime,
    shows_requests: bool,
    viewer: &ViewerQuery,
) -> ApiResult<CallJoin> {
    let read: ApiResult<Option<(entry::Entered, Cursor)>> = async {
        read!(app, |connection| {
            let access = Access::open(connection, bearer, now).await?;
            access.require(Request::OwnAccount)?;
            if !may_be_at(connection, &access, &entered.call.place).await? {
                return Err(ApiError::not_found());
            }
            let Some(call) = store::call(connection, By::Id(entered.call.id), false).await? else {
                return Ok(None);
            };
            // The seat of a member, or the seat of a move into this call that waits.
            let seated: bool = sqlx::query_scalar(
                "select exists (select 1 from call_members
                                where call_id = $1 and account_id = $2 and identity = $3)
                     or exists (select 1 from call_moves
                                where to_call_id = $1 and account_id = $2 and identity = $3)",
            )
            .bind(call.id)
            .bind(access.account_id)
            .bind(&entered.identity)
            .fetch_one(&mut *connection)
            .await?;
            if !seated {
                return Ok(None);
            }
            let log = events::log::state(connection).await?;
            let answer = entry::Entered::read(
                connection,
                now,
                call,
                access.account_id,
                entered.identity.clone(),
                shows_requests,
            )
            .await?;
            Ok(Some((answer, log.cursor(log.head)?)))
        })
    }
    .await;
    match read {
        Ok(Some((answer, cursor))) => answer.join(app, media, now, Some(cursor), viewer),
        Ok(None) => entered.join(app, media, now, None, viewer),
        Err(error) if not_completed(&error) => {
            tracing::debug!(code = ?error.code(), "the answer of a join was not read again");
            entered.join(app, media, now, None, viewer)
        }
        Err(error) => Err(error),
    }
}

/// True when the server could not complete a read: the error tells nothing about the
/// caller.
fn not_completed(error: &ApiError) -> bool {
    use junto_protocol::error::ErrorCode as Code;
    matches!(
        error.code(),
        Code::Busy | Code::Timeout | Code::Internal | Code::Unavailable
    )
}

/// Locks the voice channel that the caller is in: only people who are invited, moved in or
/// accepted by a person inside enter until the channel is empty or unlocked.
#[utoipa::path(
    put,
    path = "/api/v1/channels/{channel_id}/call/lock",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn lock_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<StatusCode> {
    set_lock(&app, &bearer, channel_id, true).await
}

/// Unlocks the voice channel that the caller is in.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/lock",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn unlock_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<StatusCode> {
    set_lock(&app, &bearer, channel_id, false).await
}

async fn set_lock(
    app: &AppState,
    bearer: &Bearer,
    channel_id: ChannelId,
    locked: bool,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::LockRoom,
        })?;
        let (call, _) = inside(connection, &access, &voice).await?;
        if call.lock.is_some() == locked {
            return Ok(());
        }
        let lock = locked.then_some(junto_protocol::call::CallLock {
            by: access.account_id,
            at: now,
        });
        sqlx::query("update calls set locked_by = $2, locked_at = $3 where id = $1")
            .bind(call.id)
            .bind(lock.as_ref().map(|lock| lock.by))
            .bind(lock.as_ref().map(|lock| lock.at))
            .execute(&mut *connection)
            .await?;
        let noted = if locked {
            store::Note::CallLocked
        } else {
            store::Note::CallUnlocked
        };
        store::note(connection, now, &call, noted, Some(access.account_id)).await?;
        let changed = Event::CallLockChanged {
            call_id: call.id,
            place: call.place,
            lock,
        };
        events::publish(connection, now, &changed).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Asks the people inside a locked or full voice channel to let the caller in. The request
/// expires after 60 seconds.
#[utoipa::path(
    post,
    path = "/api/v1/channels/{channel_id}/call/entry-requests",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 201, body = EntryRequest), ApiError)
)]
pub async fn request_entry(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<(StatusCode, Json<EntryRequest>)> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let limits = &app.config.limits.calls;
    let id = EntryRequestId::generate();
    let expires_at = now + limits.entry_request_lifetime;
    let request = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::Connect,
        })?;
        let open = || ApiError::conflict("the voice channel is open; join it");
        let call = store::call(connection, By::Place(voice.place), true)
            .await?
            .ok_or_else(open)?;
        let occupied = store::occupancy(connection, call.id).await?;
        let limit = voice.record.channel.user_limit;
        let is_full = limit.is_some_and(|limit| occupied >= i64::from(limit));
        if call.lock.is_none() && !is_full {
            return Err(open());
        }
        let member = store::member_of(connection, access.account_id, false).await?;
        if member.is_some_and(|member| member.call_id == call.id) {
            return Err(ApiError::conflict("the caller is inside the voice channel"));
        }
        sqlx::query(
            "delete from call_entry_requests
             where call_id = $1 and account_id = $2
               and (expires_at <= $3 or admits_until <= $3)",
        )
        .bind(call.id)
        .bind(access.account_id)
        .bind(now)
        .execute(&mut *connection)
        .await?;
        let waiting: Vec<AccountId> =
            sqlx::query_scalar("select account_id from call_entry_requests where call_id = $1")
                .bind(call.id)
                .fetch_all(&mut *connection)
                .await?;
        if waiting.contains(&access.account_id) {
            return Err(ApiError::conflict("a request of the caller waits"));
        }
        if waiting.len() >= usize::try_from(limits.most_waiting_per_call).unwrap_or(usize::MAX) {
            return Err(ApiError::limit_reached(
                "too many requests to enter this voice channel wait",
            ));
        }
        let answerers = match call.lock {
            None => full_call_answerers(connection, &call, channel_id).await?,
            Some(_) => None,
        };
        sqlx::query(
            "insert into call_entry_requests
                 (id, call_id, account_id, created_at, expires_at, answerers)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(call.id)
        .bind(access.account_id)
        .bind(now)
        .bind(expires_at)
        .bind(&answerers)
        .execute(&mut *connection)
        .await
        .map_err(ApiError::concurrent)?;
        let request = store::entry_request(&call, (id, access.account_id, now, expires_at));
        let asked = store::Note::EntryRequested;
        store::note(connection, now, &call, asked, Some(access.account_id)).await?;
        let requested = Event::CallEntryRequested {
            request: request.clone(),
        };
        match &answerers {
            None => events::tell_inside(connection, now, &requested).await?,
            Some(answerers) => {
                for answerer in answerers {
                    events::tell_inside_account(connection, now, *answerer, &requested).await?;
                }
            }
        }
        // The other devices of the account that asked learn of the request, which the
        // snapshot carries (ADR 0207).
        let at = [request.place];
        events::tell_account_at(connection, now, access.account_id, &at, &requested).await?;
        Ok(request)
    })?;
    Ok((StatusCode::CREATED, Json(request)))
}

/// The people inside a full call that is not locked who answer a request to enter it: those
/// who hold "admit to full call" in the channel. None when no holder is inside: then everyone
/// inside answers (ADR 0514).
async fn full_call_answerers(
    connection: &mut PgConnection,
    call: &CallRow,
    channel_id: ChannelId,
) -> ApiResult<Option<Vec<AccountId>>> {
    let mut holders = Vec::new();
    for member in store::members(&mut *connection, call.id).await? {
        if member.connected_at.is_none() {
            continue;
        }
        let Some(other) = Access::of_account(&mut *connection, member.account_id).await? else {
            continue;
        };
        let scope = match other.channel(&mut *connection, channel_id).await {
            Ok((_, scope)) => scope,
            Err(error) if error.code() == junto_protocol::error::ErrorCode::NotFound => continue,
            Err(error) => return Err(error),
        };
        if other.allows(Request::Channel {
            scope: &scope,
            permission: WorkspacePermission::AdmitToFullCall,
        }) {
            holders.push(member.account_id);
        }
    }
    Ok((!holders.is_empty()).then_some(holders))
}

type StoredEntry = (
    junto_protocol::ids::CallId,
    AccountId,
    OffsetDateTime,
    OffsetDateTime,
    Option<AccountId>,
    Option<Vec<AccountId>>,
);

/// Answers a request to enter the voice channel that the caller is in. The first answer
/// applies; a second one gets `conflict`.
#[utoipa::path(
    post,
    path = "/api/v1/call/entry-requests/{request_id}/answer",
    tag = "calls",
    params(("request_id" = EntryRequestId, Path)),
    request_body = AnswerEntryRequest,
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn answer_entry_request(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(request_id): ApiPath<EntryRequestId>,
    ApiJson(body): ApiJson<AnswerEntryRequest>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let admits_until = now + app.config.limits.calls.entry_admission;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let member = store::member_of(connection, access.account_id, false)
            .await?
            .ok_or_else(ApiError::not_found)?;
        if !store::is_inside(connection, member.call_id, access.account_id).await? {
            return Err(ApiError::not_found());
        }
        let stored: Option<StoredEntry> = sqlx::query_as(
            "select call_id, account_id, created_at, expires_at, accepted_by, answerers
             from call_entry_requests where id = $1 and call_id = $2 for update",
        )
        .bind(request_id)
        .bind(member.call_id)
        .fetch_optional(&mut *connection)
        .await?;
        let (call_id, account_id, created_at, expires_at, accepted_by, answerers) =
            stored.ok_or_else(ApiError::not_found)?;
        if answerers.is_some_and(|answerers| !answerers.contains(&access.account_id)) {
            return Err(ApiError::not_found());
        }
        let call = store::call(connection, By::Id(call_id), true)
            .await?
            .ok_or_else(ApiError::not_found)?;
        if !may_be_at(connection, &access, &call.place).await? {
            return Err(ApiError::not_found());
        }
        if accepted_by.is_some() || expires_at <= now {
            return Err(ApiError::conflict(
                "the request has an answer already or has expired",
            ));
        }
        let request = store::entry_request(&call, (request_id, account_id, created_at, expires_at));
        let by = Some(access.account_id);
        if body.accept {
            sqlx::query(
                "update call_entry_requests set accepted_by = $2, admits_until = $3
                 where id = $1",
            )
            .bind(request_id)
            .bind(access.account_id)
            .bind(admits_until)
            .execute(&mut *connection)
            .await?;
            store::entry_line(connection, now, &call, true, access.account_id, account_id).await?;
            store::tell_entry(connection, now, &request, EntryOutcome::Accepted, by).await
        } else {
            sqlx::query("delete from call_entry_requests where id = $1")
                .bind(request_id)
                .execute(&mut *connection)
                .await?;
            store::entry_line(connection, now, &call, false, access.account_id, account_id).await?;
            store::tell_entry(connection, now, &request, EntryOutcome::Denied, by).await
        }
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Withdraws the caller's own request to enter a voice channel.
#[utoipa::path(
    delete,
    path = "/api/v1/call/entry-requests/{request_id}",
    tag = "calls",
    params(("request_id" = EntryRequestId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn cancel_entry_request(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(request_id): ApiPath<EntryRequestId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let call_id: Option<junto_protocol::ids::CallId> = sqlx::query_scalar(
            "select call_id from call_entry_requests where id = $1 and account_id = $2",
        )
        .bind(request_id)
        .bind(access.account_id)
        .fetch_optional(&mut *connection)
        .await?;
        let call_id = call_id.ok_or_else(ApiError::not_found)?;
        let call = store::call(connection, By::Id(call_id), true)
            .await?
            .ok_or_else(ApiError::not_found)?;
        let own = Some(access.account_id.as_uuid());
        let unanswered = "account_id = $2 and accepted_by is null and $3::timestamptz is null";
        let cancelled = EntryOutcome::Cancelled;
        store::resolve_entries(connection, now, &call, unanswered, own, None, cancelled).await?;
        sqlx::query("delete from call_entry_requests where id = $1")
            .bind(request_id)
            .execute(&mut *connection)
            .await?;
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Invites a member who has access to the voice channel that the caller is in. The
/// invitation passes the lock and the user limit of the channel, and no permission. It
/// expires after 60 seconds.
#[utoipa::path(
    post,
    path = "/api/v1/channels/{channel_id}/call/invitations",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    request_body = InviteToCall,
    security(("session" = [])),
    responses((status = 201, body = CallInvitation), ApiError)
)]
pub async fn invite_to_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(body): ApiJson<InviteToCall>,
) -> ApiResult<(StatusCode, Json<CallInvitation>)> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let limits = &app.config.limits.calls;
    let id = CallInvitationId::generate();
    let expires_at = now + limits.invitation_lifetime;
    let invitation = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        let (call, _) = inside(connection, &access, &voice).await?;
        if body.account_id == access.account_id {
            return Err(ApiError::invalid("the caller is inside already"));
        }
        let acquaintance = crate::store::acquaintance(connection, &access, body.account_id).await?;
        if !access.allows(Request::ViewAccount(acquaintance)) {
            return Err(ApiError::not_found());
        }
        let invited = Access::of_account(connection, body.account_id)
            .await?
            .ok_or_else(ApiError::not_found)?;
        if !may_be_at(connection, &invited, &call.place).await? {
            return Err(ApiError::conflict(
                "the account has no access to the voice channel",
            ));
        }
        let member = store::member_of(connection, body.account_id, false).await?;
        if member.is_some_and(|member| member.call_id == call.id) {
            return Err(ApiError::conflict("the account is inside already"));
        }
        let waiting: Vec<AccountId> =
            sqlx::query_scalar("select account_id from call_invitations where call_id = $1")
                .bind(call.id)
                .fetch_all(&mut *connection)
                .await?;
        let most = usize::try_from(limits.most_waiting_per_call).unwrap_or(usize::MAX);
        if !waiting.contains(&body.account_id) && waiting.len() >= most {
            return Err(ApiError::limit_reached(
                "too many invitations into this voice channel wait",
            ));
        }
        let invited = Some(body.account_id.as_uuid());
        let earlier = "account_id = $2 and $3::timestamptz is null";
        let replaced = InvitationOutcome::Cancelled;
        store::resolve_invitations(connection, now, &call, earlier, invited, None, replaced)
            .await?;
        sqlx::query(
            "insert into call_invitations
                 (id, call_id, account_id, invited_by, created_at, expires_at)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(call.id)
        .bind(body.account_id)
        .bind(access.account_id)
        .bind(now)
        .bind(expires_at)
        .execute(&mut *connection)
        .await
        .map_err(ApiError::concurrent)?;
        let row = (
            id,
            body.account_id,
            access.account_id,
            now,
            expires_at,
            false,
        );
        let invitation = store::invitation(&call, row).invitation;
        let invited = Event::CallInvited {
            invitation: invitation.clone(),
        };
        for account_id in [body.account_id, access.account_id] {
            events::tell_account(connection, now, account_id, &invited).await?;
        }
        Ok(invitation)
    })?;
    Ok((StatusCode::CREATED, Json(invitation)))
}

type StoredInvitation = (
    junto_protocol::ids::CallId,
    CallInvitationId,
    AccountId,
    AccountId,
    OffsetDateTime,
    OffsetDateTime,
    bool,
);

/// Which side of an invitation a caller is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Invited,
    Inviting,
}

/// An invitation that names the caller as `side` states, with its call locked for a change.
/// A silent invitation does not exist for the account that it invites (ADR 0515).
async fn own_invitation(
    connection: &mut PgConnection,
    invitation_id: CallInvitationId,
    side: Side,
    account_id: AccountId,
) -> ApiResult<(CallRow, store::Waiting)> {
    let filter = match side {
        Side::Invited => "account_id = $2 and not silent",
        Side::Inviting => "invited_by = $2",
    };
    let stored: Option<StoredInvitation> = sqlx::query_as(AssertSqlSafe(format!(
        "select call_id, {INVITATION_COLUMNS} from call_invitations
         where id = $1 and {filter} for update"
    )))
    .bind(invitation_id)
    .bind(account_id)
    .fetch_optional(&mut *connection)
    .await?;
    let (call_id, id, invited, invited_by, created_at, expires_at, silent) =
        stored.ok_or_else(ApiError::not_found)?;
    let call = store::call(connection, By::Id(call_id), true)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let row = (id, invited, invited_by, created_at, expires_at, silent);
    let waiting = store::invitation(&call, row);
    Ok((call, waiting))
}

/// Accepts an invitation into a call and asks for the place of the caller in it.
#[utoipa::path(
    post,
    path = "/api/v1/call/invitations/{invitation_id}/acceptance",
    tag = "calls",
    params(("invitation_id" = CallInvitationId, Path), ViewerQuery),
    security(("session" = [])),
    responses((status = 200, body = CallJoin), ApiError)
)]
pub async fn accept_call_invitation(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(invitation_id): ApiPath<CallInvitationId>,
    ApiQuery(viewer): ApiQuery<ViewerQuery>,
) -> ApiResult<Json<CallJoin>> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let fresh = Fresh::new(&app)?;
    let (entered, account_id) = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, waiting) =
            own_invitation(connection, invitation_id, Side::Invited, access.account_id).await?;
        let expired = waiting.invitation.expires_at <= now;
        if expired || !may_be_at(connection, &access, &call.place).await? {
            return Err(ApiError::not_found());
        }
        app.calls.admitting()?;
        let (place, invited) = (call.place, Pass::Invitation);
        let entered = entry::enter(
            connection, &app, now, &access, place, None, &fresh, invited, None,
        )
        .await?;
        Ok((entered, access.account_id))
    })?;
    let media = app.calls.admitting()?.clone();
    app.streams.calls().enter(account_id, entered.key);
    join_answer(&app, &bearer, entered, media.as_ref(), now, true, &viewer)
        .await
        .map(Json)
}

/// Declines an invitation into a call.
#[utoipa::path(
    post,
    path = "/api/v1/call/invitations/{invitation_id}/refusal",
    tag = "calls",
    params(("invitation_id" = CallInvitationId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn refuse_call_invitation(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(invitation_id): ApiPath<CallInvitationId>,
) -> ApiResult<StatusCode> {
    end_invitation(
        &app,
        &bearer,
        invitation_id,
        Side::Invited,
        InvitationOutcome::Declined,
    )
    .await
}

/// Withdraws an invitation that the caller made.
#[utoipa::path(
    delete,
    path = "/api/v1/call/invitations/{invitation_id}",
    tag = "calls",
    params(("invitation_id" = CallInvitationId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn cancel_call_invitation(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(invitation_id): ApiPath<CallInvitationId>,
) -> ApiResult<StatusCode> {
    end_invitation(
        &app,
        &bearer,
        invitation_id,
        Side::Inviting,
        InvitationOutcome::Cancelled,
    )
    .await
}

async fn end_invitation(
    app: &AppState,
    bearer: &Bearer,
    invitation_id: CallInvitationId,
    side: Side,
    outcome: InvitationOutcome,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (call, invitation) =
            own_invitation(connection, invitation_id, side, access.account_id).await?;
        if !may_be_at(connection, &access, &call.place).await? {
            return Err(ApiError::not_found());
        }
        sqlx::query("delete from call_invitations where id = $1")
            .bind(invitation_id)
            .execute(&mut *connection)
            .await?;
        store::tell_invitation(connection, now, &invitation, outcome).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Moves a person from the call of one voice channel into another voice channel, without a
/// prompt. The device of the person joins the destination first; the person leaves the
/// source when the server has seen that join. A move that does not complete in 30 seconds
/// changes nothing.
#[utoipa::path(
    post,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/move",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    request_body = MoveParticipant,
    security(("session" = [])),
    responses((status = 201, body = CallMove), ApiError)
)]
pub async fn move_participant(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
    ApiJson(body): ApiJson<MoveParticipant>,
) -> ApiResult<(StatusCode, Json<CallMove>)> {
    if body.to_channel_id == channel_id {
        return Err(ApiError::invalid("the destination is the source"));
    }
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let id = CallMoveId::generate();
    let expires_at = now + app.config.limits.calls.move_lifetime;
    let fresh = Fresh::new(&app)?;
    let identity = fresh.identity(account_id);
    let moved = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let source = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &source.scope,
            permission: WorkspacePermission::MoveMembers,
        })?;
        let destination = voice(connection, &access, body.to_channel_id).await?;
        access.require(Request::Channel {
            scope: &destination.scope,
            permission: WorkspacePermission::MoveMembers,
        })?;
        let (from, member) = member_in(connection, &access, &source, account_id).await?;
        let moved_account = Access::of_session(
            connection,
            member.account_id,
            member.device_id,
            member.session_id,
            now,
        )
        .await?
        .ok_or_else(ApiError::not_found)?;
        if !may_be_at(connection, &moved_account, &destination.place).await? {
            return Err(ApiError::conflict(
                "the person has no access to the destination",
            ));
        }
        app.calls.admitting()?;
        let place = destination.place;
        let to = store::call_for_entry(connection, now, place, fresh.call_id, &fresh.room).await?;
        app.calls.admitting_into(&to.room)?;
        let waiting: bool =
            sqlx::query_scalar("select exists (select 1 from call_moves where account_id = $1)")
                .bind(account_id)
                .fetch_one(&mut *connection)
                .await?;
        if waiting {
            return Err(ApiError::conflict("a move of the person waits"));
        }
        sqlx::query(
            "insert into call_moves
                 (id, account_id, from_call_id, to_call_id, moved_by, identity, created_at,
                  expires_at)
             values ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(account_id)
        .bind(from.id)
        .bind(to.id)
        .bind(access.account_id)
        .bind(&identity)
        .bind(now)
        .bind(expires_at)
        .execute(&mut *connection)
        .await
        .map_err(ApiError::concurrent)?;
        let pending = MoveRow {
            afk_idle_seconds: None,
            automatic_afk: false,
            id,
            account_id,
            from_call_id: from.id,
            to_call_id: to.id,
            moved_by: access.account_id,
            identity: identity.clone(),
            expires_at,
        };
        let call_move = store::call_move(&pending, from.place, to.place);
        let requested = Event::CallMoveRequested {
            call_move: call_move.clone(),
        };
        events::tell_account(connection, now, account_id, &requested).await?;
        if access.account_id != account_id {
            events::tell_account(connection, now, access.account_id, &requested).await?;
        }
        Ok(call_move)
    })?;
    Ok((StatusCode::CREATED, Json(moved)))
}

/// The move of the caller's account that waits, with its two calls. The destination is
/// locked for a change. Only the session that holds the place in the source acts on a move:
/// it gets the join of the destination, and it reports that the join failed.
async fn own_move(
    connection: &mut PgConnection,
    access: &Access,
    move_id: CallMoveId,
) -> ApiResult<(MoveRow, CallRow, CallRow)> {
    let pending: Option<MoveRow> = sqlx::query_as(AssertSqlSafe(format!(
        "select {MOVE_COLUMNS} from call_moves where id = $1 and account_id = $2 for update"
    )))
    .bind(move_id)
    .bind(access.account_id)
    .fetch_optional(&mut *connection)
    .await?;
    let pending = pending.ok_or_else(ApiError::not_found)?;
    let member = store::member_of(&mut *connection, access.account_id, false).await?;
    let in_the_source = member.is_some_and(|member| {
        member.call_id == pending.from_call_id
            && member.device_id == access.device_id
            && member.session_id == access.session_id
    });
    if !in_the_source {
        return Err(not_in_call());
    }
    let from = store::call(&mut *connection, By::Id(pending.from_call_id), false).await?;
    let to = store::call(connection, By::Id(pending.to_call_id), true).await?;
    match (from, to) {
        (Some(from), Some(to)) => Ok((pending, from, to)),
        _ => Err(ApiError::not_found()),
    }
}

/// Asks for the join of the destination of a move. Only the device that is in the call of
/// the source gets it.
#[utoipa::path(
    post,
    path = "/api/v1/call/moves/{move_id}/join",
    tag = "calls",
    params(("move_id" = CallMoveId, Path), ViewerQuery),
    security(("session" = [])),
    responses((status = 200, body = CallJoin), ApiError)
)]
pub async fn join_move(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(move_id): ApiPath<CallMoveId>,
    ApiQuery(viewer): ApiQuery<ViewerQuery>,
) -> ApiResult<Json<CallJoin>> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let entered = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (pending, from, to) = own_move(connection, &access, move_id).await?;
        if pending.automatic_afk
            && !super::afk::pending_allowed(connection, &pending, &from.place, &to.place).await?
        {
            return Err(ApiError::conflict("the AFK move is no longer eligible"));
        }
        if pending.expires_at <= now || !may_be_at(connection, &access, &to.place).await? {
            return Err(ApiError::not_found());
        }
        app.calls.admitting()?;
        app.calls.admitting_into(&to.room)?;
        app.calls.mark(to.room.as_str());
        let account_id = access.account_id;
        entry::Entered::read(connection, now, to, account_id, pending.identity, false).await
    })?;
    let media = app.calls.admitting()?.clone();
    join_answer(&app, &bearer, entered, media.as_ref(), now, false, &viewer)
        .await
        .map(Json)
}

/// Reports that the device could not join the destination of a move. Nothing changes: the
/// person stays in the source, and the person who moved is told. Another session of the
/// account gets `not_in_call`.
#[utoipa::path(
    post,
    path = "/api/v1/call/moves/{move_id}/failure",
    tag = "calls",
    params(("move_id" = CallMoveId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn fail_move(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(move_id): ApiPath<CallMoveId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        let (pending, _, to) = own_move(connection, &access, move_id).await?;
        app.calls.mark(to.room.as_str());
        store::fail_move(connection, now, &pending, MoveOutcome::Refused).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns meeting mode on in the voice channel that the caller is in. The caller shares a
/// screen that the media server lists. Every other microphone is blocked.
#[utoipa::path(
    put,
    path = "/api/v1/channels/{channel_id}/call/meeting",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn start_meeting(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::RunMeetingMode,
        })?;
        let (call, _) = inside(connection, &access, &voice).await?;
        if super::afk::is_afk(connection, &call.place).await? {
            return Err(ApiError::conflict(
                "meeting mode is unavailable in the AFK channel",
            ));
        }
        match &call.meeting {
            Some(meeting) if meeting.presenter == access.account_id => return Ok(()),
            Some(_) => {
                return Err(ApiError::conflict(
                    "another person runs meeting mode in this voice channel",
                ));
            }
            None => {}
        }
        let shares = store::share_rows(connection, call.id, Some(access.account_id)).await?;
        if !shares.iter().any(store::ShareRow::listed) {
            return Err(ApiError::conflict(
                "meeting mode is turned on by a person whose screen share the media server \
                 lists",
            ));
        }
        let blocked: bool = sqlx::query_scalar(
            "select exists (
                 select 1 from call_microphone_blocks where call_id = $1 and account_id = $2)",
        )
        .bind(call.id)
        .bind(access.account_id)
        .fetch_one(&mut *connection)
        .await?;
        if blocked {
            return Err(ApiError::conflict(
                "a person whose microphone is blocked does not run meeting mode",
            ));
        }
        app.calls.mark(call.room.as_str());
        store::start_meeting(connection, now, &call, access.account_id).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns meeting mode off. Only the person who runs it does this, from inside the call. Every
/// microphone block in the voice channel is removed.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/meeting",
    tag = "calls",
    params(("channel_id" = ChannelId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn end_meeting(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(channel_id): ApiPath<ChannelId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::RunMeetingMode,
        })?;
        let (call, _) = inside(connection, &access, &voice).await?;
        match &call.meeting {
            None => Ok(()),
            Some(meeting) if meeting.presenter == access.account_id => {
                app.calls.mark(call.room.as_str());
                let by = Some(access.account_id);
                store::end_meeting(connection, now, &call, MeetingEnd::TurnedOff, by).await
            }
            Some(_) => Err(ApiError::new(
                junto_protocol::error::ErrorCode::Forbidden,
                "only the person who runs meeting mode turns it off",
            )),
        }
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// The block of a moderator in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Microphone,
    Sound,
}

impl Block {
    const fn permission(self) -> WorkspacePermission {
        match self {
            Self::Microphone => WorkspacePermission::MuteMembers,
            Self::Sound => WorkspacePermission::DeafenMembers,
        }
    }
}

async fn set_block(
    app: &AppState,
    bearer: &Bearer,
    channel_id: ChannelId,
    account_id: AccountId,
    block: Block,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: block.permission(),
        })?;
        let (call, _) = member_in(connection, &access, &voice, account_id).await?;
        let set =
            match block {
                Block::Microphone => {
                    sqlx::query(
                        "insert into call_microphone_blocks
                         (call_id, account_id, blocked_by, reason, blocked_at)
                     values ($1, $2, $3, 'moderator', $4)
                     on conflict (call_id, account_id) do update
                         set blocked_by = excluded.blocked_by, reason = excluded.reason,
                             blocked_at = excluded.blocked_at
                         where call_microphone_blocks.reason <> 'moderator'",
                    )
                    .bind(call.id)
                    .bind(account_id)
                    .bind(access.account_id)
                    .bind(now)
                    .execute(&mut *connection)
                    .await?
                }
                Block::Sound => sqlx::query(
                    "insert into call_sound_blocks (call_id, account_id, blocked_by, blocked_at)
                     values ($1, $2, $3, $4)
                     on conflict (call_id, account_id) do nothing",
                )
                .bind(call.id)
                .bind(account_id)
                .bind(access.account_id)
                .bind(now)
                .execute(&mut *connection)
                .await?,
            };
        if set.rows_affected() == 0 {
            return Ok(());
        }
        app.calls.mark(call.room.as_str());
        let blocked = match block {
            Block::Microphone => AuditEvent::CallMicrophoneBlocked { account_id },
            Block::Sound => AuditEvent::CallSoundBlocked { account_id },
        };
        let actor = Some(access.account_id);
        audit::record(connection, now, actor, voice.about(), &blocked).await?;
        store::announce_participant(connection, now, &call, account_id).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// The call of a voice channel, locked for a change, for a person who changes what another
/// person in it may do: a holder of `permission`, or, when `presenter_counts`, the person who
/// runs meeting mode in the call. `None` when the channel has no call.
///
/// A caller who may not read who is inside gets `not_in_call` (see [`moderated`]). The
/// person who runs meeting mode acts without the permission only while inside the call
/// (ADR 0517): the meeting keeps its presenter for a time after the presenter left.
async fn call_for_presenter_or(
    connection: &mut PgConnection,
    access: &Access,
    voice: &Voice,
    permission: WorkspacePermission,
    presenter_counts: bool,
) -> ApiResult<Option<CallRow>> {
    let call = moderated(&mut *connection, access, voice).await?;
    let mut presents = false;
    if let Some(call) = &call
        && presenter_counts
        && call
            .meeting
            .as_ref()
            .is_some_and(|meeting| meeting.presenter == access.account_id)
    {
        presents = store::is_inside(connection, call.id, access.account_id).await?;
    }
    if !presents {
        access.require(Request::Channel {
            scope: &voice.scope,
            permission,
        })?;
    }
    Ok(call)
}

async fn remove_block(
    app: &AppState,
    bearer: &Bearer,
    channel_id: ChannelId,
    account_id: AccountId,
    block: Block,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        let presenter_counts = block == Block::Microphone;
        let call = call_for_presenter_or(
            connection,
            &access,
            &voice,
            block.permission(),
            presenter_counts,
        )
        .await?;
        let call = call.ok_or_else(ApiError::not_found)?;
        let table = match block {
            Block::Microphone => "call_microphone_blocks",
            Block::Sound => "call_sound_blocks",
        };
        let removed = sqlx::query(AssertSqlSafe(format!(
            "delete from {table} where call_id = $1 and account_id = $2"
        )))
        .bind(call.id)
        .bind(account_id)
        .execute(&mut *connection)
        .await?;
        if removed.rows_affected() == 0 {
            return Err(ApiError::not_found());
        }
        let grants = block == Block::Microphone
            && call
                .meeting
                .as_ref()
                .is_some_and(|meeting| meeting.presenter != account_id);
        if grants {
            sqlx::query(
                "update call_members set meeting_grant = true
                 where call_id = $1 and account_id = $2",
            )
            .bind(call.id)
            .bind(account_id)
            .execute(&mut *connection)
            .await?;
        }
        app.calls.mark(call.room.as_str());
        let unblocked = match block {
            Block::Microphone => AuditEvent::CallMicrophoneUnblocked { account_id },
            Block::Sound => AuditEvent::CallSoundUnblocked { account_id },
        };
        let actor = Some(access.account_id);
        audit::record(connection, now, actor, voice.about(), &unblocked).await?;
        store::announce_participant(connection, now, &call, account_id).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Blocks the microphone of a person in the call of a voice channel. The media server stops
/// accepting sound of the person.
#[utoipa::path(
    put,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/microphone-block",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn block_microphone(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    set_block(&app, &bearer, channel_id, account_id, Block::Microphone).await
}

/// Removes the block of a person's microphone: a moderator, or the person who runs meeting
/// mode. The microphone returns to the person's own setting.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/microphone-block",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn unblock_microphone(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    remove_block(&app, &bearer, channel_id, account_id, Block::Microphone).await
}

/// Lowers the raised hand of a person in the call of a voice channel: the person who runs
/// meeting mode, or a moderator with `mute_members` (ADR 0516). A hand that is not raised
/// stays as it is.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/hand",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn lower_participant_hand(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        let moderating = WorkspacePermission::MuteMembers;
        let call = call_for_presenter_or(connection, &access, &voice, moderating, true)
            .await?
            .ok_or_else(ApiError::not_found)?;
        let member = store::member_of(connection, account_id, true)
            .await?
            .filter(|member| member.call_id == call.id)
            .ok_or_else(ApiError::not_found)?;
        if member.hand_raised_at.is_some() {
            sqlx::query(
                "update call_members set hand_raised_at = null
                 where call_id = $1 and account_id = $2",
            )
            .bind(call.id)
            .bind(account_id)
            .execute(&mut *connection)
            .await?;
            store::announce_participant(connection, now, &call, account_id).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Blocks the sound of a person in the call of a voice channel. The client of the person
/// applies the block.
#[utoipa::path(
    put,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/sound-block",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn block_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    set_block(&app, &bearer, channel_id, account_id, Block::Sound).await
}

/// Removes the block of a person's sound.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}/sound-block",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn unblock_sound(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    remove_block(&app, &bearer, channel_id, account_id, Block::Sound).await
}

/// Removes a person from the call of a voice channel.
#[utoipa::path(
    delete,
    path = "/api/v1/channels/{channel_id}/call/participants/{account_id}",
    tag = "calls",
    params(("channel_id" = ChannelId, Path), ("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn disconnect_participant(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath((channel_id, account_id)): ApiPath<(ChannelId, AccountId)>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let voice = voice(connection, &access, channel_id).await?;
        access.require(Request::Channel {
            scope: &voice.scope,
            permission: WorkspacePermission::DisconnectMembers,
        })?;
        let (call, member) = member_in(connection, &access, &voice, account_id).await?;
        let disconnected = LeaveReason::Disconnected;
        app.calls.mark(call.room.as_str());
        store::remove_member(connection, now, &call, &member, disconnected).await?;
        // A later entry of the person into this call is a join (ADR 0408).
        store::note(
            connection,
            now,
            &call,
            store::Note::PersonOut,
            Some(account_id),
        )
        .await?;
        let removed = AuditEvent::CallMemberDisconnected { account_id };
        let actor = Some(access.account_id);
        audit::record(connection, now, actor, voice.about(), &removed).await?;
        store::end_if_empty(connection, now, call.id).await?;
        Ok(())
    })?;
    app.streams.calls().leave(account_id);
    Ok(StatusCode::NO_CONTENT)
}

/// The other participant of the direct message of the caller with `account_id`: an active
/// account that the caller may reach (ADR 0307).
async fn direct_place(
    connection: &mut PgConnection,
    access: &Access,
    account_id: AccountId,
) -> ApiResult<CallPlace> {
    if account_id == access.account_id {
        return Err(ApiError::invalid("a direct message has two participants"));
    }
    if !crate::store::may_reach(connection, access, account_id).await? {
        return Err(ApiError::not_found());
    }
    access.require(Request::DirectMessage(Participation::Participant))?;
    Ok(CallPlace::direct(access.account_id, account_id))
}

/// Asks for the place of the caller in the direct-message call with another account. When
/// that account is not in the call, it is invited: the invitation reaches its devices on
/// every connection level. A direct-message call has no lock, no limit, no meeting mode and
/// no recording.
#[utoipa::path(
    post,
    path = "/api/v1/direct-calls/{account_id}/join",
    tag = "calls",
    params(("account_id" = AccountId, Path), CallJoinQuery, ViewerQuery),
    security(("session" = [])),
    responses((status = 200, body = CallJoin), ApiError)
)]
pub async fn join_direct_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(account_id): ApiPath<AccountId>,
    ApiQuery(query): ApiQuery<CallJoinQuery>,
    ApiQuery(viewer): ApiQuery<ViewerQuery>,
) -> ApiResult<Json<CallJoin>> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let fresh = Fresh::new(&app)?;
    let (entered, caller) = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let place = direct_place(connection, &access, account_id).await?;
        app.calls.admitting()?;
        let (none, renews) = (Pass::None, query.renews.as_deref());
        let entered = entry::enter(
            connection, &app, now, &access, place, None, &fresh, none, renews,
        )
        .await?;
        Ok((entered, access.account_id))
    })?;
    let media = app.calls.admitting()?.clone();
    app.streams.calls().enter(caller, entered.key);
    join_answer(&app, &bearer, entered, media.as_ref(), now, true, &viewer)
        .await
        .map(Json)
}

/// Declines the call of the other participant of a direct message.
#[utoipa::path(
    post,
    path = "/api/v1/direct-calls/{account_id}/refusal",
    tag = "calls",
    params(("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn refuse_direct_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(account_id): ApiPath<AccountId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        let place = direct_place(connection, &access, account_id).await?;
        let call = store::call(connection, By::Place(place), true)
            .await?
            .ok_or_else(ApiError::not_found)?;
        let own = Some(access.account_id.as_uuid());
        let filter = "account_id = $2 and not silent and $3::timestamptz is null";
        let declined = InvitationOutcome::Declined;
        let resolved =
            store::resolve_invitations(connection, now, &call, filter, own, None, declined).await?;
        if resolved == 0 {
            return Err(ApiError::not_found());
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// The other account of a direct-message conversation of the caller: an account whose
/// profile the caller may see, or one that may call the caller (ADR 0307). Another account
/// gets the answer for an absent one.
async fn conversation_with(
    connection: &mut PgConnection,
    access: &Access,
    account_id: AccountId,
) -> ApiResult<()> {
    if account_id == access.account_id {
        return Err(ApiError::invalid("a direct message has two participants"));
    }
    let exists: bool = sqlx::query_scalar("select exists (select 1 from accounts where id = $1)")
        .bind(account_id)
        .fetch_one(&mut *connection)
        .await?;
    let acquaintance = crate::store::acquaintance(connection, access, account_id).await?;
    let seen = exists && access.allows(Request::ViewAccount(acquaintance));
    if !seen && !crate::store::may_reach(connection, access, account_id).await? {
        return Err(ApiError::not_found());
    }
    Ok(())
}

/// Mutes the direct-message conversation of the caller with another account, until a time
/// or until the mute is turned off. While it lasts, a call of that account invites the
/// caller's account no more; the other account is not told (ADR 0515).
#[utoipa::path(
    put,
    path = "/api/v1/direct-messages/{account_id}/mute",
    tag = "notifications",
    params(("account_id" = AccountId, Path)),
    request_body = MuteDirectConversation,
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn mute_direct_conversation(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(account_id): ApiPath<AccountId>,
    ApiJson(body): ApiJson<MuteDirectConversation>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    if body.until.is_some_and(|until| until <= now) {
        return Err(ApiError::invalid("until is not in the future"));
    }
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        conversation_with(connection, &access, account_id).await?;
        sqlx::query(
            "insert into direct_mutes (account_id, other_account_id, muted_at, muted_until)
             values ($1, $2, $3, $4)
             on conflict (account_id, other_account_id)
             do update set muted_at = excluded.muted_at, muted_until = excluded.muted_until",
        )
        .bind(access.account_id)
        .bind(account_id)
        .bind(now)
        .bind(body.until)
        .execute(&mut *connection)
        .await?;
        let set = Event::DirectMuteSet {
            mute: DirectMute {
                account_id,
                until: body.until,
            },
        };
        events::tell_account(connection, now, access.account_id, &set).await
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turns the mute of a direct-message conversation of the caller off.
#[utoipa::path(
    delete,
    path = "/api/v1/direct-messages/{account_id}/mute",
    tag = "notifications",
    params(("account_id" = AccountId, Path)),
    security(("session" = [])),
    responses((status = 204), ApiError)
)]
pub async fn unmute_direct_conversation(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(account_id): ApiPath<AccountId>,
) -> ApiResult<StatusCode> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Request::OwnAccount)?;
        conversation_with(connection, &access, account_id).await?;
        let removed =
            sqlx::query("delete from direct_mutes where account_id = $1 and other_account_id = $2")
                .bind(access.account_id)
                .bind(account_id)
                .execute(&mut *connection)
                .await?;
        if removed.rows_affected() > 0 {
            let removed = Event::DirectMuteRemoved { account_id };
            events::tell_account(connection, now, access.account_id, &removed).await?;
        }
        Ok(())
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post,path="/api/v1/group-conversations/{conversation_id}/call/join",tag="calls",params(("conversation_id"=junto_protocol::ids::ConversationId,Path),CallJoinQuery,ViewerQuery),security(("session"=[])),responses((status=200,body=CallJoin),ApiError))]
pub async fn join_group_call(
    State(app): State<AppState>,
    bearer: Bearer,
    ApiPath(conversation_id): ApiPath<junto_protocol::ids::ConversationId>,
    ApiQuery(query): ApiQuery<CallJoinQuery>,
    ApiQuery(viewer): ApiQuery<ViewerQuery>,
) -> ApiResult<Json<CallJoin>> {
    let now = app.now();
    proof::limit(&app.calls.actions, bearer.0, now)?;
    let fresh = Fresh::new(&app)?;
    let (entered, caller) = transact!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        crate::messages::groups::readable(connection, &access, conversation_id).await?;
        app.calls.admitting()?;
        let entered = entry::enter(
            connection,
            &app,
            now,
            &access,
            CallPlace::Group { conversation_id },
            None,
            &fresh,
            Pass::None,
            query.renews.as_deref(),
        )
        .await?;
        Ok((entered, access.account_id))
    })?;
    let media = app.calls.admitting()?.clone();
    app.streams.calls().enter(caller, entered.key);
    join_answer(&app, &bearer, entered, media.as_ref(), now, true, &viewer)
        .await
        .map(Json)
}
