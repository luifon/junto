//! What the administration shows (ADR 0761), derived from the state of a server without
//! a side effect: the pages that the person may use, and the rows and the allowed actions
//! of the open page. The server decides every request; a page shows as possible what the
//! server stated that the person holds (ADR 0310).

pub mod glossary;
pub mod notifications;
pub mod overrides;
pub mod own_notifications;
pub mod people;
pub mod person;
pub mod recordings;
pub mod records;
pub mod roles;
pub mod server;
#[cfg(test)]
mod tests;

use junto_client_core::model::{AdminPart, Collection, LoadFailure, ServerModel, WorkspaceModel};
use junto_client_core::protocol::export::ExportState;
use junto_client_core::protocol::ids::{CategoryId, ChannelId, ExportId, ServerId, WorkspaceId};
use junto_client_core::protocol::structure::{
    ArchivedChannel, ChannelKind, ChannelMove, ChannelPlace, MOST_CHANNEL_MOVES,
};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};
use time::OffsetDateTime;

use super::{
    AdminOpen, AdminPage, AdminState, Ask, ChannelPage, Made, PersonPage, RoleLevel, RolePermission,
};
use crate::state::view::{Known, Selection, ServerSnapshot, shown_model, shown_workspace, status};

/// A collection of the client core as a page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listed<T> {
    Loading,
    Failed(LoadFailure),
    Loaded(T),
}

