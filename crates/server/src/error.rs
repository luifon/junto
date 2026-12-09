use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::future::Future;

use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use junto_authz::{Denial, WorkspacePermission};
use junto_protocol::call::LeaveReason;
use junto_protocol::error::{ErrorBody, ErrorCode, ErrorDetail};
use time::Duration;
use utoipa::openapi::{ContentBuilder, Ref, RefOr, ResponseBuilder, ResponsesBuilder};

use crate::database::TransactionError;
use crate::secrets::RandomnessUnavailable;

pub type ApiResult<T> = Result<T, ApiError>;

tokio::task_local! {
    static MAY_HAVE_CHANGED: Cell<bool>;
}

pub(crate) async fn track_changes<F: Future>(work: F) -> F::Output {
    MAY_HAVE_CHANGED.scope(Cell::new(false), work).await
}

pub(crate) fn mark_possible_change() {
    let _ = MAY_HAVE_CHANGED.try_with(|changed| changed.set(true));
}

#[derive(Debug)]
pub struct ApiError {
    code: ErrorCode,
    message: Cow<'static, str>,
    retry_after: Option<Duration>,
    retryable: bool,
    left: Option<LeaveReason>,
    unconfirmed: bool,
    answered_commit: bool,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after: None,
            retryable: false,
            left: None,
            unconfirmed: false,
            answered_commit: false,
        }
    }

    /// True for the error of a commit whose answer did not arrive: PostgreSQL may have
    /// applied the transaction.
    pub fn is_unconfirmed(&self) -> bool {
        self.unconfirmed
    }

    /// True for the error of a commit that PostgreSQL answered with an error: the backend
    /// has ended the transaction, which may have applied, so a new read settles it.
    pub fn is_answered_commit(&self) -> bool {
        self.answered_commit
    }

    pub fn invalid(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// One response for every absent object and for every object that the caller may not
    /// see, so that the two cannot be told apart.
    pub fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, "not found")
    }

    pub fn conflict(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    /// The route was retired. The message names the change (ADR 0201).
    pub fn retired(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::Retired, message)
    }

    /// An object holds the largest number of parts that the server allows (ADR 0306).
    pub fn limit_reached(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::LimitReached, message)
    }

    pub fn unauthenticated() -> Self {
        Self::new(
            ErrorCode::Unauthenticated,
            "a valid session token is required",
        )
    }

    /// A time limit is safe to repeat only before a possible durable change.
    pub fn timeout() -> Self {
        if MAY_HAVE_CHANGED.try_with(Cell::get).unwrap_or(false) {
            return Self::unavailable();
        }
        Self::new(
            ErrorCode::Timeout,
            "the request took too long and changed nothing; send the same request again",
        )
        .retry_after(Duration::seconds(1))
    }

    pub fn unavailable() -> Self {
        Self::new(
            ErrorCode::Unavailable,
            "the request could not be confirmed; state may have changed; read current state before sending it again",
        )
    }

    pub(crate) fn after_partial_change(self) -> Self {
        if matches!(self.code, ErrorCode::Busy | ErrorCode::Timeout) {
            Self::unavailable()
        } else {
            self
        }
    }

    /// The error of an insert that can meet the row of a concurrent request. The server reads
    /// before it inserts, so a duplicate key means that another transaction inserted the row
    /// in between: the transaction lost against it and runs again (ADR 0009).
    pub fn concurrent(error: sqlx::Error) -> Self {
        let duplicate = error
            .as_database_error()
            .is_some_and(|database| database.is_unique_violation());
        if duplicate {
            let mut busy = <Self as TransactionError>::exhausted();
            busy.retryable = true;
            busy
        } else {
            error.into()
        }
    }

    /// The error of one change of a request with several changes (ADR 0211): the same code
    /// with the number of the change in the message. An absent entry becomes
    /// `invalid_request`, because every `not_found` response has one fixed body. An error
    /// that is not about the change itself stays as it is: a lost transaction, a time limit
    /// and an internal failure.
    pub fn in_change(self, number: usize, name: &str) -> Self {
        if self.retryable
            || matches!(
                self.code,
                ErrorCode::Busy | ErrorCode::Timeout | ErrorCode::Unavailable | ErrorCode::Internal
            )
        {
            return self;
        }
        let (code, message) = match self.code {
            ErrorCode::NotFound => (
                ErrorCode::InvalidRequest,
                Cow::Borrowed("an entry that the change names does not exist"),
            ),
            code => (code, self.message),
        };
        Self {
            code,
            message: format!("change {number} ({name}): {message}; nothing was changed").into(),
            retry_after: self.retry_after,
            retryable: false,
            left: self.left,
            unconfirmed: self.unconfirmed,
            answered_commit: self.answered_commit,
        }
    }

    /// Why the seat of a `seat_ended` error cannot be used (ADR 0520).
    pub fn left(mut self, reason: Option<LeaveReason>) -> Self {
        self.left = reason;
        self
    }

    pub fn retry_after(mut self, wait: Duration) -> Self {
        self.retry_after = Some(wait);
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// Logs the cause and returns an error that tells the caller nothing about it.
    pub fn internal(cause: &dyn std::fmt::Display) -> Self {
        tracing::error!(%cause, "request failed with an internal error");
        Self::new(ErrorCode::Internal, "internal error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        if crate::database::is_conflict(&error) {
            let mut busy = <Self as TransactionError>::exhausted();
            busy.retryable = true;
            busy
        } else if crate::database::is_timeout(&error) {
            Self::timeout()
        } else if matches!(error, sqlx::Error::PoolTimedOut) {
            // No transaction began, so nothing changed. The request is not run again here:
            // another wait for the pool would hold the request longer than its limit allows.
            tracing::warn!("no database connection was free within the wait for one");
            <Self as TransactionError>::exhausted()
        } else if crate::database::is_unavailable(&error) {
            tracing::warn!(%error, "database connection unavailable; request outcome may be unknown");
            Self::unavailable()
        } else {
            Self::internal(&error)
        }
    }
}

