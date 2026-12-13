use axum::extract::{Request, State};
use axum::response::Response;
use junto_authz::Request as Permission;

use crate::access::Access;
use crate::error::{ApiError, ApiResult};
use crate::events::connection;
use crate::events::delivery::Opened;
use crate::events::log;
use crate::events::transport::Upgrade;
use crate::extract::Bearer;
use crate::proof;
use crate::read;
use crate::state::AppState;

/// Opens the event stream of the caller's device as a WebSocket. The messages are described
/// in `docs/api/events.json`.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    tag = "events",
    params(("Junto-Group-Conversations"=Option<String>,Header,description="1 enables group conversation messages and calls; omitted readers receive pairs and channels"),("Junto-Group-Names"=Option<String>,Header,description="optional reads a group without a name as it is stored; omitted, a reader of groups gets the names of the other members for such a group"),("Junto-Event-Revision"=Option<u32>,Header,description="the event revision that the reader decodes; omitted is 0. Messages are written in the forms of that revision, every list of server permissions leaves out each permission that is newer than it, and a whole list that the request writes keeps the stored value of such a permission")),
    security(("session" = [])),
    responses(
        (status = 101, description = "The connection is now a WebSocket."),
        ApiError
    )
)]
pub async fn open_event_stream(
    State(app): State<AppState>,
    bearer: Bearer,
    mut request: Request,
) -> ApiResult<Response> {
    let now = app.now();
    // The revision that the reader states when it opens the stream; a released client
    // states none, which is revision 0 (ADR 0216).
    let revision = super::message_format::revision(request.headers());
    let (who, epoch) = read!(app, |connection| {
        let access = Access::open(connection, &bearer, now).await?;
        access.require(Permission::OwnAccount)?;
        let who = Opened {
            bearer,
            account_id: access.account_id,
            device_id: access.device_id,
            session_id: access.session_id,
        };
        Ok((who, log::state(connection).await?.epoch))
    })?;
    let upgrade = Upgrade::of(&mut request).ok_or_else(|| {
        ApiError::invalid("the event stream is opened with a WebSocket upgrade request")
    })?;
    proof::limit(&app.stream_opens, who.account_id, now)?;
    let _visibility = app.streams.visibility_guard(who.account_id).await;
    let visible: bool = read!(app, |connection| {
        Access::open(connection, &bearer, app.now())
            .await?
            .require(Permission::OwnAccount)?;
        Ok(
            sqlx::query_scalar("select presence_mode <> 'invisible' from accounts where id=$1")
                .bind(who.account_id)
                .fetch_one(&mut *connection)
                .await?,
        )
    })?;
    let registration = app.streams.open_with_presence(
        who.account_id,
        who.device_id,
        who.session_id,
        now,
        visible,
    )?;

    let groups = crate::messages::groups::support();
    let link = registration.link().clone();
    let response = upgrade.response();
    let task = tokio::spawn(async move {
        let limits = app.streams.limits();
        let upgraded =
            tokio::time::timeout(limits.send_timeout.unsigned_abs(), upgrade.socket(&limits));
        match upgraded.await {
            Ok(Ok(socket)) => {
                crate::messages::groups::with_support(
                    groups,
                    connection::run_for_revision(app, socket, who, epoch, registration, revision),
                )
                .await
            }
            Ok(Err(error)) => tracing::debug!(%error, "a WebSocket upgrade did not complete"),
            Err(_) => tracing::debug!("a WebSocket upgrade did not complete in time"),
        }
    });
    link.served_by(task.abort_handle());
    Ok(response)
}