impl<T> Listed<T> {
    const fn loaded_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Loaded(value) => Some(value),
            Self::Loading | Self::Failed(_) => None,
        }
    }

    /// A collection that no reader has open yet is on its way: the window opens it with
    /// the page.
    pub fn of<S>(collection: &Collection<S>, loaded: impl FnOnce(&S) -> T) -> Self {
        match collection {
            Collection::NotLoaded | Collection::Loading => Self::Loading,
            Collection::Failed(failure) => Self::Failed(*failure),
            Collection::Loaded(value) => Self::Loaded(loaded(value)),
        }
    }

    pub const fn loaded(&self) -> Option<&T> {
        match self {
            Self::Loaded(value) => Some(value),
            Self::Loading | Self::Failed(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavTitle {
    Server,
    /// The workspace of the layer, by its name. The shell draws the selector of the
    /// workspace in its place.
    Workspace(String),
    /// The workspace chosen in the selector is gone: the person left it or lost every page
    /// of it. The shell draws the selector without a workspace.
    WorkspaceGone,
    Own,
}

/// A workspace of the selector of the layer (ADR 0761).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChoiceLine {
    pub id: WorkspaceId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavGroup {
    pub title: NavTitle,
    pub pages: Vec<AdminPage>,
    /// The pages that hold work waiting for the person, with its count.
    pub waiting: Vec<(AdminPage, usize)>,
}

impl NavGroup {
    /// The count of the work that waits on a page for the person; 0 when none waits.
    pub fn waiting(&self, page: AdminPage) -> usize {
        self.waiting
            .iter()
            .find(|(held, _)| *held == page)
            .map_or(0, |(_, count)| *count)
    }
}

/// One workspace of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLine {
    pub id: WorkspaceId,
    pub name: String,
    /// The workspace that an invite without a workspace grants. It is never deleted.
    pub is_default: bool,
    /// The workspace that the window shows.
    pub shown: bool,
    pub member: bool,
    /// The workspace has a logo (ADR 0122).
    pub has_logo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacesPage {
    pub rows: Vec<WorkspaceLine>,
    /// The person holds "create workspace".
    pub may_create: bool,
    /// The person is an administrator: rename and delete.
    pub may_manage: bool,
    pub is_owner: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryLine {
    pub id: CategoryId,
    pub name: String,
    pub position: i32,
    pub first: bool,
    pub last: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelLine {
    pub id: ChannelId,
    pub name: String,
    pub kind: ChannelKind,
    /// The group of the row: its category, or none when the workspace holds no such
    /// category.
    pub category_id: Option<CategoryId>,
    pub position: i32,
    /// The category and the position that the state holds, which a move states as the
    /// place where it read the channel.
    pub place: ChannelPlace,
    pub permanent: bool,
    /// The first or the last channel of its group: it moves in one direction only.
    pub first: bool,
    pub last: bool,
    /// The person holds "manage channel" in this channel (ADR 0790).
    pub may_manage: bool,
    /// The move by one place is possible: the channel is not the first or the last one,
    /// the person holds "manage channel" in every channel whose position the move
    /// changes, and the move names at most the channels that one request names.
    pub moves_up: Result<(), Unplanned>,
    pub moves_down: Result<(), Unplanned>,
}

/// Why the page does not offer a place to a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unplanned {
    /// The channel is at the place already, or the page does not hold the channel or the
    /// group.
    Nothing,
    /// The person does not hold "manage channel" in the moved channel (ADR 0761).
    NotManaged,
    /// The move takes the channel out of its category to the root, which needs "manage
    /// channel" in the workspace (ADR 0304).
    RootNotManaged,
    /// Each way of the move that the person may send names more channels than one
    /// request names (ADR 0304).
    TooMany,
    /// A refused move is drawn: its order is not the order of the state.
    RefusalShown,
}

/// The channels of one category, or the channels without a category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelGroup {
    pub category: Option<CategoryLine>,
    pub channels: Vec<ChannelLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelsPage {
    pub workspace_id: WorkspaceId,
    pub workspace_name: String,
    /// The person holds "manage channel" in the workspace.
    pub may_manage: bool,
    /// The channels without a category first, then each category in its order.
    pub groups: Vec<ChannelGroup>,
    /// A move that the server refused, drawn at its place until the person acts again:
    /// the moved channel, at whose row the refusal is stated, and the reason. While it is
    /// drawn, the page offers no move (ADR 0730).
    pub refusal: Option<(ChannelId, String)>,
    /// The server takes the place of a move (`place`, event revision 20 and later); an older
    /// server takes positions as release 0.1.0 computed them (ADR 0206).
    pub places: bool,
}

/// The request of a move, and where the page draws the channels that it names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Planned {
    /// The moves that the request sends: the moved channel, from the position where the
    /// state holds it to its place among the channels of the group (`place`), and the
    /// channels next to that place as checks of the positions where the state holds them.
    pub moves: Vec<ChannelMove>,
    /// The index of each channel of the request in the order of its group that the page
    /// draws after the move.
    pub drawn: Vec<(ChannelId, ChannelPlace)>,
}

impl ChannelsPage {
    pub fn categories(&self) -> impl Iterator<Item = &CategoryLine> {
        self.groups
            .iter()
            .filter_map(|group| group.category.as_ref())
    }

    pub fn channel(&self, channel_id: ChannelId) -> Option<&ChannelLine> {
        self.groups
            .iter()
            .flat_map(|group| group.channels.iter())
            .find(|line| line.id == channel_id)
    }

    /// The channels of one group, in their order.
    pub fn group(&self, category_id: Option<CategoryId>) -> Option<&ChannelGroup> {
        self.groups
            .iter()
            .find(|group| group.category.as_ref().map(|category| category.id) == category_id)
    }

    /// The moves that put the channel at the place `to` of the channels of `category_id`,
    /// computed from this page alone, the moved channel first: one move to the place `to`
    /// among the channels of the group as the page shows them without the moved one, which
    /// is the meaning of a position for the server (ADR 0304). The person holds "manage
    /// channel" in the moved channel, and "manage channel" in the workspace for a move to the
    /// root (ADR 0761). The channels next to the place, as the page read them, follow as moves
    /// that only check where they are, so that the server refuses a move computed from an
    /// order that changed; such a check needs "view channel" alone. The drag, Up, Down and the
    /// places of "Move to" all use it, so they offer the same destinations.
    pub fn plan(
        &self,
        channel_id: ChannelId,
        category_id: Option<CategoryId>,
        to: usize,
    ) -> Result<Planned, Unplanned> {
        if self.refusal.is_some() {
            return Err(Unplanned::RefusalShown);
        }
        let line = self.channel(channel_id).ok_or(Unplanned::Nothing)?;
        let group = self.group(category_id).ok_or(Unplanned::Nothing)?;
        let others: Vec<&ChannelLine> = group
            .channels
            .iter()
            .filter(|line| line.id != channel_id)
            .collect();
        let at = to.min(others.len());
        if group.channels.iter().position(|line| line.id == channel_id) == Some(at) {
            return Err(Unplanned::Nothing);
        }
        if !line.may_manage {
            return Err(Unplanned::NotManaged);
        }
        if category_id.is_none() && line.category_id.is_some() && !self.may_manage {
            return Err(Unplanned::RootNotManaged);
        }
        let place = i32::try_from(at).map_err(|_| Unplanned::TooMany)?;
        if !self.places {
            return self.plan_of_positions(channel_id, category_id, to, place);
        }
        let shown = |position: i32| ChannelPlace {
            category_id,
            position,
            place: None,
        };
        let mut moves = vec![ChannelMove {
            channel_id,
            from: line.place,
            to: ChannelPlace {
                category_id,
                position: place,
                place: Some(place),
            },
        }];
        let mut drawn = vec![(channel_id, shown(place))];
        let before = at.checked_sub(1).and_then(|before| others.get(before));
        let after = others.get(at);
        for (neighbour, shown_at) in [(before, place - 1), (after, place + 1)] {
            let Some(neighbour) = neighbour else {
                continue;
            };
            moves.push(ChannelMove {
                channel_id: neighbour.id,
                from: neighbour.place,
                to: neighbour.place,
            });
            drawn.push((neighbour.id, shown(shown_at)));
        }
        if moves.len() > MOST_CHANNEL_MOVES {
            return Err(Unplanned::TooMany);
        }
        Ok(Planned { moves, drawn })
    }

    /// The moves of [`ChannelsPage::plan`] for a server that takes positions only, as the
    /// window of release 0.1.0 computed them: the fewest channels of the group get new
    /// positions in the order of position and identifier (`placings`), and the channels
    /// next to the place follow as checks (ADR 0206).
    fn plan_of_positions(
        &self,
        channel_id: ChannelId,
        category_id: Option<CategoryId>,
        to: usize,
        place: i32,
    ) -> Result<Planned, Unplanned> {
        let group = self.group(category_id).ok_or(Unplanned::Nothing)?;
        let order: Vec<(ChannelId, i32)> = group
            .channels
            .iter()
            .map(|line| (line.id, line.place.position))
            .collect();
        let others: Vec<&ChannelLine> = group
            .channels
            .iter()
            .filter(|line| line.id != channel_id)
            .collect();
        let at = to.min(others.len());
        let neighbours: Vec<(&ChannelLine, i32)> = at
            .checked_sub(1)
            .and_then(|before| others.get(before))
            .map(|line| (*line, place - 1))
            .into_iter()
            .chain(others.get(at).map(|line| (*line, place + 1)))
            .collect();
        let shown = |position: i32| ChannelPlace {
            category_id,
            position,
            place: None,
        };
        let mut refused = Unplanned::Nothing;
        for changes in crate::state::admin::structure::placings(&order, channel_id, to) {
            let lines: Option<Vec<&ChannelLine>> = changes
                .iter()
                .map(|(id, _)| self.channel(*id).filter(|line| line.may_manage))
                .collect();
            let Some(lines) = lines else {
                if refused == Unplanned::Nothing {
                    refused = Unplanned::NotManaged;
                }
                continue;
            };
            let mut moves: Vec<ChannelMove> = changes
                .iter()
                .zip(lines)
                .map(|((id, position), line)| ChannelMove {
                    channel_id: *id,
                    from: line.place,
                    to: shown(*position),
                })
                .collect();
            if let Some(own) = moves.iter().position(|held| held.channel_id == channel_id) {
                let own = moves.remove(own);
                moves.insert(0, own);
            }
            for (line, _) in &neighbours {
                if moves.iter().all(|held| held.channel_id != line.id) {
                    moves.push(ChannelMove {
                        channel_id: line.id,
                        from: line.place,
                        to: line.place,
                    });
                }
            }
            if moves.len() > MOST_CHANNEL_MOVES {
                refused = Unplanned::TooMany;
                continue;
            }
            let drawn = std::iter::once((channel_id, shown(place)))
                .chain(neighbours.iter().map(|(line, at)| (line.id, shown(*at))))
                .collect();
            return Ok(Planned { moves, drawn });
        }
        Err(refused)
    }

    /// True when a drop of the channel at the place `to` of the channels of `category_id`
    /// is offered.
    pub fn takes(&self, channel_id: ChannelId, category_id: Option<CategoryId>, to: usize) -> bool {
        self.plan(channel_id, category_id, to).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedLine {
    pub id: ChannelId,
    pub name: String,
    pub kind: ChannelKind,
    pub archived_at: OffsetDateTime,
    /// The server does not delete the channel before this time. Absent: it is not
    /// deleted by the server.
    pub deletes_at: Option<OffsetDateTime>,
    pub permanent: bool,
}

impl ArchivedLine {
    fn of(archived: &ArchivedChannel, known: &Known) -> Self {
        Self {
            id: archived.channel.id,
            name: archived.channel.name.clone(),
            kind: archived.channel.kind,
            archived_at: known.zone.local(archived.archived_at),
            deletes_at: archived.deletes_at.map(|at| known.zone.local(at)),
            permanent: archived.channel.permanent_messages,
        }
    }
}

/// The settings of a workspace that an administrator reads: days, or never.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceDays {
    pub archive_period: Option<u32>,
    pub file_retention: Option<u32>,
    pub recording_retention: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePage {
    pub workspace_id: WorkspaceId,
    pub workspace_name: String,
    pub channels: Listed<Vec<ArchivedLine>>,
    /// The person holds "manage channel" in the workspace: restore and delete. The list of
    /// one archived channel is read only for the channel whose settings are open.
    pub may_manage: bool,
    pub is_owner: bool,
    /// Present for an administrator.
    pub settings: Option<Listed<WorkspaceDays>>,
}

/// Whether a channel is private: its "everyone" role is denied "view channel"
/// (ADR 0304).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privacy {
    /// The overrides of the channel are on their way, or the person may not read them.
    Unknown,
    Open,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceSettings {
    pub user_limit: Option<u32>,
    pub hides_occupants: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewPage {
    pub topic: String,
    pub name: String,
    pub category_id: Option<CategoryId>,
    pub categories: Vec<(CategoryId, String)>,
    pub permanent: bool,
    pub privacy: Privacy,
    pub voice: Option<VoiceSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelArchivePage {
    /// Present for an archived channel: when it was archived, and the time before which
    /// the server does not delete it.
    pub archived: Option<(OffsetDateTime, Option<OffsetDateTime>)>,
    pub permanent: bool,
    pub is_owner: bool,
    /// The person holds "export channel" in the channel, and "read message history",
    /// from which the server writes the export (ADR 0790).
    pub may_export: bool,
    /// The permission that the export needs and the person does not hold.
    pub export_needs: Option<WorkspacePermission>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelPageView {
    Overview(OverviewPage),
    Permissions(overrides::PermissionsPage),
    Archive(ChannelArchivePage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSettings {
    pub workspace_id: WorkspaceId,
    pub channel_id: ChannelId,
    pub name: String,
    pub kind: ChannelKind,
    /// An archived channel takes no change of its settings (ADR 0410).
    pub archived: bool,
    /// The person holds "manage channel" in the channel.
    pub may_manage: bool,
    /// The person changes the user limit of the voice channel: with "manage channel" or
    /// with "set call user limit" (ADR 0514).
    pub may_set_user_limit: bool,
    /// The state holds what the person may do in the channel. False for an archived
    /// channel until its own list is read (ADR 0790).
    pub permissions_read: bool,
    pub pages: Vec<ChannelPage>,
    pub selected: ChannelPage,
    pub page: ChannelPageView,
}

impl ChannelSettings {
    /// The page of the administration that lists the channel: Archive for an archived
    /// channel, Channels for every other.
    pub const fn listed_on(&self) -> AdminPage {
        if self.archived {
            AdminPage::Archive
        } else {
            AdminPage::Channels
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPage {
    Workspaces(WorkspacesPage),
    /// The server itself: its logo, the limits of files and the retention of the files of
    /// direct messages.
    Server(server::ServerSettingsPage),
    /// The overview of the chosen workspace.
    WorkspaceOverview(Box<WorkspaceOverviewPage>),
    /// A page of the chosen workspace after the person lost the workspace (ADR 0761).
    AccessEnded,
    Channels(ChannelsPage),
    Archive(ArchivePage),
    Members(people::MembersPage),
    /// The levels that the person chose on this server.
    OwnNotifications(own_notifications::OwnNotificationsPage),
    People(people::PeoplePage),
    Invites(people::InvitesPage),
    JoinRequests(people::RequestsPage),
    Tokens(records::TokensPage),
    Exports(records::ExportsPage),
    /// In a box: the page with its filters is larger than every other page.
    AuditLog(Box<records::AuditPage>),
    Glossary(glossary::GlossaryPage),
    /// The server roles, or the roles of the shown workspace.
    Roles(roles::RolesPage),
    /// The sounds of the soundboard of the server (ADR 0524).
    Soundboard(SoundsPage),
    /// A page of the account, which the state of the account pages derives (ADR 0781).
    Account,
}

/// The page "Soundboard": the sounds of the server as the page read them, and the import of
/// a new sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundsPage {
    pub sounds: super::sounds::Sounds,
    pub import: Option<crate::state::board::Import>,
    pub import_refused: Option<String>,
}

/// The settings of a category: its permission rules (ADR 0304).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorySettings {
    pub workspace_id: WorkspaceId,
    pub category_id: CategoryId,
    pub name: String,
    pub page: overrides::CategoryPermissionsPage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Server {
        selected: AdminPage,
        page: ServerPage,
    },
    Channel(Box<ChannelSettings>),
    Category(Box<CategorySettings>),
    Person(Box<person::PersonSettings>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminView {
    pub server_id: ServerId,
    pub server_name: String,
    /// The pages that the person may use, in their groups, for every scope: the settings of
    /// a channel, a category or a person are pages of the workspace group (ADR 0761).
    pub nav: Vec<NavGroup>,
    /// The page of the navigation that is marked as open.
    pub nav_selected: AdminPage,
    /// The workspaces of the selector: every workspace of the server that the person sees,
    /// in each of which the person may read at least its members (ADR 0761).
    pub workspaces: Vec<WorkspaceChoiceLine>,
    /// The workspace of the workspace group.
    pub workspace: Option<WorkspaceId>,
    /// The person is an administrator of the server.
    pub administrator: bool,
    pub scope: Scope,
    /// The requests of the person that are on their way or were refused: one for each kind
    /// of request, in the order in which they were made.
    pub asks: Vec<Ask>,
    /// What the requests of the page made and the person has not put away, one for each
    /// place of the page.
    pub made: Vec<Made>,
    /// The permissions of roles that the person changed and whose change the state does
    /// not hold yet, with the asked state: their switches show it and take no further
    /// change (ADR 0791, ADR 0311).
    pub changing_roles: Vec<(super::RoleRef, super::RolePermission, bool)>,
}

impl AdminView {
    /// The state that a waiting change of a permission of a role asked for.
    pub fn permission_asked(
        &self,
        role: super::RoleRef,
        permission: super::RolePermission,
    ) -> Option<bool> {
        self.changing_roles
            .iter()
            .find(|(of, held, _)| *of == role && *held == permission)
            .map(|(_, _, on)| *on)
    }

    /// The state of the request `what`, when the page tells one.
    pub fn asked(&self, what: super::AskKind) -> Option<&super::AskState> {
        self.asks
            .iter()
            .find(|ask| ask.what == what)
            .map(|ask| &ask.state)
    }

    /// True while the request `what` is on its way.
    pub fn sending(&self, what: super::AskKind) -> bool {
        matches!(self.asked(what), Some(super::AskState::Sending))
    }

    /// Why the server refused the request `what`.
    pub fn refused(&self, what: super::AskKind) -> Option<&str> {
        match self.asked(what) {
            Some(super::AskState::Refused(reason)) => Some(reason),
            _ => None,
        }
    }
}

/// True for the server owner, an administrator, and a holder of the server permission.
pub fn holds_server(model: &ServerModel, permission: ServerPermission) -> bool {
    model.is_administrator() || model.account.server_permissions.contains(&permission)
}

/// True when the person holds the permission in the workspace, as the server stated it
/// (ADR 0310). A channel can have another list: a control of one channel asks for that
/// one.
pub fn holds_workspace(workspace: &WorkspaceModel, permission: WorkspacePermission) -> bool {
    workspace.holds(permission)
}

/// The join requests that wait for a decision, when the person may decide them and the
/// window holds their list. The window holds it for every server whose account may decide
/// them, so that the server book and the navigation show the count (ADR 0761).
pub fn waiting_join_requests(model: &ServerModel) -> usize {
    if !holds_server(model, ServerPermission::ApproveJoinRequests) {
        return 0;
    }
    model.admin.join_requests.loaded().map_or(0, Vec::len)
}

/// The time before its deletion from which an archived channel waits for a decision: the
/// server tells that the deletion is due 7 days before it (ADR 0410).
pub const DELETION_DUE: time::Duration = time::Duration::days(7);

/// The work beside the join requests that waits for the person (ADR 0761): the exports of
/// the account that are ready and that this device has not saved for the account, and in each
/// workspace the archived channels whose deletion is due, for a person who may restore
/// them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    pub exports: usize,
    pub archive: Vec<(WorkspaceId, usize)>,
}

/// What waits for the person on a server, from the lists that the window holds.
pub fn waiting(
    server_id: ServerId,
    model: &ServerModel,
    saved: &dyn Fn(ServerId, ExportId) -> bool,
    now: Option<OffsetDateTime>,
) -> Waiting {
    let exports = model.admin.exports.loaded().map_or(0, |exports| {
        exports
            .iter()
            .filter(|export| export.state == ExportState::Ready && !saved(server_id, export.id))
            .count()
    });
    let archive = now.map_or_else(Vec::new, |now| {
        model
            .admin
            .archived
            .iter()
            .filter(|(workspace_id, _)| {
                model.workspace(*workspace_id).is_some_and(|workspace| {
                    holds_workspace(workspace, WorkspacePermission::ManageChannel)
                })
            })
            .filter_map(|(workspace_id, list)| {
                let due = list
                    .loaded()?
                    .iter()
                    .filter(|channel| {
                        channel
                            .deletes_at
                            .is_some_and(|deletes_at| deletes_at - now <= DELETION_DUE)
                    })
                    .count();
                (due > 0).then_some((*workspace_id, due))
            })
            .collect()
    });
    Waiting { exports, archive }
}

/// The count of the work that waits for the person on a page of the administration.
pub fn waiting_on(
    page: AdminPage,
    model: &ServerModel,
    workspace: Option<&WorkspaceModel>,
    waiting: &Waiting,
) -> usize {
    match page {
        AdminPage::JoinRequests => waiting_join_requests(model),
        AdminPage::Exports => waiting.exports,
        AdminPage::Archive => workspace.map_or(0, |workspace| {
            waiting
                .archive
                .iter()
                .find(|(workspace_id, _)| *workspace_id == workspace.workspace.id)
                .map_or(0, |(_, due)| *due)
        }),
        _ => 0,
    }
}

/// The pages that the person may use, in their groups (ADR 0761). A page that the person
/// may not use is absent, and a group without a page is absent.
pub fn nav(
    model: &ServerModel,
    workspace: Option<&WorkspaceModel>,
    waiting: &Waiting,
) -> Vec<NavGroup> {
    let administrator = model.is_administrator();
    let mut server = Vec::new();
    // Only an administrator changes the server itself (ADR 0101) and lists, creates and
    // deletes its workspaces on the page Workspaces (ADR 0761).
    if administrator {
        server.extend([AdminPage::Server, AdminPage::Workspaces]);
    }
    for (page, permission) in [
        (AdminPage::People, ServerPermission::BanMembers),
        (AdminPage::Invites, ServerPermission::CreateInvites),
        (
            AdminPage::JoinRequests,
            ServerPermission::ApproveJoinRequests,
        ),
    ] {
        if holds_server(model, permission) {
            server.push(page);
        }
    }
    // An administrator manages the server roles and the tokens of every account.
    if administrator {
        server.extend([AdminPage::ServerRoles, AdminPage::Tokens]);
    }
    let workspace_log = workspace
        .is_some_and(|workspace| holds_workspace(workspace, WorkspacePermission::ViewAuditEntries));
    if holds_server(model, ServerPermission::ViewServerAuditLog) || workspace_log {
        server.push(AdminPage::AuditLog);
    }
    let mut groups = Vec::new();
    if !server.is_empty() {
        groups.push(NavGroup {
            title: NavTitle::Server,
            waiting: waiting_of(&server, model, workspace, waiting),
            pages: server,
        });
    }
    if let Some(workspace) = workspace {
        let mut pages = Vec::new();
        let manages_channels = holds_workspace(workspace, WorkspacePermission::ManageChannel);
        // The overview holds the name, the logo and the notification level of the workspace,
        // which an administrator sets (ADR 0412), and its AFK channel, which "manage channel"
        // sets (ADR 0523).
        if administrator || manages_channels {
            pages.push(AdminPage::WorkspaceOverview);
        }
        if manages_channels {
            pages.push(AdminPage::Channels);
        }
        if holds_workspace(workspace, WorkspacePermission::ManageRoles) {
            pages.push(AdminPage::Roles);
        }
        // Every member reads the members, the archived channels and the glossary; "manage
        // glossary" changes the glossary (ADR 0603).
        // The recordings are not a page of the list: the Files panel lists them (ADR 0784).
        pages.extend([AdminPage::Members, AdminPage::Archive, AdminPage::Glossary]);
        groups.push(NavGroup {
            title: NavTitle::Workspace(workspace.workspace.name.clone()),
            waiting: waiting_of(&pages, model, Some(workspace), waiting),
            pages,
        });
    }
    // The pages of the account on the server (ADR 0781), with the levels of notifications
    // that the person chose (ADR 0742). Every account lists and revokes its own tokens, also
    // after it lost the administrator permission (ADR 0210).
    let own = vec![
        AdminPage::Profile,
        AdminPage::OwnNotifications,
        AdminPage::Devices,
        AdminPage::Recoveries,
        AdminPage::Exports,
        AdminPage::OwnTokens,
        AdminPage::Departure,
    ];
    groups.push(NavGroup {
        title: NavTitle::Own,
        waiting: waiting_of(&own, model, workspace, waiting),
        pages: own,
    });
    groups
}

/// Adds the page "Soundboard" to the server group, before the audit log, and the group when
/// the person has no other page of the server.
fn add_soundboard_page(groups: &mut Vec<NavGroup>) {
    if let Some(group) = groups
        .iter_mut()
        .find(|group| matches!(group.title, NavTitle::Server))
    {
        let at = group
            .pages
            .iter()
            .position(|page| *page == AdminPage::AuditLog)
            .unwrap_or(group.pages.len());
        group.pages.insert(at, AdminPage::Soundboard);
        return;
    }
    groups.insert(
        0,
        NavGroup {
            title: NavTitle::Server,
            waiting: Vec::new(),
            pages: vec![AdminPage::Soundboard],
        },
    );
}

/// The workspace of the workspace group of the layer: the workspace of the open channel or
/// category, the workspace that the person chose in the selector, or the workspace that the
/// main window shows.
pub(crate) fn layer_workspace<'a>(
    model: &'a ServerModel,
    selection: &Selection,
    admin: &AdminState,
    open: AdminOpen,
) -> Option<&'a WorkspaceModel> {
    let server_id = open.server_id();
    let own = match open {
        AdminOpen::Channel { workspace_id, .. } | AdminOpen::Category { workspace_id, .. } => {
            Some(workspace_id)
        }
        AdminOpen::Server { .. } | AdminOpen::Person { .. } => None,
    };
    // A chosen workspace that is gone gives no other workspace: the layer does not change
    // the workspace whose settings the person was looking at (ADR 0761).
    match own.or(admin.chosen) {
        Some(workspace_id) => model.workspace(workspace_id),
        None => shown_workspace(model, selection.workspaces.get(&server_id).copied()),
    }
}

/// The workspaces of the selector of the layer. The server sends the state of a workspace
/// to an account that may see it: a member, and an administrator for every workspace
/// (ADR 0310), and each of them may read its members.
pub fn selector(model: &ServerModel) -> Vec<WorkspaceChoiceLine> {
    model
        .workspaces
        .iter()
        .map(|workspace| WorkspaceChoiceLine {
            id: workspace.workspace.id,
            name: workspace.workspace.name.clone(),
        })
        .collect()
}

fn waiting_of(
    pages: &[AdminPage],
    model: &ServerModel,
    workspace: Option<&WorkspaceModel>,
    waiting: &Waiting,
) -> Vec<(AdminPage, usize)> {
    pages
        .iter()
        .map(|page| (*page, waiting_on(*page, model, workspace, waiting)))
        .filter(|(_, count)| *count > 0)
        .collect()
}

/// The collections of the client core that a page needs.
pub fn needs(
    open: &AdminOpen,
    model: &ServerModel,
    workspace_id: Option<WorkspaceId>,
) -> Vec<AdminPart> {
    let administrator = model.is_administrator();
    match *open {
        AdminOpen::Server { page, .. } => match page {
            // The snapshot carries the notification level of a workspace.
            AdminPage::Workspaces
            | AdminPage::Channels
            | AdminPage::WorkspaceOverview
            | AdminPage::OwnNotifications => Vec::new(),
            // The logo is no collection: its image is read from the public route. The page
            // is an administrator's.
            AdminPage::Server => {
                if administrator {
                    vec![AdminPart::AttachmentLimits, AdminPart::DirectRetention]
                } else {
                    Vec::new()
                }
            }
            // The filters by person offer the accounts and the server roles of the server
            // to a person who may list them. A row names the access token of its action by
            // the list of the tokens: every token for an administrator, the own tokens for
            // every other person (ADR 0210).
            AdminPage::AuditLog => {
                let mut parts = vec![AdminPart::AccessTokens];
                if holds_server(model, ServerPermission::BanMembers) {
                    parts.extend([AdminPart::Accounts, AdminPart::ServerRoles]);
                }
                parts
            }
            // The server gives the server roles to every person who has the page: their
            // order decides who can be removed and banned (ADR 0309).
            AdminPage::People => vec![AdminPart::Accounts, AdminPart::ServerRoles],
            // The tab "Members" of a server role lists the accounts.
            AdminPage::ServerRoles => vec![AdminPart::ServerRoles, AdminPart::Accounts],
            // An administrator stands in a workspace at the position of a server role. The
            // server states what the person may do with each role (ADR 0311).
            AdminPage::Roles => {
                let mut parts: Vec<AdminPart> = workspace_id
                    .map(AdminPart::RoleActions)
                    .into_iter()
                    .collect();
                if administrator && !model.account.is_owner {
                    parts.push(AdminPart::ServerRoles);
                }
                parts
            }
            AdminPage::Invites => vec![AdminPart::Invites],
            AdminPage::JoinRequests => vec![AdminPart::JoinRequests],
            AdminPage::Tokens | AdminPage::OwnTokens => vec![AdminPart::AccessTokens],
            // The pages of the account read what they show themselves (ADR 0781).
            AdminPage::Profile
            | AdminPage::Devices
            | AdminPage::Recoveries
            | AdminPage::Departure => Vec::new(),
            // The sounds are no collection: the page reads them itself.
            AdminPage::Soundboard => Vec::new(),
            AdminPage::Exports => {
                // An export of an archived channel is named by the archived list.
                let mut parts = vec![AdminPart::Exports];
                parts.extend(workspace_id.map(AdminPart::Archived));
                parts
            }
            // A recording of an archived channel is named by the archived list.
            AdminPage::Glossary => workspace_id.map(AdminPart::Glossary).into_iter().collect(),
            AdminPage::Members => {
                let mut parts = Vec::new();
                if administrator {
                    parts.push(AdminPart::Accounts);
                    if !model.account.is_owner {
                        parts.push(AdminPart::ServerRoles);
                    }
                }
                // The roles of a member are given and taken by the statement of the
                // server for each role (ADR 0311).
                let manages_roles = workspace_id
                    .and_then(|workspace_id| model.workspace(workspace_id))
                    .is_some_and(|workspace| workspace.holds(WorkspacePermission::ManageRoles));
                if manages_roles {
                    parts.extend(workspace_id.map(AdminPart::RoleActions));
                }
                parts
            }
            AdminPage::Archive => {
                let mut parts = Vec::new();
                if let Some(workspace_id) = workspace_id {
                    parts.push(AdminPart::Archived(workspace_id));
                    if administrator {
                        parts.push(AdminPart::WorkspaceSettings(workspace_id));
                    }
                }
                parts
            }
        },
        AdminOpen::Channel {
            workspace_id,
            channel_id,
            page,
            ..
        } => {
            // The settings of an archived channel find it in the archived list. The
            // snapshot states no permissions for it: they are read by themselves
            // (ADR 0310).
            let mut parts = vec![AdminPart::Archived(workspace_id)];
            if model.channel(channel_id).is_none() {
                parts.push(AdminPart::ChannelPermissions(channel_id));
            }
            let may_manage = model.holds_in(channel_id, WorkspacePermission::ManageChannel);
            if may_manage && matches!(page, ChannelPage::Overview | ChannelPage::Permissions) {
                parts.push(AdminPart::Rules(channel_id));
            }
            if page == ChannelPage::Permissions {
                parts.extend(order_parts(model));
            }
            parts
        }
        // The synced channels of a category are counted from the rules of each channel
        // that the person manages.
        AdminOpen::Category {
            workspace_id,
            category_id,
            ..
        } => {
            let mut parts = vec![AdminPart::CategoryRules(workspace_id, category_id)];
            if let Some(workspace) = model.workspace(workspace_id) {
                parts.extend(
                    overrides::counted_channels(model, workspace, category_id)
                        .into_iter()
                        .map(AdminPart::Rules),
                );
            }
            parts.extend(order_parts(model));
            parts
        }
        AdminOpen::Person {
            account_id, page, ..
        } => {
            let mut parts = order_parts(model);
            match page {
                PersonPage::Access(workspace_id) => {
                    parts.push(AdminPart::MemberAccess(workspace_id, account_id));
                }
                PersonPage::Server => {
                    if !parts.contains(&AdminPart::Accounts) {
                        parts.push(AdminPart::Accounts);
                    }
                    if !parts.contains(&AdminPart::ServerRoles) {
                        parts.push(AdminPart::ServerRoles);
                    }
                    parts.push(AdminPart::ServerPermissions(account_id));
                }
            }
            parts
        }
    }
}

/// The collections that role order needs on a page that changes what concerns a member:
/// an administrator reads the accounts and the server roles, which state where each
/// account stands (ADR 0309).
fn order_parts(model: &ServerModel) -> Vec<AdminPart> {
    let mut parts = Vec::new();
    if model.is_administrator() {
        parts.push(AdminPart::Accounts);
        if !model.account.is_owner {
            parts.push(AdminPart::ServerRoles);
        }
    }
    parts
}

/// The overview of a workspace (ADR 0761): its name and logo, the notification level that it
/// sets for its members, and its AFK channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceOverviewPage {
    pub workspace: WorkspaceLine,
    /// An administrator renames the workspace and sets its logo (ADR 0122).
    pub may_manage: bool,
    /// The notification level of the workspace, which an administrator sets (ADR 0412).
    pub notifications: Option<notifications::NotificationsPage>,
    /// The voice channels that can be the AFK channel, in the order of the channel list, for
    /// a person who holds "manage channel" in the workspace (ADR 0523).
    pub afk_channels: Option<Vec<(ChannelId, String)>>,
}

fn workspace_overview(
    server_id: ServerId,
    model: &ServerModel,
    workspace: &WorkspaceModel,
    known: &Known,
) -> WorkspaceOverviewPage {
    let administrator = model.is_administrator();
    let afk_channels = holds_workspace(workspace, WorkspacePermission::ManageChannel).then(|| {
        channels_page(workspace, &[], None, true)
            .groups
            .iter()
            .flat_map(|group| &group.channels)
            .filter(|channel| channel.kind == ChannelKind::Voice)
            .map(|channel| (channel.id, channel.name.clone()))
            .collect()
    });
    WorkspaceOverviewPage {
        workspace: WorkspaceLine {
            id: workspace.workspace.id,
            name: workspace.workspace.name.clone(),
            is_default: workspace.workspace.is_default,
            shown: false,
            member: model
                .account
                .workspace_ids
                .contains(&workspace.workspace.id),
            has_logo: workspace.workspace.logo.is_some(),
        },
        may_manage: administrator,
        notifications: administrator.then(|| notifications::derive(server_id, workspace, known)),
        afk_channels,
    }
}

fn workspaces_page(model: &ServerModel, shown: Option<WorkspaceId>) -> WorkspacesPage {
    WorkspacesPage {
        rows: model
            .workspaces
            .iter()
            .map(|workspace| WorkspaceLine {
                id: workspace.workspace.id,
                name: workspace.workspace.name.clone(),
                is_default: workspace.workspace.is_default,
                shown: shown == Some(workspace.workspace.id),
                member: model
                    .account
                    .workspace_ids
                    .contains(&workspace.workspace.id),
                has_logo: workspace.workspace.logo.is_some(),
            })
            .collect(),
        may_create: holds_server(model, ServerPermission::CreateWorkspace),
        may_manage: model.is_administrator(),
        is_owner: model.account.is_owner,
    }
}

/// The page of the channels of a workspace. `waiting` holds the moves of the channels of
/// the workspace that the person sent and that the state does not hold yet, the oldest
/// first: the page shows each such channel at the place that its newest move asks for,
/// and states that place as the one where the channel is, so the order changes at the
/// action of the person and not at the answer or at the events (ADR 0730).
/// True when the server takes the place of a move: event revision 20 and later (ADR 0206).
fn takes_places(server: &ServerSnapshot) -> bool {
    server.event_revision >= 20
}

/// Leaves out the permissions that a role or a rule of this server cannot hold: "play sounds"
/// before event revision 30, and "use soundboard" from it (ADR 0312).
fn keep_given(scope: &mut Scope, revision: u32) {
    let rules = match scope {
        Scope::Server {
            page: ServerPage::Roles(page),
            ..
        } => {
            for row in page.roles.loaded_mut().into_iter().flatten() {
                row.permissions.retain(|line| match line.permission {
                    RolePermission::Server(permission) => permission.is_given_at(revision),
                    RolePermission::Workspace(permission) => permission.revision() <= revision,
                });
            }
            None
        }
        Scope::Person(settings) => {
            if let person::PersonPageView::Server(page) = &mut settings.page
                && let Some(lines) = page.lines.loaded_mut()
            {
                lines.retain(|line| line.permission.is_given_at(revision));
            }
            None
        }
        Scope::Channel(settings) => match &mut settings.page {
            ChannelPageView::Permissions(page) => page.rules.loaded_mut(),
            _ => None,
        },
        Scope::Category(settings) => settings.page.rules.loaded_mut(),
        Scope::Server { .. } => None,
    };
    if let Some(rules) = rules {
        rules.keep_known(revision);
    }
}

fn channels_page(
    workspace: &WorkspaceModel,
    waiting: &[ChannelMove],
    refusal: Option<(ChannelId, String)>,
    places: bool,
) -> ChannelsPage {
    let in_category = |category_id: Option<CategoryId>| {
        category_id.filter(|id| workspace.categories.iter().any(|held| held.id == *id))
    };
    // The order of the state, by position and by identifier for equal positions, in each
    // group. Then the drawn moves, the oldest first: a run of moves to the same place puts
    // those channels at the places where the page read them, together, and the other
    // channels fill the other places in their order; a move to another place takes the
    // channel out and puts it at its place among the other channels of its group, which is
    // the meaning of a position (ADR 0304).
    let mut order: Vec<(
        Option<CategoryId>,
        Vec<&junto_client_core::model::ChannelModel>,
    )> = std::iter::once(None)
        .chain(
            workspace
                .categories
                .iter()
                .map(|category| Some(category.id)),
        )
        .map(|group| {
            let mut held: Vec<_> = workspace
                .channels
                .iter()
                .filter(|held| in_category(held.channel.category_id) == group)
                .collect();
            held.sort_by_key(|held| (held.channel.position, held.channel.id.as_uuid().as_u128()));
            (group, held)
        })
        .collect();
    let mut rest = waiting;
    while let Some(first) = rest.first() {
        let run = if first.to == first.from {
            rest.iter()
                .take_while(|moved| moved.to == moved.from)
                .count()
        } else {
            1
        };
        let (now, later) = rest.split_at(run);
        rest = later;
        let taken: Vec<(&junto_client_core::model::ChannelModel, ChannelPlace)> = now
            .iter()
            .filter_map(|moved| {
                let held = order.iter_mut().find_map(|(_, held)| {
                    let at = held
                        .iter()
                        .position(|held| held.channel.id == moved.channel_id)?;
                    Some(held.remove(at))
                })?;
                Some((held, moved.to))
            })
            .collect();
        for (group, held) in &mut order {
            let mut placed: Vec<_> = taken
                .iter()
                .filter(|(_, place)| in_category(place.category_id) == *group)
                .map(|(channel, place)| (place.position, *channel))
                .collect();
            placed.sort_by_key(|(position, _)| *position);
            if placed.is_empty() {
                continue;
            }
            let mut placed = placed.into_iter().peekable();
            let mut others = std::mem::take(held).into_iter();
            loop {
                let at = i32::try_from(held.len()).unwrap_or(i32::MAX);
                let next = match placed.peek() {
                    Some((position, _)) if *position <= at => placed.next().map(|(_, it)| it),
                    _ => others.next().or_else(|| placed.next().map(|(_, it)| it)),
                };
                let Some(next) = next else {
                    break;
                };
                held.push(next);
            }
        }
    }
    let lines = |category_id: Option<CategoryId>| {
        let held = order
            .iter()
            .find(|(group, _)| *group == category_id)
            .map(|(_, held)| held.as_slice())
            .unwrap_or_default();
        let count = held.len();
        held.iter()
            .zip(0..)
            .map(|(held, position)| {
                // The position that the server gave, which a request names as where the
                // page read the channel (ADR 0304).
                let place = ChannelPlace {
                    category_id,
                    position: held.channel.position,
                    place: None,
                };
                ChannelLine {
                    id: held.channel.id,
                    name: held.channel.name.clone(),
                    kind: held.channel.kind,
                    category_id,
                    position,
                    place,
                    permanent: held.channel.permanent_messages,
                    first: position == 0,
                    last: usize::try_from(position).is_ok_and(|at| at + 1 == count),
                    may_manage: workspace
                        .holds_in(held.channel.id, WorkspacePermission::ManageChannel),
                    moves_up: Err(Unplanned::Nothing),
                    moves_down: Err(Unplanned::Nothing),
                }
            })
            .collect::<Vec<ChannelLine>>()
    };
    let mut groups = vec![ChannelGroup {
        category: None,
        channels: lines(None),
    }];
    let count = workspace.categories.len();
    for (index, category) in workspace.categories.iter().enumerate() {
        groups.push(ChannelGroup {
            category: Some(CategoryLine {
                id: category.id,
                name: category.name.clone(),
                position: category.position,
                first: index == 0,
                last: index + 1 == count,
            }),
            channels: lines(Some(category.id)),
        });
    }
    let mut page = ChannelsPage {
        workspace_id: workspace.workspace.id,
        workspace_name: workspace.workspace.name.clone(),
        may_manage: holds_workspace(workspace, WorkspacePermission::ManageChannel),
        groups,
        refusal,
        places,
    };
    // A move by one place is the move to the place before or after, with the same rule of
    // positions and permissions as a drag.
    type Offered = (Result<(), Unplanned>, Result<(), Unplanned>);
    let offered: Vec<Vec<Offered>> = page
        .groups
        .iter()
        .map(|group| {
            let category_id = group.category.as_ref().map(|category| category.id);
            let offered =
                |line: &ChannelLine, to: usize| page.plan(line.id, category_id, to).map(|_| ());
            group
                .channels
                .iter()
                .enumerate()
                .map(|(index, line)| {
                    let up = index
                        .checked_sub(1)
                        .map_or(Err(Unplanned::Nothing), |to| offered(line, to));
                    (up, offered(line, index + 1))
                })
                .collect()
        })
        .collect();
    for (group, flags) in page.groups.iter_mut().zip(offered) {
        for (line, (up, down)) in group.channels.iter_mut().zip(flags) {
            line.moves_up = up;
            line.moves_down = down;
        }
    }
    page
}

fn archive_page(model: &ServerModel, workspace: &WorkspaceModel, known: &Known) -> ArchivePage {
    let workspace_id = workspace.workspace.id;
    let administrator = model.is_administrator();
    ArchivePage {
        workspace_id,
        workspace_name: workspace.workspace.name.clone(),
        channels: Listed::of(model.admin.archived(workspace_id), |channels| {
            channels
                .iter()
                .map(|archived| ArchivedLine::of(archived, known))
                .collect()
        }),
        may_manage: holds_workspace(workspace, WorkspacePermission::ManageChannel),
        is_owner: model.account.is_owner,
        settings: administrator.then(|| {
            Listed::of(model.admin.workspace_settings(workspace_id), |settings| {
                WorkspaceDays {
                    archive_period: settings.archive_period.days,
                    file_retention: settings.file_retention.days,
                    recording_retention: settings.recording_retention.days,
                }
            })
        }),
    }
}

fn channel_settings(
    model: &ServerModel,
    (workspace_id, channel_id): (WorkspaceId, ChannelId),
    selected: ChannelPage,
    known: &Known,
    added: &[junto_client_core::protocol::structure::RuleSubject],
) -> Option<ChannelSettings> {
    let workspace = model.workspace(workspace_id)?;
    let channel = model
        .readable_channel(channel_id)
        .filter(|channel| channel.workspace_id == workspace_id)?;
    let archived = model.admin.archived_channel(channel_id);
    let may_manage = model.holds_in(channel_id, WorkspacePermission::ManageChannel);
    let may_set_user_limit = channel.kind == ChannelKind::Voice
        && (may_manage || model.holds_in(channel_id, WorkspacePermission::SetCallUserLimit));
    let mut pages = Vec::new();
    if may_manage {
        pages.extend([ChannelPage::Overview, ChannelPage::Permissions]);
    } else if may_set_user_limit {
        // The overview shows the user limit alone (ADR 0514).
        pages.push(ChannelPage::Overview);
    }
    pages.push(ChannelPage::Archive);
    let selected = if pages.contains(&selected) {
        selected
    } else {
        ChannelPage::Archive
    };
    let page = match selected {
        ChannelPage::Overview => {
            let everyone = workspace.roles.iter().find(|role| role.is_everyone);
            let privacy = match (model.admin.rules(channel_id).loaded(), everyone) {
                (Some(rules), Some(everyone)) => {
                    let denied = rules
                        .of_role(everyone.id)
                        .is_some_and(|held| held.deny.contains(&WorkspacePermission::ViewChannel));
                    if denied {
                        Privacy::Private
                    } else {
                        Privacy::Open
                    }
                }
                _ => Privacy::Unknown,
            };
            ChannelPageView::Overview(OverviewPage {
                topic: channel.topic.clone(),
                name: channel.name.clone(),
                category_id: channel.category_id,
                categories: workspace
                    .categories
                    .iter()
                    .map(|held| (held.id, held.name.clone()))
                    .collect(),
                permanent: channel.permanent_messages,
                privacy,
                voice: (channel.kind == ChannelKind::Voice).then_some(VoiceSettings {
                    user_limit: channel.user_limit,
                    hides_occupants: channel.hides_occupants,
                }),
            })
        }
        ChannelPage::Permissions => {
            ChannelPageView::Permissions(overrides::derive(model, workspace, channel, added))
        }
        ChannelPage::Archive => {
            let export_needs = [
                WorkspacePermission::ExportChannel,
                WorkspacePermission::ReadMessageHistory,
            ]
            .into_iter()
            .find(|permission| !model.holds_in(channel_id, *permission));
            ChannelPageView::Archive(ChannelArchivePage {
                archived: archived.map(|held| {
                    (
                        known.zone.local(held.archived_at),
                        held.deletes_at.map(|at| known.zone.local(at)),
                    )
                }),
                permanent: channel.permanent_messages,
                is_owner: model.account.is_owner,
                may_export: export_needs.is_none(),
                export_needs,
            })
        }
    };
    Some(ChannelSettings {
        workspace_id,
        channel_id,
        name: channel.name.clone(),
        kind: channel.kind,
        archived: archived.is_some(),
        may_manage,
        may_set_user_limit,
        permissions_read: model.permissions_in(channel_id).is_some(),
        pages,
        selected,
        page,
    })
}

/// The state of a server for the account that is logged in on it, while the server
/// shows content.
pub(crate) fn shown(server: &ServerSnapshot) -> Option<&ServerModel> {
    shown_model(server).filter(|_| status(server).shows_content())
}

/// The administration as the window shows it. Absent when the server of the open page
/// shows no content, or when the channel of the open settings is gone.
pub fn derive(
    servers: &[ServerSnapshot],
    selection: &Selection,
    known: &Known,
    admin: &AdminState,
    open: AdminOpen,
) -> Option<AdminView> {
    let server_id = open.server_id();
    let server = servers.iter().find(|server| server.id == server_id)?;
    let model = shown(server)?;
    let workspace = layer_workspace(model, selection, admin, open);
    let account_id = model.account.id;
    let saved = |server_id, export_id| {
        admin
            .exports
            .saved
            .contains(server_id, account_id, export_id)
    };
    let waiting = waiting(server_id, model, &saved, known.clock);
    let mut nav = nav(model, workspace, &waiting);
    // The page of the sounds needs a server that states the soundboard, and "manage
    // soundboard" as `authorize` decides it, which an administrator passes (ADR 0312).
    if known.soundboard.supported.contains(&server_id)
        && model.allows_server(ServerPermission::ManageSoundboard)
    {
        add_soundboard_page(&mut nav);
    }
    // The chosen workspace is gone: the selector stays without a workspace until the person
    // chooses another one, and a page of the workspace states that the access ended.
    let gone = matches!(open, AdminOpen::Server { .. } | AdminOpen::Person { .. })
        && admin
            .chosen
            .is_some_and(|workspace_id| model.workspace(workspace_id).is_none());
    if gone {
        let at = nav
            .iter()
            .position(|group| !matches!(group.title, NavTitle::Server))
            .unwrap_or(nav.len());
        nav.insert(
            at,
            NavGroup {
                title: NavTitle::WorkspaceGone,
                waiting: Vec::new(),
                pages: Vec::new(),
            },
        );
    }
    // The first page that the person may use; a page that the person may not use any more
    // gives way to it. A page of the workspace gives way to the first page of the workspace.
    let first_in = |workspace_page: bool| {
        nav.iter()
            .filter(|group| !workspace_page || matches!(group.title, NavTitle::Workspace(_)))
            .flat_map(|group| group.pages.first())
            .next()
            .copied()
    };
    let first_of = |workspace_page: bool| {
        first_in(workspace_page)
            .or_else(|| first_in(false))
            .unwrap_or(AdminPage::Profile)
    };
    // A page of a person that the person may not use gives way to the list that holds the
    // person.
    let (person, listed) = match open {
        AdminOpen::Person {
            account_id, page, ..
        } => match person::settings(model, account_id, page) {
            Some(settings) => (Some(settings), AdminPage::Members),
            None if page == PersonPage::Server => (None, AdminPage::People),
            None => (None, AdminPage::Members),
        },
        AdminOpen::Server { page, .. } => (None, page),
        AdminOpen::Channel { .. } | AdminOpen::Category { .. } => (None, AdminPage::Workspaces),
    };
    let mut scope = match open {
        AdminOpen::Channel {
            workspace_id,
            channel_id,
            page,
            ..
        } => Scope::Channel(Box::new(channel_settings(
            model,
            (workspace_id, channel_id),
            page,
            known,
            &admin.rules_added,
        )?)),
        AdminOpen::Category {
            workspace_id,
            category_id,
            ..
        } => {
            let workspace = model.workspace(workspace_id)?;
            let category = workspace
                .categories
                .iter()
                .find(|category| category.id == category_id)?;
            Scope::Category(Box::new(CategorySettings {
                workspace_id,
                category_id,
                name: category.name.clone(),
                page: overrides::category_page(model, workspace, category_id, &admin.rules_added),
            }))
        }
        AdminOpen::Person { .. } | AdminOpen::Server { .. } if person.is_some() => {
            Scope::Person(Box::new(person?))
        }
        AdminOpen::Person { .. } | AdminOpen::Server { .. } if gone && listed.of_workspace() => {
            Scope::Server {
                selected: listed,
                page: ServerPage::AccessEnded,
            }
        }
        AdminOpen::Person { .. } | AdminOpen::Server { .. } => {
            let page = listed;
            let selected = if nav.iter().any(|group| group.pages.contains(&page)) {
                page
            } else {
                first_of(page.of_workspace())
            };
            let page = match (selected, workspace) {
                (AdminPage::Channels, Some(workspace)) => ServerPage::Channels(channels_page(
                    workspace,
                    &admin.channel_moves.of(server_id, workspace.workspace.id),
                    admin
                        .channel_moves
                        .refusal(server_id, workspace.workspace.id),
                    takes_places(server),
                )),
                (AdminPage::Archive, Some(workspace)) => {
                    ServerPage::Archive(archive_page(model, workspace, known))
                }
                (AdminPage::Members, Some(workspace)) => {
                    ServerPage::Members(people::members(server_id, model, workspace, known))
                }
                (AdminPage::WorkspaceOverview, Some(workspace)) => ServerPage::WorkspaceOverview(
                    Box::new(workspace_overview(server_id, model, workspace, known)),
                ),
                (AdminPage::Glossary, Some(workspace)) => {
                    ServerPage::Glossary(glossary::derive(server_id, model, workspace, admin))
                }
                (AdminPage::Server, _) => {
                    ServerPage::Server(server::settings(server, model, known))
                }
                (AdminPage::People, _) => ServerPage::People(people::people(model, known)),
                (AdminPage::Roles, Some(workspace)) => {
                    match roles::derive(model, RoleLevel::Workspace(workspace.workspace.id)) {
                        Some(page) => ServerPage::Roles(page),
                        None => ServerPage::Workspaces(workspaces_page(model, None)),
                    }
                }
                (AdminPage::ServerRoles, _) => match roles::derive(model, RoleLevel::Server) {
                    Some(page) => ServerPage::Roles(page),
                    None => ServerPage::Workspaces(workspaces_page(model, None)),
                },
                (AdminPage::Invites, _) => {
                    ServerPage::Invites(people::invites(server_id, model, known, admin))
                }
                (AdminPage::JoinRequests, _) => {
                    ServerPage::JoinRequests(people::requests(model, known))
                }
                (AdminPage::Tokens, _) => {
                    ServerPage::Tokens(records::tokens(server_id, model, known, admin))
                }
                (AdminPage::Exports, _) => {
                    ServerPage::Exports(records::exports(server_id, model, known, admin))
                }
                (AdminPage::OwnTokens, _) => {
                    ServerPage::Tokens(records::own_tokens(server_id, model, known, admin))
                }
                (
                    AdminPage::Profile
                    | AdminPage::Devices
                    | AdminPage::Recoveries
                    | AdminPage::Departure,
                    _,
                ) => ServerPage::Account,
                (AdminPage::Soundboard, _) => ServerPage::Soundboard(SoundsPage {
                    sounds: admin.sounds.sounds.clone(),
                    import: admin.sounds.import.clone(),
                    import_refused: admin.sounds.import_refused.clone(),
                }),
                (AdminPage::OwnNotifications, _) => {
                    ServerPage::OwnNotifications(own_notifications::derive(server_id, model, known))
                }
                (AdminPage::AuditLog, _) => ServerPage::AuditLog(Box::new(records::audit(
                    server_id, model, workspace, known, admin,
                ))),
                (
                    AdminPage::Workspaces
                    | AdminPage::WorkspaceOverview
                    | AdminPage::Channels
                    | AdminPage::Roles
                    | AdminPage::Archive
                    | AdminPage::Members
                    | AdminPage::Glossary,
                    _,
                ) => ServerPage::Workspaces(workspaces_page(
                    model,
                    workspace.map(|workspace| workspace.workspace.id),
                )),
            };
            let selected = match &page {
                ServerPage::Workspaces(_) => AdminPage::Workspaces,
                _ => selected,
            };
            Scope::Server { selected, page }
        }
    };
    keep_given(&mut scope, server.event_revision);
    let nav_selected = match &scope {
        Scope::Server { selected, .. } => *selected,
        Scope::Channel(settings) => settings.listed_on(),
        Scope::Category(_) => AdminPage::Channels,
        Scope::Person(settings) => settings.listed_on(),
    };
    Some(AdminView {
        server_id,
        server_name: server.name.clone(),
        workspace: workspace.map(|workspace| workspace.workspace.id),
        workspaces: selector(model),
        administrator: model.is_administrator(),
        nav,
        nav_selected,
        scope,
        asks: admin.asks(),
        made: admin.made.clone(),
        changing_roles: admin.role_changes.of(server_id),
    })
}