impl TransactionError for ApiError {
    fn is_conflict(&self) -> bool {
        self.retryable
    }

    fn exhausted() -> Self {
        Self::new(
            ErrorCode::Busy,
            "the server is busy and changed nothing; send the same request again",
        )
        .retry_after(Duration::seconds(1))
    }

    fn unconfirmed(mut self) -> Self {
        self.unconfirmed = true;
        self
    }

    fn answered_commit(mut self) -> Self {
        self.answered_commit = true;
        self
    }
}

impl From<RandomnessUnavailable> for ApiError {
    fn from(error: RandomnessUnavailable) -> Self {
        Self::internal(&error)
    }
}

impl From<Denial> for ApiError {
    fn from(denial: Denial) -> Self {
        match denial {
            Denial::NotParticipant
            | Denial::NotMember
            | Denial::MissingWorkspacePermission(WorkspacePermission::ViewChannel) => {
                Self::not_found()
            }
            Denial::MissingWorkspacePermission(permission) => Self::new(
                ErrorCode::Forbidden,
                format!("the workspace permission {} is required", permission.name()),
            ),
            Denial::MissingServerPermission(permission) => Self::new(
                ErrorCode::Forbidden,
                format!("the server permission {} is required", permission.name()),
            ),
            Denial::PermanentMessage => {
                Self::new(ErrorCode::Forbidden, "a permanent message cannot be edited")
            }
            Denial::NotAuthor => Self::new(ErrorCode::Forbidden, "only the author can do this"),
            Denial::OwnerOnly => {
                Self::new(ErrorCode::OwnerOnly, "only the server owner can do this")
            }
            Denial::OwnerProtected => Self::new(
                ErrorCode::OwnerProtected,
                "this cannot be done to the server owner",
            ),
            Denial::OwnAccountTarget => Self::new(
                ErrorCode::OwnAccountTarget,
                "this cannot be done to the caller's own account",
            ),
            Denial::ExceedsOwnPermissions => Self::new(
                ErrorCode::ExceedsOwnPermissions,
                "the change grants a permission that the caller does not hold",
            ),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code,
                message: self.message.into_owned(),
                left: self.left,
            },
        };
        let mut response = (status, Json(body)).into_response();
        if let Some(wait) = self.retry_after {
            let seconds = wait.whole_seconds().max(1);
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

impl utoipa::IntoResponses for ApiError {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        ResponsesBuilder::new()
            .response(
                "default",
                ResponseBuilder::new()
                    .description("An error. The field `error.code` states which one.")
                    .content(
                        "application/json",
                        ContentBuilder::new()
                            .schema(Some(Ref::from_schema_name("ErrorBody")))
                            .build(),
                    ),
            )
            .build()
            .into()
    }
}

pub fn violates(error: &sqlx::Error, constraint: &str) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.constraint())
        == Some(constraint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_channel_and_a_foreign_workspace_look_like_missing_resources() {
        for denial in [
            Denial::NotMember,
            Denial::NotParticipant,
            Denial::MissingWorkspacePermission(WorkspacePermission::ViewChannel),
        ] {
            assert_eq!(ApiError::from(denial).code(), ErrorCode::NotFound);
        }
    }

    #[test]
    fn denials_keep_their_own_codes() {
        let cases = [
            (Denial::OwnerOnly, ErrorCode::OwnerOnly),
            (Denial::OwnerProtected, ErrorCode::OwnerProtected),
            (Denial::OwnAccountTarget, ErrorCode::OwnAccountTarget),
            (
                Denial::ExceedsOwnPermissions,
                ErrorCode::ExceedsOwnPermissions,
            ),
            (
                Denial::MissingWorkspacePermission(WorkspacePermission::ManageRoles),
                ErrorCode::Forbidden,
            ),
            (
                Denial::MissingServerPermission(junto_authz::ServerPermission::BanMembers),
                ErrorCode::Forbidden,
            ),
        ];
        for (denial, code) in cases {
            assert_eq!(ApiError::from(denial).code(), code);
        }
    }

    #[test]
    fn a_broken_database_link_does_not_claim_an_internal_defect_or_an_unchanged_outcome() {
        for kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::UnexpectedEof,
        ] {
            let error = ApiError::from(sqlx::Error::Io(std::io::Error::from(kind)));
            assert_eq!(error.code(), ErrorCode::Unavailable);
            assert!(!error.is_conflict());
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(!response.headers().contains_key(RETRY_AFTER));
        }
    }

    #[test]
    fn an_unavailable_change_does_not_claim_that_a_batch_changed_nothing() {
        let error = ApiError::new(ErrorCode::Unavailable, "outcome unknown")
            .in_change(2, "rename_workspace");
        assert_eq!(error.code(), ErrorCode::Unavailable);
        assert_eq!(error.message, "outcome unknown");
    }

    #[test]
    fn retry_after_is_sent_in_whole_seconds() {
        let response = ApiError::new(ErrorCode::RateLimited, "slow down")
            .retry_after(Duration::milliseconds(2_500))
            .into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[RETRY_AFTER], "2");
    }
}
