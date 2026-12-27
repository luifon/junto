use serde::{Deserialize, Serialize};

use crate::account::OwnAccount;
use junto_authz::WorkspacePermission;

use crate::call::{Call, CallInvitation, CallMove, ChannelCall, DirectMute, EntryRequest, OwnCall};
use crate::discovery::NotificationLevel;
use crate::events::Cursor;
use crate::ids::WorkspaceRoleId;
use crate::roles::WorkspaceRole;
use crate::structure::{Category, Channel, ChannelPermissions, Workspace};

/// The state that a client starts from or returns to. It contains the effect of every event
/// up to `cursor` and of no later one, so a subscription with `cursor` continues it without a
/// gap (ADR 0207). It carries the account, its workspaces, and their roles, categories and
/// channels, and the calls in progress that the caller may see. The other collections are
/// loaded on demand from their routes: members, accounts,
/// devices, invites, join requests, server roles and channel overrides. A client that loads
/// one of them applies to it the events that arrived since it asked for it, in their order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Snapshot {
    pub cursor: Cursor,
    pub account: OwnAccount,
    /// The workspaces that the caller can see.
    pub workspaces: Vec<WorkspaceState>,
    /// The call that the account is in.
    pub own_call: Option<OwnCall>,
    /// The direct-message calls of the account that are in progress.
    pub direct_calls: Vec<Call>,
    #[serde(default)]
    pub group_conversations: Vec<crate::message::GroupConversation>,
    #[serde(default)]
    pub hidden_conversations: Vec<crate::ids::ConversationId>,
    /// The invitations into calls that wait for an answer of the account.
    pub call_invitations: Vec<CallInvitation>,
    /// The invitations into calls that the account made and that wait for an answer.
    #[serde(default)]
    pub sent_call_invitations: Vec<CallInvitation>,
    /// The moves between voice channels that wait and that name the account, as the person
    /// who is moved or as the person who moved (ADR 0511).
    #[serde(default)]
    pub call_moves: Vec<CallMove>,
    /// The requests of the account to enter a voice channel that wait for an answer.
    #[serde(default)]
    pub entry_requests: Vec<EntryRequest>,
    /// The direct-message conversations that the account has muted.
    #[serde(default)]
    pub direct_mutes: Vec<DirectMute>,
    #[serde(default)]
    pub messages: Vec<crate::message::MessageState>,
    /// The newest 200 readable threads with unread replies or mentions.
    #[serde(default)]
    pub threads: Vec<crate::message::ThreadState>,
    /// Whether additional unread threads can be requested.
    #[serde(default)]
    pub threads_more: bool,
    /// Continuation for GET /api/v1/threads/unread.
    #[serde(default)]
    pub threads_next: Option<String>,
    #[serde(default)]
    pub notifications: Vec<crate::discovery::Notification>,
    #[serde(default)]
    pub notification_settings: Vec<crate::discovery::ScopedNotificationSettings>,
    /// Whether the server records and reads its recordings now; `recording_service_changed`
    /// replaces it (ADR 0617). Absent on a server that predates the field.
    #[serde(default)]
    pub recording_service: Option<crate::recording::RecordingService>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WorkspaceState {
    pub workspace: Workspace,
    /// The roles of the workspace that the caller holds, without the "everyone" role.
    pub own_role_ids: Vec<WorkspaceRoleId>,
    pub roles: Vec<WorkspaceRole>,
    pub categories: Vec<Category>,
    /// The channels that the caller can see.
    pub channels: Vec<Channel>,
    /// The voice channels, of the ones the caller can see, that have a call.
    pub calls: Vec<ChannelCall>,
    /// The workspace permissions that the caller holds in the workspace, as the permission
    /// function decides them (ADR 0310). The caller holds the same set in every channel of
    /// `channels` that `channel_permissions` does not list.
    #[serde(default)]
    pub permissions: Vec<WorkspacePermission>,
    /// The channels of `channels` in which the caller holds another set than `permissions`,
    /// because of a channel override. A client reads what the caller may do in a channel
    /// from these two fields and does not derive it from roles.
    #[serde(default)]
    pub channel_permissions: Vec<ChannelPermissions>,
    /// The notification level that an administrator set as the default of the workspace.
    /// Absent: none is set, and the default of the account or `mentions` applies.
    #[serde(default)]
    pub notification_default: Option<NotificationLevel>,
}

/// The snapshot with the newest private moderation notices of its account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SnapshotResponse {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    #[serde(default)]
    pub moderation_notices: Vec<crate::account::ModerationNotice>,
    #[serde(default)]
    pub moderation_notices_next: Option<uuid::Uuid>,
}
