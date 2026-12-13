//! The main window (ADR 0703, ADR 0731): the server book, the channel column, the main
//! area with its side panel, and the layers above them. The window draws what
//! [`AppState::view`] gives and holds only what belongs to the window itself: which layer
//! is open, the text of its fields, and where the keyboard focus returns to.

pub mod account;
mod account_menus;
pub mod add_server;
pub mod admin;
mod arrange;
mod board;
mod book;
pub mod call;
mod call_identity_targets;
mod call_menus;
mod call_pin;
mod camera;
mod channels;
mod composer;
mod contacts;
mod context_targets;
mod copying;
mod decode;
#[cfg(feature = "test-support")]
pub use decode::decode_still;
pub mod detached;
mod device_checks;
mod direct;
pub(crate) mod draft_storage;
mod edges;
mod feed;
mod file_links;
mod files;
mod forwarding;
mod group_memberships;
mod groups;
mod identity_menus;
mod identity_sources;
mod invited;
mod join;
mod keybinds;
pub mod linking;
mod links;
mod main_area;
mod member_search;
mod message_actions;
mod message_links;
mod moving;
mod reaction_people;
/// The least time between two drawings that the animations of a window ask for.
pub use moving::LEAST_INTERVAL as ANIMATION_INTERVAL;
mod notices;
mod own_identity_targets;
mod panic_notice;
mod pending_menus;
mod people;
mod permissions;
mod person_drag;
mod personal;
mod picture_crop;
mod pictures;
mod placement;
mod prepared;
mod presence;
mod profile;
mod rail;
mod recorded;
mod release_notes;
pub mod room;
mod search;
mod server_menu;
mod settings;
pub mod share;
mod soundboard;
mod switcher;
mod thread_menu;
mod threads;
pub mod title_bar;
mod transcript_edit;
mod viewer;
mod voice_status;

use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, Modifiers,
    ModifiersChangedEvent, ParentElement, Render, ScrollHandle, Styled, Subscription, Task,
    WeakFocusHandle, Window, div, prelude::FluentBuilder,
};
use gpui_base::input::InputState;
use junto_client_core::flow::add_server::AddServerFlow;
use junto_client_core::global_keys::{Key, KeyCombo};
use junto_client_core::keybinds::KeyAction;
use junto_client_core::protocol::ids::{AccountId, ServerId};
use junto_client_core::voice::InputMode;

pub use board::BoardForm;
use call::{CallTab, DeviceKind, VolumeControl};
pub use search::FilterKind;
pub use settings::{SettingsSection, sound_kind_selector};
pub use transcript_edit::Incoming;

use crate::state::view::{CallRoom, ShellView};
use crate::state::{AppState, KeybindChange, LevelsChanged, OpenAccount, OpenAdmin};
use crate::text;
use crate::theme::{self, theme};
use crate::ui::{Field, FieldEvent, StyleExt, tabular_numerals};

/// The layer that lies over the window content.
pub(crate) enum Layer {
    None,
    /// The first start: the person chooses a name.
    Welcome,
    Settings,
    /// The release notes after an update or from the settings (ADR 0727).
    ReleaseNotes(Box<release_notes::ReleaseNotesDialog>),
    Prejoin(Box<device_checks::Prejoin>),
    Join(join::Join),
    /// The window "Add server or workspace" (ADR 0732).
    AddServer(add_server::AddWindow),
    /// The menu of a server, at the place where it was opened.
    ServerMenu(ServerId, MenuAt),
    /// The own menu of the user bar: the status and the status text (ADR 0401).
    Presence(junto_client_core::Owner),
    /// The dialog of the own status text.
    StatusText(junto_client_core::Owner),
    Profile,
    ConfirmRemove(ServerId),
    ConfirmForget(ServerId),
    ConfirmLogOut(ServerId),
    /// The dialog in which the person chooses what to share. It holds the lists of the
    /// system, which are larger than every other layer.
    SharePicker(Box<share::SharePicker>),
    /// The menu of the shares of this device, at the share button of the strip of the
    /// call: a stop of each share, "Share another" and a stop of every share.
    ShareMenu,
    /// The menu of a person in a voice channel, at the row of the person.
    PersonMenu(room::PersonMenuOpen),
    AccountMenu(Box<account_menus::OpenAccountMenu>),
    CallMoveMenu(Box<account_menus::OpenAccountMenu>),
    ThreadMenu(thread_menu::ThreadMenuOpen),
    /// The menu of a message, at the message.
    MessageMenu(feed::MessageMenuOpen),
    ComposerMenu(feed::ComposerMenuOpen),
    Forward(Box<forwarding::ForwardDialog>),
    ReactionPeople(Box<reaction_people::People>),
    /// The question before a message is deleted.
    ConfirmDelete(junto_client_core::protocol::ids::MessageId),
    /// The question before the export of a conversation (ADR 0411).
    ConfirmExport(ServerId, junto_client_core::protocol::ids::ConversationId),
    /// The emoji picker: for a reaction to a message, or for the text of a composer.
    Emoji(EmojiTarget),
    /// The dialog that forks the thread of the side panel into a channel.
    Fork(threads::ForkDialog),
    /// The menu of one notification, at its row.
    NoticeMenu(ServerId, uuid::Uuid),
    /// The menu of a channel, at its row.
    ChannelMenu(junto_client_core::protocol::ids::ChannelId),
    /// The menu of a group of the server book, at its head (ADR 0775).
    GroupMenu(junto_client_core::arrangement::GroupId),
    /// The menu of a workspace: at its row in the server book, with the items that arrange
    /// it, or under the name of the shown workspace.
    WorkspaceMenu(
        ServerId,
        junto_client_core::protocol::ids::WorkspaceId,
        MenuAt,
    ),
    /// The choice of the group of the selected server, from its menu.
    GroupChoice(ServerId),
    /// The dialog that names a group.
    RenameGroup(junto_client_core::arrangement::GroupId),
    VoiceStatus(voice_status::Editor),
    /// The menu of a direct conversation, at its row.
    DirectMenu(junto_client_core::protocol::ids::ConversationId),
    /// The dialog of the notification settings of a scope.
    Notify,
    /// The list of the choices of a filter of the search, under its box.
    SearchFilter(FilterKind),
    /// The list of the files of a recording, at its card.
    RecordingFiles(junto_client_core::protocol::ids::RecordingId),
    /// The parts of a recording with their time ranges, at its card (ADR 0616).
    /// The languages of the speech of a new recording, at the button that records
    /// (ADR 0616).
    RecordLanguage,
    /// The menu of the arrow of a join control, with the device check (ADR 0735).
    JoinMenu(Box<device_checks::JoinCheck>),
    /// The settings of the room of the call, attached to the call bar (ADR 0739).
    RoomSettings,
    /// The menu of "View" in the row of own controls of a call (ADR 0735).
    ViewMenu,
    /// The controls of the row of own controls that a narrow stage leaves out, and the
    /// window controls of the call window (ADR 0735, ADR 0772).
    OwnControlsMore,
    /// The panel of the soundboard of the call, at its button in the row of own controls
    /// (ADR 0524).
    Soundboard,
    /// The sound of the watched share of another person: its mute and its volume, at the
    /// speaker control of the line of the share (ADR 0738).
    ShareSound,
    /// The question before a recording is removed.
    ConfirmRemoveRecording(ServerId, junto_client_core::protocol::ids::RecordingId),
    /// The administration of a server, or the settings of a channel. The state of the
    /// application holds which page is open.
    Admin,
    /// The link of a device on all servers (ADR 0782).
    LinkAll,
    /// The chooser of a new direct conversation (ADR 0307). The state of the application
    /// holds the accounts that it lists.
    NewDirect,
    QuickSwitcher,
    GroupMemberships,
    /// The viewer of the pictures of a message (ADR 0740).
    Picture(Box<viewer::PictureViewer>),
    FileLink(Box<crate::state::OpenFileLink>),
}

/// Where the menu of a server or of a workspace is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuAt {
    /// At its row or icon in the server book.
    Row,
    /// Under the header of the channel column.
    Header,
}

impl Layer {
    /// The layer covers the content of the window: a dialog with its scrim, or the viewer of
    /// pictures. A menu or a list at a control lies over a part only, and the pictures beside
    /// it stay in view.
    pub(crate) fn covers_content(&self) -> bool {
        // Every layer is named, so that a new one is classified before it compiles.
        match self {
            Layer::None
            | Layer::ServerMenu(..)
            | Layer::ShareMenu
            | Layer::PersonMenu(..)
            | Layer::AccountMenu(..)
            | Layer::CallMoveMenu(..)
            | Layer::ThreadMenu(..)
            | Layer::MessageMenu(..)
            | Layer::ComposerMenu(..)
            | Layer::NoticeMenu(..)
            | Layer::ChannelMenu(..)
            | Layer::GroupMenu(..)
            | Layer::WorkspaceMenu(..)
            | Layer::GroupChoice(..)
            | Layer::DirectMenu(..)
            | Layer::SearchFilter(..)
            | Layer::RecordingFiles(..)
            | Layer::Presence(..)
            | Layer::RecordLanguage
            | Layer::JoinMenu(..)
            | Layer::RoomSettings
            | Layer::ViewMenu
            | Layer::OwnControlsMore
            | Layer::Soundboard
            | Layer::ShareSound => false,
            Layer::Welcome
            | Layer::Settings
            | Layer::ReleaseNotes(..)
            | Layer::Prejoin(..)
            | Layer::Join(..)
            | Layer::AddServer(..)
            | Layer::StatusText(..)
            | Layer::Profile
            | Layer::ConfirmRemove(..)
            | Layer::ConfirmForget(..)
            | Layer::ConfirmLogOut(..)
            | Layer::SharePicker(..)
            | Layer::Forward(..)
            | Layer::ReactionPeople(..)
            | Layer::ConfirmDelete(..)
            | Layer::ConfirmExport(..)
            | Layer::Emoji(..)
            | Layer::Fork(..)
            | Layer::RenameGroup(..)
            | Layer::VoiceStatus(..)
            | Layer::Notify
            | Layer::ConfirmRemoveRecording(..)
            | Layer::Admin
            | Layer::LinkAll
            | Layer::NewDirect
            | Layer::QuickSwitcher
            | Layer::GroupMemberships
            | Layer::Picture(..)
            | Layer::FileLink(..) => true,
        }
    }
}

/// What the emoji of the picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiTarget {
    React(junto_client_core::protocol::ids::MessageId),
    Compose(Pen),
}

/// A list of messages with its composer: the one of the main area, or the thread of the
/// side panel (ADR 0741).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    Main,
    Thread,
}

impl Pane {
    /// The pane that shows a place of messages.
    pub fn of(place: junto_client_core::model::PlaceId) -> Self {
        match place.thread_root() {
            Some(_) => Self::Thread,
            None => Self::Main,
        }
    }

    /// The identifier of a part of the pane. The parts of the thread have names of
    /// their own, so that both panes can be drawn at once.
    pub(crate) fn id(self, part: &'static str) -> &'static str {
        match (self, part) {
            (Self::Main, part) => part,
            (Self::Thread, "feed") => "thread-feed",
            (Self::Thread, "message-list") => "thread-message-list",
            (Self::Thread, "go-to-end") => "thread-go-to-end",
            (Self::Thread, "composer") => "thread-composer",
            (Self::Thread, "composer-input") => "thread-composer-input",
            (Self::Thread, "composer-view") => "thread-composer-view",
            (Self::Thread, "composer-preview") => "thread-composer-preview",
            (Self::Thread, "emoji-completion") => "thread-emoji-completion",
            (Self::Thread, "emoji-candidate") => "thread-emoji-candidate",
            (Self::Thread, "format-heading") => "thread-format-heading",
            (Self::Thread, "format-small") => "thread-format-small",
            (Self::Thread, "format-spoiler") => "thread-format-spoiler",
            (Self::Thread, "send-message") => "thread-send-message",
            (Self::Thread, "attach-file") => "thread-attach-file",
            (Self::Thread, "mention-picker-scroll") => "thread-mention-picker-scroll",
            (Self::Thread, "messages-state") => "thread-messages-state",
            (Self::Thread, "no-messages") => "thread-no-messages",
            (Self::Thread, "read-only-bar") => "thread-read-only-bar",
            (Self::Thread, part) => part,
        }
    }
}

/// One editor of messages of a pane: the composer at the bottom, which writes new messages,
/// or the editor that changes a message in its row (ADR 0740).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pen {
    Compose(Pane),
    Edit(Pane),
}

impl Pen {
    pub fn pane(self) -> Pane {
        match self {
            Self::Compose(pane) | Self::Edit(pane) => pane,
        }
    }

    /// The editor changes a message in its row.
    pub fn edits(self) -> bool {
        matches!(self, Self::Edit(_))
    }

