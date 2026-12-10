use std::cell::RefCell;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;
use junto_protocol::events::{Cursor, EVENT_CURSOR_HEADER};
use sqlx::PgConnection;

use crate::state::AppState;
use junto_protocol::ids::{AccountId, DeviceId};
use time::OffsetDateTime;
use uuid::Uuid;

struct Receipt {
    committed: bool,
    failed: bool,
    account: Option<(AccountId, DeviceId, Uuid)>,
    streams: Arc<crate::events::hub::Streams>,
    clock: Arc<dyn crate::clock::Clock>,
    /// The header value of the cursor, made when the cursor was read.
    cursor: Option<HeaderValue>,
    /// The cursor itself.
    position: Option<Cursor>,
}

tokio::task_local! {
    static RECEIPT: RefCell<Receipt>;
}

pub fn requested() -> bool {
    RECEIPT.try_with(|_| ()).is_ok()
}

pub fn authorize_session(account: AccountId, device: DeviceId, session: Uuid) {
    let _ =
        RECEIPT.try_with(|receipt| receipt.borrow_mut().account = Some((account, device, session)));
}

pub async fn committed(connection: &mut PgConnection) {
    let who = RECEIPT
        .try_with(|receipt| {
            let mut receipt = receipt.borrow_mut();
            receipt.committed = true;
            if receipt.failed {
                None
            } else {
                receipt.account.map(|(account, device, session)| {
                    (
                        account,
                        receipt.clock.clone(),
                        receipt.streams.live_since(account, device, session),
                    )
                })
            }
        })
        .ok()
        .flatten();
    let Some((account, clock, live_since)) = who else {
        return;
    };
    match read_cursor(connection, account, clock.as_ref(), live_since).await {
        Ok(Some((cursor, value))) => {
            let _ = RECEIPT.try_with(|receipt| {
                let mut receipt = receipt.borrow_mut();
                receipt.cursor = Some(value);
                receipt.position = Some(cursor);
            });
        }
        Ok(None) => {}
        Err(error) => {
            let _ = RECEIPT.try_with(|receipt| {
                let mut receipt = receipt.borrow_mut();
                receipt.failed = true;
                receipt.cursor = None;
                receipt.position = None;
            });
            tracing::warn!(%error, "request committed but its event receipt could not be read; responding without a cursor");
        }
    }
}

/// Marks the request as committed with a receipt that was not read, as after a commit that
/// applied and ended with an error: the success answer omits the header (ADR 0214).
pub fn committed_unread() {
    let _ = RECEIPT.try_with(|receipt| {
        let mut receipt = receipt.borrow_mut();
        receipt.committed = true;
        receipt.failed = true;
        receipt.cursor = None;
        receipt.position = None;
    });
}

/// The cursor of the receipt of the last commit of this request: the position after the
/// change that the commit wrote, when the caller may receive one of its events. `None`
/// when the commit wrote no event that the caller receives, when the receipt was not read,
/// and for a caller without a session (ADR 0214).
pub fn cursor() -> Option<Cursor> {
    RECEIPT
        .try_with(|receipt| {
            let receipt = receipt.borrow();
            receipt.position.filter(|_| !receipt.failed)
        })
        .ok()
        .flatten()
}

/// The header value of `cursor`: its JSON, which holds only the hexadecimal digits and
/// hyphens of a UUID, decimal digits, and the quotes, braces, colons and comma of JSON.
/// Neither step fails for such text; an error takes the path of a cursor that could not be
/// read, an answer without the header (ADR 0214).
fn header_value(cursor: Cursor) -> Result<HeaderValue, sqlx::Error> {
    let text = serde_json::to_string(&cursor)
        .map_err(|error| sqlx::Error::Protocol(format!("receipt cursor not written: {error}")))?;
    HeaderValue::try_from(text)
        .map_err(|error| sqlx::Error::Protocol(format!("receipt cursor not a header: {error}")))
}

async fn read_cursor(
    connection: &mut PgConnection,
    account: AccountId,
    clock: &dyn crate::clock::Clock,
    live_since: Option<OffsetDateTime>,
) -> Result<Option<(Cursor, HeaderValue)>, sqlx::Error> {
    let change: Option<i64> = sqlx::query_scalar(
        "select nullif(current_setting('junto.event_cursor', true), '')::bigint",
    )
    .fetch_one(&mut *connection)
    .await?;
    let Some(change) = change else {
        return Ok(None);
    };
    let mut read =
        crate::database::begin_on_connection(connection, crate::database::Mode::ReadOnly).await?;
    let result = crate::events::delivery::last_receivable(
        &mut read,
        account,
        change,
        clock.now(),
        live_since,
    )
    .await;
    read.commit().await?;
    let cursor = result.map_err(|error| {
        sqlx::Error::Protocol(format!("receipt delivery decision failed: {error:?}"))
    })?;
    cursor
        .map(|cursor| header_value(cursor).map(|value| (cursor, value)))
        .transpose()
}

pub async fn middleware(State(app): State<AppState>, request: Request, next: Next) -> Response {
    let mutation = matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    RECEIPT
        .scope(
            RefCell::new(Receipt {
                committed: false,
                failed: false,
                account: None,
                streams: app.streams.clone(),
                cursor: None,
                position: None,
                clock: app.clock.clone(),
            }),
            async move {
                let mut response = next.run(request).await;
                if !response.status().is_success() {
                    return response;
                }
                let value = RECEIPT.with(|receipt| {
                    let receipt = receipt.borrow();
                    (!receipt.failed
                        && receipt.account.is_some()
                        && (mutation || receipt.committed))
                        .then(|| {
                            receipt
                                .cursor
                                .clone()
                                .unwrap_or(HeaderValue::from_static("null"))
                        })
                });
                if let Some(value) = value {
                    response.headers_mut().insert(EVENT_CURSOR_HEADER, value);
                }
                response
            },
        )
        .await
}

#[cfg(test)]
mod tests {
    use junto_protocol::ids::StreamEpoch;

    use super::*;

    #[test]
    fn every_cursor_is_a_header_value_that_reads_back_as_the_cursor() {
        let epochs = [
            StreamEpoch::from_uuid(uuid::Uuid::nil()),
            StreamEpoch::from_uuid(uuid::Uuid::max()),
            StreamEpoch::generate(),
        ];
        for epoch in epochs {
            for position in [0, 1, u64::MAX] {
                let cursor = Cursor { epoch, position };
                let value = header_value(cursor).unwrap();
                let read: Cursor = serde_json::from_slice(value.as_bytes()).unwrap();
                assert_eq!(read, cursor);
            }
        }
        let null: Option<Cursor> = serde_json::from_slice(b"null").unwrap();
        assert_eq!(null, None);
    }
}
