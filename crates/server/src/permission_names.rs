//! The names of permissions by the event revision of the reader (ADR 0216).
//!
//! A reader receives no name of a permission that is newer than its revision: the REST
//! answer and the text of a message of the event stream leave it out of every list of
//! permissions. A whole-list write of a writer of an earlier revision keeps the stored value
//! of every permission that the writer does not know. The stored data and the event log hold
//! every permission.

use junto_authz::{ServerPermission, ServerPermissions, WorkspacePermission, WorkspacePermissions};
use junto_protocol::error::ErrorCode;
use junto_protocol::events::EVENT_REVISION;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};

/// The fields that hold a list of server or workspace permissions in an answer, an event or
/// an audit entry. No workspace permission has the name of a server permission, so a name
/// that is left out names one permission.
pub const FIELDS: [&str; 4] = ["permissions", "allow", "deny", "server_permissions"];

tokio::task_local! { static REVISION: u32; }

/// The event revision of the request that runs. Outside one, the revision of this build. The
/// stream connection keeps the revision of its reader itself.
pub fn revision() -> u32 {
    REVISION.try_with(|value| *value).unwrap_or(EVENT_REVISION)
}

pub async fn with_revision<T>(revision: u32, future: impl std::future::Future<Output = T>) -> T {
    REVISION.scope(revision, future).await
}

/// The permissions of a new set that the writer of the running request wrote.
pub fn written(permissions: ServerPermissions) -> ServerPermissions {
    ServerPermissions::EMPTY.written_at(permissions, revision())
}

/// `stored` after a whole-list write of `permissions` by the writer of the running request.
pub fn written_over(
    stored: ServerPermissions,
    permissions: ServerPermissions,
) -> ServerPermissions {
    stored.written_at(permissions, revision())
}

/// `stored` after a whole-list write of `permissions` of a workspace by the writer of the
/// running request.
pub fn workspace_written_over(
    stored: WorkspacePermissions,
    permissions: WorkspacePermissions,
) -> WorkspacePermissions {
    stored.written_at(permissions, revision())
}

/// Refuses a server role or a rule of one account that would hold `use_soundboard`: the
/// workspace permission `play_sounds` replaced it, and nothing stores it (ADR 0312).
pub fn require_given(permissions: ServerPermissions) -> ApiResult<()> {
    if permissions.contains(ServerPermission::UseSoundboard) {
        return Err(ApiError::new(
            ErrorCode::PermissionReplaced,
            "use_soundboard was replaced by the workspace permission play_sounds. Give \
             “Play sounds” to a role of a workspace, with an updated Junto.",
        ));
    }
    Ok(())
}

fn newer(revision: u32) -> Vec<&'static str> {
    let server = ServerPermission::ALL
        .iter()
        .filter(|permission| permission.revision() > revision)
        .map(|permission| permission.name());
    let workspace = WorkspacePermission::ALL
        .iter()
        .filter(|permission| permission.revision() > revision)
        .map(|permission| permission.name());
    server.chain(workspace).collect()
}

/// Whether a reader of `revision` lacks a permission of this build.
pub fn lacks_any(revision: u32) -> bool {
    !ServerPermissions::known_at(revision).contains_all(ServerPermissions::ALL)
        || !WorkspacePermissions::known_at(revision).contains_all(WorkspacePermissions::ALL)
}

/// The text of a message of the event stream for a reader of `revision`.
pub fn projected_text(text: String, revision: u32) -> Result<String, serde_json::Error> {
    if !lacks_any(revision) {
        return Ok(text);
    }
    let mut value: Value = serde_json::from_str(&text)?;
    if project(&mut value, revision) {
        serde_json::to_string(&value)
    } else {
        Ok(text)
    }
}

/// Leaves the names that a reader of `revision` does not know out of every list of
/// permissions in `value`. True when something was left out.
pub fn project(value: &mut Value, revision: u32) -> bool {
    let newer = newer(revision);
    !newer.is_empty() && leave_out(value, &newer)
}

fn leave_out(value: &mut Value, newer: &[&str]) -> bool {
    let mut changed = false;
    match value {
        Value::Object(fields) => {
            for (field, child) in fields.iter_mut() {
                if FIELDS.contains(&field.as_str())
                    && let Value::Array(names) = child
                {
                    let before = names.len();
                    names.retain(|name| !name.as_str().is_some_and(|name| newer.contains(&name)));
                    changed |= names.len() != before;
                }
                changed |= leave_out(child, newer);
            }
        }
        Value::Array(values) => {
            for child in values {
                changed |= leave_out(child, newer);
            }
        }
        _ => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reader_of_an_earlier_revision_gets_no_newer_name() {
        let mut value = json!({
            "permissions": ["create_invites", "use_soundboard"],
            "event": { "allow": ["manage_soundboard"], "deny": [], "name": "use_soundboard" },
            "list": [{ "server_permissions": ["administrator", "manage_soundboard"] }],
            "other": ["use_soundboard"],
            "rule": { "allow": ["speak", "play_sounds"], "deny": ["play_sounds"] },
        });
        let unchanged = value.clone();
        assert!(!project(&mut value.clone(), 30));
        let mut of_the_soundboard = value.clone();
        assert!(project(&mut of_the_soundboard, 29));
        assert_eq!(
            of_the_soundboard["rule"],
            json!({ "allow": ["speak"], "deny": [] })
        );
        assert_eq!(of_the_soundboard["permissions"], value["permissions"]);
        assert!(project(&mut value, 26));
        assert_eq!(
            value,
            json!({
                "permissions": ["create_invites"],
                "event": { "allow": [], "deny": [], "name": "use_soundboard" },
                "list": [{ "server_permissions": ["administrator"] }],
                "other": ["use_soundboard"],
                "rule": { "allow": ["speak"], "deny": [] },
            })
        );
        assert_ne!(value, unchanged);
        assert!(lacks_any(0) && lacks_any(26) && lacks_any(29) && !lacks_any(30));
    }

    #[test]
    fn no_workspace_permission_has_the_name_of_a_server_permission() {
        for name in ServerPermission::ALL.iter().map(|held| held.name()) {
            assert!(
                WorkspacePermission::ALL
                    .iter()
                    .all(|permission| permission.name() != name),
                "{name}"
            );
        }
    }
}