    /// The identifier of a part of the editor; the editor of a row has names of its own, so
    /// that it and the composer of its pane can be drawn at once.
    pub(crate) fn id(self, part: &'static str) -> &'static str {
        match self {
            Self::Compose(pane) => pane.id(part),
            Self::Edit(Pane::Main) => match part {
                "composer" => "edit-composer",
                "composer-input" => "edit-composer-input",
                "composer-view" => "edit-composer-view",
                "composer-preview" => "edit-composer-preview",
                "emoji-completion" => "edit-emoji-completion",
                "emoji-candidate" => "edit-emoji-candidate",
                "send-message" => "edit-send-message",
                "attach-file" => "edit-attach-file",
                "insert-emoji" => "edit-insert-emoji",
                "compose-problem" => "edit-compose-problem",
                "compose-problem-line" => "edit-compose-problem-line",
                "compose-problem-focus" => "edit-compose-problem-focus",
                "composer-hint" => "edit-composer-hint",
                "format-bold" => "edit-format-bold",
                "format-italic" => "edit-format-italic",
                "format-strike" => "edit-format-strike",
                "format-code" => "edit-format-code",
                "format-code-block" => "edit-format-code-block",
                "format-heading" => "edit-format-heading",
                "format-small" => "edit-format-small",
                "format-spoiler" => "edit-format-spoiler",
                "format-link" => "edit-format-link",
                "format-list" => "edit-format-list",
                "format-quote" => "edit-format-quote",
                _ => part,
            },
            Self::Edit(Pane::Thread) => match part {
                "composer" => "thread-edit-composer",
                "composer-input" => "thread-edit-composer-input",
                "composer-view" => "thread-edit-composer-view",
                "composer-preview" => "thread-edit-composer-preview",
                "emoji-completion" => "thread-edit-emoji-completion",
                "emoji-candidate" => "thread-edit-emoji-candidate",
                "send-message" => "thread-edit-send-message",
                "attach-file" => "thread-edit-attach-file",
                "insert-emoji" => "thread-edit-insert-emoji",
                "compose-problem" => "thread-edit-compose-problem",
                "compose-problem-line" => "thread-edit-compose-problem-line",
                "compose-problem-focus" => "thread-edit-compose-problem-focus",
                "composer-hint" => "thread-edit-composer-hint",
                "format-bold" => "thread-edit-format-bold",
                "format-italic" => "thread-edit-format-italic",
                "format-strike" => "thread-edit-format-strike",
                "format-code" => "thread-edit-format-code",
                "format-code-block" => "thread-edit-format-code-block",
                "format-heading" => "thread-edit-format-heading",
                "format-small" => "thread-edit-format-small",
                "format-spoiler" => "thread-edit-format-spoiler",
                "format-link" => "thread-edit-format-link",
                "format-list" => "thread-edit-format-list",
                "format-quote" => "thread-edit-format-quote",
                _ => part,
            },
        }
    }
}

impl From<Pane> for Pen {
    fn from(pane: Pane) -> Self {
        Self::Compose(pane)
    }
}

/// A part of the window that can be opened without a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    Settings,
    /// The menu of the selected server, at its row in the server book.
    ServerMenu,
    /// The menu under the name of the channel column: of the shown workspace, or of the
    /// server while it shows no workspace.
    HeaderMenu,
    Members,
    /// The menu of the first server of the collapsed server book.
    ServerHoverMenu,
    /// A pane of the panel of the call.
    CallTab(CallTab),
    /// The list of the input devices, in the settings at "Voice and video".
    InputDevices,
    /// The dialog in which the person chooses what to share.
    SharePicker,
    /// The menu of the shares of this device.
    ShareMenu,
    /// What happened to the last recording of the call.
    RecordingDetails,
    /// The settings of the room of the call, in the window attached to the call bar.
    RoomSettings,
    /// The list of the choices of a filter of the search.
    SearchFilter(FilterKind),
}

/// How long the menu of a collapsed server stays after the pointer has left it, so that
/// the pointer can move from the icon into the menu.
const HOVER_MENU_LINGER: Duration = Duration::from_millis(220);

pub struct Shell {
    detached: bool,
    /// The focus of the check box of the notice of speech while muted, and whether the
    /// pointer is over the notice and the check box has the focus (ADR 0735).
    muted_speech_focus: FocusHandle,
    muted_speech_held: (bool, bool),
    software_video: bool,
    camera_focus: bool,
    focused_camera: std::cell::Cell<Option<AccountId>>,
    /// The size of the area of the tiles of the stage when it was drawn last, in design
    /// pixels: the tiles of the next drawing fill it (`ui::tile::grid`).
    stage_area: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// The person chose push to talk in the settings, and the settings ask before the
    /// switch (ADR 0507).
    push_to_talk_question: bool,
    /// The permissions of the settings whose steps are shown.
    pub(crate) permission_steps: Vec<crate::permissions::Permission>,
    /// The keys that the window holds, and the binding whose keys the settings wait for
    /// (ADR 0777).
    pub(crate) keys: keybinds::WindowKeys,
    /// The window of the last share that the desktop portal asked for, kept while its dialog
    /// can show: on Wayland it holds the export of the window (ADR 0751).
    share_dialog_parent: Option<crate::dialog_parent::DialogParent>,
    pub(crate) state: Entity<AppState>,
    focus: FocusHandle,
    /// The focus of the layer that is open.
    layer_focus: FocusHandle,
    thread_menu_placement: std::rc::Rc<crate::ui::MenuPlacement>,
    /// Where the open menu of a message was drawn first: it stays there while the message
    /// grows, such as with its first reaction (ADR 0730).
    message_menu_placement: std::rc::Rc<crate::ui::MenuPlacement>,
    /// Whether the open menu of a message offered "Who reacted" when it was first drawn: the
    /// item keeps its place while the menu is open (ADR 0730).
    pub(crate) message_menu_reacted: Option<bool>,
    pub(crate) layer: Layer,
    switcher: switcher::Switcher,
    profile: profile::ProfileUi,
    /// The message under the pointer. Only its row carries the bar of actions, so the
    /// other rows build, lay out and hit-test no hidden buttons at each frame (ADR 0914).
    pub(crate) hovered_message: Option<(Pane, junto_client_core::protocol::ids::MessageId)>,
    /// Where the keyboard focus was before the layer opened.
    return_focus: Option<WeakFocusHandle>,

    // The server book.
    pub(crate) address: Entity<InputState>,
    /// The flow of the address that was sent last, while the server answers.
    pub(crate) adding: Option<AddServerFlow>,
    pub(crate) adding_number: u64,
    pub(crate) pending_link: Option<junto_client_core::links::AppLink>,
    pub(crate) address_error: Option<String>,
    /// The server whose menu is open in the collapsed server book, and whether the
    /// keyboard opened it.
    pub(crate) hover_menu: Option<(ServerId, bool)>,
    hover_menu_focus: FocusHandle,
    hover_menu_close: Option<Task<()>>,
    /// The server icon and whether the open hover menu are under the pointer.
    hover_menu_pointer: (Option<ServerId>, bool),
    /// A press of the pointer on this icon closed its menu: the pointer opens it again
    /// only after it left the icon.
    hover_menu_pressed: Option<ServerId>,
    /// The press of the pointer that closed the menu of the server was on the button of
    /// that menu: the click that follows does not open the menu again.
    pub(crate) server_menu_closed_by_press: bool,
    /// The open menu of a server or a workspace shows its submenu "Arrange" (ADR 0780).
    pub(crate) menu_arranging: bool,
    /// The person expanded the server book while the window is narrow.
    expanded_while_narrow: bool,
    /// The width of the server book as it was drawn last, in design pixels.
    pub(crate) rail_width: f32,
    /// The drag of the edge of a panel that is on its way.
    edge_drag: Option<edges::Drag>,
    /// The width of the window as it was drawn last, in design pixels.
    window_width: f32,
    /// The keyboard focus of the edge of each panel.
    edge_focus: HashMap<junto_client_core::settings::Panel, FocusHandle>,

    // The side panel.
    pub(crate) members_open: bool,
    member_search: member_search::MemberSearch,

