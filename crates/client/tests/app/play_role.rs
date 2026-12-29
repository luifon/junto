//! A role that gives one member a permission of the soundboard on a test server.

use junto_client_core::api::ApiError;
use junto_client_core::protocol::ids::{AccountId, ServerRoleId, WorkspaceId, WorkspaceRoleId};
use junto_client_core::protocol::roles::{CreateServerRole, CreateWorkspaceRole};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};

use crate::harness::{Admin, World};

/// The server states `use_soundboard` for an account whose workspace role gives "play
/// sounds" (ADR 0312); a server role gives every other server permission.
#[derive(Clone, Copy)]
pub(crate) enum TestRole {
    Server(ServerRoleId),
    Workspace(WorkspaceId, WorkspaceRoleId),
}

impl TestRole {
    /// A new role that nobody holds yet. The one of a workspace is in the first workspace of
    /// the server.
    pub(crate) fn new(
        world: &World,
        admin: &Admin,
        name: &str,
        permission: ServerPermission,
    ) -> Self {
        let api = admin.handle.api();
        if permission != ServerPermission::UseSoundboard {
            let role = CreateServerRole {
                color: None,
                hoist: false,
                name: name.to_owned(),
                permissions: vec![permission],
            };
            return Self::Server(world.run(api.create_server_role(&role)).unwrap().id);
        }
        let workspace_id = world.run(api.workspaces()).unwrap()[0].id;
        let role = CreateWorkspaceRole {
            color: None,
            hoist: false,
            name: name.to_owned(),
            permissions: vec![WorkspacePermission::PlaySounds],
        };
        let role = world.run(api.create_workspace_role(workspace_id, &role));
        Self::Workspace(workspace_id, role.unwrap().id)
    }

    pub(crate) async fn set(
        self,
        admin: &Admin,
        member: AccountId,
        given: bool,
    ) -> Result<(), ApiError> {
        let api = admin.handle.api();
        match (self, given) {
            (Self::Server(role), true) => api.assign_server_role(member, role).await,
            (Self::Server(role), false) => api.unassign_server_role(member, role).await,
            (Self::Workspace(workspace, role), true) => {
                api.assign_workspace_role(workspace, member, role).await
            }
            (Self::Workspace(workspace, role), false) => {
                api.unassign_workspace_role(workspace, member, role).await
            }
        }
    }
}