    // The call.
    pub(crate) call_tab: CallTab,
    /// The invitations beyond the first ones are shown (ADR 0739).
    pub(crate) invitations_open: bool,
    pub(crate) invitations_scroll: ScrollHandle,
    /// The newest invitation that the cards drew.
    pub(crate) invitations_newest: Option<junto_client_core::protocol::ids::CallInvitationId>,
    /// The panel of the call lies over the content of a narrow window.
    pub(crate) call_panel_open: bool,
    /// The panel of the call lies over the stage in this window, as it was drawn last: its
    /// open state then lasts only while it is open, and is not kept in the settings.
    pub(crate) call_panel_overlay: bool,
    /// The tiles of the stage of the call as they were drawn last: a notice under the stage
    /// waits while the pointer is on one of them (ADR 0730).
    pub(crate) stage_controls: crate::ui::MovedControls,
    /// The form of the header of this window that fits its width (ADR 0730).
    pub(crate) header_fit: crate::ui::Fit,
    /// The server book is drawn as its row of icons in this drawing.
    pub(crate) book_collapsed: bool,
    pub(crate) volumes: HashMap<(ServerId, AccountId), VolumeControl>,
    account_volume: Option<VolumeControl>,
    account_menu_placement: std::rc::Rc<crate::ui::MenuPlacement>,
    reaction_menu: Option<Box<reaction_people::MenuParent>>,
    /// A press closed the menu of the shares; the click on the share button that follows
    /// does not open it again.
    pub(crate) share_menu_closed_by_press: bool,
    /// The pictures of the shares of the call, as images of the window.
    pub(crate) pictures: share::ShownPictures,
    pub(crate) cameras: camera::ShownCameras,
    pub(crate) device_ui: device_checks::DeviceUi,
    drawing_call: bool,
    /// The window draws the stage of the call, not only the devices of the person.
    drawing_stage: bool,
    pub(crate) picture_tasks: Vec<Task<()>>,
    /// The pictures that the follower converted for the next frame of the display.
    pub(crate) pictures_prepared: Option<prepared::Converted>,
    /// Asks the follower of the pictures for all of them: the window draws the call again.
    pub(crate) pictures_again: std::sync::Arc<tokio::sync::Notify>,
    /// The follower converts pictures on a thread of the runtime now.
    pub(crate) pictures_converting: bool,
    /// The picture of the watched share that the window took last.
    pub(crate) main_taken: Option<std::sync::Arc<junto_media::share::picture::VideoPicture>>,
    /// How often the window was drawn.
    #[cfg(feature = "test-support")]
    draws: usize,
    /// A change of the state came since the view was last derived (review M8).
    view_stale: bool,
    /// The view was derived from the state since the last drawing.
    derived_since_drawing: bool,
    /// How often the view was derived from the state. A test reads it.
    #[cfg(feature = "test-support")]
    derivations: usize,
    /// How often received pictures asked for a drawing of the window.
    #[cfg(feature = "test-support")]
    pub(crate) picture_draws: usize,
    /// The number of dialogs of a share that this window has opened.
    pub(crate) share_reads: u64,
    /// The volume control of the sound of the watched share, on its line.
    pub(crate) share_volume: Option<VolumeControl>,
    /// The slider of the sensitivity of voice activation in the settings.
    pub(crate) voice_threshold: Option<VolumeControl>,
    /// The zoom slider of the cut of a chosen picture, the point of a drag of the picture,
    /// and the focus of its dialog (ADR 0119).
    pub(crate) picture_zoom: Option<VolumeControl>,
    pub(crate) picture_drag: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) picture_focus: FocusHandle,
    /// The details of the last recording of the call are shown.
    pub(crate) recording_details_open: bool,
    /// The press of the pointer that closed the details was on their button: the click
    /// that follows does not open them again.
    pub(crate) recording_details_closed_by_press: bool,
    /// The text that the list of the people of a call is searched for.
    pub(crate) invite_find: Entity<InputState>,
    /// The text that the languages of a new recording are searched for (ADR 0616).
    pub(crate) record_language_find: Entity<InputState>,
    /// What the state of the application gave last. It is derived again only after the
    /// state told a change: a picture of a share draws the window many times a second.
    view: Option<ShellView>,
    // The positions of the lists that scroll.
    pub(crate) servers_scroll: ScrollHandle,
    pub(crate) channels_scroll: ScrollHandle,
    pub(crate) directs_scroll: ScrollHandle,
    /// The member list of the side panel, which lays out only the rows in view, and the
    /// rows that it holds.
    pub(crate) members_list: gpui::ListState,
    pub(crate) member_rows: Option<std::rc::Rc<Vec<crate::state::view::MemberRow>>>,
    /// The member lists of the panel of a call, one for each server, account and workspace
    /// (and one for the direct calls of an account), so that each keeps its own scroll
    /// position (ADR 0735).
    pub(crate) call_members: HashMap<call::CallMembersScope, call::CallMembersList>,

    // The fields of the layers.
    pub(crate) name: Entity<InputState>,
    pub(crate) name_error: Option<String>,
    pub(crate) name_saved: bool,
    /// The section of the settings that is shown.
    pub(crate) settings_section: settings::SettingsSection,
    pub(crate) code: Entity<InputState>,
    /// The invite link or code of the tab "Workspace" of the window that adds a server.
    pub(crate) add_code: Entity<InputState>,
    /// The number of join dialogs that this window has opened.
    pub(crate) joins_opened: u64,
    /// The number of results of join actions that this window has received.
    pub(crate) join_results: u64,
    /// The administration page that opened the notification dialog of a channel, which
    /// opens again when the dialog closes.
    pub(crate) notify_return: Option<crate::state::admin::AdminOpen>,
    // The messages.
    /// The list of the messages of the shown channel.
    pub(crate) feed: feed::FeedList,
    pub(crate) message_pictures: feed::MessagePictures,
    /// The reads of the picture viewers of this window, so that a read of a closed viewer
    /// never passes for a read of a later one.
    pub(crate) viewer_reads: u64,
    /// The tokens of the code blocks that the window drew.
    pub(crate) code_tokens: feed::CodeTokens,
    pub(crate) text_selection: crate::selectable::TextSelection,
    pub(crate) copied_text: u64,
    pub(crate) copied_shown: bool,
    pub(crate) composer: composer::Composer,
    /// The list and the composer of the thread of the side panel.
    pub(crate) thread_feed: feed::FeedList,
    pub(crate) thread_composer: composer::Composer,
    /// The editors of a message in its row, of the main area and of the thread (ADR 0740).
    pub(crate) edit_composer: composer::Composer,
    pub(crate) thread_edit_composer: composer::Composer,
    pub(crate) pins_scroll: ScrollHandle,
    /// The name of the channel that a thread is forked into.
    pub(crate) fork_name: Entity<InputState>,
    /// The part of a name that the chooser of a direct conversation searches.
    pub(crate) contact_part: Entity<InputState>,
    pub(crate) groups: groups::Groups,
    memberships: group_memberships::Memberships,
    pub(crate) contacts_scroll: ScrollHandle,
    // Notices, quiet times and the search.
    pub(crate) notice_list: notices::NoticeList,
    /// The count of the messages for the person that the icon of the application and the
    /// title of the main window show (ADR 0741).
    badge: Option<u64>,
    pub(crate) search_scroll: ScrollHandle,
    pub(crate) followed_scroll: ScrollHandle,
    /// The placeholder that the search field shows: where a new search starts.
    pub(crate) search_placeholder: gpui::SharedString,
    pub(crate) transcript_list: recorded::TranscriptList,
    /// The forms and the shown parts of the transcript of the side panel (ADR 0616).
    pub(crate) transcript_edit: transcript_edit::TranscriptEdit,
    /// The press of the pointer that closed the list of the files of a recording was on
    /// its button: the click that follows does not open the list again.
    pub(crate) recording_files_closed_by_press: bool,
    /// The press that closed the parts of a recording, or the languages of a new
    /// recording, was on the button that opens them: the click that follows does not open
    /// them again.
    pub(crate) record_language_closed_by_press: bool,
    pub(crate) join_menu_closed_by_press: bool,
    pub(crate) room_settings_closed_by_press: bool,
    pub(crate) own_menu_closed_by_press: bool,
    /// The menu of the shares of this device was opened from the row of own controls, and
    /// is drawn there in place of the call bar.
    pub(crate) share_menu_in_row: bool,
    /// The search field of the channel of the call is drawn under the tabs of its right
    /// column (ADR 0741).
    pub(crate) call_search_open: bool,
    /// The Files panel of a voice channel shows its tab "Recordings" (ADR 0784).
    pub(crate) files_recordings: bool,
    /// The list of the languages of the recordings is open on the page of the server, and
    /// the server whose default language was asked for (ADR 0604).
    pub(crate) admin_language_open: bool,
    pub(crate) admin_language_asked: Option<ServerId>,
    /// The text of the search field of the header.
    pub(crate) search_field: Entity<InputState>,
    voice_status_field: Entity<InputState>,
    /// The field of the own status text, and its end (ADR 0401).
    pub(crate) status_text_field: Entity<InputState>,
    pub(crate) status_text_end: crate::state::presence::StatusTextEnd,
    pub(crate) status_text_refusal: Option<&'static str>,
    pub(crate) status_text_date: Entity<InputState>,
    pub(crate) status_text_time: Entity<InputState>,
    /// The saved end of the own status text and the date and time that show it. While the
    /// fields keep them, a save keeps the saved end to the second.
    pub(crate) status_text_kept: Option<(time::OffsetDateTime, String, String)>,
    search_from: Entity<InputState>,
    search_through: Entity<InputState>,
    search_date_invalid: bool,
    /// "Custom range…" of the date filter of the search was chosen: its dates are shown.
    pub(crate) search_custom_dates: bool,
    /// The press of the pointer that closed the list of a filter was on the box of that
    /// list: the click that follows does not open the list again.
    pub(crate) filter_closed_by_press: bool,
    /// The two times of the daily quiet time, as the settings show them.
    pub(crate) quiet_from: Entity<InputState>,
    pub(crate) quiet_until: Entity<InputState>,
    pub(crate) quiet_original: Option<(String, String)>,
    pub(crate) quiet_hour_cycle: Option<junto_client_core::clock::HourCycle>,
    /// The two typed times are no time span.
    pub(crate) quiet_refused: bool,
    /// The time zone of the daily quiet time, as the settings show and send it
    /// (ADR 0798).
    pub(crate) quiet_zone: String,
    /// The search of the list of time zones, and whether the list is open.
    pub(crate) quiet_zone_search: Entity<InputState>,
    pub(crate) quiet_zone_open: bool,
    /// The fields and the open forms of the administration.
    pub(crate) admin: admin::AdminUi,
    /// The fields and the open form of the section "Soundboard" of the settings.
    pub(crate) board: board::BoardUi,
    /// The panel of the soundboard of the call.
    pub(crate) soundboard: soundboard::SoundboardUi,
    /// The fields and the open form of the account layer.
    pub(crate) account: account::AccountUi,
    /// The fields of the link on all servers.
    pub(crate) linking: linking::LinkingUi,
    /// What the window holds of the update notice (ADR 0780).
    pub(crate) book: book::BookUi,
    /// The drag that is over the server book, and the field of the name of a group
    /// (ADR 0775).
    pub(crate) arrange: arrange::ArrangeUi,
    /// What the window drew last. A test reads the data of the window from it, and not
    /// from the client core, which can be ahead of the window.
    #[cfg(feature = "test-support")]
    drawn: Option<ShellView>,

    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// The call and the seat of this device in the view that the window draws. A control
    /// that opens a microphone, a camera or a share holds them from its drawing
    /// (ADR 0788).
    pub(crate) fn drawn_seat(&self) -> Option<junto_media::calls::Seat> {
        self.view
            .as_ref()
            .and_then(|view| view.controls.seat.clone())
    }

    /// The view that the window draws. Before the first drawing it is the view of now.
    pub(crate) fn drawn_view(&self, cx: &gpui::App) -> ShellView {
        match &self.view {
            Some(view) => view.clone(),
            None if self.detached => self.state.read(cx).call_view(),
            None => self.state.read(cx).view(),
        }
    }

    fn call_listener<E: ?Sized>(
        &self,
        cx: &Context<Self>,
        listener: impl Fn(&mut Self, &E, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut gpui::App) + 'static {
        let action = self.state.read(cx).call_action();
        cx.listener(move |this, event, window, cx| {
            if action
                .as_ref()
                .is_some_and(|action| action.permits(&this.state.read(cx).calls().view()))
            {
                listener(this, event, window, cx);
            }
        })
    }

    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_window(state, false, window, cx)
    }

    fn new_window(
        state: Entity<AppState>,
        detached: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = Field::state(text::add::ADDRESS_PLACEHOLDER, window, cx);
        let add_code = Field::state(text::add::CODE_PLACEHOLDER, window, cx);
        let name = Field::state(text::NAME_FIELD, window, cx);
        let code = Field::state("", window, cx);
        let invite_find = Field::state(text::FIND_A_MEMBER, window, cx);
        let record_language_find = Field::state(text::transcripts::FIND_LANGUAGE, window, cx);
        let member_search = member_search::MemberSearch::new(window, cx);
        let composer = composer::Composer::new(window, cx);
        let thread_composer = composer::Composer::new(window, cx);
        let edit_composer = composer::Composer::new(window, cx);
        let thread_edit_composer = composer::Composer::new(window, cx);
        let fork_name = Field::state(text::FORK_NAME, window, cx);
        let switcher = switcher::Switcher::new(window, cx);
        let groups = groups::Groups::new(window, cx);
        let contact_part = Field::state(text::CONTACT_PART, window, cx);
        let search_field = Field::state(text::SEARCH, window, cx);
        let voice_status_field = Field::state("Status", window, cx);
        let status_text_field = Field::state(text::presence::STATUS_TEXT_PLACEHOLDER, window, cx);
        let status_text_date = Field::state(text::presence::END_DATE_PLACEHOLDER, window, cx);
        let status_text_time = Field::state(text::presence::END_TIME_PLACEHOLDER, window, cx);
        let search_from = Field::state("YYYY-MM-DD", window, cx);
        let search_through = Field::state("YYYY-MM-DD", window, cx);
        let quiet_from = Field::state(text::QUIET_FROM, window, cx);
        let quiet_until = Field::state(text::QUIET_UNTIL, window, cx);
        let quiet_zone_search = Field::state(text::QUIET_ZONE_SEARCH, window, cx);
        let feed = feed::FeedList::new(Pane::Main);
        feed.list.set_scroll_handler(cx.listener(|this, _, _, cx| {
            this.feed_scrolled(Pane::Main, cx);
        }));
        let thread_feed = feed::FeedList::new(Pane::Thread);
        thread_feed
            .list
            .set_scroll_handler(cx.listener(|this, _, _, cx| {
                this.feed_scrolled(Pane::Thread, cx);
            }));
        let (admin, admin_subscriptions) = admin::AdminUi::new(window, cx);
        let (board, board_subscriptions) = board::BoardUi::new(window, cx);
        let (transcript_edit, transcript_subscription) =
            transcript_edit::TranscriptEdit::new(window, cx);
        draft_storage::register(cx.entity().downgrade(), cx);
        let own_entity = cx.entity_id();
        let (account, account_subscriptions) = account::AccountUi::new(window, cx);
        let (linking, linking_subscriptions) = linking::LinkingUi::new(window, cx);
        let book = book::BookUi::new(window, cx);
        let arrange = arrange::ArrangeUi::new(window, cx);
        let muted_speech_focus = cx.focus_handle().tab_stop(true);
        let mut subscriptions = vec![
            cx.on_focus(&muted_speech_focus, window, |this, _, cx| {
                this.hold_muted_speech(None, Some(true), cx);
            }),
            cx.on_blur(&muted_speech_focus, window, |this, _, cx| {
                this.hold_muted_speech(None, Some(false), cx);
            }),
            Field::observe(
                &status_text_field,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Submitted => this.save_status_text(window, cx),
                    FieldEvent::Changed => cx.notify(),
                },
            ),
            Field::observe(
                &voice_status_field,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Submitted => this.save_voice_status(false, window, cx),
                    FieldEvent::Changed => this.voice_status_changed(cx),
                },
            ),
            cx.on_release(move |this: &mut Self, cx| {
                this.save_composers(cx);
                let detached = this.detached;
                this.state.update(cx, |state, cx| {
                    state.close_switcher(own_entity, cx);
                    state.close_profile(own_entity, cx);
                    state.watch_reaction_people(own_entity, None, cx);
                    state.release_window_keys(own_entity);
                    state.end_keybind_recording(own_entity);
                    if !detached {
                        state.set_device_checks(false, cx);
                    }
                });
            }),
            switcher.observe(window, cx),
            Self::observe_composer(Pen::Compose(Pane::Main), &composer.input, window, cx),
            Self::observe_composer(
                Pen::Compose(Pane::Thread),
                &thread_composer.input,
                window,
                cx,
            ),
            Self::observe_formatting(Pen::Compose(Pane::Main), &composer.input, window, cx),
            Self::observe_formatting(
                Pen::Compose(Pane::Thread),
                &thread_composer.input,
                window,
                cx,
            ),
            Self::observe_composer(Pen::Edit(Pane::Main), &edit_composer.input, window, cx),
            Self::observe_composer(
                Pen::Edit(Pane::Thread),
                &thread_edit_composer.input,
                window,
                cx,
            ),
            Self::observe_formatting(Pen::Edit(Pane::Main), &edit_composer.input, window, cx),
            Self::observe_formatting(
                Pen::Edit(Pane::Thread),
                &thread_edit_composer.input,
                window,
                cx,
            ),
            cx.observe_global_in::<crate::theme::ActiveTheme>(window, |this, _, cx| {
                this.show_formatting(Pane::Main, cx);
                this.show_formatting(Pane::Thread, cx);
            }),
            Field::observe(
                &contact_part,
                window,
                cx,
                |this: &mut Self, event, _, cx| {
                    if event == FieldEvent::Changed {
                        this.contact_part_changed(cx);
                    }
                },
            ),
            Field::observe(
                &fork_name,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => this.fork_name_changed(cx),
                    FieldEvent::Submitted => this.submit_fork(window, cx),
                },
            ),
            Field::observe(
                &search_field,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => cx.notify(),
                    FieldEvent::Submitted => this.submit_search(window, cx),
                },
            ),
            Field::observe(&search_from, window, cx, |this: &mut Self, _, _, cx| {
                this.search_date_invalid = false;
                cx.notify();
            }),
            Field::observe(&search_through, window, cx, |this: &mut Self, _, _, cx| {
                this.search_date_invalid = false;
                cx.notify();
            }),
            Field::observe(&quiet_from, window, cx, |this: &mut Self, _, _, cx| {
                this.quiet_refused = false;
                cx.notify();
            }),
            Field::observe(&quiet_until, window, cx, |this: &mut Self, _, _, cx| {
                this.quiet_refused = false;
                cx.notify();
            }),
            // The list of time zones follows the typed text.
            Field::observe(&quiet_zone_search, window, cx, |_: &mut Self, _, _, cx| {
                cx.notify();
            }),
            // The emoji of the picker follow the text that they are searched for.
            Field::observe(
                &composer.emoji_find,
                window,
                cx,
                |_: &mut Self, _, _, cx| {
                    cx.notify();
                },
            ),
            // The theme "System" follows the appearance of the system (ADR 0731).
            cx.observe_window_appearance(window, |this, _, cx| {
                let choice = this.state.read(cx).settings().theme;
                crate::theme::apply(choice, cx);
            }),
            // A key that is held when the window loses the focus is not seen when it is
            // released: push-to-talk ends with the focus (ADR 0507).
            cx.observe_window_activation(window, |this, window, cx| {
                crate::menus::refresh(window, cx);
                // The rules of a system notification read whether the person looks at
                // the window (ADR 0742).
                let active = window.is_window_active();
                if this.detached {
                    this.state
                        .update(cx, |state, cx| state.set_call_window_active(active, cx));
                } else {
                    this.state
                        .update(cx, |state, cx| state.set_window_active(active, cx));
                }
                if !window.is_window_active() {
                    this.text_selection.stop_drag();
                    this.keys.modifiers = Modifiers::none();
                    this.keys.down = None;
                    this.keys.buttons.clear();
                    this.keys.talks = false;
                    this.keys.mutes = false;
                    let id = cx.entity_id();
                    this.state
                        .update(cx, |state, _| state.release_window_keys(id));
                    this.keys.recording = None;
                    this.finish_keybind_recording(cx);
                } else {
                    this.modifiers_changed(window.modifiers(), cx);
                    if let Some(view) = this.view.clone() {
                        this.feed_changed(&view, window, cx);
                    }
                }
            }),
            // The first change of the state after a drawing derives the view at once; a later
            // change before the next drawing marks it as stale, and that drawing derives it
            // once, however many changes came (review M8: each answer of a profile derived the
            // whole view).
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.refresh_quiet_clock(window, cx);
                #[cfg(feature = "test-support")]
                crate::panics::test_support::reached(
                    crate::panics::test_support::Handler::StateObserver,
                );
                if this.derived_since_drawing {
                    this.view_stale = true;
                } else {
                    this.derived_since_drawing = true;
                    this.take_state(window, cx);
                }
                cx.notify();
            }),
            // Only the main window shows the administration.
            cx.subscribe_in(&state, window, |this, _, event: &OpenAdmin, window, cx| {
                if !this.detached {
                    this.open_admin(event.0, window, cx);
                }
            }),
            cx.subscribe_in(
                &state,
                window,
                |this, _, event: &crate::state::WindowKeyAction, window, cx| {
                    if !this.detached {
                        this.perform_key_action(event.0, window, cx);
                    }
                },
            ),
            // Only the main window shows the account.
            cx.subscribe_in(
                &state,
                window,
                |this, _, event: &OpenAccount, window, cx| {
                    if !this.detached {
                        this.open_account(event.0, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &state,
                window,
                |this, _, event: &crate::state::OpenFileLink, window, cx| {
                    if !this.detached {
                        this.open_layer(Layer::FileLink(Box::new(event.clone())), window, cx);
                    }
                },
            ),
            // The progress of a sound of this device is drawn again while its panel is open.
            cx.subscribe(
                &state,
                |this, _, _: &crate::state::soundboard::SoundboardTick, cx| {
                    if matches!(this.layer, Layer::Soundboard) {
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(&state, |this, state, _: &LevelsChanged, cx| {
                if let Some(view) = &mut this.view {
                    view.show_levels(state.read(cx).shown_levels());
                    cx.notify();
                }
            }),
            Field::observe(
                &address,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => {
                        this.address_error = None;
                        cx.notify();
                    }
                    FieldEvent::Submitted => this.submit_address(window, cx),
                },
            ),
            Field::observe(
                &add_code,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => {
                        if let Layer::AddServer(add) = &mut this.layer {
                            add.error = None;
                        }
                        cx.notify();
                    }
                    FieldEvent::Submitted => this.submit_add_code(window, cx),
                },
            ),
            Field::observe(
                &name,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => {
                        this.name_error = None;
                        this.name_saved = false;
                        cx.notify();
                    }
                    FieldEvent::Submitted => this.submit_name(window, cx),
                },
            ),
            Field::observe(
                &code,
                window,
                cx,
                |this: &mut Self, event, window, cx| match event {
                    FieldEvent::Changed => this.code_changed(cx),
                    FieldEvent::Submitted => this.join_with_code(window, cx),
                },
            ),
            // The list of the members follows the text that it is searched for.
            member_search.observe(window, cx),
            Field::observe(
                &record_language_find,
                window,
                cx,
                |_: &mut Self, _, _, cx| {
                    cx.notify();
                },
            ),
            Field::observe(&invite_find, window, cx, |_: &mut Self, _, _, cx| {
                cx.notify();
            }),
        ];
        subscriptions.push({
            let shell = cx.entity().downgrade();
            let handle = window.window_handle();
            cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != handle {
                    return;
                }
                if let Some(shell) = shell.upgrade() {
                    shell.update(cx, |this, cx| {
                        this.intercept_key(&event.keystroke, window, cx);
                    });
                }
            })
        });
        subscriptions.extend(admin_subscriptions);
        subscriptions.extend(board_subscriptions);
        subscriptions.push(transcript_subscription);
        subscriptions.extend(account_subscriptions);
        subscriptions.extend(linking_subscriptions);
        let quiet_zone = state.read(cx).system_zone_name().to_owned();
        let mut shell = Self {
            state,
            focus: cx.focus_handle(),
            layer_focus: cx.focus_handle(),
            thread_menu_placement: Default::default(),
            message_menu_placement: Default::default(),
            message_menu_reacted: None,
            layer: Layer::None,
            switcher,
            profile: profile::ProfileUi::default(),
            return_focus: None,
            address,
            adding: None,
            adding_number: 0,
            pending_link: None,
            address_error: None,
            hover_menu: None,
            hover_menu_focus: cx.focus_handle(),
            hover_menu_close: None,
            hover_menu_pointer: (None, false),
            hover_menu_pressed: None,
            server_menu_closed_by_press: false,
            menu_arranging: false,
            expanded_while_narrow: false,
            rail_width: 0.0,
            edge_drag: None,
            window_width: f32::MAX,
            edge_focus: HashMap::new(),
            members_open: false,
            member_search,
            call_tab: CallTab::default(),
            call_panel_open: false,
            call_panel_overlay: false,
            stage_controls: crate::ui::MovedControls::default(),
            header_fit: crate::ui::Fit::default(),
            book_collapsed: false,
            invitations_open: false,
            invitations_scroll: ScrollHandle::new(),
            invitations_newest: None,
            volumes: HashMap::new(),
            account_volume: None,
            account_menu_placement: Default::default(),
            reaction_menu: None,
            share_menu_closed_by_press: false,
            detached,
            muted_speech_focus,
            muted_speech_held: (false, false),
            software_video: window
                .gpu_specs()
                .is_some_and(|gpu| gpu.is_software_emulated),
            camera_focus: false,
            hovered_message: None,
            focused_camera: std::cell::Cell::new(None),
            stage_area: std::rc::Rc::default(),
            push_to_talk_question: false,
            permission_steps: Vec::new(),
            keys: keybinds::WindowKeys::default(),
            share_dialog_parent: None,
            pictures: share::ShownPictures::default(),
            cameras: HashMap::new(),
            device_ui: Default::default(),
            drawing_call: false,
            drawing_stage: false,
            picture_tasks: Vec::new(),
            pictures_prepared: None,
            pictures_again: std::sync::Arc::default(),
            pictures_converting: false,
            main_taken: None,
            #[cfg(feature = "test-support")]
            draws: 0,
            view_stale: true,
            derived_since_drawing: false,
            #[cfg(feature = "test-support")]
            derivations: 0,
            #[cfg(feature = "test-support")]
            picture_draws: 0,
            share_reads: 0,
            share_volume: None,
            voice_threshold: None,
            picture_zoom: None,
            picture_drag: None,
            picture_focus: cx.focus_handle(),
            recording_details_open: false,
            recording_details_closed_by_press: false,
            invite_find,
            record_language_find,
            view: None,
            servers_scroll: ScrollHandle::new(),
            channels_scroll: ScrollHandle::new(),
            directs_scroll: ScrollHandle::new(),
            members_list: gpui::ListState::new(0, gpui::ListAlignment::Top, gpui::px(400.0)),
            member_rows: None,
            call_members: HashMap::new(),
            name,
            name_error: None,
            name_saved: false,
            settings_section: settings::SettingsSection::default(),
            code,
            add_code,
            joins_opened: 0,
            join_results: 0,
            notify_return: None,
            feed,
            message_pictures: feed::MessagePictures::default(),
            viewer_reads: 0,
            code_tokens: feed::CodeTokens::default(),
            text_selection: crate::selectable::TextSelection::default(),
            copied_text: 0,
            copied_shown: false,
            composer,
            thread_feed,
            thread_composer,
            edit_composer,
            thread_edit_composer,
            pins_scroll: ScrollHandle::new(),
            fork_name,
            contact_part,
            groups,
            memberships: group_memberships::Memberships::default(),
            contacts_scroll: ScrollHandle::new(),
            notice_list: notices::NoticeList::new(),
            badge: None,
            search_scroll: ScrollHandle::new(),
            followed_scroll: ScrollHandle::new(),
            search_placeholder: gpui::SharedString::default(),
            transcript_list: recorded::TranscriptList::new(),
            transcript_edit,
            recording_files_closed_by_press: false,
            record_language_closed_by_press: false,
            join_menu_closed_by_press: false,
            room_settings_closed_by_press: false,
            own_menu_closed_by_press: false,
            share_menu_in_row: false,
            call_search_open: false,
            files_recordings: false,
            admin_language_open: false,
            admin_language_asked: None,
            search_field,
            voice_status_field,
            status_text_field,
            status_text_end: crate::state::presence::StatusTextEnd::Never,
            status_text_refusal: None,
            status_text_date,
            status_text_time,
            status_text_kept: None,
            search_from,
            search_through,
            search_date_invalid: false,
            search_custom_dates: false,
            filter_closed_by_press: false,
            quiet_from,
            quiet_until,
            quiet_original: None,
            quiet_hour_cycle: None,
            quiet_refused: false,
            quiet_zone,
            quiet_zone_search,
            quiet_zone_open: false,
            admin,
            board,
            soundboard: Default::default(),
            account,
            linking,
            book,
            arrange,
            #[cfg(feature = "test-support")]
            drawn: None,
            _subscriptions: subscriptions,
        };
        shell.follow_pictures(window, cx);
        shell.follow_device_preview(window, cx);
        if detached {
            // The text that a call window holds when it closes goes to the main window
            // (ADR 0772). The state closes the window and tells the main window.
            let held = cx.weak_entity();
            shell.state.update(cx, |state, _| {
                state.on_call_window_closing(move |cx| {
                    if let Some(shell) = held.upgrade() {
                        shell.update(cx, |shell, cx| {
                            shell.hand_over_drafts(composer::HandTo::Main, cx);
                        });
                    }
                });
            });
            shell.take_handed_drafts(window, cx);
        }
        let active = window.is_window_active();
        if detached {
            shell
                .state
                .update(cx, |state, cx| state.set_call_window_active(active, cx));
        } else {
            shell
                .state
                .update(cx, |state, cx| state.set_window_active(active, cx));
        }
        let notes = shell.state.read(cx).release_notes_due().to_vec();
        // A device that is linked to an account has servers: it needs no name for new
        // accounts at its start (ADR 0782).
        if !detached
            && shell.state.read(cx).preset_name().is_empty()
            && shell.state.read(cx).client().servers().is_empty()
        {
            shell.open_layer(Layer::Welcome, window, cx);
            shell.focus_field(&shell.name.clone(), window, cx);
        } else if !detached && !notes.is_empty() {
            // The notes of the versions since the one that started last, once.
            shell
                .state
                .update(cx, |state, _| state.release_notes_shown());
            shell.open_release_notes(&notes, false, window, cx);
        } else {
            // The window holds the keyboard focus from its start, so that the key of
            // push-to-talk reaches it before the first click.
            shell.focus.focus(window, cx);
        }
        shell
    }

    pub(crate) fn pen(&self, pen: impl Into<Pen>) -> &composer::Composer {
        match pen.into() {
            Pen::Compose(Pane::Main) => &self.composer,
            Pen::Compose(Pane::Thread) => &self.thread_composer,
            Pen::Edit(Pane::Main) => &self.edit_composer,
            Pen::Edit(Pane::Thread) => &self.thread_edit_composer,
        }
    }

    pub(crate) fn pen_mut(&mut self, pen: impl Into<Pen>) -> &mut composer::Composer {
        match pen.into() {
            Pen::Compose(Pane::Main) => &mut self.composer,
            Pen::Compose(Pane::Thread) => &mut self.thread_composer,
            Pen::Edit(Pane::Main) => &mut self.edit_composer,
            Pen::Edit(Pane::Thread) => &mut self.thread_edit_composer,
        }
    }

    pub(crate) fn list(&self, pane: Pane) -> &feed::FeedList {
        match pane {
            Pane::Main => &self.feed,
            Pane::Thread => &self.thread_feed,
        }
    }

    pub(crate) fn list_mut(&mut self, pane: Pane) -> &mut feed::FeedList {
        match pane {
            Pane::Main => &mut self.feed,
            Pane::Thread => &mut self.thread_feed,
        }
    }

    /// The pane of the panel of the call that is shown.
    pub fn call_tab(&self) -> CallTab {
        self.call_tab
    }

    /// The modifier keys changed: the held keys of push to talk and push to mute change.
    fn modifiers_changed(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        self.keys.modifiers = modifiers;
        self.finish_keybind_recording(cx);
        self.follow_held_keys(cx);
    }

    /// The settings stop waiting for keys: they closed or show another section.
    pub(crate) fn stop_keybind_recording(&mut self, cx: &mut Context<Self>) {
        if self.keys.recording.take().is_some() {
            self.keys.refusal = None;
        }
        self.finish_keybind_recording(cx);
    }

    fn finish_keybind_recording(&mut self, cx: &mut Context<Self>) {
        if self.keys.recording_release
            && self.keys.recording.is_none()
            && self.held_keys().is_empty()
        {
            self.keys.recording_release = false;
            let id = cx.entity_id();
            self.state
                .update(cx, |state, _| state.end_keybind_recording(id));
        }
    }

    /// The keys that the window holds now: its modifiers, the last key that went down and the
    /// buttons of the mouse.
    fn held_keys(&self) -> Vec<Key> {
        let modifiers = self.keys.modifiers;
        [
            (modifiers.control, Key::Control),
            (modifiers.alt, Key::Alt),
            (modifiers.shift, Key::Shift),
            (modifiers.platform, Key::Meta),
        ]
        .into_iter()
        .filter_map(|(held, key)| held.then_some(key))
        .chain(self.keys.down)
        .chain(self.keys.buttons.iter().copied())
        .collect()
    }

    /// Push to talk and push to mute while the window holds their keys (ADR 0777).
    fn follow_held_keys(&mut self, cx: &mut Context<Self>) {
        let held = if self.state.read(cx).recording_keybind() {
            Vec::new()
        } else {
            self.held_keys()
        };
        let (talks, mutes) = {
            let state = self.state.read(cx);
            // The permissions of the channel of the call can require it (ADR 0790).
            let required = state
                .media_calls()
                .call
                .is_some_and(|call| call.withheld.voice_activity);
            let talks = (state.voice().input_mode == InputMode::PushToTalk || required)
                && state.talk_keys().is_some_and(|keys| keys.held_in(&held));
            let mutes = state
                .keys_of(KeyAction::PushToMute)
                .is_some_and(|keys| keys.held_in(&held));
            (talks, mutes)
        };
        if talks != self.keys.talks {
            self.keys.talks = talks;
            self.set_talking(talks, cx);
        }
        if mutes != self.keys.mutes {
            self.keys.mutes = mutes;
            let id = cx.entity_id();
            self.state.update(cx, |state, _| {
                state.hold_action(Some(id), KeyAction::PushToMute, mutes)
            });
        }
    }

    /// A binding of the person goes before the keys that the focused element binds: a text
    /// field binds some default keys of the bindings to its own actions (Command and the
    /// arrow up on macOS moves to the start of the text), and the actions of the focused
    /// element come before the key-down listeners of the window (ADR 0777).
    fn intercept_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keys.intercepted = None;
        if self.switcher_key(keystroke, window, cx) {
            return;
        }
        if self.keys.recording.is_some() || self.state.read(cx).recording_keybind() {
            return;
        }
        let Some(pressed) = pressed_combo(keystroke) else {
            return;
        };
        let action = self.state.read(cx).keybinds().action_for(&pressed);
        let Some(action) = action.filter(|action| !action.holds()) else {
            return;
        };
        if self.state.read(cx).system_gives(action) {
            return;
        }
        self.keys.intercepted = Some(keystroke.clone());
        cx.stop_propagation();
        self.perform_key_action(action, window, cx);
    }

    /// A key press in the window: the keys of a new binding while the settings wait for them,
    /// or the action of a binding (ADR 0777).
    fn call_key_down(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(action) = self.keys.recording {
            self.keys.modifiers = keystroke.modifiers;
            self.keys.down = keystroke
                .key
                .parse::<Key>()
                .ok()
                .filter(|key| !key.is_modifier());
            if keystroke.key == "escape" && !keystroke.modifiers.modified() {
                self.keys.recording = None;
                self.keys.refusal = None;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if let Some(pressed) = pressed_combo(keystroke) {
                let held_alone = pressed.keys().iter().all(|key| key.is_modifier());
                if held_alone && !action.holds() {
                    // A modifier alone waits for the rest of the combination.
                    return;
                }
                self.record_keys(action, pressed, cx);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if self.state.read(cx).recording_keybind() {
            cx.stop_propagation();
            return;
        }
        if let Ok(key) = keystroke.key.parse::<Key>()
            && !key.is_modifier()
        {
            self.keys.down = Some(key);
            self.follow_held_keys(cx);
        }
        if self.keys.intercepted.take().as_ref() == Some(keystroke) {
            cx.stop_propagation();
            return;
        }
        let Some(pressed) = pressed_combo(keystroke) else {
            return;
        };
        let action = self.state.read(cx).keybinds().action_for(&pressed);
        let Some(action) = action.filter(|action| !action.holds()) else {
            return;
        };
        // The keyboard of the system gives this binding already: a window would do it a
        // second time.
        if self.state.read(cx).system_gives(action) {
            return;
        }
        cx.stop_propagation();
        self.perform_key_action(action, window, cx);
    }

    /// Gives the action the recorded keys, or states why they are refused; the wait then goes on.
    fn record_keys(&mut self, action: KeyAction, pressed: KeyCombo, cx: &mut Context<Self>) {
        let result = self.state.update(cx, |state, cx| {
            state.change_keybinds(KeybindChange::Set(action, Some(pressed)), cx)
        });
        match result {
            Ok(()) => {
                self.keys.recording = None;
                self.keys.refusal = None;
            }
            Err(error) => self.keys.refusal = Some(text::keybind_refused(&error)),
        }
    }

    /// A button of the mouse went down in the window, before the element under the pointer
    /// (ADR 0777): the button of a new binding while the settings wait for keys, or the action
    /// of a binding. The left and right buttons are not a binding, and their presses go on to
    /// the element under the pointer.
    fn call_button_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = mouse_key(event.button) else {
            if self.keys.recording.is_some() {
                self.keys.refusal = Some(text::PRIMARY_BUTTON_REFUSED.to_owned());
                cx.notify();
            }
            return;
        };
        let Some(pressed) = pressed_button(event.modifiers, button) else {
            return;
        };
        self.keys.buttons.insert(button);
        if let Some(action) = self.keys.recording {
            self.record_keys(action, pressed, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.state.read(cx).recording_keybind() {
            cx.stop_propagation();
            return;
        }
        self.follow_held_keys(cx);
        let action = self.state.read(cx).keybinds().action_for(&pressed);
        let Some(action) = action.filter(|action| !action.holds()) else {
            return;
        };
        if self.state.read(cx).system_gives(action) {
            return;
        }
        cx.stop_propagation();
        self.perform_key_action(action, window, cx);
    }

    /// A button of the mouse went up in the window.
    fn call_button_up(&mut self, event: &gpui::MouseUpEvent, cx: &mut Context<Self>) {
        if mouse_key(event.button).is_some_and(|button| self.keys.buttons.remove(&button)) {
            self.follow_held_keys(cx);
        }
        self.finish_keybind_recording(cx);
    }

    /// A finished swipe to the previous or the next place in the window, which some mice of
    /// macOS send for a side button (ADR 0777): a press of that button that has no hold. The
    /// reader of the system does not see it, so the window does its action also while the
    /// system gives the binding.
    fn call_swipe(
        &mut self,
        event: &gpui::NavigationSwipeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let button = mouse_key(gpui::MouseButton::Navigate(event.direction));
        let Some(pressed) = button.and_then(|button| pressed_button(event.modifiers, button))
        else {
            return;
        };
        if let Some(action) = self.keys.recording {
            if action.holds() {
                self.keys.refusal = Some(text::SWIPE_REFUSED.to_owned());
            } else {
                self.record_keys(action, pressed, cx);
                self.finish_keybind_recording(cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.state.read(cx).recording_keybind() {
            cx.stop_propagation();
            return;
        }
        let action = self.state.read(cx).keybinds().action_for(&pressed);
        let Some(action) = action.filter(|action| !action.holds()) else {
            return;
        };
        cx.stop_propagation();
        self.perform_key_action(action, window, cx);
    }

    /// A key went up in the window.
    fn call_key_up(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) {
        if keystroke.key.parse::<Key>().ok() == self.keys.down {
            self.keys.down = None;
            self.follow_held_keys(cx);
        }
        self.finish_keybind_recording(cx);
    }

    /// The calls keep the state of the key and act on a change only, so the window tells
    /// them what holds and keeps no copy that could differ.
    fn set_talking(&mut self, talking: bool, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        self.state
            .update(cx, |state, _| state.window_talking(id, talking));
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    /// The server of the server book that the open join dialog is about.
    pub fn join_target(&self) -> Option<ServerId> {
        match &self.layer {
            Layer::Join(join) => match &join.target {
                join::Target::Saved(server_id) => Some(*server_id),
                join::Target::Member(owner) => Some(owner.entry.server_id),
                join::Target::Preview(_) => None,
            },
            _ => None,
        }
    }

    /// The number of results of join actions that this window has received, for whichever
    /// dialog was open then.
    pub fn join_results(&self) -> u64 {
        self.join_results
    }

    /// The count that the icon of the application and the title of the main window show.
    pub fn badge(&self) -> Option<u64> {
        self.badge
    }

    /// What the window drew last.
    #[cfg(feature = "test-support")]
    pub fn drawn(&self) -> Option<&ShellView> {
        self.drawn.as_ref()
    }

    /// How often the window derived its view from the state.
    #[cfg(feature = "test-support")]
    pub fn derivations(&self) -> usize {
        self.derivations
    }

    /// Derives the view from the state once for the changes since the last drawing, and
    /// does what a change of the view asks of the window.
    /// Takes the state as it is now, as the window does before its next frame. The screen
    /// tool uses it to act on what a fixture shows within one step.
    #[cfg(feature = "test-support")]
    pub fn take_state_fixture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.take_state(window, cx);
    }

    fn take_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "test-support")]
        {
            self.derivations += 1;
        }
        let state = self.state.clone();
        // A share that is being chosen belongs to one call, in both windows.
        self.drop_stale_share_picker(window, cx);
        self.follow_share_picker(window, cx);
        // The call window shows the place of the call, with its chat (ADR 0772).
        let view = if self.detached {
            state.read(cx).call_view()
        } else {
            if let Some((submitted, result)) = state.update(cx, |state, _| state.take_name_result())
            {
                self.name_was_decided(&submitted, result, window, cx);
            }
            state.read(cx).view()
        };
        // A layer whose server is gone, or whose work is done, has nothing to show.
        self.drop_stale_layer(&view, window, cx);
        // A search that ended empties its field.
        let searched = self
            .view
            .as_ref()
            .is_some_and(|view| view.search_text.is_some());
        if searched && view.search_text.is_none() {
            self.type_search("", window, cx);
        }
        self.member_search_scope(&view, window, cx);
        self.view = Some(view.clone());
        self.take_handed_drafts(window, cx);
        self.feed_changed(&view, window, cx);
    }

    /// How often the window was drawn for any cause, how often received pictures asked
    /// for a drawing, and the width of the picture of the watched share that the window
    /// holds.
    #[cfg(feature = "test-support")]
    pub fn draws(&self) -> (usize, usize, Option<u32>) {
        let width = (self.pictures.main.as_ref()).map(|(_, picture)| picture.width());
        (self.draws, self.picture_draws, width)
    }

    /// True when the settings mark the text of the name field as the stored name.
    pub fn name_is_marked_saved(&self) -> bool {
        self.name_saved
    }

    /// True while the dialog that joins a server is open.
    pub fn join_is_open(&self) -> bool {
        matches!(self.layer, Layer::Join(_))
    }

    /// True when the server book shows why the typed address was not accepted.
    pub fn address_was_refused(&self) -> bool {
        self.address_error.is_some()
    }

    /// Puts text into the address field of the server book, as typing does.
    pub fn type_address(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        let address = address.to_owned();
        self.address
            .update(cx, |field, cx| field.set_value(address, window, cx));
    }

    /// The text of the address field of the server book.
    pub fn typed_address(&self, cx: &App) -> String {
        self.address.read(cx).value().to_string()
    }

    /// Moves the keyboard focus into the address field of the server book.
    pub fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_field(&self.address.clone(), window, cx);
    }

    /// Puts text into the name field of the first start and of the settings, as typing
    /// does.
    pub fn type_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        self.name
            .update(cx, |field, cx| field.set_value(name, window, cx));
    }

    /// The sentence under the address field that tells why an address was not accepted.
    pub fn address_error(&self) -> Option<&str> {
        self.address_error.as_deref()
    }

    /// The failure that the join dialog shows for its last action.
    pub fn join_error(&self) -> Option<&str> {
        match &self.layer {
            Layer::Join(join) => join.error.as_deref(),
            _ => None,
        }
    }

    /// The sentence that the join dialog shows after a redemption: the workspaces that it
    /// added (ADR 0115).
    pub fn join_redeemed(&self, cx: &gpui::App) -> Option<String> {
        match &self.layer {
            Layer::Join(join) => join::redeemed_sentence(join, &self.state.read(cx).view()),
            _ => None,
        }
    }

    /// True while the keyboard focus is inside the open layer.
    pub fn layer_holds_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        !matches!(self.layer, Layer::None) && self.active_layer_focus().contains_focused(window, cx)
    }

    /// True while the member list is open.
    pub fn members_are_open(&self) -> bool {
        self.members_open
    }

    /// Puts text into the code field of the join dialog, as typing does.
    pub fn type_code(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        let code = code.to_owned();
        self.code
            .update(cx, |field, cx| field.set_value(code, window, cx));
    }

    /// Asks whether a server is to be removed from this device.
    pub fn ask_to_remove(
        &mut self,
        server_id: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_layer(Layer::ConfirmRemove(server_id), window, cx);
    }

    /// Asks whether this device logs out of a server, as "Log out" in its menu does.
    pub fn ask_to_log_out(
        &mut self,
        server_id: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_layer(Layer::ConfirmLogOut(server_id), window, cx);
    }

    /// Opens a part of the window that a start argument or a tool names.
    pub fn open(&mut self, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        match open {
            Open::Settings => self.open_settings(window, cx),
            Open::ServerMenu => self.open_server_menu(window, cx),
            Open::HeaderMenu => self.open_header_menu(window, cx),
            Open::Members => {
                self.members_open = true;
                cx.notify();
            }
            Open::ServerHoverMenu => {
                let first = self.state.read(cx).view().servers.first().map(|row| row.id);
                if let Some(server_id) = first {
                    self.open_hover_menu(server_id, true, window, cx);
                }
            }
            Open::CallTab(tab) => {
                self.open_call_panel(cx);
                self.show_call_tab(tab, cx);
            }
            Open::InputDevices => {
                self.open_voice_settings(window, cx);
                self.state.update(cx, |state, cx| state.refresh_devices(cx));
                self.device_ui.menu = Some(DeviceKind::Input);
            }
            Open::SharePicker => self.open_share_picker(window, cx),
            Open::ShareMenu => self.open_layer(Layer::ShareMenu, window, cx),
            Open::RecordingDetails => {
                self.recording_details_open = true;
                cx.notify();
            }
            Open::RoomSettings => {
                if matches!(
                    self.view.as_ref().and_then(|view| view.call_room.as_ref()),
                    Some(CallRoom::Channel(_))
                ) {
                    self.open_layer(Layer::RoomSettings, window, cx);
                }
            }
            Open::SearchFilter(kind) => {
                self.open_layer(Layer::SearchFilter(kind), window, cx);
            }
        }
    }

    pub(crate) fn open_layer(&mut self, layer: Layer, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_arranging = false;
        if matches!(layer, Layer::MessageMenu(_)) {
            self.message_menu_placement = Default::default();
            self.message_menu_reacted = None;
        }
        let reaction = match &layer {
            Layer::ReactionPeople(dialog) => {
                self.reaction_menu = None;
                Some(dialog.key.clone())
            }
            Layer::AccountMenu(open)
                if matches!(
                    open.source,
                    Some(account_menus::AccountSource::Reactor { .. })
                ) =>
            {
                self.retain_reaction_menu(window, cx);
                self.reaction_menu
                    .as_ref()
                    .map(|parent| parent.people.key.clone())
            }
            _ => None,
        };
        if reaction.is_none() {
            self.reaction_menu = None;
        }
        let own = cx.entity_id();
        self.state.update(cx, |state, cx| {
            state.watch_reaction_people(own, reaction, cx)
        });
        if matches!(self.layer, Layer::Profile) {
            self.close_profile(window, cx);
        }
        if matches!(self.layer, Layer::QuickSwitcher) {
            self.close_switcher(window, cx);
        }
        self.account_volume = None;
        self.account_menu_placement = Default::default();
        if matches!(self.layer, Layer::None) && self.reaction_menu.is_none() {
            self.return_focus = window.focused(cx).map(|handle| handle.downgrade());
        }
        if let Layer::ThreadMenu(open) = self.layer
            && !matches!(&layer, Layer::ThreadMenu(next) if next.same_target(&open))
        {
            self.state.update(cx, |state, cx| {
                state.end_thread_menu(open.owner, open.root_id, cx)
            });
        }
        if matches!(self.layer, Layer::NewDirect) && !matches!(layer, Layer::NewDirect) {
            self.groups.reset();
            self.state.update(cx, |state, cx| state.close_contacts(cx));
        }
        self.close_hover_menu(cx);
        self.release_share_previews(cx);
        if matches!(self.layer, Layer::Settings) {
            self.store_soundboard_volume(cx);
        }
        if matches!(self.layer, Layer::Settings | Layer::Prejoin(_)) {
            self.state
                .update(cx, |state, cx| state.set_device_checks(false, cx));
            self.device_ui.menu = None;
            prepared::take(&mut self.device_ui.preview, HashMap::new(), cx);
            self.stop_keybind_recording(cx);
        }
        self.release_viewer_picture(cx);
        if matches!(self.layer, Layer::GroupMemberships)
            && !matches!(layer, Layer::GroupMemberships)
        {
            self.memberships.reset();
        }
        if matches!(self.layer, Layer::Forward(_)) {
            self.state
                .update(cx, |state, cx| state.show_forward_threads(None, cx));
        }
        self.layer = layer;
        self.layer_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.abandon_browser_wait(cx);
        self.menu_arranging = false;
        if matches!(self.layer, Layer::GroupMemberships) {
            self.memberships.reset();
        }
        self.account_volume = None;
        if matches!(self.layer, Layer::Profile) {
            self.close_profile(window, cx);
            return;
        }
        if matches!(self.layer, Layer::QuickSwitcher) {
            self.close_switcher(window, cx);
            return;
        }
        if self.close_reaction_menu(window, cx) {
            return;
        }
        let own = cx.entity_id();
        self.state
            .update(cx, |state, cx| state.watch_reaction_people(own, None, cx));
        if let Layer::ThreadMenu(open) = self.layer {
            self.state.update(cx, |state, cx| {
                state.end_thread_menu(open.owner, open.root_id, cx)
            });
        }
        if matches!(self.layer, Layer::Join(_)) {
            // A code is not kept in a field that nobody sees.
            self.code
                .update(cx, |code, cx| code.set_value("", window, cx));
        }
        if matches!(self.layer, Layer::Admin) {
            // A code, a token or a link code that the layer showed is gone with it.
            self.reset_admin_ui(window, cx);
            self.reset_account_ui(window, cx);
            self.state.update(cx, |state, cx| state.close_admin(cx));
        }
        if matches!(self.layer, Layer::NewDirect) {
            self.groups.reset();
            self.state.update(cx, |state, cx| state.close_contacts(cx));
        }
        if matches!(self.layer, Layer::Forward(_)) {
            self.state
                .update(cx, |state, cx| state.show_forward_threads(None, cx));
        }
        if matches!(self.layer, Layer::LinkAll) {
            // The request with its link codes is gone with the layer.
            self.reset_linking_ui(window, cx);
            self.state.update(cx, |state, cx| state.close_link_all(cx));
        }
        self.release_share_previews(cx);
        if matches!(self.layer, Layer::Settings) {
            self.store_soundboard_volume(cx);
        }
        if matches!(self.layer, Layer::Settings | Layer::Prejoin(_)) {
            self.state
                .update(cx, |state, cx| state.set_device_checks(false, cx));
            self.device_ui.menu = None;
            prepared::take(&mut self.device_ui.preview, HashMap::new(), cx);
            self.stop_keybind_recording(cx);
        }
        self.release_viewer_picture(cx);
        self.layer = Layer::None;
        self.return_focus_to_content(window, cx);
        cx.notify();
    }

    /// A control that holds the keyboard focus can leave the window: a button is disabled
    /// while its action runs. The focus then returns to the open layer, so that Escape and
    /// Tab still reach it.
    fn keep_focus_in_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.layer, Layer::None)
            && !self.active_layer_focus().contains_focused(window, cx)
            && !crate::ui::has_focused_menu(window, cx)
        {
            self.active_layer_focus().focus(window, cx);
        }
    }

    /// A control that holds the keyboard focus can leave the window: the button that
    /// joins a call is gone when the call begins. The focus then returns to the window, so
    /// that Tab and the key of push-to-talk still reach it.
    fn keep_focus_in_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.layer, Layer::None) && !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
    }

    fn return_focus_to_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.return_focus.take().and_then(|handle| handle.upgrade()) {
            Some(handle) => handle.focus(window, cx),
            None => self.focus.focus(window, cx),
        }
    }

    pub(crate) fn focus_field(
        &self,
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        field.update(cx, |field, cx| field.focus(window, cx));
    }

    /// A handler for a component that tells no event, such as the close of a menu.
    pub(crate) fn handler(
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let listener = cx.listener(move |this, _: &(), window, cx| run(this, window, cx));
        move |window, cx| listener(&(), window, cx)
    }

    fn active_layer_focus(&self) -> &FocusHandle {
        if matches!(self.layer, Layer::Profile) {
            self.profile.focus.as_ref().unwrap_or(&self.layer_focus)
        } else {
            &self.layer_focus
        }
    }

    pub(crate) fn layer_focus(&self) -> &FocusHandle {
        &self.layer_focus
    }

    pub(crate) fn hover_menu_focus(&self) -> &FocusHandle {
        &self.hover_menu_focus
    }

    /// Opens the menu of a server of the collapsed server book. The keyboard path moves
    /// the focus into the menu; the pointer path leaves the focus where it is.
    pub(crate) fn open_hover_menu(
        &mut self,
        server_id: ServerId,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_menu_close = None;
        let already = self.hover_menu.map(|(open, _)| open) == Some(server_id);
        if !already {
            self.hover_menu_pointer.1 = false;
        }
        let keeps_focus = self.hover_menu.is_some_and(|(_, keyboard)| keyboard);
        if already && (keeps_focus || !by_keyboard) {
            return;
        }
        if by_keyboard {
            self.return_focus = window.focused(cx).map(|handle| handle.downgrade());
            self.hover_menu_focus.focus(window, cx);
        }
        self.hover_menu = Some((server_id, by_keyboard));
        cx.notify();
    }

    /// The pointer entered or left the icon of a server of the collapsed server book. The
    /// pointer opens its menu.
    pub(crate) fn hover_server_icon(
        &mut self,
        server_id: ServerId,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.hover_menu_pointer.0 = Some(server_id);
            if self.hover_menu_pressed != Some(server_id) {
                self.open_hover_menu(server_id, false, window, cx);
            }
        } else {
            if self.hover_menu_pointer.0 == Some(server_id) {
                self.hover_menu_pointer.0 = None;
            }
            if self.hover_menu_pressed == Some(server_id) {
                self.hover_menu_pressed = None;
            }
        }
        self.linger_hover_menu(cx);
    }

    /// The pointer pressed the icon of a server: it selects the server, and the menu of the
    /// icon closes, as the menu of a server in Discord does, until the pointer comes to the
    /// icon again.
    pub(crate) fn press_server_icon(&mut self, server_id: ServerId, cx: &mut Context<Self>) {
        self.hover_menu_pressed = Some(server_id);
        if matches!(self.hover_menu, Some((open, false)) if open == server_id) {
            self.close_hover_menu(cx);
        }
        self.state
            .update(cx, |state, cx| state.select_server(server_id, cx));
    }

    /// The context menu of a server icon of the collapsed server book opens: the hover menu of
    /// the icon closes and stays closed until the pointer leaves the icon and comes back, as
    /// after a press, so that it does not lie over the context menu.
    pub(crate) fn open_server_icon_context(&mut self, server_id: ServerId, cx: &mut Context<Self>) {
        self.hover_menu_pressed = Some(server_id);
        if matches!(self.hover_menu, Some((open, _)) if open == server_id) {
            self.close_hover_menu(cx);
        }
    }

    /// The pointer entered or left the open hover menu.
    pub(crate) fn hover_in_hover_menu(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hover_menu_pointer.1 = hovered;
        self.linger_hover_menu(cx);
    }

    /// A menu that the pointer opened closes a short time after the pointer left both the
    /// icon and the menu, unless it enters one of them again. A menu that the keyboard
    /// opened stays. gpui tells the icon and the menu of one move in either order: the
    /// menu that the pointer enters can hear of it before the icon hears that the pointer
    /// left it.
    fn linger_hover_menu(&mut self, cx: &mut Context<Self>) {
        let (icon, menu) = self.hover_menu_pointer;
        if icon.is_some() || menu {
            self.hover_menu_close = None;
            return;
        }
        if !matches!(self.hover_menu, Some((_, false))) || self.hover_menu_close.is_some() {
            return;
        }
        self.hover_menu_close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_MENU_LINGER).await;
            let _ = this.update(cx, |this, cx| {
                this.hover_menu_close = None;
                if this.hover_menu_pointer == (None, false) {
                    this.hover_menu = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn close_hover_menu(&mut self, cx: &mut Context<Self>) {
        self.hover_menu_close = None;
        self.hover_menu_pointer.1 = false;
        if self.hover_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Closes a menu that holds the keyboard focus and returns the focus.
    pub(crate) fn dismiss_hover_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let by_keyboard = matches!(self.hover_menu, Some((_, true)));
        self.close_hover_menu(cx);
        if by_keyboard {
            self.return_focus_to_content(window, cx);
        }
    }

    pub(crate) fn toggle_server_book(&mut self, narrow: bool, cx: &mut Context<Self>) {
        self.close_hover_menu(cx);
        // The icons go: no leave of the pressed one is told.
        self.hover_menu_pressed = None;
        if narrow {
            self.expanded_while_narrow = !self.expanded_while_narrow;
            cx.notify();
            return;
        }
        let collapsed = !self.state.read(cx).settings().server_book_collapsed;
        self.state.update(cx, |state, cx| {
            state.set_server_book_collapsed(collapsed, cx)
        });
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The width of the window in design pixels at the present interface scale.
fn logical_width(window: &Window) -> f32 {
    let rem = window.rem_size();
    window.viewport_size().width / rem * theme::REM_AT_100
}

/// The rows of a list that lays out only the rows in view changed: rows are added or
/// removed at its end, and every row is measured again, with the place of the list kept.
pub(crate) fn changed_rows(list: &gpui::ListState, count: usize) {
    let before = list.item_count();
    if count > before {
        list.splice(before..before, count - before);
    } else if count < before {
        list.splice(count..before, 0);
    }
    list.remeasure_items(0..count);
}

/// The height of the window in pixels of the design.
fn logical_height(window: &Window) -> f32 {
    let rem = window.rem_size();
    window.viewport_size().height / rem * theme::REM_AT_100
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "test-support")]
        {
            self.draws += 1;
            crate::panics::test_support::reached(crate::panics::test_support::Handler::Render);
        }
        self.message_pictures.drawing_starts();
        self.message_pictures
            .playback
            .set_covered(self.layer.covers_content());
        self.notice_list.frame_starts();
        if std::mem::take(&mut self.view_stale) {
            self.take_state(window, cx);
        }
        self.derived_since_drawing = false;
        self.drop_hidden_account_menu(window, cx);
        self.selection_context();
        self.text_selection
            .focus(if matches!(self.layer, Layer::None) {
                self.focus.clone()
            } else {
                self.layer_focus.clone()
            });
        if self.detached {
            let detached = self.render_detached(window, cx);
            return crate::selectable::SelectableText::new(
                div()
                    .relative()
                    .size_full()
                    .child(detached)
                    .children(self.render_copied_confirmation(cx))
                    .children(self.render_message_link_refusal(cx)),
                self.text_selection.clone(),
            )
            .into_any_element();
        }
        let settings = self.state.read(cx).settings();
        let view: ShellView = match &self.view {
            Some(view) => view.clone(),
            None => {
                let view = self.state.read(cx).view();
                self.view = Some(view.clone());
                view
            }
        };
        self.selection_context();
        #[cfg(feature = "test-support")]
        {
            self.drawn = Some(view.clone());
        }
        window.set_rem_size(theme::rem_size(settings.scale_percent));
        // The icon of the application and the title count the messages for the person on
        // every server (ADR 0741).
        let for_person = view
            .servers
            .iter()
            .map(|row| row.for_person)
            .fold(0, u64::saturating_add);
        if self.badge != Some(for_person) {
            self.badge = Some(for_person);
            window.set_window_title(&crate::app_badge::title(for_person));
            crate::app_badge::show(for_person, window);
        }
        #[cfg(windows)]
        if !self.detached {
            crate::taskbar::show_buttons(window, &view);
        }
        if !self.detached {
            let shown = self.shows_call_devices(cx);
            if self.state.read(cx).call_devices_shown() != shown {
                self.state
                    .update(cx, |state, _| state.set_call_devices_shown(shown));
            }
        }
        self.refresh_picture_owner(cx);
        self.sync_camera_visibility(cx);
        // The frame sets this again when it draws the list of messages.
        self.feed.drawn = false;
        let theme = theme(cx);
        let narrow = logical_width(window) < theme.metrics.narrow_below;
        if !narrow {
            self.expanded_while_narrow = false;
        }
        let collapsed = if narrow {
            !self.expanded_while_narrow
        } else {
            settings.server_book_collapsed
        };
        if !matches!(self.layer, Layer::None) {
            cx.defer_in(window, |this, window, cx| {
                this.keep_focus_in_layer(window, cx)
            });
        } else if !self.focus.contains_focused(window, cx) {
            cx.defer_in(window, |this, window, cx| {
                this.keep_focus_in_window(window, cx)
            });
        }
        self.window_width = logical_width(window);
        self.book_collapsed = collapsed;
        self.rail_width = if collapsed {
            theme.metrics.rail_collapsed_width
        } else {
            self.panel_width(
                junto_client_core::settings::Panel::ServerBook,
                theme.metrics.rail_width,
                cx,
            )
        };
        let channels_width = self.panel_width(
            junto_client_core::settings::Panel::Channels,
            theme.metrics.channel_column_width,
            cx,
        );
        let frame = title_bar::draws_frame(window, true, cx);
        // A layer covers the columns and not the strip of the window buttons, which stay
        // usable while a dialog is open.
        let body = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_rail(&view, collapsed, narrow, window, cx))
            .child(self.render_channel_column(&view, window, cx))
            .child(self.render_main(&view, narrow, window, cx))
            // The edges of the two columns lie over them, after them (ADR 0703).
            .when(!collapsed, |body| {
                body.child(self.panel_edge(
                    junto_client_core::settings::Panel::ServerBook,
                    edges::Side::Right,
                    self.rail_width,
                    theme.metrics.rail_width,
                    window,
                    cx,
                ))
            })
            .child(self.panel_edge(
                junto_client_core::settings::Panel::Channels,
                edges::Side::Right,
                self.rail_width + channels_width,
                theme.metrics.channel_column_width,
                window,
                cx,
            ))
            .children(self.edge_drag_tracking(cx))
            .when(!matches!(self.layer, Layer::None), |body| {
                body.child(crate::selectable::SelectableText::cover(
                    self.render_layer(&view, window, cx),
                    self.text_selection.clone(),
                ))
            });
        // The cut of a chosen picture lies over the layer that chose the picture.
        let picture_crop = self.state.read(cx).picture_crop();
        if picture_crop.is_none() {
            self.picture_zoom = None;
            self.picture_drag = None;
        }
        let body = match picture_crop {
            Some(crop) => body.child(self.render_picture_crop(crop, window, cx)),
            None => body,
        };
        let shell = div()
            .id("shell")
            .key_context("Shell")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(Hsla::from(theme.colors.travertine))
            .typeface(theme.types.body, &theme)
            .font_features(tabular_numerals())
            .ink(theme.colors.ink)
            .map(|shell| Self::presses_and_escape(shell, cx))
            .children(press_end_hook())
            .child(mouse_buttons(cx.entity().downgrade()))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.modifiers_changed(event.modifiers, cx);
            }))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.call_key_down(&event.keystroke, window, cx);
            }))
            .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, cx| {
                this.call_key_up(&event.keystroke, cx);
            }))
            .when(frame, |shell| {
                shell.child(self.render_title_strip(text::APP_NAME.into(), window, cx))
            })
            .child(body)
            .children(self.render_panic_notice(cx))
            .children(self.render_message_link_refusal(cx))
            .when(frame, |shell| {
                shell.children(title_bar::resize_bands(window, cx))
            })
            // An invitation into a call is drawn over everything else, also over a dialog,
            // so that the person sees it whatever the window shows (ADR 0739).
            .children(self.render_invitation_cards(
                &view,
                theme.metrics.header_height + 8.0,
                self.rail_width + channels_width,
                window,
                cx,
            ))
            .children(self.render_copied_confirmation(cx));
        crate::selectable::SelectableText::new(shell, self.text_selection.clone())
            .into_any_element()
    }
}

impl Shell {
    /// What both windows do after every click and at Escape.
    pub(crate) fn presses_and_escape<E: InteractiveElement>(
        element: E,
        cx: &mut Context<Self>,
    ) -> E {
        element
            .on_action(
                cx.listener(|this, target: &crate::ui::OpenProfile, window, cx| {
                    this.show_profile(*target, window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_action(cx.listener(|this, _: &crate::menus::ZoomIn, window, cx| {
                this.perform_key_action(junto_client_core::keybinds::KeyAction::ZoomIn, window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::menus::ZoomOut, window, cx| {
                this.perform_key_action(
                    junto_client_core::keybinds::KeyAction::ZoomOut,
                    window,
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &crate::menus::ResetZoom, window, cx| {
                    this.perform_key_action(
                        junto_client_core::keybinds::KeyAction::ResetZoom,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(
                cx.listener(|_, _: &crate::menus::Minimize, window, _| window.minimize_window()),
            )
            .on_action(
                cx.listener(|_, _: &crate::menus::ZoomWindow, window, _| window.zoom_window()),
            )
            .on_action(
                cx.listener(|_, _: &crate::menus::FullScreen, window, _| {
                    window.toggle_fullscreen()
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::app::CloseWindow, window, cx| {
                    this.close_window(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, action: &crate::ui::CopyToClipboard, _, cx| {
                    this.copy_text(action.text.clone(), cx);
                }),
            )
            .on_action(
                cx.listener(|this, action: &crate::ui::OpenLink, window, cx| {
                    if let Some(link) = junto_client_core::links::parse(action.link.as_str()) {
                        this.open_app_link(link, window, cx);
                    } else {
                        crate::opening::open_link(&action.link, cx);
                    }
                }),
            )
            .on_action(cx.listener(
                |this, action: &account_menus::OpenAccountMenu, window, cx| {
                    this.open_account_menu(action.clone(), window, cx);
                },
            ))
            // After every click: a press that closed the menu of the server is over. A press
            // ends without a release in the window when the system took it, for example a
            // press on the title bar of Windows that moves the window; the next press ends it
            // too, before a menu closes at that press.
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.presses_over()))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, _| this.presses_over()),
            )
            // Escape closes the details of a recording, which are not a layer of the window.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.recording_details_open {
                    this.recording_details_open = false;
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn presses_over(&mut self) {
        self.server_menu_closed_by_press = false;
        self.device_ui.closed_by_press = None;
        self.share_menu_closed_by_press = false;
        self.recording_details_closed_by_press = false;
        self.filter_closed_by_press = false;
        self.recording_files_closed_by_press = false;
        self.record_language_closed_by_press = false;
        self.join_menu_closed_by_press = false;
        self.room_settings_closed_by_press = false;
        self.own_menu_closed_by_press = false;
    }

    fn drop_stale_layer(&mut self, view: &ShellView, window: &mut Window, cx: &mut Context<Self>) {
        let gone = |server_id: &ServerId| !view.servers.iter().any(|row| row.id == *server_id);
        let stale = match &self.layer {
            Layer::ConfirmRemove(server_id)
            | Layer::ConfirmForget(server_id)
            | Layer::ConfirmLogOut(server_id) => gone(server_id),
            Layer::ServerMenu(server_id, _) => gone(server_id),
            // The export of a conversation that the server no longer shows is not asked for.
            Layer::ConfirmExport(server_id, conversation_id) => {
                gone(server_id)
                    || view
                        .selected
                        .as_ref()
                        .is_none_or(|server| server.id != *server_id)
                    || view.lists().is_none_or(|lists| {
                        !lists.directs.iter().any(|row| row.id == *conversation_id)
                    })
            }
            Layer::Forward(dialog) => !dialog.is_current(self.state.read(cx)),
            Layer::ReactionPeople(dialog) => !self
                .state
                .read(cx)
                .reaction_people_owner_matches(&dialog.key),
            Layer::ComposerMenu(open) => !self.composer_menu_current(*open, view, cx),
            Layer::Join(join) => join.is_stale(view, self.state.read(cx).client()),
            // The observer of the state closes the dialog of a share by its call and seat.
            Layer::SharePicker(_) | Layer::AddServer(_) => false,
            // The person left the voice channel, or the channel is no longer shown.
            Layer::PersonMenu(open) => view.person_menu(open.channel_id, open.account_id).is_none(),
            // The message is no longer among the shown ones.
            Layer::MessageMenu(feed::MessageMenuOpen { message_id, .. })
            | Layer::ConfirmDelete(message_id)
            | Layer::Emoji(EmojiTarget::React(message_id)) => {
                let held = |feed: Option<&crate::state::feed::Feed>| {
                    feed.is_some_and(|feed| {
                        feed.rows.iter().any(|row| {
                            matches!(row, crate::state::feed::FeedRow::Message(row)
                                if row.message.id == *message_id)
                        })
                    })
                };
                let thread = view
                    .workspace()
                    .and_then(|workspace| workspace.thread.as_ref());
                !held(view.lists().and_then(|lists| lists.feed.as_ref()))
                    && !held(thread.and_then(|thread| thread.feed.as_ref()))
                    && thread.is_none_or(|thread| thread.root_id != *message_id)
            }
            // The main area shows no channel and no conversation.
            Layer::Emoji(EmojiTarget::Compose(pen)) if pen.pane() == Pane::Main => {
                view.shown().place().is_none() || (pen.edits() && self.pen(*pen).editing.is_none())
            }
            // The thread of the side panel was closed.
            Layer::Emoji(EmojiTarget::Compose(pen)) => {
                view.workspace()
                    .is_none_or(|workspace| workspace.thread.is_none())
                    || (pen.edits() && self.pen(*pen).editing.is_none())
            }
            // The thread was closed, or the server made the channel.
            Layer::Fork(dialog) => {
                view.workspace()
                    .is_none_or(|workspace| workspace.thread.is_none())
                    || Self::fork_is_done(dialog, view)
            }
            Layer::NoticeMenu(server_id, notice_id) => {
                view.selected
                    .as_ref()
                    .is_none_or(|server| server.id != *server_id)
                    || view
                        .lists()
                        .and_then(|lists| lists.notices.as_ref())
                        .is_none_or(|panel| !panel.rows.iter().any(|row| row.id == *notice_id))
            }
            // The channel or the conversation of the menu is no longer listed.
            Layer::ChannelMenu(channel_id) => view.workspace().is_none_or(|workspace| {
                !workspace
                    .sections
                    .iter()
                    .flat_map(|section| &section.rows)
                    .any(|row| row.id == *channel_id)
            }),
            Layer::DirectMenu(conversation_id) => view
                .lists()
                .is_none_or(|lists| !lists.directs.iter().any(|row| row.id == *conversation_id)),
            // The group, the server or the workspace of the menu is no longer listed.
            Layer::GroupMenu(group) | Layer::RenameGroup(group) => {
                !view.groups.iter().any(|row| row.id == *group)
            }
            Layer::WorkspaceMenu(server_id, workspace_id, _) => !view.servers.iter().any(|row| {
                row.id == *server_id && row.workspaces.iter().any(|held| held.id == *workspace_id)
            }),
            Layer::GroupChoice(server_id) => !view.servers.iter().any(|row| row.id == *server_id),
            // The scope of the dialog is gone.
            Layer::Notify => view.notify.is_none(),
            Layer::SearchFilter(_) => view.lists().is_none_or(|lists| {
                lists.search.is_none()
                    && lists
                        .workspace
                        .as_ref()
                        .is_none_or(|workspace| workspace.search.is_none())
            }),
            // The card of the recording is no longer among the shown rows.
            Layer::ConfirmRemoveRecording(server_id, recording_id) => {
                !view.may_remove_recording(*server_id, *recording_id)
            }
            Layer::RecordingFiles(recording_id) => !view
                .lists()
                .and_then(|lists| lists.feed.as_ref())
                .is_some_and(|feed| {
                    feed.rows.iter().any(|row| {
                        matches!(row, crate::state::feed::FeedRow::Recording(row)
                                if row.card.recording_id == *recording_id)
                    })
                }),
            // The server shows no content any more, or the channel of the open
            // settings is gone.
            Layer::VoiceStatus(_) => self.voice_status_editor_stale(cx),
            Layer::Admin => self.state.read(cx).admin_view().is_none(),
            // The server left the server book, or it shows no account or another one.
            // The languages belong to the button that records, which a call of this
            // device without a recording shows to a person who may record.
            Layer::RecordLanguage => !self.records_now(view),
            // The place of the join is gone, or the account of its server changed.
            Layer::JoinMenu(check) => !check.current(self.state.read(cx)),
            // The window belongs to the room of the call of this device, and the device
            // has left it or is in a call without a room.
            Layer::RoomSettings => !matches!(view.call_room, Some(CallRoom::Channel(_))),
            // The menus of the row of own controls belong to the call of this device.
            Layer::ViewMenu | Layer::OwnControlsMore | Layer::ShareSound => view.call.is_none(),
            // The panel goes with the soundboard of the call: without "use soundboard" the
            // button is greyed and opens none. It belongs to the call of this device that it
            // was opened in.
            Layer::Soundboard => {
                view.call
                    .as_ref()
                    .is_none_or(|strip| strip.soundboard.is_none())
                    || view.controls.seat != self.soundboard.seat
            }
            // The menu lists the shares of this device, and every share has ended.
            Layer::ShareMenu => view
                .call
                .as_ref()
                .is_none_or(|strip| strip.own_shares.is_empty()),
            Layer::Profile => self.state.read(cx).profile_view(cx.entity_id()).is_none(),
            Layer::Presence(owner) | Layer::StatusText(owner) => {
                self.state
                    .read(cx)
                    .presence_server(owner.entry.server_id)
                    .map(crate::state::presence::ServerPresence::owner)
                    != Some(*owner)
            }
            Layer::NewDirect => {
                self.state.read(cx).contacts_view().is_none()
                    || self
                        .groups
                        .mode
                        .is_some_and(|mode| !self.group_current(mode, cx))
            }
            Layer::GroupMemberships => !self.group_memberships_current(cx),
            Layer::Picture(viewer) => viewer.is_stale(view, self.state.read(cx)),
            Layer::FileLink(target) => target.is_stale(self.state.read(cx)),
            Layer::ThreadMenu(open) => open.is_stale(view, self.state.read(cx)),
            Layer::AccountMenu(open) | Layer::CallMoveMenu(open) => {
                !open.source_is_present(view, self.state.read(cx))
                    || !self.account_source_visible(open, view, cx)
                    || (matches!(&self.layer, Layer::CallMoveMenu(_))
                        && Self::call_participant_menu(open, view)
                            .is_none_or(|menu| menu.destinations.is_empty()))
                    || self
                        .state
                        .read(cx)
                        .server(open.owner.entry.server_id)
                        .is_none_or(|server| server.owner() != Some(open.owner))
            }
            Layer::Prejoin(prejoin) => {
                !prejoin.current(self.state.read(cx)) || !self.state.read(cx).device_checks_open()
            }
            Layer::None
            | Layer::Welcome
            | Layer::Settings
            | Layer::ReleaseNotes(_)
            | Layer::LinkAll
            | Layer::QuickSwitcher => false,
        };
        if stale {
            self.close_layer(window, cx);
        }
    }

    fn render_layer(
        &mut self,
        view: &ShellView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if matches!(self.layer, Layer::Profile) {
            let parent = self.profile.previous.take().map(|parent| {
                self.layer = parent;
                let shown = self.render_layer(view, window, cx);
                self.profile.previous = Some(std::mem::replace(&mut self.layer, Layer::Profile));
                shown
            });
            return gpui::div()
                .absolute()
                .inset_0()
                .children(parent)
                .child(self.render_profile(cx))
                .into_any_element();
        }
        if matches!(self.layer, Layer::AccountMenu(_)) && self.reaction_menu.is_some() {
            return div()
                .absolute()
                .inset_0()
                .children(self.render_reaction_menu_parent(window, cx))
                .child(self.render_account_menu(window, cx))
                .into_any_element();
        }
        match &self.layer {
            // The menu of a person is drawn at the row of the person.
            Layer::None
            | Layer::PersonMenu(_)
            | Layer::ThreadMenu(_)
            | Layer::MessageMenu(_)
            | Layer::NoticeMenu(..)
            | Layer::ComposerMenu(_)
            | Layer::ChannelMenu(_)
            | Layer::GroupMenu(_)
            | Layer::WorkspaceMenu(_, _, MenuAt::Row)
            | Layer::DirectMenu(_)
            | Layer::SearchFilter(_)
            | Layer::RecordingFiles(_)
            | Layer::RecordLanguage
            | Layer::JoinMenu(_)
            | Layer::RoomSettings
            | Layer::ViewMenu
            | Layer::OwnControlsMore
            | Layer::Soundboard
            | Layer::ShareSound
            | Layer::ShareMenu => div().into_any_element(),
            Layer::ConfirmRemoveRecording(server_id, recording_id) => {
                self.render_confirm_remove_recording(*server_id, *recording_id, cx)
            }
            Layer::Notify => self.render_notify_dialog(view, cx),
            Layer::Forward(_) => self.render_forward_dialog(window, cx),
            Layer::ReactionPeople(_) => self.render_reaction_people(window, cx),
            Layer::ConfirmDelete(message_id) => self.render_confirm_delete(*message_id, window, cx),
            Layer::ConfirmExport(server_id, conversation_id) => {
                self.render_confirm_export(*server_id, *conversation_id, cx)
            }
            Layer::Emoji(_) => self.render_emoji_picker(window, cx),
            Layer::Fork(_) => self.render_fork_dialog(view, window, cx),
            Layer::Welcome => self.render_welcome(window, cx).into_any_element(),
            Layer::Settings => self.render_settings(window, cx).into_any_element(),
            Layer::ReleaseNotes(_) => self.render_release_notes(cx),
            Layer::Prejoin(prejoin) => self.render_prejoin(**prejoin, cx),
            Layer::Join(_) => self.render_join(view, window, cx).into_any_element(),
            Layer::AddServer(add) => {
                let add = add.clone();
                self.render_add_window(&add, window, cx)
            }
            Layer::ServerMenu(server_id, MenuAt::Header) => {
                self.render_header_menu(Some(*server_id), None, cx)
            }
            Layer::WorkspaceMenu(server_id, workspace_id, MenuAt::Header) => {
                self.render_header_menu(Some(*server_id), Some(*workspace_id), cx)
            }
            Layer::ServerMenu(_, MenuAt::Row) => div().into_any_element(),
            Layer::GroupChoice(server_id) => self.render_server_group_choice(*server_id, view, cx),
            Layer::RenameGroup(group) => self.render_rename_group(*group, view, window, cx),
            Layer::VoiceStatus(_) => self.render_voice_status(cx),
            Layer::ConfirmRemove(server_id) => self
                .render_confirm_remove(*server_id, view, window, cx)
                .into_any_element(),
            Layer::ConfirmForget(server_id) => self
                .render_confirm_forget(*server_id, view, window, cx)
                .into_any_element(),
            Layer::ConfirmLogOut(server_id) => self
                .render_confirm_log_out(*server_id, view, cx)
                .into_any_element(),
            Layer::SharePicker(_) => self.render_share_picker(window, cx),
            Layer::Admin => self.render_admin(window, cx),
            Layer::LinkAll => self.render_link_all(window, cx),
            Layer::Profile => self.render_profile(cx),
            Layer::Presence(owner) => self.render_presence(*owner, cx),
            Layer::StatusText(_) => self.render_status_text(cx),
            Layer::QuickSwitcher => self.render_switcher(window, cx),
            Layer::NewDirect => self.render_new_direct(window, cx),
            Layer::GroupMemberships => self.render_group_memberships(cx),
            Layer::Picture(_) => self.render_picture_viewer(window, cx),
            Layer::FileLink(_) => self.render_linked_file(window, cx),
            Layer::AccountMenu(_) => self.render_account_menu(window, cx),
            Layer::CallMoveMenu(_) => self.render_call_move_menu(view, window, cx),
        }
    }
}

/// A measure in design pixels that differs between systems: the height of the strip at the
/// top of the server book where macOS draws the window controls. On the other systems the
/// title bar is above the content: the system's, or the strip of `title_bar`.
pub(crate) fn window_controls_height(cx: &App) -> f32 {
    if cfg!(target_os = "macos") {
        theme(cx).metrics.window_controls_height
    } else {
        10.0
    }
}

/// The key of a call that a key press in a window gives: its modifiers and its key, when the
/// key is one that a key of a call can use.
fn pressed_combo(keystroke: &gpui::Keystroke) -> Option<KeyCombo> {
    let modifiers = keystroke.modifiers;
    let mut keys: Vec<Key> = [
        (modifiers.control, Key::Control),
        (modifiers.alt, Key::Alt),
        (modifiers.shift, Key::Shift),
        (modifiers.platform, Key::Meta),
    ]
    .into_iter()
    .filter_map(|(held, key)| held.then_some(key))
    .collect();
    let key: Key = keystroke.key.parse().ok()?;
    if !key.is_modifier() {
        keys.push(key);
    }
    KeyCombo::new(keys).ok()
}

/// The key of a button of the mouse that a binding can use: the middle and the side buttons.
fn mouse_key(button: gpui::MouseButton) -> Option<Key> {
    use junto_client_core::global_keys::MouseButton;
    match button {
        gpui::MouseButton::Middle => Some(Key::Mouse(MouseButton::Middle)),
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Back) => {
            Some(Key::Mouse(MouseButton::Back))
        }
        gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward) => {
            Some(Key::Mouse(MouseButton::Forward))
        }
        gpui::MouseButton::Left | gpui::MouseButton::Right => None,
    }
}

/// The keys of a press of a button of the mouse: the modifiers that are held and the button.
fn pressed_button(modifiers: Modifiers, button: Key) -> Option<KeyCombo> {
    let keys = [
        (modifiers.control, Key::Control),
        (modifiers.alt, Key::Alt),
        (modifiers.shift, Key::Shift),
        (modifiers.platform, Key::Meta),
    ]
    .into_iter()
    .filter_map(|(held, key)| held.then_some(key))
    .chain([button]);
    KeyCombo::new(keys).ok()
}

/// A listener of the window for every press and release of a button of the mouse and every
/// swipe to the previous or the next place, before the element under the pointer, also on a
/// layer that covers the shell (ADR 0777).
pub(super) fn mouse_buttons(shell: gpui::WeakEntity<Shell>) -> gpui::AnyElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let down = shell.clone();
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                if phase == gpui::DispatchPhase::Capture
                    && let Some(shell) = down.upgrade()
                {
                    shell.update(cx, |this, cx| this.call_button_down(event, window, cx));
                }
            });
            let up = shell.clone();
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture
                    && let Some(shell) = up.upgrade()
                {
                    shell.update(cx, |this, cx| this.call_button_up(event, cx));
                }
            });
            let swiped = shell.clone();
            window.on_mouse_event(
                move |event: &gpui::NavigationSwipeEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && let Some(shell) = swiped.upgrade()
                    {
                        shell.update(cx, |this, cx| this.call_swipe(event, window, cx));
                    }
                },
            );
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

/// For the panic tests (ADR 0757): a listener of the window for the end of every press of the
/// left button in the window, also on an element that covers the shell, such as the cover of a
/// layer.
fn press_end_hook() -> Option<gpui::AnyElement> {
    #[cfg(feature = "test-support")]
    {
        Some(
            gpui::canvas(
                |_, _, _| (),
                |_, (), window, _| {
                    window.on_mouse_event(|event: &gpui::MouseUpEvent, phase, _, _| {
                        if phase == gpui::DispatchPhase::Bubble
                            && event.button == gpui::MouseButton::Left
                        {
                            crate::panics::test_support::reached(
                                crate::panics::test_support::Handler::PressEnd,
                            );
                        }
                    });
                },
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }
    #[cfg(not(feature = "test-support"))]
    None
}

#[cfg(test)]
mod layer_tests {
    use super::Layer;
    use junto_client_core::protocol::ids::{ChannelId, ServerId};

    /// A menu or a list at a control leaves the pictures of the list in view; a dialog and
    /// the viewer cover them.
    #[test]
    fn only_a_layer_that_covers_the_content_stops_the_pictures() {
        let server = ServerId::generate();
        for menu in [
            Layer::None,
            Layer::ServerMenu(server, super::MenuAt::Row),
            Layer::ShareMenu,
            Layer::GroupChoice(server),
            Layer::ChannelMenu(ChannelId::generate()),
            Layer::RecordLanguage,
        ] {
            assert!(!menu.covers_content());
        }
        for dialog in [
            Layer::Settings,
            Layer::ConfirmRemove(server),
            Layer::Notify,
            Layer::QuickSwitcher,
        ] {
            assert!(dialog.covers_content());
        }
    }
}
