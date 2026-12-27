//! The catalog of the interface text (ADR 0703). The interface language is English; a
//! second language is a second catalog. No other module holds text that a person reads.
//!
//! The text of a failure names what happened and what the person can do. It holds no text
//! of a server, except the quoted sentence of a refusal with a code that this build does
//! not know (ADR 0712).

use junto_client_core::api::{TransportErrorKind, code_name};
use junto_client_core::flow::FlowError;
use junto_client_core::flow::access::Notice;
use junto_client_core::protocol::WorkspacePermission;
use junto_client_core::protocol::account::Departure;
use junto_client_core::protocol::call::{BlockReason, LeaveReason, ShareAudio};
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::version::Incompatibility;
use junto_client_core::voice::{ShareResolution, ShareStartSound};
use junto_media::calls::{EndReason, MicrophoneClosed, Unused};
use junto_media::permission::MicrophoneAccess;
use junto_media::share::{CaptureError, ShareKind};

use crate::state::view::{CallNotice, RecordingFault, RecordingProblem, ShareCard, SoundWarning};

pub mod account;
pub mod add;
pub mod admin;
pub mod book;
pub mod call_pin;
pub mod conversations;
pub mod device_checks;
pub mod followed;
pub mod menus;
pub mod people;
pub mod permissions;
pub mod presence;
pub mod profile;
pub mod search;
pub mod soundboard;
pub mod switcher;
pub mod transcripts;
pub mod tray;
pub mod voice_status;

pub const APP_NAME: &str = "Junto";
pub const CLOCK_FORMAT: &str = "Time format";
pub const CLOCK_FORMAT_OPTIONS: [&str; 3] = ["System", "12-hour", "24-hour"];
pub const INVITE_PEOPLE: &str = "Invite people";
pub const QUIT: &str = "Quit Junto";
/// The buttons of a window whose title bar the application draws.
pub const WINDOW_MINIMIZE: &str = "Minimize";
pub const WINDOW_MAXIMIZE: &str = "Maximize";
pub const WINDOW_RESTORE: &str = "Restore";
pub const WINDOW_CLOSE: &str = "Close";
pub const START_AT_LOGIN: &str = "Start Junto at login";
pub const START_AT_LOGIN_HELP: &str = "Open Junto when you log in to your computer.";
/// The switch of start at login of a profile: the normal profile, or another one by its name.
pub fn start_at_login(profile: Option<&str>) -> String {
    match profile {
        None => START_AT_LOGIN.to_owned(),
        Some(name) => format!("Start Junto at login with the profile {name}"),
    }
}
pub const LOGIN_SYSTEM_VERSION: &str = "Start at login needs macOS 13 or later.";
pub const LOGIN_NOT_INSTALLED: &str = "Install Junto to choose whether it starts at login.";
pub const LOGIN_CHECKING: &str = "Checking the login setting…";
pub const LOGIN_NOT_CHANGED: &str = "The system did not apply the requested login setting.";
pub const LOGIN_FAILED: &str = "The login setting could not be read or changed.";
pub const LOGIN_APPROVAL: &str = "Allow Junto in Login Items to finish enabling start at login.";
pub const LOGIN_OPEN_SETTINGS: &str = "Open Login Items";
pub const KEEP_RUNNING_AFTER_CLOSE: &str = "Keep Junto running after closing the window";
pub const KEEP_RUNNING_AFTER_CLOSE_HELP: &str = "Messages, notifications and calls continue. Open Junto from its app icon or tray. Use Quit to exit.";

// The server book.
pub const SERVER_BOOK: &str = "Server book";
pub const COLLAPSE_SERVER_BOOK: &str = "Collapse the server book to icons";
pub const EXPAND_SERVER_BOOK: &str = "Expand the server book";

/// The name of the image of the logo of a server (ADR 0101). The name is text of the
/// server.
pub fn logo_of(server: &str) -> String {
    format!("Logo of {server}")
}

pub const ADDRESS_ASKING: &str = "Asking the server…";
pub const WORKSPACES: &str = "Workspaces";
pub const NO_WORKSPACES: &str = "No workspace is visible to your account.";
pub const NO_WORKSPACE_MEMBERS: &str =
    "No workspace is visible to your account, so there is no member list.";
pub const SHOW_SERVER: &str = "Show this server";

// The state of a server, as the line under its name.
pub const STATUS_CONNECTING: &str = "connecting…";
pub const STATUS_RECONNECTING: &str = "reconnecting…";
pub const STATUS_WAITING_FOR_APPROVAL: &str = "waiting for approval";
pub const STATUS_WAITING_FOR_LINK: &str = "waiting for a device link";
pub const STATUS_NOT_JOINED: &str = "not joined";
pub const STATUS_REMOVED: &str = "removed from the server";
pub const STATUS_REQUEST_DENIED: &str = "request denied";
pub const STATUS_REQUEST_EXPIRED: &str = "request expired";
pub const STATUS_LINK_EXPIRED: &str = "link expired";
pub const STATUS_KEY_MISSING: &str = "device key missing";
pub const STATUS_BANNED: &str = "banned";
pub const STATUS_INACTIVE: &str = "you left this server";
pub const STATUS_DELETED: &str = "account deleted";
pub const STATUS_UNREACHABLE: &str = "cannot be reached";
pub const STATUS_NEEDS_UPDATE: &str = "needs a newer Junto";
pub const STATUS_TOO_OLD: &str = "server is too old";
pub const STATUS_INCOMPATIBLE: &str = "not compatible";
pub const STATUS_OTHER_SERVER: &str = "another server answers";
pub const STATUS_LOGGED_OUT: &str = "not logged in";
pub const STATUS_LOGGED_OUT_BY_PERSON: &str = "logged out";
pub const STATUS_RECOVERY: &str = "recovery notice";

// The channel column.
pub const TEXT_CHANNELS: &str = "Text channels";
pub const VOICE_CHANNELS: &str = "Voice channels";
pub const SERVER_MENU: &str = "Server menu";
pub const LOCKED: &str = "locked";
pub const LOCKED_MARK: &str = "Locked";
pub const IN_USE: &str = "in use";
pub const FULL: &str = "full";
pub const RECORDING_MARK: &str = "REC";
pub const RECORDING_RUNS: &str = "This call is being recorded";
pub const NO_CHANNELS: &str = "No channel is visible to your account.";
pub const YOU: &str = "you";
pub const UNKNOWN_PERSON: &str = "Unknown person";

/// The statement in place of the composer of a direct conversation with an account that
/// left the server or was deleted (ADR 0121).
pub const fn departed_conversation(departure: Departure) -> &'static str {
    match departure {
        Departure::Inactive => {
            "This account left the server. The conversation stays readable; nobody can write \
             in it."
        }
        Departure::Deleted => {
            "This account was deleted. The conversation stays readable; nobody can write in it."
        }
    }
}

/// The name of an account that left the server or was deleted, with its mark (ADR 0121).
pub fn departed_name(name: &str, departure: Departure) -> String {
    match departure {
        Departure::Inactive => format!("{name} (inactive)"),
        Departure::Deleted => format!("{name} (deleted account)"),
    }
}

/// The most characters of a name or a label of a server that the window shows: the
/// longest name of a file that a server accepts.
pub const LONGEST_LABEL: usize = 200;

/// A name or a label that a server states, as the window shows it: the name of an
/// account, a member, a role and a file. A server is not trusted (ADR 0714): control
/// characters and line breaks, and the characters that change the direction of the text
/// after them (embeddings, overrides and isolates), are left out, and the text is cut at
/// [`LONGEST_LABEL`] characters. Right-to-left letters stay.
pub fn label(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_control() && !changes_direction(*character))
        .take(LONGEST_LABEL)
        .collect()
}

/// The characters of Unicode that change the direction of the text that follows them.
fn changes_direction(character: char) -> bool {
    matches!(
        character,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

pub const MICROPHONE_CLOSED: &str = "Muted";
pub const MICROPHONE_OPEN: &str = "Microphone on";
pub const SPEAKING: &str = "Speaking";
pub const SHARING_SCREEN: &str = "Sharing a screen";
pub const HAND_RAISED: &str = "Hand raised";
pub const SOUND_OFF: &str = "Sound off";

pub fn microphone_held(reason: BlockReason) -> &'static str {
    match reason {
        BlockReason::Moderator => "Microphone blocked by a moderator",
        BlockReason::Meeting => "Microphone blocked by meeting mode",
    }
}

/// The count of a voice channel with a user limit: "8 / 8 · full".
pub fn occupancy(inside: usize, limit: u32, full: bool) -> String {
    if full {
        format!("{inside} / {limit} · {FULL}")
    } else {
        format!("{inside} / {limit}")
    }
}

// The profile strip.
pub const CLOSE_MICROPHONE: &str = "Mute microphone";
pub const OPEN_MICROPHONE: &str = "Unmute microphone";
pub const MICROPHONE_CLOSED_IN_CALL: &str = "Your microphone is closed in this call";
pub const MICROPHONE_HELD: &str =
    "Your microphone is blocked by a moderator or by meeting mode. You cannot unmute.";
pub const SOUND_OUTPUT_ON: &str = "Turn sound off";
pub const SOUND_OUTPUT_OFF: &str = "Turn sound on";
pub const APP_SETTINGS: &str = "Settings";
pub const NO_NAME_YET: &str = "No name yet";

/// The line above the profile strip about the sound of this device: what holds, in strong
/// type, and what follows from it.
pub fn sound_warning(warning: &SoundWarning) -> (String, String) {
    let named = |by: &Option<String>| by.as_ref().map(|name| format!(" ({name})"));
    match warning {
        SoundWarning::MicrophoneHeld {
            reason: BlockReason::Moderator,
            by,
        } => (
            "Your microphone is blocked by a moderator".to_owned(),
            format!(
                "{}. Only a moderator can unblock it.",
                named(by).unwrap_or_default()
            ),
        ),
        SoundWarning::MicrophoneHeld {
            reason: BlockReason::Meeting,
            by,
        } => (
            "Your microphone is blocked by meeting mode".to_owned(),
            match by {
                Some(name) => format!(
                    ". {name} runs meeting mode. Raise your hand to ask {name} to let you speak."
                ),
                None => ". Raise your hand to ask the person who runs meeting mode to let you \
                     speak."
                    .to_owned(),
            },
        ),
        SoundWarning::NoMicrophoneAccess => (
            "Junto has no access to the microphone.".to_owned(),
            " Allow it in the system settings, then press Try again. You hear the call, but \
             the others do not hear you."
                .to_owned(),
        ),
        SoundWarning::MicrophoneFailed => (
            "The microphone is not working.".to_owned(),
            " Choose another input device in the app settings, under Voice and video, or \
             connect a microphone and press Try again."
                .to_owned(),
        ),
        SoundWarning::SoundHeld { by } => (
            "Your call sound is blocked by a moderator".to_owned(),
            format!(
                "{}. You do not hear the call until a moderator unblocks it.",
                named(by).unwrap_or_default()
            ),
        ),
        SoundWarning::OutputFailed => (
            "The sound output is not working.".to_owned(),
            " Choose another output device in the app settings, under Voice and video.".to_owned(),
        ),
        SoundWarning::PushToTalkRequired => (
            "This channel requires push-to-talk.".to_owned(),
            " Your microphone sends only while you hold the push-to-talk key.".to_owned(),
        ),
    }
}

// The strip of the person's call.
pub const IN_CALL: &str = "In call";
pub const CALL_RECONNECTING: &str = "Reconnecting…";
pub const CALL_ENTERING: &str = "Joining…";
pub const CALL_ENTERING_HELP: &str = "Waiting for the server to confirm that you joined.";
pub const CALL_CONNECTING: &str = "Connecting…";
pub const MICROPHONE_PAUSED: &str = "Your microphone is paused until the call reconnects.";
pub const LEAVE_CALL: &str = "Leave call";
pub const SHOW_CALL: &str = "Show the call";
pub const CALL_TIME: &str = "Call time";
pub const RAISE_HAND: &str = "Raise your hand";
pub const LOWER_HAND: &str = "Lower hand";
pub const TURN_ON_CAMERA: &str = "Turn on camera";
pub const TURN_OFF_CAMERA: &str = "Turn off camera";
pub const CAMERA_ON: &str = "Camera on";
pub const SHOW_GRID: &str = "Show everyone in a grid";
pub const VIEW: &str = "View";
pub const VIEW_GRID: &str = "Grid";
pub const VIEW_SPEAKER: &str = "Speaker";
pub const HIDE_MY_TILE: &str = "Hide my tile";
pub const HIDE_MY_TILE_CAMERA_OFF: &str = "Your camera is off";
pub const YOUR_DEVICES: &str = "Your devices (Settings, Voice and video)";
pub const MORE_CALL_CONTROLS: &str = "More call controls";
pub const YOUR_CALL_CONTROLS: &str = "Your call controls";

// The rules of the room of a call (ADR 0739).
pub const MEETING_MODE_HELP: &str = "Only the person who is sharing a screen can turn it on. It \
     blocks every other microphone; the others raise their hand to ask to speak.";
pub const MEETING_NEEDS_SHARE: &str =
    "Share your screen first. Only the person who is sharing can turn on meeting mode.";
pub const MEETING_NO_PERMISSION: &str = "You do not have the “run meeting mode” permission.";
pub const MEETING_WHILE_BLOCKED: &str =
    "Your microphone is blocked, so you cannot turn on meeting mode.";
pub const MEETING_TURN_OFF: &str = "Turn off meeting mode. Every microphone in the call is \
     unblocked, also the ones that a moderator blocked.";
pub const LOCK_ROOM: &str = "Lock call";
pub const LOCK_ROOM_HELP: &str = LOCK_ROOM_SETTING_HELP;
pub const LOCK_ROOM_SETTING_HELP: &str = "Only these people can join: people invited by \
     someone in the call, people let in after they ask to join, and people moved in by a \
     moderator.";
pub const LOCK_NO_PERMISSION: &str = "You do not have the “lock call” permission.";
pub const USER_LIMIT: &str = "User limit";
pub const USER_LIMIT_HELP: &str = "The most people who can join on their own. When the call is \
     full, a person asks to join and someone in the call lets them in. People invited by \
     someone in the call and people moved in by a moderator can also join a full call.";
pub const NO_USER_LIMIT: &str = "None";
pub const LOWER_USER_LIMIT: &str = "Lower the user limit";
pub const RAISE_USER_LIMIT: &str = "Raise the user limit";
pub const HIDE_OCCUPANTS: &str = "Hide who is in the call";
pub const HIDE_OCCUPANTS_HELP: &str = "People who are not in the call see “in use” in the \
     channel list instead of the names of the people in it.";
pub const HIDE_OCCUPANTS_NEXT_CALL: &str =
    "The change applies from the next call. This call keeps the setting it started with.";
pub const MANAGE_NO_PERMISSION: &str = "You do not have the “manage channel” permission.";
pub const MEETING_IS_ON: &str = "Meeting mode is on";
pub const YOU_RUN_IT: &str = " · you run it";
pub const MEETING_PRESENTER_HELP: &str =
    "Every other microphone is blocked. You choose who may speak.";
pub const MEETING_PARTICIPANT_HELP: &str =
    "Microphones are blocked. Raise your hand to ask to speak.";
pub const RAISED_A_HAND: &str = " raised their hand";
pub const ALLOW: &str = "Allow to speak";
pub const ALLOW_TO_SPEAK: &str = "Allow to speak";
pub const LOWER_HAND_OF_PERSON: &str = "Lower hand";
pub const NO_RAISED_HAND: &str = "No hand is raised.";
pub const MAY_SPEAK_NOT_OPEN: &str = " may speak and has not unmuted yet";
pub const YOU_MAY_SPEAK: &str = "You may speak";
pub const HIDE_OWN_CAMERA: &str = "Hide your camera tile";
pub const HIDE_OWN_CAMERA_HELP: &str = "Leaves your own camera tile out of your view of a call. \
     Your camera is still sent to the others.";
pub const SHOW_OWN_CAMERA: &str = "Show your camera tile";
pub const OWN_CAMERA_HIDDEN: &str = "Your camera is on; hidden from your view.";
pub const OWN_CAMERA_VIEW_HIDDEN: &str = "Your camera tile is hidden from your view.";
pub const YOU_ARE_MUTED: &str = "You are muted";
pub const MUTED_SPEECH_PTT: &str = "Your push-to-talk key still controls the microphone.";
pub const MUTED_SPEECH_HOLD: &str = "Release push-to-mute to unmute.";
pub const MUTED_SPEECH_SETTING: &str = "Tell me when I talk while muted";
pub const MUTED_SPEECH_SETTING_HELP: &str =
    "After a few seconds of speech while muted, a notice above the call bar offers Unmute.";
pub const MUTED_SPEECH_TURNED_OFF: &str =
    "Turned off. Settings, Voice and video turns it on again.";
pub const UNMUTE: &str = "Unmute";
pub const UNMUTE_HELP: &str = "Unmute your microphone. Junto does not unmute it for you.";
pub const MICROPHONE_OPEN_AGAIN: &str = "Your microphone is no longer blocked. It is on, and \
     the people in the call hear you.";
pub const SOUND_SETTINGS_NOT_READ: &str = "The sound settings of Junto could not be read. \
     Junto uses the default settings, and you are muted. Unmute to speak.";
pub const SHARE_DIALOG_CLOSED: &str =
    "The call ended or changed while you chose what to share. Nothing is shared.";

/// What the person is told when the app closed the microphone setting without an action
/// of the person.
pub fn microphone_closed(why: MicrophoneClosed) -> &'static str {
    match why {
        MicrophoneClosed::EndOfBlockNotRead => {
            "Your microphone is no longer blocked, but Junto could not read how the block \
             ended, so it muted you. Unmute to speak."
        }
        MicrophoneClosed::DeviceChanged => {
            "The microphone of the call stopped, and the call now uses another microphone. \
             You are muted. Unmute to speak with that microphone, or choose another input \
             device in the app settings, under Voice and video."
        }
    }
}

/// What the person is told when an action opened nothing, because the device is in another
/// call, or at another seat, than the one that the control was drawn for.
pub fn unused_action(unused: Unused) -> &'static str {
    match unused {
        Unused::Microphone => "The call changed before this took effect. You were not unmuted.",
        Unused::Camera => "The call changed before this took effect. Your camera was not started.",
        Unused::Share => "The call changed before this took effect. Nothing is shared.",
    }
}

/// The heading of the settings section "Call": the voice channel of the call.
pub const ROOM_SETTINGS: &str = "Room settings";
pub const ROOM_SETTINGS_FOR_EVERYONE: &str = "These settings apply to everyone in the call.";

/// " · Carla runs it", after the statement that meeting mode is on.
pub fn runs_it(presenter: Option<&str>) -> String {
    format!(" · {} runs it", presenter.unwrap_or(UNKNOWN_PERSON))
}

/// Why a person who does not run meeting mode cannot turn it off.
pub fn meeting_run_by(presenter: Option<&str>) -> String {
    format!(
        "{} runs meeting mode. Only they can turn it off.",
        presenter.unwrap_or(UNKNOWN_PERSON)
    )
}

pub fn allow_help(name: &str) -> String {
    format!("Unblock the microphone of {name}. {name} sees “You may speak” and unmutes when ready.")
}

pub fn lower_hand_help(name: &str) -> String {
    format!("Lower the hand of {name}. The microphone of {name} stays blocked.")
}

/// "and 2 more", after the first raised hand.
pub fn more_hands(count: usize) -> String {
    format!("and {count} more")
}

/// The count of a room for the people inside: who is inside and what the limit means.
pub fn occupancy_help(inside: usize, limit: u32) -> String {
    format!(
        "{inside} {} in the call, user limit {limit}. Invited people, people moved in by a \
         moderator and people let in after they asked can join above the limit. Change the \
         limit in the app settings, under Call.",
        if inside == 1 { "person" } else { "people" }
    )
}

// A room that a person cannot enter without help, and the requests to enter.
pub const ASK_TO_ENTER: &str = "Ask to join";
pub const ASK_TO_ENTER_HELP: &str = "The people in the call get your request. For a full call, \
     it goes to the people in the call who may let others into a full call, or to everyone in \
     the call when none of them is in it. You join when one of them lets you in.";
pub const ENTRY_ASKING: &str = "Asking…";
pub const ENTRY_WAITING_TITLE: &str = "You asked to join";
pub const ENTRY_WAITING_MARK: &str = "Asked to join";
pub const ENTRY_WAITING: &str = "Waiting for someone in the call to let you in. The request \
     ends after one minute without an answer.";
pub const ENTRY_DENIED_TITLE: &str = "Your request was denied";
pub const ENTRY_DENIED: &str = "Someone in the call did not let you in.";
pub const ENTRY_EXPIRED_TITLE: &str = "Nobody answered your request";
pub const ENTRY_EXPIRED: &str = "The request ended after one minute.";
pub const WITHDRAW_REQUEST: &str = "Cancel request";
pub const ASK_AGAIN: &str = "Ask again";
pub const LET_IN: &str = "Let in";
pub const DENY: &str = "Deny";

/// The prompt of the people inside about a person who asks to enter.
pub fn entry_prompt(name: Option<&str>, channel: &str) -> String {
    format!("{} asks to join {channel}.", name.unwrap_or(UNKNOWN_PERSON))
}

// Invitations.
pub const FIND_A_MEMBER: &str = "Find a member";
pub const CLEAR_MEMBER_SEARCH: &str = "Clear member search";
pub const INVITE: &str = "Invite";
pub const INVITED: &str = "Invited";
pub const INVITE_HELP: &str = "An invited person can join a locked or full call.";
pub const WITHDRAW_INVITATION: &str = "Cancel invitation";
pub const NO_MEMBER_FOUND: &str = "No member has this name.";
pub const JOIN: &str = "Join call";
pub const DECLINE: &str = "Decline";
pub const INVITATION_DECLINED: &str = "Your invitation was declined.";
pub const INVITATION_EXPIRED: &str = "Your invitation ended after one minute without an answer.";

pub const FEWER_INVITATIONS: &str = "Show fewer invitations";

pub fn more_invitations(count: usize) -> String {
    if count == 1 {
        "1 earlier invitation".to_owned()
    } else {
        format!("{count} earlier invitations")
    }
}

pub const CALL_INVITATION: &str = "Invitation to a call";
pub const INCOMING_CALL: &str = "Incoming call";
pub const ACCEPT_CALL: &str = "Accept";

pub fn direct_ring(by: &str) -> String {
    format!("{by} is calling you.")
}

/// The server of an invitation, when the device has more than one saved server.
pub fn on_server(server: &str) -> String {
    format!("On {server}.")
}

/// The prompt of a person who was invited into a call.
pub fn invitation(by: Option<&str>, channel: Option<&str>) -> String {
    let by = by.unwrap_or(UNKNOWN_PERSON);
    match channel {
        Some(channel) => format!("{by} invites you to {channel}."),
        None => format!("{by} is calling you."),
    }
}

// The menu of a person in a voice channel.
pub const INVITE_TO_MY_ROOM: &str = "Invite";
pub const MOVE_TO: &str = "Move to…";
pub const MUTE_FOR_EVERYONE: &str = "Block microphone";
pub const REMOVE_MICROPHONE_BLOCK: &str = "Unblock microphone";
pub const BLOCK_SOUND: &str = "Block call sound";
pub const REMOVE_SOUND_BLOCK: &str = "Unblock call sound";
pub const DISCONNECT: &str = "Disconnect";
pub const BACK: &str = "Back";
pub const OPEN_PERSON_MENU: &str = "Right click or Shift + F10: the menu of this person";

pub fn your_volume_for(name: &str) -> String {
    format!("Your volume for {name}")
}

/// The notice about a request in a call that the server did not perform.
pub fn call_refused(reason: &str) -> String {
    format!("The call was not changed. {reason}")
}

// The share of this device.
pub const SHARE_SCREEN: &str = "Share screen or window";
pub const SHARE_STARTING: &str = "Starting your share…";
pub const SHARE_RUNS: &str = "Share";
pub const YOUR_SHARES: &str = "Your shares";
pub const SHARE_ANOTHER: &str = if cfg!(target_os = "linux") {
    "Share another screen or window"
} else {
    "Share another screen, window or application"
};
pub const STOP_ALL_SHARES: &str = "Stop all shares";
pub const HIDE_PREVIEW: &str = "Hide preview";
pub const SHARE_STARTS: &str = "Starts…";

/// Why "Share another" is disabled: the person runs as many shares as one person can in the
/// call, `limit`. A server from before several shares allows one (ADR 0502).
pub fn share_limit(limit: u8) -> String {
    if limit <= 1 {
        "This server lets a person run one share at a time. Stop your share to share another \
         thing."
            .to_owned()
    } else {
        format!("You share {limit} things, the most at once. Stop one to share another.")
    }
}

/// The people who watch the share of the person: "watched by 2", and their names for the
/// tooltip (ADR 0502).
pub fn share_viewers(count: usize) -> String {
    format!("watched by {count}")
}

pub fn share_viewer_names(names: &[String]) -> String {
    format!("Watching: {}", names.join(", "))
}
pub const SHARE_NOT_ON_THIS_SYSTEM: &str = SHARE_UNSUPPORTED;
pub const SHARE_PICKER_TITLE: &str = "Share";
pub const SHARE_READING: &str = if cfg!(target_os = "linux") {
    "Reading the screens and windows…"
} else {
    "Reading the screens, windows and applications…"
};
/// The desktop portal owns the final source chooser on Linux.
pub const SHARE_DESKTOP_SCREEN: &str = "Choose a screen with the desktop";
pub const SHARE_DESKTOP_WINDOW: &str = "Choose a window with the desktop";
pub const SHARE_DESKTOP_HELP: &str = "The desktop will ask which one after you press Share.";

/// The tabs of the dialog of a share (ADR 0738).
pub const SHARE_TABS: &str = "What kind of thing to share";
pub const SHARE_TAB_SCREEN: &str = "Screen";
pub const SHARE_TAB_WINDOW: &str = "Window";
pub const SHARE_TAB_APPLICATION: &str = "Application";
pub const SHARE_TAB_BROWSER: &str = "Browser tab";
/// The Browser tab of the dialog of a share: the state of the Junto extension of Chrome
/// (ADR 0738).
pub const BROWSER_READY_TITLE: &str = "Chrome is ready";
pub const BROWSER_READY_HELP: &str = "When you press Share, Chrome shows its open tabs. \
     Choose one there. The people in the call see that tab, also while you use other tabs.";
pub const BROWSER_NOT_INSTALLED_TITLE: &str = "Add the Junto extension to Chrome";
pub const BROWSER_NOT_INSTALLED_HELP: &str = "With the extension, Junto shares one Chrome \
     tab with the sound of that tab only. After you add it, restart Chrome.";
pub const GET_THE_EXTENSION: &str = "Get the extension";
pub const BROWSER_NOT_CONNECTED_TITLE: &str = "The Junto extension is not connected";
pub const BROWSER_NOT_CONNECTED_HELP: &str = "Open Chrome. If Chrome is open, restart it, so \
     that the extension connects to Junto.";
pub const BROWSER_CONNECTING: &str = "Connecting to Chrome…";
pub const BROWSER_OTHER_VERSION_TITLE: &str = "The Junto extension needs an update";
/// The extension and the client speak other versions of their messages.
pub fn browser_other_version(theirs: u32, ours: u32) -> String {
    let newer = if theirs < ours {
        "the extension"
    } else {
        "Junto"
    };
    format!(
        "The extension speaks version {theirs} of its messages and Junto speaks version \
         {ours}. Update {newer}."
    )
}
pub const BROWSER_CHOOSING_TITLE: &str = "Choose a tab in Chrome";
pub const BROWSER_CHOOSING_HELP: &str = "Chrome shows its open tabs in its own window. Choose \
     one there, and whether its sound is shared.";
pub const BROWSER_TAB_NOT_CHOSEN: &str = "No tab was chosen in Chrome.";
pub const BROWSER_SOUND_HELP: &str = "Chrome asks whether the sound of the tab is shared. \
     Only the sound of that tab is shared.";
pub const NO_WINDOWS: &str = "No window is open on a screen.";
pub const NO_APPLICATION_WINDOWS: &str = "No application has a window on a screen.";
/// The line under a window or the application of Junto itself in the dialog of a share: its
/// picture is shared without its sound (ADR 0502).
pub fn without_the_sound_of_junto(detail: &str) -> String {
    format!("{detail} · without its sound")
}
/// The sound of a share of a window or of the application of Junto itself (ADR 0502).
pub const SOUND_OF_JUNTO_NOT_SHARED: &str = "Junto does not share its own sound, because \
     that sound holds this call. Choose all system sound or no sound.";
/// In the place of the picture of an own share of a window or of the application of Junto
/// itself (ADR 0738).
pub const SHARE_SHOWS_JUNTO: &str =
    "Your share shows Junto, so it is not drawn here. Others see it.";
/// The line under an application in the dialog of a share: its windows, their screen, and
/// the size of the picture.
pub fn application_picture_detail(windows: usize, screen: usize, size: (u32, u32)) -> String {
    let windows = match windows {
        1 => "1 window".to_owned(),
        count => format!("{count} windows"),
    };
    format!("{windows} on screen {screen} · {}", pixels(size))
}
/// The accessible names of the picture of a screen or a window in the dialog of a share.
pub const SHARE_PREVIEW_LOADING: &str = "Loading the preview";
pub const SHARE_PREVIEW_NONE: &str = "No preview";
pub fn share_preview(name: &str) -> String {
    format!("Preview of {name}")
}
pub const WHAT_TO_SHARE: &str = "What to share";
pub const SHARE_SOUND: &str = "Sound of this share";
pub const SHARE_QUALITY: &str = "Quality";
pub const SOUND_NONE: &str = "No sound";
pub const SOUND_SYSTEM: &str = "All system sound";
pub const SOUND_ONE_APPLICATION: &str = "One application";
pub const SOUND_THIS_APPLICATION: &str = "This application";
pub const SOUND_SYSTEM_HELP: &str = "The people in the call hear all sound of this computer. \
     Sound from another running copy of Junto may include the call.";
pub const SOUND_SYSTEM_MISSING: &str =
    "All system sound is not offered, because Junto cannot capture it on this system now.";
pub const SOUND_NONE_HELP: &str = "The people in the call see the share without sound.";
pub const SOUND_APPLICATION_HELP: &str = "The people in the call hear the chosen application. Its sound may include the sound of \
     this call.";
pub const NO_APPLICATIONS: &str = if cfg!(target_os = "linux") {
    "No other application is available to share sound."
} else {
    "No other application with a window is open."
};
/// On Windows, when the processes that started Junto could not be read: the sound of any
/// application can include the sound of Junto (ADR 0706).
pub const SOUND_CREATORS_UNKNOWN: &str = "Junto could not read which applications started it, and the sound of an application \
     that started Junto includes the sound of this call. Share all system sound or no sound.";
pub const SHARE: &str = "Share";
pub const SCREEN_ACCESS_TITLE: &str = "Junto has no permission to record the screen";
pub const SCREEN_ACCESS_HELP: &str = if cfg!(target_os = "macos") {
    "macOS gives this permission in System Settings, under Privacy & Security, Screen & \
     System Audio Recording. Turn it on for Junto there. macOS can then ask you to quit \
     and open Junto again. If Junto is already turned on there, select it, remove it with \
     the minus button, and allow it again."
} else {
    "The system does not allow Junto to record the screen. Allow it in the settings of the \
     system."
};
pub const OPEN_SYSTEM_SETTINGS: &str = "Open System Settings";
pub const SHARE_UNSUPPORTED: &str =
    "Screen sharing is not available on this system in this version of Junto.";

/// The name of a screen in the list of what can be shared.
pub fn screen_name(number: usize) -> String {
    format!("Screen {number}")
}

/// A size in pixels: "1920 × 1200".
pub fn pixels(size: (u32, u32)) -> String {
    format!("{} × {}", size.0, size.1)
}

/// The sound of a shared window when the person chooses its application.
pub fn sound_of_window(application: &str) -> String {
    format!(
        "The people in the call hear the sound of {application}, the application of this \
         window. Its sound may include the sound of this call."
    )
}

/// The sound of a shared application when the person chooses the sound of that application.
pub fn sound_of_shared_application(application: &str) -> String {
    format!(
        "The people in the call hear the sound of {application}. Its sound may include the \
         sound of this call."
    )
}

/// The sound of a shared window whose application started Junto: on Windows its sound
/// includes the sound of every program that it started, Junto too (ADR 0706).
pub fn sound_includes_junto(application: &str) -> String {
    format!(
        "Junto was started from {application}, so the sound of {application} includes the \
         sound of this call. Share all system sound or no sound with this window."
    )
}

/// Why a share did not start, or ended by itself.
/// A window or a screen chosen in the picker of Chrome from the Browser tab (ADR 0738).
pub const NOT_A_TAB: &str =
    "Only a tab can be shared from the Browser tab. Share a window from the Window tab.";

pub fn capture_error(error: &CaptureError) -> String {
    match error {
        CaptureError::Cancelled => "Screen sharing was cancelled.".to_owned(),
        CaptureError::NotAllowed => {
            "The system does not allow Junto to record the screen.".to_owned()
        }
        CaptureError::SourceGone => {
            "The screen, the window or the application is not available any more, or the \
             system stopped the capture."
                .to_owned()
        }
        CaptureError::StartedTheClient => {
            "Junto was started from this application, so its sound includes the sound of the \
             call. Share all system sound or no sound instead."
                .to_owned()
        }
        CaptureError::CreatorsUnknown => SOUND_CREATORS_UNKNOWN.to_owned(),
        CaptureError::Unsupported => SHARE_UNSUPPORTED.to_owned(),
        CaptureError::Interrupted => "The connection to the call was lost.".to_owned(),
        CaptureError::TooMany => {
            "You share as many things as this call allows. Stop one to share another.".to_owned()
        }
        CaptureError::Failed(reason) => {
            format!("The system reported: {}", sentence(reason))
        }
        CaptureError::StopFailed(_) => "Junto stopped sending a screen share, but could not confirm that its capture stopped. If you are still in the call, you can leave it. Restart Junto before sharing again.".to_owned(),
        CaptureError::NotATab => NOT_A_TAB.to_owned(),
        CaptureError::BrowserUnavailable => "The Junto extension of Chrome is not connected.".to_owned(),
    }
}

pub fn capture_notice(notice: &junto_media::share::CaptureNotice, limit: u8) -> String {
    match notice.kind {
        junto_media::share::CaptureKind::Share => share_ended(&notice.error, limit),
        junto_media::share::CaptureKind::Camera => "Junto stopped sending your camera, but could not confirm that its capture stopped. If you are still in the call, you can leave it. Restart Junto before turning the camera on again.".to_owned(),
        junto_media::share::CaptureKind::Microphone => "Junto stopped sending your microphone, but could not confirm that its device stopped. If you are still in the call, you can leave it. Restart Junto before opening the microphone again.".to_owned(),
        junto_media::share::CaptureKind::SoundOutput => "Junto could not confirm that the call's sound device stopped. If you are still in the call, you can leave it. Restart Junto before starting another call.".to_owned(),
    }
}

/// The notice about a share that did not start, ended, or could not finish its cleanup.
pub fn share_ended(error: &CaptureError, limit: u8) -> String {
    match error {
        CaptureError::TooMany => format!("Your new share did not start. {}", share_limit(limit)),
        CaptureError::StopFailed(_) => capture_error(error),
        error => format!(
            "Your screen share ended. {} Start the share again when you want to continue.",
            capture_error(error)
        ),
    }
}

// The shares of a call.
pub const WATCHING: &str = "Watching";
pub const WATCH: &str = "Watch";
pub const ENTIRE_SCREEN: &str = "Entire screen";
pub const ONE_WINDOW: &str = "Window";
pub const ONE_APPLICATION: &str = "Application";
pub const ONE_TAB: &str = "Browser tab";
pub const PICTURE_ARRIVES: &str = "Waiting for the picture…";
pub const SHARE_SOUND_HELD: &str = "Its sound is not sent while your microphone is blocked";
pub const SHARE_SOUND_OFF_FOR_YOU: &str = "You set its volume to 0 %";
pub const LISTED_IN_MEMBERS: &str = "They are listed under Members.";
pub const YOU_ARE_SHARING: &str = "You are sharing";

/// "You are watching Carla's screen", when the call has several shares.
pub fn watching_share(title: &str) -> String {
    format!("You are watching {title}")
}

/// "Carla is sharing".
pub fn is_sharing(name: &str) -> String {
    format!("{name} is sharing")
}

/// "2 shares".
pub fn shares_count(count: usize) -> String {
    format!("{count} shares")
}

/// The name of a share: "Carla's screen", "Bruno's window", "Your screen".
pub fn share_title(share: &ShareCard, is_own: bool) -> String {
    let what = share_what(share.kind, share.number);
    if is_own {
        format!("Your {what}")
    } else {
        let name = share.name.as_deref().unwrap_or(UNKNOWN_PERSON);
        format!("{name}'s {what}")
    }
}

/// What a share shows, with its number among the shares of one kind of its person:
/// "screen", "window 2".
fn share_what(kind: Option<ShareKind>, number: Option<usize>) -> String {
    let what = match kind {
        Some(ShareKind::Screen) => "screen",
        Some(ShareKind::Window) => "window",
        Some(ShareKind::Application) => "application",
        Some(ShareKind::Tab) => "browser tab",
        None => "share",
    };
    match number {
        Some(number) => format!("{what} {number}"),
        None => what.to_owned(),
    }
}

/// The name of a share of this device in the menu of the share button: "Your screen",
/// "Your window 2", or "Your new share" while it starts.
pub fn own_share_title(kind: Option<ShareKind>, number: Option<usize>) -> String {
    match kind {
        Some(_) => format!("Your {}", share_what(kind, number)),
        None => "Your new share".to_owned(),
    }
}

/// What a share shows, for the line under its name.
pub fn share_kind(kind: Option<ShareKind>) -> &'static str {
    match kind {
        Some(ShareKind::Screen) => ENTIRE_SCREEN,
        Some(ShareKind::Window) => ONE_WINDOW,
        Some(ShareKind::Application) => ONE_APPLICATION,
        Some(ShareKind::Tab) => ONE_TAB,
        None => "",
    }
}

/// The measures of a share: "Entire screen · 1920 × 1200 · 30 fps". With `kind` absent
/// the line starts with the size.
pub fn share_measure(
    kind: Option<ShareKind>,
    size: Option<(u32, u32)>,
    frame_rate: Option<u32>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(kind) = kind {
        parts.push(share_kind(Some(kind)).to_owned());
    }
    if let Some(size) = size {
        parts.push(pixels(size));
    }
    if let Some(rate) = frame_rate {
        parts.push(format!("{rate} fps"));
    }
    parts.join(" · ")
}

/// The sound of a share beside the name of its sharer: "with system sound".
pub fn share_sound(sound: Option<ShareAudio>) -> Option<&'static str> {
    match sound? {
        ShareAudio::System => Some("with system sound"),
        ShareAudio::Application => Some("with the sound of one application"),
        ShareAudio::None => Some("without sound"),
    }
}

/// The sound of the watched share when the call has several: what the person hears.
pub fn watched_sound(sound: Option<ShareAudio>) -> Option<&'static str> {
    match sound? {
        ShareAudio::System => Some("You hear its system sound."),
        ShareAudio::Application => Some("You hear the sound of its application."),
        ShareAudio::None => Some("This share has no sound."),
    }
}

/// The people whom the strip of a call does not show: the part in strong type, and the
/// rest of the sentence.
pub fn people_hidden(count: usize) -> (String, &'static str) {
    if count == 1 {
        ("1 person without video".to_owned(), " is hidden.")
    } else {
        (format!("{count} people without video"), " are hidden.")
    }
}

// The settings of a call.
pub const YOUR_SCREEN_SHARE: &str = "Your screen share";
pub const RESOLUTION: &str = "Resolution";
pub const FRAME_RATE: &str = "Frame rate";
pub const SHARE_START_SOUND: &str = "Sound";
pub const SHARE_START_SOUND_HELP: &str = "The sound that the share dialog starts with. You can \
     change it there for each share.";

pub fn share_start_sound(sound: ShareStartSound) -> &'static str {
    match sound {
        ShareStartSound::LastChoice => "The last choice",
        ShareStartSound::NoSound => SOUND_NONE,
        ShareStartSound::SystemSound => "System sound",
    }
}

pub const SHARE_SETTINGS_HELP: &str = "Used the next time you start sharing. A share that is \
     running keeps its settings.";
pub const YOUR_VIEW: &str = "Your view";
pub const HIDE_WITHOUT_VIDEO: &str = "Hide people without video";
pub const HIDE_WITHOUT_VIDEO_HELP: &str = "Hides the tiles of people whose camera is off. Only \
     your window changes. They are still in the call and listed under Members.";
pub const STOP_WATCHING: &str = "Stop watching";
pub const MUTE_SHARE: &str = "Mute share sound";
pub const UNMUTE_SHARE: &str = "Unmute share sound";
pub const SHARE_MUTED: &str = "Share sound muted";
pub const SHARE_SOUND_TITLE: &str = "Share sound";
pub const SHARE_VOLUME_ONE: &str = "Share volume";
pub const SHARE_VOLUME: &str = "Share sound volume";

pub fn share_resolution(resolution: ShareResolution) -> &'static str {
    match resolution {
        ShareResolution::P720 => "720p",
        ShareResolution::P1080 => "1080p",
        ShareResolution::Source => "Source",
    }
}

// The recording of a call.
pub const RECORD: &str = "Record";
pub const START_RECORDING: &str = "Record";
pub const START_NEW_RECORDING: &str = "Record";
pub const STOP: &str = "Stop";
pub const STOP_RECORDING: &str = "Stop recording";
pub const STOPPING: &str = "Stopping…";
pub const RECORDING_STOPS: &str = "The recording is stopping…";
pub const RECORDING_STARTS: &str = "starting…";
pub const RECORDING_TIME: &str = "Recording time";
pub const NO_RECORD_PERMISSION: &str = "You do not have the “record calls” permission.";
pub const RECORDING_FAILED: &str = "Recording failed";
pub const RECORDING_STOPPED: &str = "Recording stopped";
pub const DETAILS: &str = "Details";
pub const RECORDING_DETAILS: &str = "What happened and what was saved";

/// The recording mark with its time: "REC 00:39:02".
pub fn recording_time(elapsed: std::time::Duration) -> String {
    format!("{RECORDING_MARK} {}", call_time(elapsed))
}

/// The flag of a recording that ended with a problem.
pub fn recording_flag(problem: &RecordingProblem) -> &'static str {
    match problem.fault {
        RecordingFault::StorageReserve | RecordingFault::SegmentLimit => RECORDING_STOPPED,
        _ => RECORDING_FAILED,
    }
}

/// What happened to a recording and what was saved: the sentence in strong type, and the
/// rest.
pub fn recording_details(
    problem: &RecordingProblem,
    cycle: junto_client_core::clock::HourCycle,
) -> (String, String) {
    let clock = |at: time::OffsetDateTime| {
        let at = crate::moment::in_utc(at);
        format!("{} UTC", cycle.time(at.time()))
    };
    let at = problem
        .until
        .map(|at| format!(" at {}", clock(at)))
        .unwrap_or_default();
    let range = match (problem.since, problem.until) {
        (Some(since), Some(until)) => {
            let minutes = (until - since).whole_minutes().max(0);
            format!(
                " The server has what was recorded from {} to {} ({minutes} min) and is \
                 checking it.",
                clock(since),
                clock(until)
            )
        }
        _ => String::new(),
    };
    let after = problem
        .until
        .map(|until| format!(" Nothing after {} was recorded.", clock(until)))
        .unwrap_or_default();
    let again = " To continue, start a new recording.";
    match problem.fault {
        RecordingFault::RecorderLost => (
            format!("The recorder lost its connection{at}."),
            format!("{range}{after}{again}"),
        ),
        RecordingFault::StorageReserve => (
            format!("The server stopped the recording{at}."),
            format!(
                " Its free disk space reached the reserve.{range}{after} A new recording can \
                 start after an administrator of the server frees disk space."
            ),
        ),
        RecordingFault::SegmentLimit => (
            format!("The server stopped the recording{at}."),
            format!(
                " The recording holds as many files as one recording can have.\
                 {range}{after}{again}"
            ),
        ),
        RecordingFault::HostUnreachable => (
            format!("The recording stopped{at}: its storage can't be reached."),
            format!(
                "{range} The call goes on. What was recorded is processed when the storage is \
                 back."
            ),
        ),
        RecordingFault::RecorderUnavailable => (
            "No recorder was available.".to_owned(),
            format!(" Nothing was recorded.{again}"),
        ),
        RecordingFault::NothingSaved => (
            "Nothing of the recording was saved.".to_owned(),
            again.to_owned(),
        ),
        RecordingFault::PartlySaved => (
            "A part of the recording was not saved.".to_owned(),
            format!(
                " {} of its {} files failed. The saved part is on the server.",
                problem.failed_segments, problem.segments
            ),
        ),
        RecordingFault::Other => (
            format!("The server stopped the recording{at}."),
            format!("{range}{after}{again}"),
        ),
    }
}

/// The files of the recordings are on a host that the server does not reach now (ADR 0617).
pub const RECORDINGS_AWAY: &str = "Recordings aren't available right now. Everything else works.";
pub const RECORDING_FILES_AWAY: &str =
    "The files aren't available right now. They can be opened again when their storage is back.";
pub const RECORDING_WAITS: &str = "The files are processed when their storage is available again.";

/// The notice about a request for a recording that the server did not take.
pub fn recording_request_failed(reason: &str) -> String {
    format!("The recording was not changed. {reason}")
}
pub const A_VOICE_CHANNEL: &str = "a voice channel";

/// The time of a call as hours, minutes and seconds: "00:42:17".
pub fn call_time(elapsed: std::time::Duration) -> String {
    let seconds = elapsed.as_secs();
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

// A voice channel in the main area.
pub const JOIN_CALL: &str = "Join call";
pub const JOINING_CALL: &str = "Joining…";
pub const ENTER_VOICE_CHANNEL: &str = "Join the call of this voice channel";
pub const ROOM_CONTROLS_RETURN: &str =
    "The call controls are shown again when the call reconnects.";
pub const CONNECTING_TO_CALL: &str = "Connecting to the call…";
pub const CONNECTING_TO_CALL_HELP: &str = "Junto is connecting to the media server. The others \
     hear you when the connection is ready.";
pub const ALONE_IN_CALL: &str = "You are the only person in this call.";
pub const SOUND_RETURNS: &str = "You hear the others again when the call reconnects.";
pub const DISMISS: &str = "Close";

/// The notice after a panic that the application stopped (ADR 0757).
pub fn panic_notice(count: usize, report: Option<&std::path::Path>) -> String {
    let happened = if count == 1 {
        "An error happened in Junto, and the action that was running may not have finished."
            .to_owned()
    } else {
        format!(
            "{count} errors happened in Junto, and the actions that were running may not have finished."
        )
    };
    match report {
        Some(report) if count == 1 => format!("{happened} The report is in {}.", report.display()),
        Some(report) => format!(
            "{happened} The report of the latest one is in {}.",
            report.display()
        ),
        None => format!("{happened} No report file was written; the log of Junto names the error."),
    }
}

/// What the stage tells while the media connection of the call is restored.
pub fn connection_dropped(
    at: Option<time::OffsetDateTime>,
    channel: &str,
    cycle: junto_client_core::clock::HourCycle,
) -> String {
    let when = match at {
        Some(at) => {
            let at = crate::moment::in_utc(at);
            format!(" at {} UTC", cycle.time(at.time()))
        }
        None => String::new(),
    };
    format!(
        "The connection to the call was lost{when}. Junto is reconnecting and tries every few \
         seconds. You are still in {channel}. Your microphone is paused until the call \
         reconnects."
    )
}

// The panel of a call.
pub const CHAT: &str = "Chat";
pub const VOICE_CHANNEL_CHAT: &str = "voice channel chat";
pub const DIRECT_CALL_CHAT: &str = "direct messages";
pub const CLOSE_PANEL: &str = "Close the panel";
pub const IN_THE_CALL: &str = "In the call";
pub const BACK_TO_CHAT: &str = "Back to the chat of the call";
pub const NOT_IN_THE_CALL: &str = "Not in the call";
pub const VOLUME: &str = "Volume";
pub const MICROPHONE_ON: &str = "Microphone on";
pub const MUTED: &str = "Muted";
pub const SOUND_IS_OFF: &str = "Sound off";

pub fn volume_for(name: &str) -> String {
    format!("Your volume for {name}")
}

pub fn in_channel(name: &str) -> String {
    format!("In {name}")
}

/// The state of a microphone that a moderator or meeting mode closed.
pub fn closed_by(reason: BlockReason, by: Option<&str>) -> String {
    match (reason, by) {
        (BlockReason::Moderator, Some(name)) => {
            format!("Microphone blocked by a moderator ({name})")
        }
        (BlockReason::Moderator, None) => "Microphone blocked by a moderator".to_owned(),
        (BlockReason::Meeting, _) => "Microphone blocked by meeting mode".to_owned(),
    }
}

// The devices of the settings and of the device check.
pub const INPUT_DEVICE: &str = "Input device";
pub const OUTPUT_DEVICE: &str = "Output device";
pub const INPUT_LEVEL: &str = "Input level";
pub const SYSTEM_DEFAULT: &str = "System default";
pub const DEVICE_NOT_CONNECTED: &str = "The chosen device is not connected";

/// The default device of the system in a list of devices.
pub fn system_default(name: &str) -> String {
    if name.is_empty() {
        SYSTEM_DEFAULT.to_owned()
    } else {
        format!("{SYSTEM_DEFAULT} ({name})")
    }
}

/// The state of the permission of the system to use the microphone.
pub fn microphone_access(access: MicrophoneAccess) -> &'static str {
    match access {
        MicrophoneAccess::Allowed => "Microphone access: allowed.",
        MicrophoneAccess::NotAsked => {
            "Microphone access: not asked yet. The system asks when Junto first uses the \
             microphone."
        }
        MicrophoneAccess::Refused => {
            "Microphone access: not allowed. Allow Junto in the privacy settings of the system, \
             then press Try again."
        }
    }
}

// The voice and video settings of the application.
pub const VOICE_AND_VIDEO: &str = "Voice and video";
pub const VOICE_AND_VIDEO_SETTINGS: &str = "Voice and video settings";
pub const INPUT_MODE: &str = "Input mode";
pub const VOICE_ACTIVATION: &str = "Voice activation";
pub const PUSH_TO_TALK: &str = "Push to talk";
pub const TALK_KEY: &str = "Key";
pub const INPUT_MODE_HELP: &str = "Voice activation sends your open microphone. Push to talk \
     sends it only while you hold the key.";
pub const SOUND_OFF_MUTES: &str = "Turning the sound off also mutes the microphone";
pub const SOUND_OFF_MUTES_HELP: &str =
    "Turning the sound on returns the microphone to how it was. Unmuting turns the sound on.";
pub const ECHO_CANCELLATION: &str = "Echo cancellation";
pub const ECHO_CANCELLATION_HELP: &str =
    "Removes the sound of the call that your microphone picks up from your loudspeakers.";
pub const NOISE_SUPPRESSION: &str = "Noise suppression";
pub const NOISE_SUPPRESSION_HELP: &str = "Removes background noise from your microphone.";
/// The choice of the noise suppressor (ADR 0733).
pub const NOISE_SUPPRESSION_STRENGTH: &str = "Strength";
pub const NOISE_SUPPRESSION_STANDARD: &str = "Standard";
pub const NOISE_SUPPRESSION_STRONG: &str = "Strong";
pub const NOISE_SUPPRESSION_STANDARD_HELP: &str =
    "Standard removes steady noise, such as a fan, and lowers typing and clicks a little.";
pub const NOISE_SUPPRESSION_STRONG_HELP: &str =
    "Strong also removes typing, clicks and street noise.";
pub const NOISE_SUPPRESSION_STRONG_COST: &str = "Strong uses more memory and processor time.";
pub const NOISE_SUPPRESSION_STRONG_MISSING: &str = "This installation has no model for strong \
     noise suppression, so standard noise suppression is used.";
pub const NOISE_SUPPRESSION_STRONG_PAUSED: &str =
    "Strong is paused: this computer is too busy. Standard is used.";
pub const AUTOMATIC_GAIN: &str = "Automatic gain";
pub const AUTOMATIC_GAIN_HELP: &str = "Keeps your voice at an even level.";
/// The section of the settings with the switches of the sounds (ADR 0707).
pub const SOUNDS: &str = "Sounds";
pub const ALL_SOUNDS: &str = "All sounds";
pub const ALL_SOUNDS_HELP: &str =
    "Turns every sound of Junto off, the ring of a call too. The switches below keep their choice.";
pub const ALL_SOUNDS_ARE_OFF: &str = "All sounds are off.";

/// The name and the sentence of the switch of a kind of sounds.
/// The title of a sound, and a sentence only where the title does not say when the sound
/// plays.
pub fn sound_kind(
    kind: junto_client_core::voice::SoundKind,
) -> (&'static str, Option<&'static str>) {
    use junto_client_core::voice::SoundKind;
    match kind {
        SoundKind::Messages => (
            "Messages",
            Some(
                "A new message in a place that you do not look at, when the place notifies you of all messages, and a reply in a thread that you follow.",
            ),
        ),
        SoundKind::Mentions => (
            "Mentions and direct messages",
            Some("A mention of you, a direct message, a call that you missed."),
        ),
        SoundKind::Ring => ("Incoming call", None),
        SoundKind::CallJoined => ("You join a call", None),
        SoundKind::CallLeft => ("You leave a call", Some("You leave a call or it ends.")),
        SoundKind::Moved => (
            "You are moved",
            Some("A moderator moves you to another call."),
        ),
        SoundKind::ConnectionLost => (
            "Call connection lost",
            Some("The call reconnects after losing its connection."),
        ),
        SoundKind::PersonJoined => ("Someone joins your call", None),
        SoundKind::PersonLeft => ("Someone leaves your call", None),
        SoundKind::MicrophoneOff => ("Microphone off", None),
        SoundKind::MicrophoneOn => ("Microphone on", None),
        SoundKind::SoundOff => ("Sound off", None),
        SoundKind::SoundOn => ("Sound on", None),
        SoundKind::TalkStarts => ("Push to talk pressed", None),
        SoundKind::TalkEnds => ("Push to talk released", None),
        SoundKind::ShareStarted => ("Share starts", None),
        SoundKind::ShareEnded => ("Share ends", None),
        SoundKind::ViewerJoined => ("Someone watches your share", None),
        SoundKind::ViewerLeft => ("Someone stops watching your share", None),
        SoundKind::Invitation => ("Call invitation", None),
        SoundKind::Request => (
            "Entry or join request",
            Some("Someone asks to enter your call or join your server."),
        ),
        SoundKind::RecordingStarted => ("Recording starts", None),
        SoundKind::RecordingStopped => ("Recording stops", None),
        SoundKind::HandRaised => (
            "Hand raised",
            Some("Someone raises a hand that you may lower."),
        ),
    }
}

/// The groups of the Sounds section, in their order, with their sounds (ADR 0707).
pub const SOUND_GROUPS: [(&str, &[junto_client_core::voice::SoundKind]); 5] = {
    use junto_client_core::voice::SoundKind as K;
    [
        ("Messages", &[K::Messages, K::Mentions]),
        (
            "Calls",
            &[
                K::Ring,
                K::Invitation,
                K::CallJoined,
                K::CallLeft,
                K::PersonJoined,
                K::PersonLeft,
                K::Moved,
                K::ConnectionLost,
                K::HandRaised,
            ],
        ),
        (
            "Your microphone and sound",
            &[
                K::MicrophoneOff,
                K::MicrophoneOn,
                K::SoundOff,
                K::SoundOn,
                K::TalkStarts,
                K::TalkEnds,
            ],
        ),
        (
            "Shares",
            &[
                K::ShareStarted,
                K::ShareEnded,
                K::ViewerJoined,
                K::ViewerLeft,
            ],
        ),
        (
            "Requests and recordings",
            &[K::Request, K::RecordingStarted, K::RecordingStopped],
        ),
    ]
};

/// The question before the switch to push to talk.
pub fn push_to_talk_question(keys: &str) -> String {
    format!(
        "With push to talk, your microphone sends sound only while you hold {keys}. Switch to \
         push to talk?"
    )
}

// The key bindings (ADR 0777) and how the keys of a call reach Junto (ADR 0776).
pub const KEYBINDS: &str = "Keyboard shortcuts";
pub const KEYBINDS_HELP: &str = "Each action can have a key combination, or the middle or a side \
     button of the mouse, alone or with modifiers. Set records the next keys or button that you \
     press; Escape stops. Every binding works while Junto is in front.";
pub const RESET_ALL_KEYBINDS: &str = "Reset all";
pub const PRESS_KEYS: &str = "Press the keys or a mouse button…";
pub const PRIMARY_BUTTON_REFUSED: &str = "The left and right mouse buttons cannot be a binding, so \
     that a click does not do an action. Use the middle button or a side button.";
pub const SWIPE_REFUSED: &str = "A swipe cannot be held, so it cannot be the binding of an action \
     that lasts while it is held. Press a key or a button of the mouse that the system reports as \
     a button.";
pub const NO_KEYS: &str = "None";
pub const SET_KEYS: &str = "Set";
pub const CHANGE_KEYS: &str = "Change";
pub const REMOVE_KEYS: &str = "Remove";
pub const RESET_KEYS: &str = "Reset";
pub const KEYBIND_OUTSIDE: &str = "Also while another application is in front";
pub const CALL_KEYS_IN_KEYBINDS: &str =
    "The mute key, push to mute and the other keys of a call are in Keybinds.";

/// The name of a group of actions in the Keybinds section.
pub fn keybind_group(group: junto_client_core::keybinds::ActionGroup) -> &'static str {
    use junto_client_core::keybinds::ActionGroup;
    match group {
        ActionGroup::Call => "Call",
        ActionGroup::Navigation => "Navigation",
        ActionGroup::Messages => "Messages",
        ActionGroup::App => "Junto",
    }
}

/// The name of an action in the Keybinds section.
pub fn keybind_action(action: junto_client_core::keybinds::KeyAction) -> &'static str {
    use junto_client_core::keybinds::KeyAction::*;
    match action {
        ToggleMute => "Mute or unmute",
        ToggleSoundOff => "Turn the sound off or on",
        PushToTalk => "Push to talk",
        PushToMute => "Push to mute",
        ToggleCamera => "Turn the camera on or off",
        ShareScreen => "Share a screen or a window",
        StopWatching => "Stop watching a share",
        LeaveCall => "Leave call",
        AnswerCall => "Accept call",
        DeclineCall => "Decline a call",
        ShowCall => "Show the call",
        ToggleCallPanel => "Open or close the panel of the call",
        Back => "Back",
        Forward => "Forward",
        PreviousServer => "Previous server",
        NextServer => "Next server",
        PreviousWorkspace => "Previous workspace",
        NextWorkspace => "Next workspace",
        PreviousChannel => "Previous channel",
        NextChannel => "Next channel",
        PreviousUnreadChannel => "Previous unread channel",
        NextUnreadChannel => "Next unread channel",
        ToggleServerBook => "Collapse or expand the server book",
        Search => "Search",
        Notices => "Notices",
        JumpToNewest => "Go to newest messages",
        MembersList => "Members",
        PinnedMessages => "Pinned messages",
        MarkChannelRead => "Mark the channel as read",
        MarkServerRead => "Mark the server as read",
        ReplyToNewest => "Reply to the newest message",
        EditLastMessage => "Edit the last own message",
        UploadFile => "Upload a file",
        OpenDirectMessages => "Direct messages",
        NewDirectMessage => "New message",
        OpenSettings => "Settings",
        OpenAdministration => "Administration",
        OpenKeybinds => "Keyboard shortcuts",
        QuickSwitcher => "Quick switcher",
        ZoomIn => "Zoom in",
        ZoomOut => "Zoom out",
        ResetZoom => "Reset zoom",
    }
}

/// The other actions that have the same keys.
pub fn keybind_conflict(others: &[junto_client_core::keybinds::KeyAction]) -> String {
    let names: Vec<&str> = others
        .iter()
        .map(|action| keybind_action(*action))
        .collect();
    format!(
        "Also the keys of {}. A press does the first action in this list.",
        names.join(", ")
    )
}

/// Why recorded keys were not kept.
pub fn keybind_refused(error: &junto_client_core::keybinds::KeybindError) -> String {
    use junto_client_core::keybinds::KeybindError;
    match error {
        KeybindError::NeedsModifier => {
            "Add Control, Alt, Shift or the system key, so that typing does not do the action."
                .to_owned()
        }
        KeybindError::NotOutside => "This action works only while Junto is in front.".to_owned(),
    }
}
pub const KEYS_EVERYWHERE: &str =
    "The key of push to talk and the mute key work also while another application is in front.";
pub const KEYS_WITHOUT_MOUSE: &str = "The key of push to talk and the mute key work also while \
     another application is in front. A binding with a mouse button works only while a window of \
     Junto is in front: the X server does not let Junto read the buttons, which needs its \
     extension XInput 2.";
pub const KEYS_NEED_PERMISSION: &str = "To use the key of push to talk and the mute key while \
     another application is in front, allow Junto under Input Monitoring in Privacy & Security of \
     the System Settings. Until then they work while Junto is in front.";
pub const KEYS_ALLOWED: &str = "Junto may read the keys under Input Monitoring: the key of push \
     to talk and the mute key work also while another application is in front.";
pub const ALLOW_INPUT_MONITORING: &str = "Allow";
pub const OPEN_INPUT_MONITORING: &str = "Open System Settings";
pub const KEYS_PORTAL: &str = "Your desktop gives Junto the key of push to talk and the mute key \
     while another application is in front. It asks you to confirm them the first time a call \
     needs them, and you can change them in its settings. A binding with a mouse button works \
     only while a window of Junto is in front: the desktop binds keys only.";
pub const KEYS_WINDOW_ONLY: &str = "On this desktop the key of push to talk and the mute key work \
     only while a window of Junto is in front: it has no global shortcuts portal.";

/// The sentence when the portal of the desktop did not give the keys.
pub fn keys_portal_failed(reason: &str) -> String {
    format!(
        "Your desktop did not give Junto global shortcuts ({}). The key of push to talk and the \
         mute key work while a window of Junto is in front.",
        sentence(reason)
    )
}

/// The keys of the system for an edit of text, such as Copy: Command with the letter on
/// macOS, Control with it elsewhere.
pub fn editing_keys(letter: char) -> String {
    if cfg!(target_os = "macos") {
        format!("Command+{letter}")
    } else {
        format!("Control+{letter}")
    }
}

/// The keys of a binding as the settings name them.
pub fn key_combo(combo: &junto_client_core::global_keys::KeyCombo) -> String {
    use junto_client_core::global_keys::Key;
    combo
        .keys()
        .iter()
        .map(|key| match key {
            Key::Control => "Control".to_owned(),
            Key::Alt if cfg!(target_os = "macos") => "Option".to_owned(),
            Key::Alt => "Alt".to_owned(),
            Key::Shift => "Shift".to_owned(),
            Key::Meta if cfg!(target_os = "macos") => "Command".to_owned(),
            Key::Meta if cfg!(windows) => "Windows".to_owned(),
            Key::Meta => "Super".to_owned(),
            Key::Letter(letter) => letter.to_string(),
            Key::Digit(digit) => digit.to_string(),
            Key::Function(number) => format!("F{number}"),
            Key::Up => "Up".to_owned(),
            Key::Down => "Down".to_owned(),
            Key::Left => "Left".to_owned(),
            Key::Right => "Right".to_owned(),
            Key::Enter if cfg!(target_os = "macos") => "Return".to_owned(),
            Key::Enter => "Enter".to_owned(),
            Key::Escape => "Esc".to_owned(),
            Key::Backspace if cfg!(target_os = "macos") => "Delete".to_owned(),
            Key::Backspace => "Backspace".to_owned(),
            Key::PageUp => "Page Up".to_owned(),
            Key::PageDown => "Page Down".to_owned(),
            Key::Comma => ",".to_owned(),
            Key::Slash => "/".to_owned(),
            Key::Equal => "=".to_owned(),
            Key::Minus => "-".to_owned(),
            Key::BracketLeft => "[".to_owned(),
            Key::BracketRight => "]".to_owned(),
            Key::Mouse(button) => format!("Mouse {}", button.number()),
        })
        .collect::<Vec<_>>()
        .join("+")
}
pub const SENSITIVITY: &str = "Sensitivity";
pub const SENSITIVITY_HELP: &str =
    "Voice activation sends your microphone only while its level reaches the mark.";
pub const SENSITIVITY_LEVEL_HELP: &str =
    "The bar is your microphone now. It is bright while it reaches the mark and is sent.";
pub const SENSITIVITY_NO_LEVEL: &str = "Your microphone level shows on the bar when Junto may \
     use the microphone and it opens.";
/// Why the level test of the sound settings shows no level: the chosen microphone did not
/// open.
pub fn microphone_test_failed(error: &junto_media::audio::AudioError) -> String {
    format!(
        "Your microphone did not open, so no level shows: {}. Choose another input device, or \
         connect this one again.",
        error
    )
}
pub const USE_PUSH_TO_TALK: &str = "Use push to talk";
pub const KEEP_VOICE_ACTIVATION: &str = "Keep voice activation";

/// The input mode in the call strip while push to talk is on.
pub fn push_to_talk_mark(keys: &junto_client_core::global_keys::KeyCombo) -> String {
    format!("Push to talk: hold {} to speak", key_combo(keys))
}
pub const PUSH_TO_TALK_MARK_HELP: &str =
    "Change the input mode in the app settings, under Voice and video.";

/// How the last join or call ended, when the person did not end it.
pub fn call_notice(notice: &CallNotice) -> String {
    let named = |channel: &Option<String>| {
        channel
            .clone()
            .unwrap_or_else(|| A_VOICE_CHANNEL.to_owned())
    };
    match notice {
        CallNotice::DirectJoinFailed { error } => format!("The direct call could not start. {}", flow_error(error)),
        CallNotice::DirectEnded { reason } => match reason {
            EndReason::Server(Some(LeaveReason::AccessEnded)) => "The direct call ended because your account no longer has access.".to_owned(),
            EndReason::Server(Some(LeaveReason::Disconnected)) => "A moderator removed you from the direct call.".to_owned(),
            EndReason::Server(Some(LeaveReason::ConnectionLost | LeaveReason::NeverConnected)) => "The direct call ended because this device lost its media connection.".to_owned(),
            EndReason::Elsewhere => "This device left the direct call because your account joined a call on another device.".to_owned(),
            EndReason::Refused(error) => format!("The direct call could not reconnect. {}", flow_error(error)),
            EndReason::NotRead => "The direct call ended for this device: the media connection was lost, and Junto could not read why your place in the call ended. Call again to continue.".to_owned(),
            EndReason::Server(_) => "The direct call ended for this device.".to_owned(),
        },
        CallNotice::JoinFailed { channel, error } => {
            let channel = named(channel);
            match error {
                FlowError::Refused {
                    code: ErrorCode::CallLocked,
                    ..
                } => format!("{channel} is locked. {LOCK_ROOM_SETTING_HELP}"),
                FlowError::Refused {
                    code: ErrorCode::CallFull,
                    ..
                } => {
                    format!("{channel} is full. You can join when someone leaves or invites you.")
                }
                other => format!("You could not join {channel}. {}", flow_error(other)),
            }
        }
        CallNotice::Moved { channel } => {
            format!("A moderator moved you to {}.", named(channel))
        }
        CallNotice::Ended { channel, reason } => {
            let channel = named(channel);
            match reason {
                EndReason::Server(Some(LeaveReason::Disconnected)) => {
                    format!("A moderator removed you from the call in {channel}.")
                }
                EndReason::Server(Some(LeaveReason::AccessEnded)) => format!(
                    "The call in {channel} ended for you: your account lost its access to the \
                     voice channel."
                ),
                EndReason::Server(Some(
                    LeaveReason::ConnectionLost | LeaveReason::NeverConnected,
                )) => format!(
                    "You are no longer in the call in {channel}: the media connection of \
                     this device was lost for too long."
                ),
                EndReason::Server(Some(LeaveReason::Moved)) => {
                    format!("You were moved out of {channel}.")
                }
                EndReason::Server(_) => {
                    format!("The call in {channel} ended for this device.")
                }
                EndReason::Elsewhere => format!(
                    "This device left the call in {channel}: your account joined a call on \
                     another device."
                ),
                EndReason::NotRead => format!(
                    "You are no longer in the call in {channel}: the media connection was \
                     lost, and Junto could not read why your place in the call ended. Join \
                     again to continue."
                ),
                EndReason::Refused(error) => format!(
                    "The connection to the call in {channel} was lost, and the server did \
                     not let this device rejoin. {}",
                    flow_error(error)
                ),
            }
        }
    }
}

// The main area.
pub const MEMBERS: &str = "Members";
pub const SHOW_MEMBERS: &str = "Show the members";
/// The title of the member list of a channel: the people who can see it (ADR 0790).
pub fn members_of(channel: &str) -> String {
    format!("Members of #{channel}")
}
pub const VIEWERS_FAILED: &str = "The people who can see this channel could not be read.";
pub const CLOSE_MEMBERS: &str = "Close the member list";
pub const MEMBERS_LOADING: &str = "Reading the members…";
pub const MEMBERS_FAILED: &str = "The members could not be read.";
pub const TRY_AGAIN: &str = "Try again";
pub const MEETING_MODE: &str = "Meeting mode";
pub const RECORDING_VISIBLE: &str = "visible to everyone";
pub const NO_SERVER_TITLE: &str = "No server yet";
pub const NO_SERVER: &str = "Type the address of a server in the server book. The \
     administrator of the server gives you the address, and a code if the server asks for \
     one.";
pub const NO_CHANNEL_TITLE: &str = "No channel";
pub const STATE_STALE: &str =
    "The connection to this server is interrupted. The lists show the last known state.";

// The states of a server in the main area.
pub const LOGGED_OUT_TITLE: &str = "This device is not logged in";
pub const LOGGED_OUT: &str =
    "The server answers, and the login with the key of this device did not succeed.";
pub const LOGGED_OUT_BY_PERSON_TITLE: &str = "You logged out of this server";
pub const LOGGED_OUT_BY_PERSON: &str = "Your account and the key of this device stay on this \
     device. Junto logs in again only when you press Log in.";
pub const LOG_IN: &str = "Log in";
pub const LOG_OUT: &str = "Log out";
pub const LOG_OUT_TITLE: &str = "Log out of this server?";
pub const LOG_OUT_CONFIRM: &str =
    "This ends the session of this device. The account and its key stay.";
pub const LOG_OUT_UNAVAILABLE: &str = "This device has no account here that is logged in.";
pub const LOCKED_STATE: &str = "Locked";
pub const CONNECTING_TITLE: &str = "Connecting to the server";
pub const CONNECTING: &str = "Junto logs in with the key of this device.";
pub const UNREACHABLE_TITLE: &str = "The server cannot be reached";
pub const UNREACHABLE: &str =
    "Junto tries again by itself. Check the network connection of this computer.";
pub const NOT_JOINED_TITLE: &str = "You have no account on this server";
pub const NOT_JOINED: &str = "Join with a code, or ask an administrator for access.";
pub const REMOVED_TITLE: &str = "Your account or this device was removed";
pub const REMOVED: &str = "The server no longer knows the key of this device. You can join \
     again with a code, or ask for access.";
pub const REQUEST_DENIED_TITLE: &str = "Your request was denied";
pub const REQUEST_DENIED: &str = "An administrator denied the request for access.";
pub const REQUEST_EXPIRED_TITLE: &str = "Your request expired";
pub const REQUEST_EXPIRED: &str = "No administrator answered the request in time.";
pub const LINK_EXPIRED_TITLE: &str = "The device link expired";
pub const LINK_EXPIRED: &str = "No logged-in device approved the link in time.";
pub const KEY_MISSING_TITLE: &str = "The key of this device is missing";
pub const KEY_MISSING: &str = "The server book names an account, and the key file of this \
     device for the server is gone. Join again with a code, or ask for access.";
/// A private moderation notice of the account (ADR 0120), with the message of the person
/// who acted.
pub fn moderation_notice(line: &crate::state::moderation::ModerationLine) -> String {
    use junto_client_core::protocol::account::ModerationNoticeKind as Kind;
    let what = match line.kind {
        Kind::WorkspaceRemoved => format!(
            "You were removed from the workspace “{}” on {}.",
            line.name, line.day
        ),
        Kind::ServerRemoved => format!(
            "Your account was removed from the server “{}” on {}.",
            line.name, line.day
        ),
        Kind::Banned => format!(
            "Your account was banned on the server “{}” on {}.",
            line.name, line.day
        ),
        Kind::Unknown => format!(
            "A moderator acted on your account on the server “{}” on {}.",
            line.name, line.day
        ),
    };
    match &line.message {
        Some(message) => format!("{what} Message from the moderator: {message}"),
        None => what,
    }
}

pub const INACTIVE_TITLE: &str = "You left this server";
pub const INACTIVE: &str = "Your account is inactive. Your messages, files, reactions, threads, \
     recordings and transcripts stay for the people who can read them. An invite code returns \
     you to the same account.";
pub const RETURN_WITH_CODE: &str = "Return with an invite code";
pub const DELETED_TITLE: &str = "This account was deleted";
pub const DELETED: &str = "The account was deleted on another device. Its messages and files \
     stay for the people who can read them. The key of this device no longer belongs to an \
     account; remove the server from the list.";
pub const BANNED_TITLE: &str = "Your account is banned on this server";
pub const BANNED: &str = "An administrator can lift the ban. The key of this device stays, \
     so the account is the same after that.";
pub const WAITING_FOR_LINK_TITLE: &str = "This device waits for a device link";
pub const WAITING_FOR_LINK: &str =
    "Approve the link on a device that is logged in to this account.";
pub const OTHER_SERVER_TITLE: &str = "The address answers as another server";
pub const OTHER_SERVER: &str = "The saved address now reports another server identifier. \
     Junto sends it no proof of the device key and no session.";
pub const NEEDS_UPDATE_TITLE: &str = "This server needs a newer version of Junto";
pub const TOO_OLD_TITLE: &str = "This server is too old for this version of Junto";
pub const INCOMPATIBLE_TITLE: &str = "This server and this version of Junto do not fit";
pub const INCOMPATIBLE: &str = "The other servers of the server book are not affected.";
pub const JOIN_THIS_SERVER: &str = "Join this server";
pub const CHECK_AGAIN: &str = "Check again";
pub const FORGET_ACCOUNT: &str = "Forget this account";
pub const REMOVE_SERVER: &str = "Remove from this device";

pub fn incompatibility(reason: Incompatibility) -> (&'static str, String) {
    match reason {
        Incompatibility::ClientTooOld { server_oldest } => (
            NEEDS_UPDATE_TITLE,
            format!("The oldest API version of the server is {server_oldest}. {INCOMPATIBLE}"),
        ),
        Incompatibility::ServerTooOld { server_newest } => (
            TOO_OLD_TITLE,
            format!("The newest API version of the server is {server_newest}. {INCOMPATIBLE}"),
        ),
        Incompatibility::NoCommonVersion => (
            INCOMPATIBLE_TITLE,
            format!("They have no API version in common. {INCOMPATIBLE}"),
        ),
        Incompatibility::NoVersions => (
            INCOMPATIBLE_TITLE,
            format!("The server reports no API version. {INCOMPATIBLE}"),
        ),
    }
}

/// The heading and the sentence for a device without an account.
pub fn no_account(notice: Option<Notice>) -> (&'static str, &'static str) {
    match notice {
        None => (NOT_JOINED_TITLE, NOT_JOINED),
        Some(Notice::Removed) => (REMOVED_TITLE, REMOVED),
        Some(Notice::RequestDenied) => (REQUEST_DENIED_TITLE, REQUEST_DENIED),
        Some(Notice::RequestExpired) => (REQUEST_EXPIRED_TITLE, REQUEST_EXPIRED),
        Some(Notice::LinkExpired) => (LINK_EXPIRED_TITLE, LINK_EXPIRED),
        Some(Notice::KeyMissing) => (KEY_MISSING_TITLE, KEY_MISSING),
    }
}

pub const fn no_account_status(notice: Option<Notice>) -> &'static str {
    match notice {
        None => STATUS_NOT_JOINED,
        Some(Notice::Removed) => STATUS_REMOVED,
        Some(Notice::RequestDenied) => STATUS_REQUEST_DENIED,
        Some(Notice::RequestExpired) => STATUS_REQUEST_EXPIRED,
        Some(Notice::LinkExpired) => STATUS_LINK_EXPIRED,
        Some(Notice::KeyMissing) => STATUS_KEY_MISSING,
    }
}

// Joining a server.
pub const JOIN_A_SERVER: &str = "Join a server";
pub const CLOSE: &str = "Close";
pub const WHAT_IS_NEW: &str = "What is new";

/// The heading of the notes of one version in "What is new".
pub fn release_title(version: &str) -> String {
    format!("Junto {version}")
}
pub const CANCEL: &str = "Cancel";
pub const SERVER_FOUND: &str = "Server found";
pub const OPERATOR_NOTICE: &str =
    "The person who operates this server has technical access to its data.";
pub const HAVE_A_CODE: &str = "I have a code";
pub const HAVE_A_CODE_HELP: &str =
    "An administrator gave you a code. Your account is created at once.";
pub const CODE_FIELD: &str = "Invite code or owner code";
pub const JOIN_WITH_CODE: &str = "Join with code";
pub const JOINING: &str = "Joining…";
pub const REQUEST_ACCESS: &str = "Request access";
pub const REQUESTING: &str = "Sending…";
pub const REQUEST_SENT_TITLE: &str = "Request sent · an administrator must approve it";
pub const CANCEL_REQUEST: &str = "Cancel request";
pub const ADD_TO_SERVER_BOOK: &str = "Add to the server book";
pub const KEY_OF_OTHER_ADDRESS_TITLE: &str =
    "This device holds a key of this server for another address";
pub const DISCARD_KEY: &str = "Discard the stored key";
pub const DISCARD_KEY_HERE: &str = "Discard on this device only";
pub const CANCEL_REQUEST_HERE: &str = "Cancel on this device only";
/// Said beside the actions that give up a request without telling the server, after the
/// server could not be told (ADR 0712).
pub const SERVER_NOT_TOLD: &str = "The server was not told. If you continue on this device \
     only, the server keeps the request until it expires, and an approval of it makes an \
     account that no device of yours can open.";
pub const SAVING: &str = "Saving…";
pub const CODE_MISSING: &str = "Type the code that the administrator gave you.";
pub const NAME_MISSING: &str = "Choose a name in the settings first.";

/// The name of this device as a server lists it: the kind of system and nothing of the
/// machine or of the person.
pub fn device_name() -> String {
    let system = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    format!("{APP_NAME} on {system}")
}

pub fn request_access_help(server: &str) -> String {
    format!(
        "You have no code. An administrator of {server} must approve the request before you \
         can enter."
    )
}

pub fn request_sent(server: &str, name: &str) -> String {
    let sender = if name.is_empty() {
        String::new()
    } else {
        format!("Sent as {name}. ")
    };
    format!(
        "{sender}{server} stays in your server book as “{STATUS_WAITING_FOR_APPROVAL}” and \
         opens when the request is approved. You can close this window."
    )
}

pub fn key_of_other_address(stored: &str) -> String {
    format!(
        "The key was created for {stored}. Junto does not use it at another address, because \
         an address that copies the identifier of a server would get its signatures. Discard \
         the key only when the server moved to this address; this device then joins as a new \
         device."
    )
}

pub fn link_code(code: &str) -> String {
    format!("Link code: {code}")
}

// The first start and the settings.
pub const WELCOME_TITLE: &str = "Welcome to Junto";
pub const WELCOME_NEW: &str = "I am new to Junto";
pub const WELCOME_OTHER_COMPUTER: &str = "I use Junto on another computer";
pub const WELCOME_OTHER_COMPUTER_HELP: &str = "Link this device to your account with a code that you type on the other \
     computer. Your name and picture come from your servers.";
pub const WELCOME: &str = "People on a server see this name. A new account on a server starts \
     with it. You can change it in Settings, “Name and picture for new servers”.";
pub const NAME_FIELD: &str = "Name";
pub const CONTINUE: &str = "Continue";
pub const SETTINGS: &str = "Settings";
pub const SETTINGS_SECTIONS: &str = "Sections of the settings";
pub const PICTURE: &str = "Picture";
pub const ABOUT: &str = "About";
pub const NOTIFICATIONS_SHOWN: &str = "Junto shows notifications of the system.";
pub const NOTIFICATIONS_OFF_BY_SYSTEM: &str =
    "The system does not show the notifications of Junto.";
pub const NOTIFICATIONS_HELP: &str = "What a server notifies you of is chosen in the menu of that server. Quiet times hold for every server.";
/// The section of Settings that holds the name and the picture that a new account of this
/// device starts with (ADR 0717).
pub const NEW_SERVER_PROFILE: &str = "Name and picture for new servers";
pub const PROFILE_NAME_HELP: &str = "A new account on a server starts with this name and this \
     picture. Your profile on a server you joined is in Server settings, Your account.";
pub const SAVE: &str = "Save";
pub const SAVED: &str = "Saved";
pub const APPEARANCE: &str = "Appearance";
pub const START_AND_CLOSE: &str = "Start and close";
pub const SCALE: &str = "Scale";
pub const SCALE_HELP: &str = "The size of text and controls in this window.";
pub const THEME: &str = "Theme";
pub const THEME_HELP: &str = "System follows the light or dark appearance of the system.";

pub fn theme_choice(choice: junto_client_core::settings::ThemeChoice) -> &'static str {
    use junto_client_core::settings::ThemeChoice;
    match choice {
        ThemeChoice::Light => "Light",
        ThemeChoice::Dark => "Dark",
        ThemeChoice::System => "System",
    }
}
pub const DATA_DIRECTORY: &str = "Data directory";
pub const DATA_DIRECTORY_HELP: &str =
    "The server book, the profile and the device keys of this installation are in this directory.";

pub fn scale_percent(scale: u32) -> String {
    format!("{scale} %")
}

// The menu of a server.
pub const KEEP_CONNECTED: &str = "Keep connected in the background";
pub const ON: &str = "On";
pub const OFF: &str = "Off";
pub const REMOVE: &str = "Remove";

pub const REMOVE_SERVER_TITLE: &str = "Remove this server from this device?";

pub const REMOVE_SERVER_CONFIRM: &str = "The entry in the server book and the key of this \
     device for the server are deleted. Your account on the server stays. This device can \
     use it again only through a device link or a recovery.";

pub const REMOVE_INACTIVE_SERVER_CONFIRM: &str = "The entry in the server book and the key of \
     this device for the server are deleted. Your inactive account stays on the server, but \
     this device can no longer return to it: a later join with an invite code makes a new \
     account.";

pub const FORGET_ACCOUNT_TITLE: &str = "Forget the account on this server?";
pub const ACCOUNT_CHANGED: &str = "This device now belongs to another account on this server \
     than at its last contact. The lists are the lists of that account.";

pub const FORGET_ACCOUNT_CONFIRM: &str = "The key of this device for the server is deleted. \
     The server stays in the server book, and this device can join it as a new account. A \
     banned account stays banned.";
pub const FORGET: &str = "Forget";

// Recovery notices.
pub const RECOVERY_SEEN: &str = "I have seen this";
pub const RECOVERY_SENDING: &str = "Sending…";

pub fn recovery(server: &str, when: &str, by_host: bool) -> String {
    let how = if by_host {
        "with the host command of the server"
    } else {
        "by the server owner"
    };
    format!(
        "A recovery gave a new device access to your account on {server} on {when}, {how}. If \
         you did not ask for it, tell an administrator of the server."
    )
}

/// The sentence for a failed action of a flow.
pub fn flow_error(error: &FlowError) -> String {
    match error {
        FlowError::NotAvailable => "This action is not available now.".to_owned(),
        FlowError::Busy => "Another action for this server is in progress.".to_owned(),
        FlowError::InvalidInput(reason) => sentence(reason),
        FlowError::Unreachable(error) if error.is_local_network_refusal() => {
            "macOS did not let Junto connect to the local network. Turn on Junto in System \
             Settings, Privacy & Security, Local Network, then try again."
                .to_owned()
        }
        FlowError::Unreachable(error) => match error.kind {
            TransportErrorKind::Connect => "No connection to the server. Check the address \
                 and the network connection."
                .to_owned(),
            TransportErrorKind::Timeout => {
                "The server did not answer in time. Try again.".to_owned()
            }
            TransportErrorKind::Interrupted => {
                "The connection to the server was interrupted. Try again.".to_owned()
            }
            TransportErrorKind::TooLarge => {
                "The server sent an answer that is larger than Junto reads.".to_owned()
            }
        },
        FlowError::Unavailable => "The server failed or its answer was lost. Try again.".to_owned(),
        // A ceiling of the server has a sentence of its own; a limit on attempts names
        // the wait (ADR 0111, ADR 0112).
        FlowError::Limited {
            code: code @ (ErrorCode::JoinRequestsFull | ErrorCode::DeviceLinksFull),
            ..
        } => refusal(*code),
        FlowError::Limited { retry_after, .. } => match retry_after {
            Some(wait) => format!(
                "The server limits attempts. Try again in {} seconds.",
                wait.as_secs().max(1)
            ),
            None => "The server limits attempts. Try again later.".to_owned(),
        },
        FlowError::Refused { code, .. } => refusal(*code),
        FlowError::UnknownCode {
            status, message, ..
        } => {
            if message.is_empty() {
                format!(
                    "The server refused with an error that this version of Junto does not \
                     know (status {status})."
                )
            } else {
                format!(
                    "The server refused with an error that this version of Junto does not \
                     know (status {status}). The server says: “{message}”"
                )
            }
        }
        FlowError::OriginRejected => "The server does not accept a login through this \
             address. The address is not one of the public addresses of the server; its \
             administrator sets them."
            .to_owned(),
        FlowError::OtherServer => {
            "The address answers as another server than the saved one.".to_owned()
        }
        FlowError::AlreadySaved { .. } => "This server is already in your server book.".to_owned(),
        FlowError::Incompatible(reason) => {
            let (title, detail) = incompatibility(*reason);
            format!("{title}. {detail}")
        }
        FlowError::Challenge(_) => "The server sent a login challenge that does not match the \
             request. Junto did not sign it."
            .to_owned(),
        FlowError::InvalidResponse => {
            "The server answered in a form that Junto cannot read.".to_owned()
        }
        FlowError::NotLoggedIn => "This device is not logged in to the server.".to_owned(),
        FlowError::AccessLost => "The account lost its access to the server.".to_owned(),
        FlowError::AccountChanged { .. } => "This device now belongs to another account on \
             the server. The action was not done."
            .to_owned(),
        FlowError::KeyOfOtherAddress { stored } => format!(
            "This device holds a key of this server that was created for {stored}. It is not \
             used at this address."
        ),
        FlowError::UnknownServer => "The server is not in the server book.".to_owned(),
        FlowError::Expired => "The code expired.".to_owned(),
        FlowError::AlreadyLinked => "This device already has an account on the server.".to_owned(),
        FlowError::NotSignedByDevice => "The message of the other device is not signed by the \
             device code that was compared."
            .to_owned(),
        FlowError::NoServerChosen => "No server is chosen.".to_owned(),
        FlowError::TooManyServers { most } => {
            format!(
                "At most {most} servers can be linked at once. Uncheck some, and link them later."
            )
        }
        FlowError::OtherKeyApproved => "The server added a device with another device code than \
             the one that you compared. No other server was asked. Remove that device in \
             Linked devices."
            .to_owned(),
        FlowError::RelayNotAvailable => "The first server cannot pass the other servers to the \
             new device."
            .to_owned(),
        FlowError::OnNewDevice(reason) => {
            format!("The new device could not ask the server for a link: {reason}")
        }
        FlowError::Incomplete { failed, total } => {
            format!("{failed} of {total} servers did not succeed.")
        }
        FlowError::Storage(reason) => {
            format!("A file of the data directory could not be used: {reason}.")
        }
        FlowError::DataHeld => "Another program is changing the data of Junto on this device, \
             so the change was not saved. Try again when it has finished, or close it."
            .to_owned(),
        FlowError::Stopped => "Junto is shutting down.".to_owned(),
    }
}

/// The sentence for a refusal of a server with a code that this build knows.
pub fn refusal(code: ErrorCode) -> String {
    let known = match code {
        ErrorCode::InviteNotFound => "The server does not know this invite code. Check it.",
        ErrorCode::InviteExpired => "This invite code has expired. Ask for a new one.",
        ErrorCode::InviteExhausted => {
            "This invite code was used as often as it allows. Ask for a new one."
        }
        ErrorCode::InviteRevoked => "This invite code was revoked. Ask for a new one.",
        ErrorCode::OwnerCodeInvalid => {
            "The server does not accept this owner code. A restart of the server prints a new \
             one."
        }
        ErrorCode::OwnerAlreadyClaimed => {
            "The server already has an owner. Join with an invite code."
        }
        ErrorCode::KeyAlreadyRegistered => {
            "The key of this device already belongs to an account on the server."
        }
        ErrorCode::JoinRequestPending => "A request of this device already waits on the server.",
        ErrorCode::JoinRequestsFull => {
            "The server holds as many waiting requests for access as it allows. Try again \
             later, or ask an administrator for an invite code."
        }
        ErrorCode::DeviceLinksFull => {
            "The server holds as many waiting device links as it allows. Try again in a few \
             minutes."
        }
        ErrorCode::RateLimited => "The server limits attempts. Try again later.",
        ErrorCode::AccountBanned => "The account of this device is banned on the server.",
        ErrorCode::UnknownDevice => "The server does not know the key of this device.",
        ErrorCode::LinkCodeInvalid => "The server does not know this link code, or it expired.",
        ErrorCode::PublicKeyMismatch => {
            "The key behind the link code is not the key that was confirmed."
        }
        ErrorCode::Forbidden | ErrorCode::OwnerOnly | ErrorCode::ExceedsOwnPermissions => {
            "Your account may not do this on the server."
        }
        ErrorCode::OwnerProtected | ErrorCode::OwnAccountTarget => {
            "The server does not allow this for that account."
        }
        ErrorCode::NotFound => "The server does not know what was asked for.",
        ErrorCode::Conflict => "The request does not fit the present state of the server.",
        ErrorCode::ChannelArchived => {
            "The channel is archived. It takes no change until it is restored."
        }
        ErrorCode::LastDevice => {
            "This is the only device of the account. The last device cannot be removed."
        }
        ErrorCode::LimitReached => "A limit of the server is reached.",
        ErrorCode::InvalidRequest => "The server did not accept the request.",
        ErrorCode::ImageTooLarge => "The image is larger than the server stores.",
        ErrorCode::ImageUnsupported => {
            "The image is not a PNG, JPEG or WebP image of an accepted size."
        }
        ErrorCode::CallLocked => "The voice channel is locked.",
        ErrorCode::CallFull => "The voice channel is full.",
        ErrorCode::NotInCall => "This account is not in that call.",
        ErrorCode::MediaUnavailable => {
            "The media server of this server cannot be reached now. Try again in a moment."
        }
        ErrorCode::RecordingsUnavailable => RECORDINGS_AWAY,
        ErrorCode::RecorderUnavailable => "This server has no recorder.",
        ErrorCode::PermissionReplaced => {
            "Another permission took the place of this one on the server. Open the page again."
        }
        ErrorCode::ChallengeInvalid | ErrorCode::ChallengeExpired | ErrorCode::InvalidSignature => {
            "The server did not accept the proof of the device key. Try again."
        }
        ErrorCode::Unauthenticated => "The session of this device has ended.",
        _ => "",
    };
    if known.is_empty() {
        format!("The server refused the request ({}).", code_name(code))
    } else {
        known.to_owned()
    }
}

// Messages (ADR 0740).
pub const MESSAGES: &str = "Messages";
pub const MESSAGES_LOADING: &str = "Reading the messages…";
pub const MESSAGES_FAILED_TITLE: &str = "The messages could not be read";
pub const MESSAGES_FAILED: &str = "The server did not answer, or it refused the request.";
pub const MESSAGES_GONE: &str = "Your account cannot open this channel or conversation.";
pub const MESSAGES_STALE: &str = "These messages may miss recent changes.";
pub const READ_AGAIN: &str = "Try again";
pub const NO_MESSAGES_TITLE: &str = "No messages yet";
pub const NO_MESSAGES: &str = "No messages yet. Write the first one.";
pub const HISTORY_START: &str = "This is the start of the history.";
pub const EARLIER_MESSAGES: &str = "Earlier messages";
pub const READING_EARLIER: &str = "Reading earlier messages…";
pub const LATER_MESSAGES: &str = "Later messages";
pub const READING_LATER: &str = "Reading later messages…";
pub const GO_TO_END: &str = "Go to newest messages";
pub const NEW_MESSAGES: &str = "New";
pub const MARK_AS_READ: &str = "Mark as read";
pub const EDITED: &str = "edited";
pub const DELETED_MESSAGE: &str = "This message was deleted.";
pub const QUOTE_DELETED: &str = "Deleted message";
pub const QUOTE_UNKNOWN: &str = "A message that is not loaded";
pub const UNKNOWN_ROLE: &str = "unknown role";
pub const MENTION_EVERYONE: &str = "@channel";
pub const EVERYONE: &str = "channel";
pub const EVERYONE_HELP: &str = "Everyone who can read this channel";
pub const SOMEBODY: &str = "somebody";
pub const REPLY: &str = "Reply";
pub const EDIT: &str = "Edit";
pub const DELETE: &str = "Delete";
pub const REACT: &str = "Add a reaction";
pub const MESSAGE_ACTIONS: &str = "Actions of this message";
pub const DELETE_MESSAGE_TITLE: &str = "Delete this message?";
pub const DELETE_MESSAGE_CONFIRM: &str =
    "The message and its files are removed for everyone. This cannot be undone.";
pub const DELETE_PERMANENT_TITLE: &str = "Delete this permanent message?";
pub const DELETE_PERMANENT_CONFIRM: &str = "Its text and files are removed for everyone. \
     The channel shows a line that you deleted a permanent message, and the audit log keeps \
     an entry. This cannot be undone.";
pub const SENDING: &str = "sending…";
pub const WAITING_FOR_FILES: &str = "uploading its files…";
pub const NOT_CONFIRMED: &str = "No answer from the server. The message may have arrived.";
pub const NOT_SENT: &str = "Not sent: no connection to the server.";
pub const FILE_NOT_SENT: &str = "Not sent: a file was not uploaded.";
pub const SEND_AGAIN: &str = "Send again";
pub const DISCARD: &str = "Discard";
pub const SEND: &str = "Send";
pub const SEND_HINT: &str = "Enter sends · Shift + Enter adds a line";
pub const SAVE_EDIT: &str = "Save";
pub const EDIT_TAKES_NO_FILES: &str = "An edit changes the text only. Send files in a new message.";
pub const EDIT_HINT: &str = "Enter saves · Escape cancels · Shift + Enter adds a line";
pub const BOLD: &str = "Bold";
pub const ITALIC: &str = "Italic";
pub const STRIKETHROUGH: &str = "Strikethrough";
pub const INLINE_CODE: &str = "Inline code";
pub const CODE_BLOCK: &str = "Code block";
pub const LINK: &str = "Link";
pub const LIST: &str = "List";
pub const QUOTE: &str = "Quote";
pub const ATTACH_FILE: &str = "Attach a file";
pub const EMOJI: &str = "Emoji";
pub const FIND_EMOJI: &str = "Find an emoji";
pub const NO_EMOJI_FOUND: &str = "No emoji has this name.";
pub const EMOJI_FOUND: &str = "Found";
pub const NO_EMOJI_FONT: &str = "This system has no font that draws emoji.";

/// The tooltip of the stand-in of an emoji that the fonts do not draw (ADR 0758).
pub fn emoji_stand_in(name: &str) -> String {
    format!("{name}. The fonts of this system do not draw this emoji.")
}
pub const MENTION_SOMEONE: &str = "Mention a person or a role";
pub const NO_MENTION_FOUND: &str = "No member or role has this name.";
pub const REMOVE_FILE: &str = "Remove this file";
pub const REMOVE_FAILED_FILE: &str = "A file was not uploaded. Remove it, or attach it again.";
pub const MEMBER: &str = "member";
/// The other person of a direct conversation, in the mention picker.
pub const IN_THIS_CONVERSATION: &str = "in this conversation";
pub const ROLE: &str = "role";
pub const DROP_FILES: &str = "Drop files to attach them";
pub const PASTED_PICTURE: &str = "pasted-picture.png";
pub const DOWNLOAD: &str = "Download";
pub const DOWNLOADING: &str = "Downloading…";
pub const DOWNLOAD_CHECKING: &str = "Checking the file…";
pub const DOWNLOAD_SAVED: &str = "Saved";
pub const SHOW_IN_FOLDER: &str = "Show in folder";
pub const CANCEL_DOWNLOAD: &str = "Cancel the download";
pub const DOWNLOAD_INTERRUPTED: &str = "The connection was cut. The download continues by itself.";
pub const UPLOAD_INTERRUPTED: &str = "The connection was cut. The upload continues by itself.";
pub const UPLOAD_READING: &str = "reading the file…";
pub const UPLOAD_CHECKING: &str = "the server checks the file…";
pub const UPLOAD_COMPLETE: &str = "uploaded";
pub const NO_DOWNLOAD_DIRECTORY: &str =
    "This system names no download directory. The file was not saved.";
pub const PICTURE_LOADING: &str = "The picture arrives…";
pub const PICTURE_FAILED: &str = "The picture could not be shown. You can download the file.";
// The viewer of the pictures of a message (ADR 0740).
pub const OPEN_PICTURE: &str = "Open the picture";
pub const CLOSE_PICTURE: &str = "Close the picture";
pub const PREVIOUS_PICTURE: &str = "Previous picture";
pub const NEXT_PICTURE: &str = "Next picture";

/// The place of the shown picture among the pictures of its message.
pub fn picture_position(shown: usize, count: usize) -> String {
    format!("{shown} of {count}")
}
pub const OPENS_IN_BROWSER: &str = "Opens in your browser";

// Threads, pins, permanent messages and direct conversations (ADR 0741).
pub const THREAD: &str = "Thread";
pub const THREADS: &str = "Threads";
pub const CLOSE_THREADS: &str = "Close the followed threads";
pub const FOLLOWED_THREADS_UNSUPPORTED_TITLE: &str = "Not available on this server";
pub const FOLLOWED_THREADS_UNSUPPORTED: &str = "This server is of an earlier release and does not list followed threads. Its administrator can update it.";
pub const FOLLOWED_THREADS_FAILED: &str = "The followed threads could not be read.";
pub const NO_FOLLOWED_THREADS_TITLE: &str = "No followed threads";
pub const NO_FOLLOWED_THREADS: &str = "The threads that you follow in the channels of this workspace are listed here, unread ones first.";
pub const FOLLOWED_THREADS_READING: &str = "Reading the followed threads…";
/// The accessible name of the row of the side panel "Threads".
pub fn followed_thread_label(title: &str, channel: &str, unread: u64) -> String {
    match unread {
        0 => format!("{title}, #{channel}"),
        unread => format!("{title}, #{channel}, {}", unread_count(unread)),
    }
}
pub const CLOSE_THREAD: &str = "Close the thread";
pub const REPLY_IN_THREAD: &str = "Reply in thread";
pub const OPEN_THREAD: &str = "Open the thread";
pub const THREAD_LOADING: &str = "Reading the thread…";
pub const THREAD_GONE_TITLE: &str = "This thread does not exist any more";
pub const THREAD_GONE: &str = "Its first message was deleted, or the channel is not open to you.";
pub const THREAD_FAILED: &str = "The thread could not be read.";
pub const NO_REPLIES: &str = "No replies yet. Write the first one.";
pub const FORK_INTO_CHANNEL: &str = "Fork into a channel…";
pub const FORK_KIND: &str = "Kind of the new channel";
pub const FORK_TEXT: &str = "Text channel";
pub const FORK_VOICE: &str = "Voice channel";
pub const FORK_TITLE: &str = "Fork this thread into a channel";
pub const FORK_ABOUT: &str = "The new channel gets a copy of the first message and of every \
     reply, in the category and with the permissions of this channel. The thread stays and \
     shows a link to the channel. A thread can be forked once.";
pub const FORK_NAME: &str = "Name of the new channel";
pub const FORK_CREATE: &str = "Create the channel";
pub const FORK_SENDING: &str = "Creating the channel…";
pub const FORK_NOT_ALLOWED: &str = "Your roles do not allow this. A fork needs \"manage channel\" in this channel and in \
     its workspace.";
pub const FORK_EXISTS: &str = "This thread was forked already. A thread has one fork.";
pub const FORK_THREAD_GONE: &str = "This thread does not exist any more.";
pub const FORK_NAME_REFUSED: &str =
    "The server does not take this name. A name has 1 to 64 characters.";
pub const FORKED_INTO: &str = "Forked into";
pub const PINS: &str = "Pins";
pub const OPEN_FILE: &str = "Open file";
pub const MOVED_TO_AFK: &str = "You were moved to AFK after being inactive.";
pub const REJOIN_PREVIOUS_CHANNEL: &str = "Rejoin previous channel";
pub const NO_ANSWER: &str = "No answer";
pub const FIRST_CAMERA: &str = "First available camera";
pub const FILES: &str = "Files";
pub const SHOW_PINS: &str = "Show the pinned messages";
pub const CLOSE_PINS: &str = "Close the pinned messages";
pub const PINS_LOADING: &str = "Reading the pinned messages…";
pub const PINS_FAILED: &str = "The pinned messages could not be read.";
pub const NO_PINS_TITLE: &str = "No pinned messages";
pub const NO_PINS: &str = "A person with \"manage messages\" pins a message from its actions.";
pub const PIN: &str = "Pin";
pub const UNPIN: &str = "Unpin";
pub const PINNED: &str = "Pinned";
pub const PIN_LIMIT: &str = "This channel has 100 pinned messages. Unpin one first.";
pub const PIN_NOT_ALLOWED: &str = "Your roles do not allow this. A pin needs \"manage messages\".";
pub const GO_TO_MESSAGE: &str = "Go to message";
pub const PERMANENT_MESSAGES: &str = "Permanent messages";
pub const PERMANENT_ON: &str = "Permanent messages are on.";
pub const PERMANENT_ABOUT: &str = " Nobody can edit a message in this channel. Only an \
     administrator can delete one. Each deletion leaves a line here and an entry in the \
     audit log.";
pub const NO_EDIT_OR_DELETE: &str = "No edit or delete here";
pub const NO_EDIT: &str = "No edit here";
pub const FILES_REMOVED_BY_RETENTION: &str =
    "Files of this message were removed after the retention time of this workspace.";
pub const PERMANENT_COMPOSER: &str = "Permanent messages: a sent message cannot be edited";
pub const DIRECT_MESSAGES: &str = "Direct messages";
pub const NO_DIRECT_CONVERSATIONS: &str = "No conversations yet";
pub const NO_SERVERS_IN_BOOK: &str = "No servers yet. Add one with its address below.";
pub const NO_SERVER_CHANNELS: &str = "The channels of a server are listed here.";
pub const CHANNELS_AFTER_ANSWER: &str = "The channels are listed when the server answers.";

/// The name of the edge that changes the width of a panel, for the accessibility tree.
pub fn panel_edge(panel: junto_client_core::settings::Panel) -> &'static str {
    use junto_client_core::settings::Panel;
    match panel {
        Panel::ServerBook => "Width of the server book",
        Panel::Channels => "Width of the channel list",
        Panel::Thread => "Width of the thread",
        Panel::Pins => "Width of the pinned messages",
        Panel::Notices => "Width of the notifications",
        Panel::Search => "Width of the search",
        Panel::Members => "Width of the member list",
        Panel::Transcript => "Width of the transcript",
        Panel::Call | Panel::CallWindow => "Width of the call panel",
    }
}
pub const MESSAGE_PERSON: &str = "Message";
pub const NEW_DIRECT: &str = "New message";
pub const NEW_DIRECT_TITLE: &str = "New message";
pub const NEW_DIRECT_ABOUT: &str = "The people you can write to on this server: the members of \
     your workspaces and the administrators of the server. Choose several people with + to \
     start a group.";
pub const CONTACT_PART: &str = "Name";
pub const CONTACTS: &str = "People you can write to";
pub const NO_CONTACTS: &str = "Nobody with this name can receive your messages.";
pub const CONTACTS_NOT_READ: &str = "The people could not be read.";
pub const MORE_CONTACTS: &str = "Show more";
/// The statement of a direct conversation with a person that the server did not open, with
/// its reason.
pub fn conversation_not_opened(name: &str, reason: &str) -> String {
    format!("The conversation with {name} was not opened. {reason}")
}
pub const NO_CONTACT: &str =
    "You cannot write to this person: you share no workspace with them on this server.";
pub const CONVERSATION_CLOSED: &str = "You and this person share no workspace on this server any more. The messages are kept \
     and are shown again when you share one.";
pub const NO_DIRECT_MESSAGES: &str = "Write the first message of this conversation.";

/// The text of the field in which a person writes to another person.
pub fn direct_placeholder(name: &str) -> String {
    format!("Message {name}")
}

pub fn replies(count: u64) -> String {
    if count == 1 {
        "1 reply".to_owned()
    } else {
        format!("{count} replies")
    }
}

pub fn last_reply(time: &str) -> String {
    format!("Last reply {time}")
}

pub fn thread_of(channel: &str) -> String {
    format!("Thread in #{channel}")
}

/// What a thread holds that the person has not read, as its sign says it.
pub fn thread_unread(unread: u64, mentions: u64) -> String {
    if mentions > 0 {
        mention_badge(mentions)
    } else {
        format!("{} new", unread_count(unread))
    }
}

/// The text of the field in which a person writes a message of a channel.
pub fn message_placeholder(name: &str, voice: bool) -> String {
    if voice {
        format!("Message {name}")
    } else {
        format!("Message #{name}")
    }
}

pub fn replying_to(name: &str) -> String {
    format!("Replying to {name}")
}

/// A date as a day separator shows it: `Thursday, 8 October`, with the year when it is
/// not the year of `today`.
pub fn day(date: time::Date, today: Option<time::Date>) -> String {
    let named = format!("{}, {} {}", date.weekday(), date.day(), date.month());
    if today.is_some_and(|today| today.year() == date.year()) {
        named
    } else {
        format!("{named} {}", date.year())
    }
}

/// The size of a file with one unit: `1.2 MB`, `284 KB`, `12 bytes`.
pub fn file_size(bytes: u64) -> String {
    const KB: u64 = 1000;
    const MB: u64 = KB * 1000;
    const GB: u64 = MB * 1000;
    let tenths = |unit: u64| {
        let value = bytes as f64 / unit as f64;
        if value >= 10.0 {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        }
    };
    if bytes >= GB {
        format!("{} GB", tenths(GB))
    } else if bytes >= MB {
        format!("{} MB", tenths(MB))
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else if bytes == 1 {
        "1 byte".to_owned()
    } else {
        format!("{bytes} bytes")
    }
}

/// A count of unread messages or mentions. The server counts up to 99 and tells 100 for
/// more (ADR 0408).
pub fn unread_count(count: u64) -> String {
    if count >= 100 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// The unread messages of the chat of a call, for the button that opens the closed panel.
/// What the Members tab of the call panel counts: the requests to join and the raised hands
/// that the person may answer.
pub fn members_waiting(count: u64) -> String {
    if count == 1 {
        "1 request or raised hand".to_owned()
    } else {
        format!("{} requests and raised hands", unread_count(count))
    }
}

pub fn unread_messages(count: u64) -> String {
    if count == 1 {
        "1 new message".to_owned()
    } else {
        format!("{} new messages", unread_count(count))
    }
}

/// The sign of a channel that mentions the person.
pub fn mention_badge(mentions: u64) -> String {
    format!("@ {}", unread_count(mentions))
}

/// The messages for the person alone that a count states: the mentions and the direct
/// messages.
pub fn for_person(count: u64) -> String {
    if count == 1 {
        "1 mention or direct message".to_owned()
    } else {
        format!("{} mentions and direct messages", unread_count(count))
    }
}

pub fn unread_tooltip(messages: u64, mentions: u64) -> String {
    let plural = |count: u64, one: &str, many: &str| {
        if count == 1 {
            format!("1 {one}")
        } else {
            format!("{} {many}", unread_count(count))
        }
    };
    if mentions > 0 {
        plural(mentions, "mention", "mentions")
    } else {
        plural(messages, "new message", "new messages")
    }
}

pub fn reaction_label(emoji: &str, count: u32, own: bool) -> String {
    if own {
        format!("{emoji} {count}, with yours. Press to take yours away.")
    } else {
        format!("{emoji} {count}. Press to add yours.")
    }
}

pub fn transfer_progress(done: u64, total: u64) -> String {
    format!("{} of {}", file_size(done), file_size(total))
}

/// What a system line of a channel states, and the mark at its start. `{actor}` and
/// `{subject}` stand for the names of the accounts of the line.
pub fn system_line(action: &str) -> (crate::state::feed::SystemKind, &'static str) {
    use crate::state::feed::SystemKind::{Plain, Recording, Start};
    match action {
        "call_started" => (Start, "Call started by {actor}"),
        "call_ended" => (Plain, "Call ended{duration}"),
        "screen_share_started" => (Start, "{actor} started sharing"),
        "screen_share_ended" => (Plain, "{actor} stopped sharing"),
        "entry_requested" => (Plain, "{actor} asked to join"),
        "entry_accepted" => (Plain, "{actor} let {subject} in"),
        "entry_denied" => (Plain, "{actor} did not let {subject} in"),
        "call_locked" => (Plain, "{actor} locked the call"),
        "call_unlocked" => (Plain, "{actor} unlocked the call"),
        "joined_by_invitation" => (Plain, "{actor} joined by invitation"),
        "person_joined" => (Plain, "{actor} joined the call"),
        "person_left" => (Plain, "{actor} left the call"),
        // A person who left and joined again within a minute, drawn as one line; no server
        // writes this action.
        "person_rejoined" => (Plain, "{actor} left the call and joined again"),
        "meeting_started" => (Start, "{actor} turned meeting mode on"),
        "meeting_ended" => (Plain, "Meeting mode ended"),
        "meeting_turned_off" => (Plain, "{actor} turned meeting mode off"),
        "meeting_ended_share_stopped" => (Plain, "Meeting mode ended: {actor} stopped sharing"),
        "meeting_ended_presenter_left" => (Plain, "Meeting mode ended: {actor} left the call"),
        "recording_started" => (Recording, "Recording started by {actor}"),
        "recording_stopped" => (Recording, "Recording stopped"),
        "recording_failed" => (Recording, "Recording failed"),
        "recording_ready" => (Recording, "The recording of the call is ready"),
        "recording_removed" => (Recording, "{actor} removed a recording"),
        "transcript_requested" => (Plain, "{actor} asked for a transcript"),
        "transcript_ready" => (Recording, "The transcript of the recording is ready"),
        "transcript_partial" => (
            Recording,
            "The transcript of the recording is ready, with parts missing",
        ),
        "transcript_failed" => (Recording, "The transcript of the recording failed"),
        "message_pinned" => (Plain, "{actor} pinned a message"),
        "channel_renamed" => (
            Plain,
            "{actor} renamed this channel from {previous_name} to {name}",
        ),
        "channel_created" => (Plain, "{actor} created this channel"),
        "channel_updated" => (Plain, "{actor} changed this channel"),
        "permanent_messages_turned_on" => (Plain, "{actor} turned on permanent messages"),
        "permanent_messages_turned_off" => (Plain, "{actor} turned off permanent messages"),
        "channel_override_set" => (Plain, "{actor} changed the permissions of this channel"),
        "channel_call_settings_updated" => (Plain, "{actor} changed the settings of the call"),
        "call_microphone_blocked" => (Plain, "{actor} blocked the microphone of {subject}"),
        "call_microphone_unblocked" => (Plain, "{actor} unblocked the microphone of {subject}"),
        "call_sound_blocked" => (Plain, "{actor} blocked the call sound of {subject}"),
        "call_sound_unblocked" => (Plain, "{actor} unblocked the call sound of {subject}"),
        "call_member_disconnected" => (Plain, "{actor} removed {subject} from the call"),
        "call_member_moved_out" => (Plain, "{actor} moved {subject} to another voice channel"),
        "call_member_moved_in" => (Plain, "{actor} moved {subject} into this voice channel"),
        "permanent_message_deleted" => (Plain, "{actor} deleted a permanent message"),
        "channel_archived" => (Plain, "{actor} archived this channel"),
        "channel_restored" => (Plain, "{actor} restored this channel"),
        "channel_deletion_due" => (Plain, "The server deletes this archived channel in 7 days"),
        "export_requested" => (Plain, "{actor} asked for an export of this channel"),
        // The lines of a call between the two accounts of a direct conversation
        // (ADR 0518). The actor of the first two is the caller.
        "direct_call_started" => (Start, "{actor} started a call"),
        "direct_call_not_answered" => (Plain, "{subject} did not answer the call of {actor}"),
        "direct_call_declined" => (Plain, "{actor} declined the call"),
        "direct_call_ended" => (Plain, "The call ended{duration}"),
        _ => (Plain, "An event that this version of Junto does not know"),
    }
}

/// The people beyond the first three names of a line: " and 2 others".
pub fn and_others(count: usize) -> String {
    if count == 1 {
        " and 1 other".to_owned()
    } else {
        format!(" and {count} others")
    }
}

/// The length of a call as a system line states it after "The call ended": ` after 4
/// minutes 12 seconds`. Nothing for a line without a length.
pub fn call_length(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return String::new();
    };
    let count = |number: u64, one: &str, many: &str| match number {
        1 => format!("1 {one}"),
        number => format!("{number} {many}"),
    };
    let (hours, minutes, rest) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    let length = if hours > 0 {
        format!(
            "{} {}",
            count(hours, "hour", "hours"),
            count(minutes, "minute", "minutes")
        )
    } else if minutes > 0 {
        format!(
            "{} {}",
            count(minutes, "minute", "minutes"),
            count(rest, "second", "seconds")
        )
    } else {
        count(rest, "second", "seconds")
    };
    format!(" after {length}")
}

/// Why a document is not sent as it is.
pub fn compose_problem(problem: crate::compose::Problem) -> String {
    use crate::compose::Problem;
    match problem {
        Problem::Empty => "Write a text or attach a file.".to_owned(),
        Problem::TooManyListItems { items } => format!(
            "The message has {items} list items. Use at most {}.",
            junto_client_core::protocol::message::MAX_LIST_ITEMS
        ),
        Problem::TooLong { bytes, limit } => format!(
            "The message is too long: {} of {} that a message can have with its formatting.",
            file_size(bytes as u64),
            file_size(limit as u64)
        ),
        Problem::TooManyBlocks { blocks } => format!(
            "The message has {blocks} paragraphs, lists and blocks. A message can have {}.",
            crate::compose::MOST_BLOCKS
        ),
        Problem::TooManyNodes { nodes } => format!(
            "The message has {nodes} formatted parts. A message can have {}.",
            crate::compose::MOST_NODES
        ),
        Problem::TooManyMentions { mentions } => format!(
            "The message mentions {mentions} people and roles. A message can mention {}.",
            crate::compose::MOST_MENTIONS
        ),
    }
}

pub const SERVER_MESSAGE_UPDATE: &str = "The server needs an update to accept this message format.";

/// The file dialog was answered after the composer had changed to another place or to
/// another account.
pub const FILES_OF_ANOTHER_PLACE: &str = "The files were not attached: the composer shows another place than the one that they were chosen for.";

/// The composer reads the sizes of files that were attached and are not yet shown.
pub const FILES_BEING_READ: &str = "reading the files…";

/// A new message was not sent while files attached to it were still being read.
pub const FILES_STILL_ATTACHING: &str =
    "Not sent: the attached files are still being read. Send the message when they are shown.";

/// Why a control of a channel is not available: the permission that the person does not
/// hold in the channel (ADR 0790).
pub const fn not_permitted(permission: WorkspacePermission) -> &'static str {
    match permission {
        WorkspacePermission::SendMessages => "You cannot send messages in this channel.",
        WorkspacePermission::SendMessagesInThreads => {
            "You cannot send messages in the threads of this channel."
        }
        WorkspacePermission::CreateThreads => "You cannot create threads in this channel.",
        WorkspacePermission::ReadMessageHistory => {
            "You cannot read the message history of this channel."
        }
        WorkspacePermission::AttachFiles => "You cannot attach files in this channel.",
        WorkspacePermission::AddReactions => "You cannot add reactions in this channel.",
        WorkspacePermission::MentionRoles => "You cannot mention roles in this channel.",
        WorkspacePermission::MentionEveryone => "You cannot mention everyone in this channel.",
        WorkspacePermission::Connect => "You cannot join the call of this channel.",
        WorkspacePermission::Speak => "You cannot speak in the call of this channel.",
        WorkspacePermission::Video => "You cannot turn on your camera in this channel.",
        WorkspacePermission::ShareScreen => "You cannot share your screen in this channel.",
        WorkspacePermission::UseVoiceActivity => {
            "This channel requires push-to-talk: your microphone sends only while you hold \
             the key."
        }
        WorkspacePermission::SetCallUserLimit => {
            "You cannot change the user limit of this channel."
        }
        WorkspacePermission::PlaySounds => "You cannot play sounds in this channel.",
        _ => "You do not have the permission for this in this channel.",
    }
}

/// The sound of a share in a channel in which the person may not speak.
pub const SHARE_SOUND_NOT_PERMITTED: &str =
    "You cannot speak in this channel, so the share sends no sound.";

/// The earlier messages of a channel whose history the person may not read.
pub const HISTORY_NOT_PERMITTED: &str =
    "Earlier messages are not available: you cannot read the message history of this channel.";

/// Why a file was not attached to a message.
pub fn attach_refusal(refusal: &crate::state::AttachRefusal) -> String {
    use crate::state::AttachRefusal;
    match refusal {
        AttachRefusal::TooLarge { name, limit } => format!(
            "{name} is larger than {}, the most that this server takes for a file.",
            file_size(*limit)
        ),
        AttachRefusal::TooMany { limit } => {
            format!("A message on this server has at most {limit} files.")
        }
        AttachRefusal::Unreadable { name } => format!("{name} could not be read."),
    }
}

/// Why a message that waits was not sent.
pub fn send_failure(failure: junto_client_core::model::SendFailure) -> String {
    use junto_client_core::model::SendFailure;
    match failure {
        SendFailure::NotSent => NOT_SENT.to_owned(),
        SendFailure::File => FILE_NOT_SENT.to_owned(),
        SendFailure::Refused { code, status } => format!(
            "Not sent. {}",
            match code {
                ErrorCode::RateLimited => {
                    "The server limits how many messages an account sends in a minute. Send \
                     it again in a moment."
                        .to_owned()
                }
                ErrorCode::Forbidden => {
                    "Your account may not write here, or may not mention everyone.".to_owned()
                }
                ErrorCode::NotFound => {
                    "The server does not give this place to your account, or the message \
                     that you answer is gone."
                        .to_owned()
                }
                ErrorCode::InvalidRequest => {
                    "The server did not accept the message: its text, a mention or a file \
                     is not one that it takes."
                        .to_owned()
                }
                ErrorCode::ForwardFromOtherServer => FORWARD_OTHER_SERVER.to_owned(),
                ErrorCode::Unknown => format!(
                    "The server refused with an error that this version of Junto does not \
                     know (status {status})."
                ),
                code => refusal(code),
            }
        ),
    }
}

/// Why a file did not go up or down.
pub fn transfer_failure(failure: junto_client_core::transfers::TransferFailure) -> String {
    use junto_client_core::transfers::TransferFailure;
    match failure {
        TransferFailure::File(_) => "The file could not be read or written.".to_owned(),
        TransferFailure::Empty => "The file is empty. A server stores no empty file.".to_owned(),
        TransferFailure::Changed => {
            "The file changed while it was read. Attach it again.".to_owned()
        }
        TransferFailure::Corrupt => {
            "The bytes that arrived are not the file of the message. Nothing was saved.".to_owned()
        }
        TransferFailure::Refused { code, .. } => match code {
            ErrorCode::StorageLow => {
                "The server has too little free disk space for this file.".to_owned()
            }
            ErrorCode::LimitReached => {
                "Your account has 20 uploads that no message uses. They expire after a day."
                    .to_owned()
            }
            ErrorCode::InvalidRequest => {
                "The server did not accept the file: its name or its size is not one that \
                 it takes."
                    .to_owned()
            }
            ErrorCode::Unavailable => {
                "This server stores no files: its administrator has not set a directory \
                 for them."
                    .to_owned()
            }
            code => refusal(code),
        },
        TransferFailure::Stopped => "The transfer was stopped.".to_owned(),
        TransferFailure::Interrupted => {
            "The server ended its answer before the file was complete, several times in a row."
                .to_owned()
        }
        TransferFailure::OutOfStep => {
            "The server did not confirm the parts of the file that were sent, several times \
             in a row."
                .to_owned()
        }
    }
}

/// A reason that the client core states as a clause, as a sentence.
fn sentence(reason: &str) -> String {
    let mut text = String::with_capacity(reason.len() + 1);
    let mut characters = reason.chars();
    if let Some(first) = characters.next() {
        text.extend(first.to_uppercase());
        text.push_str(characters.as_str());
    }
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

// Notices, notification settings and system notifications (ADR 0742).
pub const NOTIFICATIONS: &str = "Notifications";
/// The list of the mentions, replies, direct messages and missed calls of a server (ADR 0742).
pub const ACTIVITY: &str = "Activity";
pub const CLOSE_ACTIVITY: &str = "Close the activity";
pub const MARK_ALL_READ: &str = "Mark all as read";
pub const MARKING_ALL_READ: &str = "Marking…";
pub const NO_NOTICES_TITLE: &str = "No activity";
pub const NO_NOTICES: &str = "Mentions, direct messages, replies in threads, new messages of the places that notify you, and missed calls on this server are listed here.";
pub const NOTICES_READING: &str = "Reading the activity…";
/// The archived list of a workspace could not be read (ADR 0762).
pub const ARCHIVED_NOTICES_NOT_READ: &str =
    "The archived channels could not be read, so their notifications are not listed.";
pub const NOTICE_NOT_READ: &str = "The message of this notification could not be read.";
pub const SHOW_OLDER: &str = "Show older";
pub const TODAY: &str = "Today";
pub const YESTERDAY: &str = "Yesterday";
pub const NOTICE_UNREAD: &str = "not read";

/// A date in words: `Today`, `Yesterday`, or as a day separator shows it.
pub fn day_or_today(date: time::Date, today: Option<time::Date>) -> String {
    match today {
        Some(today) if today == date => TODAY.to_owned(),
        Some(today) if today.previous_day() == Some(date) => YESTERDAY.to_owned(),
        _ => day(date, today),
    }
}

/// A moment as the end of a mute is told: the time of day, and the day when it is not
/// `today`.
pub fn time_and_day(
    local: time::OffsetDateTime,
    today: Option<time::Date>,
    cycle: junto_client_core::clock::HourCycle,
) -> String {
    let clock = cycle.time(local.time());
    match today {
        Some(today) if today == local.date() => clock,
        Some(today) if today.next_day() == Some(local.date()) => format!("{clock} tomorrow"),
        _ => format!("{clock}, {}", day(local.date(), today)),
    }
}

/// What a notice is, as the small text beside its author.
pub fn notice_kind(kind: junto_client_core::protocol::discovery::NotificationKind) -> &'static str {
    use junto_client_core::protocol::discovery::NotificationKind;
    match kind {
        NotificationKind::Mention => "mentioned you",
        NotificationKind::Direct => "direct message",
        NotificationKind::Thread => "replied in a thread",
        NotificationKind::Message => "new message",
        NotificationKind::MissedCall => "missed call",
    }
}

/// The name of the place of a message, as a row and a system notification write it.
pub fn place_name(place: &crate::state::notices::Whereabouts) -> String {
    use crate::state::notices::Whereabouts;
    match place {
        Whereabouts::Channel { name, .. } => name.clone(),
        Whereabouts::Direct { name } => name.clone().unwrap_or_else(|| UNKNOWN_PERSON.to_owned()),
        Whereabouts::Unknown => String::new(),
    }
}

pub const ALERT_WITHOUT_TEXT: &str = "New notification";

/// Why a chosen file is not a picture (ADR 0119).
pub const fn picture_refusal(refusal: crate::picture::Refusal) -> &'static str {
    use crate::picture::Refusal;
    match refusal {
        Refusal::Unreadable => {
            "The file could not be read. Check that the file exists and that you may open it."
        }
        Refusal::TooLarge => "The file is larger than 10 MiB. Choose a smaller picture.",
        Refusal::Unsupported => "The file is not a PNG, JPEG, WebP or GIF picture.",
        Refusal::TooManyPixels => "The picture has too many pixels. Choose a smaller picture.",
    }
}
pub const PICTURE_CROP_ACCOUNT: &str = "Picture of your account";
pub const PICTURE_CROP_PRESET: &str = "Picture of new accounts";
pub const PICTURE_CROP_LOGO: &str = "Logo of the server";
pub const PICTURE_CROP_WORKSPACE_LOGO: &str = "Logo of the workspace";
pub const PICTURE_CROP_HELP: &str =
    "Drag the picture to place it in the square, and zoom with the slider or the wheel.";
pub const PICTURE_ZOOM: &str = "Zoom";
pub const PICTURE_SAVE: &str = "Save";
pub const PICTURE_SAVING: &str = "Saving…";
/// The body of the system notification of a message while the account hides the text.
pub const ALERT_TEXT_HIDDEN: &str = "New message";
pub const NOTIFICATION_TEXT: &str = "Message text in notifications";
pub const NOTIFICATION_TEXT_HELP: &str = "Off: a notification names who wrote and where, without the text. Each server keeps the choice of your account.";
pub const HOLD_WHILE_PRESENTING: &str = "Hold notifications while you share or present";
pub const HOLD_WHILE_PRESENTING_HELP: &str = "While you share your screen or present in meeting mode, no notification appears and messages play no sound. They stay in the list of notifications.";

/// The title of the system notification of a notice. It names the server when the device
/// has more than one.
pub fn alert_title(
    kind: junto_client_core::protocol::discovery::NotificationKind,
    author: &str,
    place: &crate::state::notices::Whereabouts,
    server: Option<&str>,
) -> String {
    use crate::state::notices::Whereabouts;
    use junto_client_core::protocol::discovery::NotificationKind;
    let title = match (kind, place) {
        (_, Whereabouts::Direct { .. } | Whereabouts::Unknown) => author.to_owned(),
        (NotificationKind::Mention, Whereabouts::Channel { name, .. }) => {
            format!("{author} mentioned you in {name}")
        }
        (NotificationKind::Thread, Whereabouts::Channel { name, .. }) => {
            format!("{author} replied in a thread in {name}")
        }
        (
            NotificationKind::Message | NotificationKind::Direct | NotificationKind::MissedCall,
            Whereabouts::Channel { name, .. },
        ) => {
            format!("{author} in {name}")
        }
    };
    match server {
        Some(server) => format!("{title} · {server}"),
        None => title,
    }
}

/// The title of the system notification of an invitation into a call.
pub fn invitation_alert(by: Option<&str>, channel: Option<&str>) -> String {
    invitation(by, channel)
}

/// The title of the system notification of a request to enter the call of the person.
pub fn entry_request_alert(name: Option<&str>, channel: Option<&str>) -> String {
    let name = name.unwrap_or(UNKNOWN_PERSON);
    match channel {
        Some(channel) => format!("{name} asks to join {channel}"),
        None => format!("{name} asks to join your call"),
    }
}

/// The title of the system notification of a join request.
pub fn join_request_alert(name: &str) -> String {
    format!("{name} asks to join")
}

/// The titles of the system notifications of single events (ADR 0742).
pub fn entry_answered_alert(
    outcome: junto_client_core::protocol::call::EntryOutcome,
    channel: &str,
) -> String {
    use junto_client_core::protocol::call::EntryOutcome;
    match outcome {
        EntryOutcome::Accepted => format!("You were let into {channel}"),
        EntryOutcome::Denied => format!("You were not let into {channel}"),
        EntryOutcome::Expired | EntryOutcome::Cancelled => {
            format!("Nobody answered your request to enter {channel}")
        }
    }
}

pub fn moved_alert(by: Option<&str>, channel: &str) -> String {
    format!("{} moved you to {channel}", by.unwrap_or(UNKNOWN_PERSON))
}

pub fn removed_alert(channel: &str) -> String {
    format!("You were removed from the call in {channel}")
}

pub fn recording_started_alert(by: Option<&str>, channel: &str) -> String {
    format!(
        "{} started recording {channel}",
        by.unwrap_or(UNKNOWN_PERSON)
    )
}

pub fn recording_done_alert(
    state: junto_client_core::protocol::recording::RecordingState,
    channel: &str,
) -> String {
    use junto_client_core::protocol::recording::RecordingState;
    match state {
        RecordingState::PartlyFailed => {
            format!("The recording of {channel} is ready, with parts missing")
        }
        RecordingState::Failed => format!("The recording of {channel} failed"),
        _ => format!("The recording of {channel} is ready"),
    }
}

pub fn transcript_done_alert(
    state: junto_client_core::protocol::transcript::TranscriptState,
    channel: &str,
) -> String {
    use junto_client_core::protocol::transcript::TranscriptState;
    match state {
        TranscriptState::Partial => {
            format!("The transcript of {channel} is ready, with parts missing")
        }
        TranscriptState::Failed => format!("The transcript of {channel} failed"),
        _ => format!("The transcript of {channel} is ready"),
    }
}

pub fn export_done_alert(ready: bool, place: &str) -> String {
    if ready {
        format!("Your export of {place} is ready")
    } else {
        format!("Your export of {place} failed")
    }
}

pub const DEVICE_ADDED_ALERT: &str = "A device was added to your account";
pub const RECOVERED_ALERT: &str = "The owner gave a new device access to your account";

pub fn added_to_workspace_alert(workspace: &str) -> String {
    format!("You were added to {workspace}")
}

pub fn call_started_alert(channel: &str) -> String {
    format!("A call started in {channel}")
}

pub fn join_answered_alert(approved: bool, server: &str) -> String {
    if approved {
        format!("Your request to join {server} was approved")
    } else {
        format!("Your request to join {server} was refused")
    }
}

/// A channel or a conversation whose name the state does not hold.
pub const A_CHANNEL: &str = "a channel";
pub const A_DIRECT_CONVERSATION: &str = "a direct conversation";

pub const NOTIFICATION_SETTINGS: &str = "Notification settings";
pub const NOTIFICATION_SETTINGS_ITEM: &str = "Notification settings…";

/// The title of the dialog of the notification settings of a scope.
pub fn notifications_of(scope: junto_client_core::api::SettingsScope, name: &str) -> String {
    use junto_client_core::api::SettingsScope;
    match scope {
        SettingsScope::Account | SettingsScope::Workspace(_) | SettingsScope::Conversation(_) => {
            format!("Notifications of {name}")
        }
        SettingsScope::Channel(_) => format!("Notifications of #{name}"),
    }
}

pub const NOTIFY_LEVEL: &str = "Notify me about";
pub const LEVEL_DEFAULT: &str = "Default";
pub const LEVEL_ALL: &str = "All messages";
pub const LEVEL_MENTIONS: &str = "Mentions only";
pub const LEVEL_NOTHING: &str = "Nothing";
pub const LEVEL_SERVER_HELP: &str = "The level of every channel of this server that has no level of its own, and of its workspace. A direct message always notifies.";
pub const LEVEL_WORKSPACE_HELP: &str =
    "The level of every channel of this workspace that has no level of its own.";
pub const LEVEL_CHANNEL_HELP: &str = "A mention of you always counts as a mention. A reply in a thread that you wrote in notifies you unless the level is \"Nothing\".";
pub const LEVEL_DEFAULT_UNKNOWN: &str = "Default: the level of the workspace, then of the server.";

pub fn level_name(
    level: junto_client_core::protocol::discovery::NotificationLevel,
) -> &'static str {
    use junto_client_core::protocol::discovery::NotificationLevel;
    match level {
        NotificationLevel::All => LEVEL_ALL,
        NotificationLevel::Mentions => LEVEL_MENTIONS,
        NotificationLevel::Nothing => LEVEL_NOTHING,
    }
}

/// What "Default" means for a scope now.
pub fn level_default_now(
    level: junto_client_core::protocol::discovery::NotificationLevel,
) -> String {
    format!("Default now: {}.", level_name(level).to_lowercase())
}

/// "Default" with the level that it means now, as a choice of a control.
pub fn level_default_named(
    level: junto_client_core::protocol::discovery::NotificationLevel,
) -> String {
    format!("Default ({})", level_name(level).to_lowercase())
}

pub const OWN_NOTIFICATIONS_HELP: &str = "What notifies you on this server. The settings of this device are in Settings, \
     Notifications.";
pub const THIS_SERVER: &str = "This server";
pub const OWN_EXCEPTIONS: &str = "Channels and conversations with their own setting";
pub const NO_OWN_EXCEPTIONS: &str =
    "No channel or conversation has a setting of its own. The menu of a channel sets one.";
pub const NO_ROLE_MENTIONS: &str = "no role mentions";
pub const NO_EVERYONE_MENTIONS: &str = "no @everyone";
pub const GROUP_CONVERSATION: &str = "Group conversation";
pub const CHANGE_ELLIPSIS: &str = "Change…";
pub const REMOVE_SETTING: &str = "Remove";
pub const MUTE: &str = "Mute";
pub const MUTE_HELP: &str = "A muted channel sends no notification and shows no unread sign.";
pub const MUTE_CHANNEL: &str = "Mute channel";
pub const MUTE_CONVERSATION: &str = "Mute conversation";
pub const MUTED_UNTIL_OFF: &str = "Muted until you turn it off";

pub fn muted_until(time: &str) -> String {
    format!("Muted until {time}")
}

pub fn mute_for(length: crate::state::notices::MuteFor) -> &'static str {
    use crate::state::notices::MuteFor;
    match length {
        MuteFor::OneHour => "For 1 hour",
        MuteFor::EightHours => "For 8 hours",
        MuteFor::UntilTomorrow => "Until tomorrow",
        MuteFor::UntilTurnedOff => "Until I turn it off",
    }
}

/// The mute of a place in words. Absent for a place that is not muted.
pub fn mute_state(mute: &crate::state::notices::Mute) -> Option<String> {
    use crate::state::notices::Mute;
    match mute {
        Mute::Off => None,
        Mute::Until(time) => Some(muted_until(time)),
        Mute::UntilTurnedOff => Some(MUTED_UNTIL_OFF.to_owned()),
    }
}

pub const ROLE_MENTIONS: &str = "Mentions of my roles";
pub const ROLE_MENTIONS_HELP: &str =
    "Off: a mention of one of your roles in this channel is no mention of you.";
pub const EVERYONE_MENTIONS: &str = "Mentions of everyone";
pub const EVERYONE_MENTIONS_HELP: &str =
    "Off: a mention of everyone in this channel is no mention of you.";
pub const CHANNEL_MENU: &str = "Channel menu";
pub const CONVERSATION_MENU: &str = "Conversation menu";
pub const SERVER_NOTIFICATIONS: &str = "Notifications of this server…";
pub const WORKSPACE_NOTIFICATIONS: &str = "Notifications of this workspace…";

pub fn unread_notices(count: usize) -> String {
    if count == 1 {
        "1 not read".to_owned()
    } else {
        format!("{} not read", unread_count(count as u64))
    }
}

// Search (ADR 0743).
pub const SEARCH: &str = "Search";
pub const SEARCH_FIELD: &str = "Search this server";
pub const CLOSE_SEARCH: &str = "Close the search";
pub const SEARCHING: &str = "Searching…";
pub const SEARCH_NOTHING_TITLE: &str = "No result";
pub const SEARCH_NOTHING: &str = "No message and no transcript line that you can read holds these words. The search compares whole words.";
pub const SEARCH_FAILED_TITLE: &str = "The search got no answer";
pub const SEARCH_REFUSED_TITLE: &str = "The server did not take the search";
pub const SEARCH_TEXT_REFUSED: &str = "The server does not accept this search.";
pub const SEARCH_TEXT_TOO_LONG: &str = "A search text has at most 1,024 bytes.";
pub const MESSAGE_LINK_UNAVAILABLE: &str =
    "This link is unavailable or you do not have access to it.";
pub const RESULT_GONE: &str = "The message is gone, or you can no longer read it.";
pub const SEARCH_AGAIN: &str = "Search again";
/// The archived list of a workspace could not be read (ADR 0762).
pub const ARCHIVED_RESULTS_NOT_READ: &str =
    "The archived channels could not be read, so their results are not listed.";
pub const SHOW_MORE_RESULTS: &str = "Show more results";
pub const READING_MORE_RESULTS: &str = "Reading more…";
pub const FILTER_CHANNEL: &str = "Channel";
pub const FILTER_IN: &str = "In";
pub const FILTER_IN_REMOVE: &str = "Search the whole server";
pub const FILTER_ANYWHERE: &str = "Anywhere on this server";
pub const FILTER_HAS: &str = "Has";
pub const FILTER_HAS_FILE: &str = "a file";
pub const FILTER_HAS_LINK: &str = "a link";
pub const FILTER_HAS_PICTURE: &str = "a picture";
pub const FILTER_MENTIONS_ME: &str = "Mentions me";
pub const FILTER_CUSTOM_RANGE: &str = "Custom range…";
pub const FILTER_FROM_DATE: &str = "From date";
pub const FILTER_THROUGH_DATE: &str = "Through date";
pub const FILTER_APPLY_DATES: &str = "Apply dates";
pub const FILTER_DATES_INVALID: &str = "Enter dates as YYYY-MM-DD, with From on or before Through.";
pub const FILTERS_NEED_TEXT: &str =
    "Enter text: this server does not support filter-only searches.";
pub const FILTERS_UNSUPPORTED: &str = "This server does not support these search filters.";
pub const FILTERS_UNCONFIRMED: &str = "Server search support has not been confirmed.";
/// The placeholder of the search field: the place where a search starts (ADR 0743).
pub fn search_in(place: &str) -> String {
    format!("Search {place}")
}
pub const FILTER_AUTHOR: &str = "From";
pub const FILTER_DATE: &str = "Date";
pub const FILTER_ALL_CHANNELS: &str = "All";
pub const FILTER_ANYONE: &str = "Anyone";
pub const OPEN_TRANSCRIPT: &str = "Open transcript";
pub const RECORDING_RESULT: &str = "recording";

pub fn date_filter(filter: crate::state::search::DateFilter) -> &'static str {
    use crate::state::search::DateFilter;
    match filter {
        DateFilter::AnyTime => "Any time",
        DateFilter::Range { .. } => "Date range",
        DateFilter::Today => "Today",
        DateFilter::Last7Days => "Last 7 days",
        DateFilter::Last30Days => "Last 30 days",
    }
}

/// The count of the results of a search with its text, beside the title of the panel.
pub fn results_for(count: usize, more: bool, query: &str) -> String {
    let shown: String = if query.chars().count() > 24 {
        format!("{}…", query.chars().take(24).collect::<String>())
    } else {
        query.to_owned()
    };
    let count = match (count, more) {
        (1, false) => "1 result".to_owned(),
        (count, false) => format!("{count} results"),
        (count, true) => format!("{count}+ results"),
    };
    if query.trim().is_empty() {
        count
    } else {
        format!("{count} for “{shown}”")
    }
}

/// The line of a transcript as a result names it. The first line is line 1.
pub fn transcript_line(line: u32) -> String {
    format!("line {}", u64::from(line) + 1)
}

// Recordings in the chat of a voice channel (ADR 0744).
pub const RECORDING_REMOVE_NOT_ALLOWED: &str = "Your roles do not allow you to remove a recording. A person with \"manage recordings\" can remove it.";
pub const RECORDING_REMOVE_TOO_EARLY: &str =
    "The server is still processing this recording. It can be removed when its files are ready.";

pub const RECORDING: &str = "Recording";
pub const RECORDING_READING: &str = "Reading the recording…";
pub const RECORDING_NOT_READ: &str = "The recording could not be read.";
pub const RECORDING_GONE_TITLE: &str = "No recording";
pub const RECORDING_GONE: &str = "This recording was removed, or you cannot read it now.";
pub const RECORDING_VIDEO: &str = "Video of the call";
pub const RECORDING_TRANSCRIPT_TEXT: &str = "Transcript as text";
pub const RECORDING_FILES: &str = "Save the files of this recording";
pub const FILE_FAILED_CHECK: &str = "Failed the check of the server";
pub const OPEN: &str = "Open";
pub const OPEN_RECORDING: &str =
    "Download the video and play it in the video player of this computer";
pub const REMOVE_RECORDING: &str = "Remove this recording with its files and its transcript";
pub const RECORDING_REMOVING: &str = "Removing…";
pub const REMOVE_RECORDING_TITLE: &str = "Remove this recording?";
pub const REMOVE_RECORDING_CONFIRM: &str = "The server deletes the video, the audio files and the transcript for everyone. This cannot be undone.";
pub const TRANSCRIPT: &str = "Transcript";
pub const FILES_TABS: &str = "Files of this channel";
pub const FILES_TAB: &str = "Files";
pub const RECORDINGS_TAB: &str = "Recordings";
pub const OPEN_RECORDING_CARD: &str = "Go to recording";
pub const READING_RECORDINGS: &str = "Reading recordings…";
pub const NO_RECORDINGS_TITLE: &str = "No recordings";
pub const NO_RECORDINGS: &str = "Recordings of calls in this channel will appear in this list.";
pub const OLDER_RECORDINGS: &str = "Older recordings";

/// The state of a recording in one word, in the list of the recordings of a channel.
pub fn recording_state_word(
    state: junto_client_core::protocol::recording::RecordingState,
) -> &'static str {
    use junto_client_core::protocol::recording::RecordingState;
    match state {
        RecordingState::Starting => "Starting",
        RecordingState::Recording => "Recording now",
        RecordingState::Processing => "Processing",
        RecordingState::Ready => "Ready",
        RecordingState::PartlyFailed => "Saved in part",
        RecordingState::Failed => "Failed",
    }
}
pub const CLOSE_TRANSCRIPT: &str = "Close the transcript";
pub const TRANSCRIPT_READING: &str = "Reading the transcript…";
pub const TRANSCRIPT_REFRESH_FAILED: &str = "The transcript could not be refreshed. Try again.";
pub const TRANSCRIPT_LINES_FAILED: &str = "The lines of the transcript could not be read.";
pub const SHOW_ALL: &str = "Show all";
pub const SHOW_MORE_LINES: &str = "Show more lines";
pub const SHOW_EARLIER_LINES: &str = "Show earlier lines";
pub const LINE_MICROPHONE: &str = "Microphone";
pub const LINE_CORRECTED: &str = "corrected";

pub fn recording_of(channel: &str) -> String {
    format!("Recording of {channel}")
}

pub fn recording_title(channel: &str, day: &str) -> String {
    format!("{channel} · {day}")
}

pub fn recording_microphone(person: Option<&str>) -> String {
    format!("Microphone of {}", person.unwrap_or(UNKNOWN_PERSON))
}

pub fn recording_share_sound(person: Option<&str>) -> String {
    format!("Shared sound of {}", person.unwrap_or(UNKNOWN_PERSON))
}

pub fn shared_audio_of(person: &str) -> String {
    format!("Shared sound · screen of {person}")
}

pub fn was_speaker(label: &str) -> String {
    format!("was {label}")
}

/// The bytes of a download whose length the server does not state.
pub fn received(bytes: u64) -> String {
    format!("{} received", file_size(bytes))
}

/// The length of a recording on its picture, as `39:40` or `1:02:03`.
pub fn media_length(length: std::time::Duration) -> String {
    let seconds = length.as_secs();
    if seconds >= 3_600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

/// The times, the length and the person who started a recording, on one line.
pub fn recording_span(detail: &crate::state::recorded::CardDetail) -> String {
    let mut parts = Vec::new();
    if let Some((from, until)) = &detail.span {
        parts.push(format!("{from} – {until}"));
    }
    if let Some(length) = detail.length {
        let seconds = length.as_secs();
        parts.push(match (seconds / 3_600, seconds / 60 % 60, seconds % 60) {
            (0, 0, seconds) => format!("{seconds} s"),
            (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
            (hours, minutes, _) => format!("{hours} h {minutes} min"),
        });
    }
    if let Some(name) = &detail.started_by {
        parts.push(format!("started by {name}"));
    }
    parts.join(" · ")
}

/// The files of a recording on one line: the video with its size, the audio files, and
/// the bytes of all of them.
pub fn recording_files(detail: &crate::state::recorded::CardDetail) -> String {
    let plural = |count: usize, one: &str, many: &str| {
        if count == 1 {
            format!("1 {one}")
        } else {
            format!("{count} {many}")
        }
    };
    let mut parts = Vec::new();
    match (detail.video, detail.picture) {
        (Some(_), Some((width, height))) => parts.push(format!("Video {width} × {height}")),
        (Some(_), None) => parts.push("Video".to_owned()),
        (None, _) => parts.push("No video".to_owned()),
    }
    if detail.microphones > 0 {
        parts.push(plural(
            detail.microphones,
            "microphone track",
            "microphone tracks",
        ));
    }
    if detail.share_sounds > 0 {
        parts.push(plural(
            detail.share_sounds,
            "track of shared sound",
            "tracks of shared sound",
        ));
    }
    if let Some(bytes) = detail.bytes {
        parts.push(file_size(bytes));
    }
    parts.join(" · ")
}

/// What a card states about the job of its recording, and whether that is a failure.
/// Absent for a recording whose every file was saved.
pub fn recording_job(job: crate::state::recorded::JobShown) -> Option<(String, bool)> {
    use crate::state::recorded::JobShown;
    use junto_client_core::protocol::recording::RecordingFailure;
    Some(match job {
        JobShown::Ready => return None,
        JobShown::Starting => ("The recorder is starting…".to_owned(), false),
        JobShown::Recording => ("The call is being recorded.".to_owned(), false),
        JobShown::Processing => (
            "The server is checking the files and joining the parts of the video…".to_owned(),
            false,
        ),
        JobShown::PartlyFailed { failed, segments } => (
            if failed == 0 {
                "A part of this recording was not saved: a file is missing or failed its check."
                    .to_owned()
            } else {
                format!(
                    "A part of this recording was not saved: {failed} of {segments} files failed."
                )
            },
            true,
        ),
        JobShown::Failed(reason) => (
            match reason {
                Some(RecordingFailure::RecorderUnavailable) => {
                    "Nothing was recorded: no recorder was available."
                }
                Some(RecordingFailure::NothingRecorded) => {
                    "Nothing was recorded: every file is empty."
                }
                Some(RecordingFailure::FilesMissing) => {
                    "Nothing was saved: the server found no file of this recording."
                }
                Some(RecordingFailure::Unknown) | None => "Nothing of this recording was saved.",
            }
            .to_owned(),
            true,
        ),
    })
}

/// The state of a transcript beside the title of its recording.
pub fn transcript_state(
    state: junto_client_core::protocol::transcript::TranscriptState,
    failure: Option<junto_client_core::protocol::transcript::TranscriptFailure>,
) -> String {
    use junto_client_core::protocol::transcript::{TranscriptFailure, TranscriptState};
    match state {
        TranscriptState::None => "no transcript".to_owned(),
        TranscriptState::Waiting => "transcript waiting for the transcription worker".to_owned(),
        TranscriptState::Running => "transcript is being written…".to_owned(),
        TranscriptState::Ready => "transcript ready".to_owned(),
        TranscriptState::Partial => "transcript covers only a part of the sound".to_owned(),
        TranscriptState::Failed => format!(
            "transcript failed: {}",
            match failure {
                Some(TranscriptFailure::WorkerFailed) =>
                    "the transcription worker ended with an error",
                Some(TranscriptFailure::JobRefused) => "the transcription worker refused the job",
                Some(TranscriptFailure::WorkerNotReady) => "the transcription worker is not ready",
                Some(TranscriptFailure::TimeLimit) => "the transcription worker took too long",
                Some(TranscriptFailure::TranscriptInvalid) =>
                    "the transcription worker wrote no valid transcript",
                Some(TranscriptFailure::Interrupted) =>
                    "the server stopped while the transcript was being written",
                Some(TranscriptFailure::Unknown) | None =>
                    "for a reason that this version does not know",
            }
        ),
    }
}

pub fn lines(count: u32) -> String {
    if count == 1 {
        "1 line".to_owned()
    } else {
        format!("{count} lines")
    }
}

pub fn lines_shown(shown: usize, total: u32) -> String {
    format!("{shown} of {} shown", lines(total))
}

/// The language of a transcript as its chip states it.
pub fn transcript_language(code: &str) -> String {
    let name = match code {
        "auto" => "detected for each line",
        other => transcripts::language_name(other).unwrap_or(other),
    };
    format!("Language: {name}")
}

/// A time from the start of a recording, as `00:11:02`.
pub fn clock_of(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The label of a voice in shared sound that has no name.
pub fn speaker_label(number: u32) -> String {
    format!("Speaker {number}")
}

/// The name under which a file of a recording is saved, without its ending. `earlier`
/// counts the files of the same kind and person before it.
pub fn recording_file(
    stamp: &str,
    kind: crate::state::recorded::FileKind,
    person: Option<&str>,
    earlier: usize,
) -> String {
    use crate::state::recorded::FileKind;
    let number = if earlier == 0 {
        String::new()
    } else {
        format!(" {}", earlier + 1)
    };
    let person = person.unwrap_or(UNKNOWN_PERSON);
    match kind {
        FileKind::Video => format!("{stamp} video{number}"),
        FileKind::Microphone => format!("{stamp} microphone {person}{number}"),
        FileKind::ShareSound => format!("{stamp} shared sound {person}{number}"),
    }
}

/// A place in a recording: "3:05", or "1:02:07" from an hour on.
pub fn recording_offset(offset: std::time::Duration) -> String {
    let seconds = offset.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The stretch of sound that the video of a recording lacks (ADR 0606).
pub fn sound_missing_at(from: std::time::Duration, until: std::time::Duration) -> String {
    format!(
        "The sound is missing from {} to {} of the recording.",
        recording_offset(from),
        recording_offset(until)
    )
}

/// The video of a recording begins after the recording: its first start was replaced.
pub fn video_begins_late(late: std::time::Duration) -> String {
    format!(
        "The video begins {} s after the recording started.",
        late.as_secs()
    )
}

/// What the check of the server found wrong with a file of a recording.
pub fn file_problems(problems: &[junto_client_core::protocol::recording::FileProblem]) -> String {
    use junto_client_core::protocol::recording::FileProblem;
    let mut named: Vec<&str> = problems
        .iter()
        .map(|problem| match problem {
            FileProblem::Unreadable => "the file cannot be read as media",
            FileProblem::StreamMissing => "the sound or the picture is absent",
            FileProblem::StreamShort => "the sound or the picture is shorter than the file",
            FileProblem::TimestampHole => "a part of the time is missing",
            FileProblem::SoundMissing => "the video is silent where a microphone has sound",
            FileProblem::PictureBlank => "the picture is dark or of one colour",
            FileProblem::LengthMismatch => "the length differs from what the recorder reported",
            FileProblem::NotChecked => "the server could not check the file",
            FileProblem::Unknown => "the server found a problem that this version does not know",
        })
        .collect();
    named.dedup();
    if named.is_empty() {
        "The check of the server failed.".to_owned()
    } else {
        let mut sentence = named.join("; ");
        if let Some(first) = sentence.get(..1) {
            sentence = format!("{}{}.", first.to_uppercase(), &sentence[1..]);
        }
        sentence
    }
}

// Quiet times.
pub const QUIET: &str = "Quiet times";
pub const DO_NOT_DISTURB: &str = "Do not disturb";
pub const DO_NOT_DISTURB_HELP: &str =
    "No notification of the system is shown. Unread signs still follow new messages.";
pub const DAILY_QUIET: &str = "Daily quiet time";
pub const DAILY_QUIET_HELP: &str = "Every day between the two times, notifications are held back on every server. The times follow the chosen time zone. Your status does not change.";
pub const QUIET_FROM: &str = "From";
pub const QUIET_UNTIL: &str = "Until";
pub const QUIET_SET: &str = "Set";
pub const QUIET_ZONE_CHANGE: &str = "Change time zone";
pub const QUIET_ZONE_SEARCH: &str = "Search time zones";
pub const QUIET_ZONE_MORE: &str = "More time zones match. Type more of the name.";
pub const QUIET_ZONE_UNKNOWN: &str = "This version of the application does not know this time zone. The server holds notices \
     back in the quiet time; this device does not know when the quiet time is.";

/// The time zone in which the two times of the daily quiet time are read.
pub fn quiet_zone(name: &str) -> String {
    format!("Time zone: {name}")
}

/// The zone of the quiet time is not the zone of the system.
pub fn quiet_zone_not_system(system: &str) -> String {
    format!("The time zone of this computer is {system}.")
}
pub const QUIET_TIME_REFUSED: &str =
    "Write each time as 22:00 or 10:00 PM, and use two different times.";
pub const QUIET_DIFFERS: &str =
    "Your servers hold different values. A change here sets all of them.";
pub const QUIET_NO_SERVER: &str =
    "Quiet times are stored on your servers. This device has a session on none.";
pub const QUIET_NOW: &str = "Quiet now";
pub const QUIET_NO_STATE: &str =
    "The device has no connection to this server now. Nothing was changed there.";
pub const QUIET_OTHER_CHANGE: &str =
    "Another change of these settings is on its way. Nothing was changed there.";

pub fn quiet_failed(server: &str, reason: &str) -> String {
    format!("{server} did not take the change. {reason}")
}

pub const CAMERA: &str = "Camera";

pub const DIRECT_CALL: &str = "Call";
pub const CALLING: &str = "Calling…";

/// "Calling Ada…": the stage of a direct-message call while it rings.
pub fn calling(name: Option<&str>) -> String {
    format!("Calling {}…", name.unwrap_or(UNKNOWN_PERSON))
}
pub const MISSED_CALL: &str = "Missed call";
pub const DIRECT_CALL_DECLINED: &str = "Call declined";
pub const DIRECT_CALL_CANCELLED: &str = "Call cancelled";

pub const DETACH_CALL: &str = "Open the call in a separate window";
pub const RETURN_CALL: &str = "Move the call back to the main window";
pub const CALL_SEPARATE: &str = "The call is open in a separate window.";
pub const KEEP_ON_TOP: &str = "Keep this window on top of other windows";
pub const FULLSCREEN: &str = "Full screen";

pub const FOCUS_SPEAKER: &str = "Show the person speaking in a large tile";
pub const CAMERA_REFUSED: &str =
    "Allow camera access in the system settings, then turn on the camera again.";
pub const CAMERA_GONE: &str = "The chosen camera is disconnected. Choose another camera in the \
     app settings, under Voice and video.";
pub const CAMERA_BLOCKED: &str = "The call does not allow you to send video.";
pub const CAMERA_UNSUPPORTED: &str = "The camera cannot be used on this system.";
pub const CAMERA_INTERRUPTED: &str = "The camera was interrupted. Turn it on again to continue.";
pub const CAMERA_FAILED: &str = "The camera stopped working. Choose another camera in the \
     app settings, under Voice and video, or turn it on again.";
pub const CAMERA_NOT_CONNECTED: &str = "Wait for the call to connect, then turn on the camera.";

pub const DIRECT_CALL_ENDED: &str = "Call ended";

pub const CAMERA_RESTRICTED: &str = "This system restricts camera access, and Junto cannot \
     change that. Ask the administrator of this computer.";

pub const NOTIFICATIONS_NEED_BUNDLE: &str = "System notifications are unavailable in this start. Open the installed application to enable them.";

pub const INVITATION_EXISTING_ACCOUNT: &str =
    "Use this invitation with your existing account. It may add you to workspaces on this server.";
pub const JOIN_INVITED_WORKSPACES: &str = "Join invited workspaces";
/// The item of the menus of a server that opens the redemption of an invite (ADR 0115).
pub const JOIN_WITH_INVITE: &str = "Join workspaces with an invite";

/// The refusal of an invite whose workspaces all hold the account already.
pub const REDEEM_ALREADY_MEMBER: &str =
    "Your account is already a member of every workspace of this invite. The invite was not used.";

/// What a redemption of an invite added (the server refuses an invite that adds none): the names of the workspaces that the window knows,
/// and how many more whose names have not arrived yet.
pub fn redeemed_workspaces(names: &[String], unknown: usize) -> String {
    let mut parts: Vec<String> = names.iter().map(|name| format!("“{name}”")).collect();
    match unknown {
        0 => {}
        1 if parts.is_empty() => parts.push("1 workspace".to_owned()),
        1 => parts.push("1 more workspace".to_owned()),
        count if parts.is_empty() => parts.push(format!("{count} workspaces")),
        count => parts.push(format!("{count} more workspaces")),
    }
    let list = match parts.as_slice() {
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => String::new(),
    };
    format!("Your account is now a member of {list}.")
}
pub const COPY_TARGET_LINK: &str = "Copy link";
pub const COPY_FILE_LINK: &str = "Copy link to file";
pub const COPY_LINK_ADDRESS: &str = "Copy link address";

pub const EDIT_TEXT_MENU: &str = "Edit text";
pub const CUT_SELECTION: &str = "Cut";
pub const COPY_SELECTION: &str = "Copy";
pub const PASTE_TEXT: &str = "Paste";
pub const SELECT_ALL_TEXT: &str = "Select all";

pub const ROW_ACTIONS: &str = "Row actions";
pub const MORE_ACTIONS: &str = "More actions";
pub const COPY_TEXT: &str = "Copy text";
pub const COPY_CODE: &str = "Copy code";
pub const COPY_DETAILS: &str = "Copy details";
pub const COPY_VERSION: &str = "Copy version";

pub const COPY_MESSAGE_LINK: &str = "Copy link to message";

pub const LINKED_FILE: &str = "File";
pub const COPY_FILE_NAME: &str = "Copy file name";

pub const COPY_RECORDING_LINK: &str = "Copy recording link";
pub const EDIT_TEXT: &str = "Edit text";
pub const CUT: &str = "Cut";
pub const COPY: &str = "Copy";
pub const PASTE: &str = "Paste";
pub const SELECT_ALL: &str = "Select all";

pub const FORWARD_UNVERIFIED: &str = "Source link · Not verified";
pub const FORWARDED_MESSAGE: &str = "Forwarded message";
/// The caption of a forwarded message: the server, or the channel or conversation, that it
/// comes from (ADR 0740).
pub fn forwarded_from(source: &str) -> String {
    format!("Forwarded from {source}")
}
pub const FORWARD_VERIFIED_ABOUT: &str =
    "This server made the copy from the original message, which has not changed it since.";
pub const FORWARD_EDITED_ABOUT: &str = "The copy was edited after it was forwarded, so this server does not confirm that it matches the original message.";
pub const FORWARD_REMOTE_ABOUT: &str = "The copy comes from another server, which this server does not ask: it does not confirm that the copy matches the original message.";
/// The row of the forward dialog that reads the next followed threads of a workspace.
pub fn forward_more_threads(workspace: &str) -> String {
    format!("More threads of {workspace}")
}
pub const FORWARD_THREADS_FAILED: &str =
    "The followed threads could not be read, so they are missing from the destinations.";
pub const FORWARD_COMMENT: &str = "Comment (optional)";
pub const FORWARD_MESSAGE: &str = "Forward message";
pub const FORWARD_SEND: &str = "Forward";
pub const FORWARD_UNAVAILABLE: &str = "Original message unavailable";
pub const FORWARD_LOADING: &str = "Loading original message…";
pub const FORWARD_FIND: &str =
    "Find a channel, a conversation or a thread, or paste a message link";
pub const FORWARD_NONE: &str = "No writable destinations match.";
pub const FORWARD_OTHER_SERVER: &str =
    "A message can be forwarded only to a place on its own server.";

pub const VIEW_ORIGINAL: &str = "Go to message";

pub const MARK_UNREAD: &str = "Mark unread";
pub const MARK_AS_UNREAD: &str = "Mark as unread";

pub const WHO_REACTED: &str = "Who reacted";
pub const REACTION_PEOPLE_LOADING: &str = "Reading the people who reacted…";
pub const REACTION_PEOPLE_UNAVAILABLE: &str =
    "These reactions are unavailable, or you do not have access to this message.";
pub const REACTION_PEOPLE_EMPTY: &str = "Nobody has this reaction now.";
pub const REACTION_PEOPLE_MORE: &str = "More people reacted. Open Who reacted for the full list.";
pub const DELETED_REACTOR: &str = "Deleted account";
pub const UNAVAILABLE_REACTOR: &str = "This account is no longer available.";
pub const REACTION_PREVIOUS: &str = "Previous people";
pub const REACTION_NEXT: &str = "Next people";

pub const VIEW_QUOTED_MESSAGE: &str = "Go to message";

pub const UNKNOWN_CHANNEL_REFERENCE: &str = "channel";
pub const CHANNEL_REFERENCE: &str = "Channel";

pub const SPOILER: &str = "Spoiler";
pub const REVEAL_SPOILER: &str = "Reveal spoiler";
pub const SPOILER_KEYBOARD: &str = "Reveal the next spoiler with Enter or Space";
pub const HEADING: &str = "Heading";
pub const SMALL_TEXT: &str = "Small text";

pub const FORWARD_FILE_FAILED: &str = "The files could not be copied to this destination.";

pub const FORWARD_ORIGIN_UNAVAILABLE: &str = "You cannot open the original message.";

pub const COMPOSER_VIEW: &str = "Composer view";
pub const WRITE: &str = "Write";
pub const PREVIEW: &str = "Preview";
pub const PREVIEW_EMPTY: &str = "Nothing to preview yet.";
pub const PREVIEW_FIX: &str = "Fix the message to preview it.";

pub const EMOJI_COMPLETION: &str = "Emoji completion";
pub const RECENT_EMOJI: &str = "Recent emoji";

pub const DRAFT: &str = "Draft";

pub fn typing_separator(index: usize, count: usize) -> &'static str {
    if index + 1 == count { " and " } else { ", " }
}
pub fn typing_suffix(count: usize) -> &'static str {
    if count == 1 {
        " is typing…"
    } else {
        " are typing…"
    }
}

pub fn typing_people(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [name] => format!("{name} is typing…"),
        [first, second] => format!("{first} and {second} are typing…"),
        [first, second, third] => format!("{first}, {second} and {third} are typing…"),
        _ => "Several people are typing…".to_owned(),
    }
}
pub const LINK_ACTIONS: &str = "Link actions";
pub const OPEN_LINK: &str = "Open link";

pub const COPY_NAME: &str = "Copy name";
pub const COPY_ACCOUNT_ID: &str = "Copy account ID";

pub const ACCOUNT_ACTIONS: &str = "Account actions";

pub const SELECT_SOURCE: &str = "Select source";
pub const STOP_SHARING: &str = "Stop sharing";

pub const COLLAPSE_CATEGORY: &str = "Collapse category";
pub const EXPAND_CATEGORY: &str = "Expand category";
pub const COLLAPSE_DIRECTS: &str = "Collapse direct messages";
pub const EXPAND_DIRECTS: &str = "Expand direct messages";
pub const CHANNEL_TOPIC: &str = "Topic";
pub const EDIT_TOPIC: &str = "Edit topic";
pub const COPY_TOPIC: &str = "Copy topic";
pub const TOPIC_UNSUPPORTED: &str =
    "This server does not support channel topics. Upgrade the server to edit a topic.";
pub const TOPIC_EMPTY: &str = "No topic";
pub const TOPIC_SAVED: &str = "Topic saved";
pub const TOPIC_TOO_LONG: &str = "A topic has at most 1024 characters.";
pub const CATEGORY_SETTINGS: &str = "Category settings";

pub const FAVOURITES: &str = "Favourites";
pub const ADD_FAVOURITE: &str = "Add to favourites";
pub const REMOVE_FAVOURITE: &str = "Remove from favourites";
pub const COLLAPSE_FAVOURITES: &str = "Collapse favourites";
pub const EXPAND_FAVOURITES: &str = "Expand favourites";
pub const RETURN_TO_CHANNEL_LIST: &str = "Return to channel list";
pub const MOVE_CHANNEL_UP: &str = "Move channel up";
pub const MOVE_CHANNEL_DOWN: &str = "Move channel down";

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use junto_client_core::address::ServerAddress;
    use junto_client_core::api::{ErrorCategory, TransportError, category};
    use junto_client_core::protocol::ids::{AccountId, ServerId};

    use super::*;

    #[test]
    fn the_lines_of_a_person_who_joins_or_leaves_a_call_are_known() {
        assert_eq!(system_line("person_joined").1, "{actor} joined the call");
        assert_eq!(system_line("person_left").1, "{actor} left the call");
    }

    #[test]
    fn all_remote_label_sources_use_display_sanitization() {
        // Line breaks, other control characters and the characters that turn the
        // direction of the text after them are left out.
        assert_eq!(label("Ana\u{202e}gpj.exe"), "Anagpj.exe");
        assert_eq!(label("line\nbreak\r\u{7}"), "linebreak");
        assert_eq!(
            label("\u{2066}a\u{2067}b\u{2068}c\u{2069}\u{202a}d\u{202b}e\u{202c}\u{202d}"),
            "abcde"
        );
        assert_eq!(label("\u{200e}x\u{200f}y\u{061c}"), "xy");
        // Right-to-left letters stay.
        assert_eq!(label("שלום سلام"), "שלום سلام");
        // A long name is cut.
        assert_eq!(label(&"n".repeat(1_000)).chars().count(), LONGEST_LABEL);
    }

    fn every_flow_error() -> Vec<FlowError> {
        let transport = |kind| FlowError::Unreachable(TransportError::new(kind, "detail"));
        let mut all = vec![
            FlowError::NotAvailable,
            FlowError::Busy,
            FlowError::InvalidInput("the address is empty".to_owned()),
            transport(TransportErrorKind::Connect),
            transport(TransportErrorKind::Timeout),
            transport(TransportErrorKind::Interrupted),
            transport(TransportErrorKind::TooLarge),
            FlowError::Unavailable,
            FlowError::Limited {
                code: ErrorCode::RateLimited,
                retry_after: None,
            },
            FlowError::Limited {
                code: ErrorCode::RateLimited,
                retry_after: Some(Duration::from_secs(30)),
            },
            FlowError::UnknownCode {
                status: 409,
                category: ErrorCategory::Conflict,
                retry_after: None,
                message: String::new(),
            },
            FlowError::OriginRejected,
            FlowError::OtherServer,
            FlowError::AlreadySaved {
                server_id: ServerId::generate(),
            },
            FlowError::Incompatible(Incompatibility::ClientTooOld { server_oldest: 3 }),
            FlowError::Incompatible(Incompatibility::ServerTooOld { server_newest: 1 }),
            FlowError::Incompatible(Incompatibility::NoCommonVersion),
            FlowError::Incompatible(Incompatibility::NoVersions),
            FlowError::Challenge(junto_client_core::api::ChallengeMismatch::Operation),
            FlowError::InvalidResponse,
            FlowError::NotLoggedIn,
            FlowError::AccessLost,
            FlowError::AccountChanged {
                was: AccountId::generate(),
                now: AccountId::generate(),
            },
            FlowError::KeyOfOtherAddress {
                stored: ServerAddress::parse("old.example").unwrap(),
            },
            FlowError::UnknownServer,
            FlowError::Expired,
            FlowError::AlreadyLinked,
            FlowError::NotSignedByDevice,
            FlowError::NoServerChosen,
            FlowError::TooManyServers { most: 65 },
            FlowError::OtherKeyApproved,
            FlowError::RelayNotAvailable,
            FlowError::OnNewDevice("the server cannot be reached.".to_owned()),
            FlowError::Incomplete {
                failed: 1,
                total: 3,
            },
            FlowError::Storage("the file is locked".to_owned()),
            FlowError::DataHeld,
            FlowError::Stopped,
        ];
        all.extend(ErrorCode::ALL.iter().map(|code| FlowError::Refused {
            code: *code,
            category: category(*code, code.http_status()),
        }));
        all
    }

    #[test]
    fn every_sound_is_in_one_group_of_the_sounds_section() {
        let mut grouped: Vec<junto_client_core::voice::SoundKind> = SOUND_GROUPS
            .iter()
            .flat_map(|(_, kinds)| kinds.iter().copied())
            .collect();
        assert_eq!(
            grouped.len(),
            junto_client_core::voice::SoundKind::ALL.len()
        );
        grouped.sort_by_key(|kind| format!("{kind:?}"));
        grouped.dedup();
        assert_eq!(
            grouped.len(),
            junto_client_core::voice::SoundKind::ALL.len()
        );
        // A sentence says more than its title.
        for kind in junto_client_core::voice::SoundKind::ALL {
            let (title, sentence) = sound_kind(kind);
            assert!(sentence.is_none_or(|sentence| sentence != title));
        }
    }

    #[test]
    fn every_failure_of_a_flow_has_a_sentence() {
        for error in every_flow_error() {
            let text = flow_error(&error);
            assert!(text.len() > 12, "{error:?}: {text}");
            assert!(text.ends_with(['.', '”']), "{error:?}: {text}");
            assert!(
                text.chars()
                    .next()
                    .is_some_and(|first| first.is_uppercase() || first.is_ascii_digit()),
                "{error:?}: {text}"
            );
        }
    }

    /// A match without a wildcard: a kind of failure that the client core adds does not
    /// compile until it is in the list above.
    #[test]
    fn the_list_of_failures_names_every_kind() {
        let kinds: std::collections::BTreeSet<&str> = every_flow_error()
            .iter()
            .map(|error| match error {
                FlowError::NotAvailable => "not available",
                FlowError::Busy => "busy",
                FlowError::InvalidInput(_) => "invalid input",
                FlowError::Unreachable(_) => "unreachable",
                FlowError::Unavailable => "unavailable",
                FlowError::Limited { .. } => "limited",
                FlowError::Refused { .. } => "refused",
                FlowError::UnknownCode { .. } => "unknown code",
                FlowError::OriginRejected => "origin rejected",
                FlowError::OtherServer => "other server",
                FlowError::AlreadySaved { .. } => "already saved",
                FlowError::Incompatible(_) => "incompatible",
                FlowError::Challenge(_) => "challenge",
                FlowError::InvalidResponse => "invalid response",
                FlowError::NotLoggedIn => "not logged in",
                FlowError::AccessLost => "access lost",
                FlowError::AccountChanged { .. } => "account changed",
                FlowError::KeyOfOtherAddress { .. } => "key of other address",
                FlowError::UnknownServer => "unknown server",
                FlowError::Expired => "expired",
                FlowError::AlreadyLinked => "already linked",
                FlowError::NotSignedByDevice => "not signed by device",
                FlowError::NoServerChosen => "no server chosen",
                FlowError::TooManyServers { .. } => "too many servers",
                FlowError::OtherKeyApproved => "other key approved",
                FlowError::RelayNotAvailable => "relay not available",
                FlowError::OnNewDevice(_) => "on new device",
                FlowError::Incomplete { .. } => "incomplete",
                FlowError::Storage(_) => "storage",
                FlowError::DataHeld => "data held",
                FlowError::Stopped => "stopped",
            })
            .collect();
        assert_eq!(kinds.len(), 31);
    }

    #[test]
    fn a_refusal_of_a_join_names_what_the_person_can_do() {
        for (code, word) in [
            (ErrorCode::InviteNotFound, "Check"),
            (ErrorCode::InviteExpired, "new one"),
            (ErrorCode::InviteExhausted, "new one"),
            (ErrorCode::InviteRevoked, "new one"),
            (ErrorCode::OwnerCodeInvalid, "owner code"),
            (ErrorCode::OwnerAlreadyClaimed, "invite code"),
            (ErrorCode::KeyAlreadyRegistered, "already belongs"),
            (ErrorCode::JoinRequestPending, "already waits"),
            (ErrorCode::JoinRequestsFull, "invite code"),
            (ErrorCode::DeviceLinksFull, "few minutes"),
            (ErrorCode::RateLimited, "Try again later"),
            (ErrorCode::AccountBanned, "banned"),
            (ErrorCode::LinkCodeInvalid, "link code"),
            (ErrorCode::LastDevice, "last device"),
        ] {
            assert!(refusal(code).contains(word), "{code:?}");
        }
        // The server tells how long a limit on attempts lasts (ADR 0111): the sentence
        // names the wait.
        assert_eq!(
            flow_error(&FlowError::Limited {
                code: ErrorCode::RateLimited,
                retry_after: Some(Duration::from_secs(42)),
            }),
            "The server limits attempts. Try again in 42 seconds."
        );
        // A ceiling of the server reaches a flow with its code and has its own sentence.
        assert_eq!(
            flow_error(&FlowError::refused(ErrorCode::RateLimited)),
            "The server limits attempts. Try again later."
        );
        for code in [ErrorCode::JoinRequestsFull, ErrorCode::DeviceLinksFull] {
            assert_eq!(
                flow_error(&FlowError::refused(code)),
                refusal(code),
                "{code:?}"
            );
            assert!(!refusal(code).contains("refused the request"), "{code:?}");
        }
        // A code without a sentence of its own is named as the server writes it.
        assert_eq!(
            refusal(ErrorCode::StorageLow),
            "The server refused the request (storage_low)."
        );
    }

    #[test]
    fn the_sentence_of_a_server_is_shown_only_as_a_quotation_of_an_unknown_code() {
        let quoted = flow_error(&FlowError::UnknownCode {
            status: 418,
            category: ErrorCategory::ClientFault,
            retry_after: None,
            message: "teapots only".to_owned(),
        });
        assert!(quoted.contains("status 418") && quoted.ends_with("“teapots only”"));
    }

    #[test]
    fn every_end_of_a_call_and_every_refused_join_has_a_sentence_that_names_the_channel() {
        use junto_client_core::protocol::call::LeaveReason as L;
        let daily = Some("Daily".to_owned());
        let refused = |code: ErrorCode| FlowError::Refused {
            code,
            category: category(code, code.http_status()),
        };
        let mut notices = vec![
            CallNotice::JoinFailed {
                channel: daily.clone(),
                error: refused(ErrorCode::CallLocked),
            },
            CallNotice::JoinFailed {
                channel: daily.clone(),
                error: refused(ErrorCode::CallFull),
            },
            CallNotice::JoinFailed {
                channel: daily.clone(),
                error: refused(ErrorCode::MediaUnavailable),
            },
            CallNotice::JoinFailed {
                channel: daily.clone(),
                error: FlowError::Unavailable,
            },
            CallNotice::Ended {
                channel: daily.clone(),
                reason: EndReason::Server(None),
            },
            CallNotice::Ended {
                channel: daily.clone(),
                reason: EndReason::Elsewhere,
            },
            CallNotice::Ended {
                channel: daily.clone(),
                reason: EndReason::NotRead,
            },
            CallNotice::Ended {
                channel: daily.clone(),
                reason: EndReason::Refused(refused(ErrorCode::CallLocked)),
            },
        ];
        for reason in [
            L::Left,
            L::Disconnected,
            L::Moved,
            L::Switched,
            L::ConnectionLost,
            L::NeverConnected,
            L::AccessEnded,
        ] {
            notices.push(CallNotice::Ended {
                channel: daily.clone(),
                reason: EndReason::Server(Some(reason)),
            });
        }
        for notice in &notices {
            let text = call_notice(notice);
            assert!(text.contains("Daily"), "{notice:?}: {text}");
            assert!(text.ends_with('.'), "{notice:?}: {text}");
        }
        assert!(call_notice(&notices[0]).contains("people moved in by a moderator"));
        assert!(call_notice(&notices[2]).contains("media server"));
        // A channel that the state no longer holds is not named.
        let unnamed = call_notice(&CallNotice::Ended {
            channel: None,
            reason: EndReason::Elsewhere,
        });
        assert!(unnamed.contains(A_VOICE_CHANNEL));
    }

    #[test]
    fn the_line_about_the_sound_of_this_device_names_who_closed_it() {
        let ana = Some("Ana".to_owned());
        let (strong, rest) = sound_warning(&SoundWarning::MicrophoneHeld {
            reason: BlockReason::Moderator,
            by: ana.clone(),
        });
        assert_eq!(strong, "Your microphone is blocked by a moderator");
        assert_eq!(rest, " (Ana). Only a moderator can unblock it.");
        let (_, rest) = sound_warning(&SoundWarning::MicrophoneHeld {
            reason: BlockReason::Moderator,
            by: None,
        });
        assert_eq!(rest, ". Only a moderator can unblock it.");
        let (strong, rest) = sound_warning(&SoundWarning::MicrophoneHeld {
            reason: BlockReason::Meeting,
            by: ana.clone(),
        });
        assert!(strong.ends_with("meeting mode") && rest.contains("Ana runs meeting mode"));
        for warning in [
            SoundWarning::NoMicrophoneAccess,
            SoundWarning::MicrophoneFailed,
            SoundWarning::SoundHeld { by: ana },
            SoundWarning::OutputFailed,
            SoundWarning::PushToTalkRequired,
        ] {
            let (strong, rest) = sound_warning(&warning);
            assert!(!strong.is_empty() && rest.ends_with('.'), "{warning:?}");
        }
        assert_eq!(
            closed_by(BlockReason::Moderator, Some("Ana")),
            "Microphone blocked by a moderator (Ana)"
        );
        assert_eq!(
            closed_by(BlockReason::Meeting, Some("Ana")),
            "Microphone blocked by meeting mode"
        );
        for access in [
            MicrophoneAccess::Allowed,
            MicrophoneAccess::NotAsked,
            MicrophoneAccess::Refused,
        ] {
            assert!(microphone_access(access).starts_with("Microphone access: "));
        }
    }

    #[test]
    fn the_texts_of_states_and_counts() {
        assert_eq!(occupancy(8, 8, true), "8 / 8 · full");
        assert_eq!(occupancy(5, 8, false), "5 / 8");
        assert_eq!(call_time(Duration::from_secs(42 * 60 + 17)), "00:42:17");
        assert_eq!(call_time(Duration::from_secs(26 * 3600 + 5)), "26:00:05");
        assert_eq!(system_default(""), "System default");
        assert_eq!(system_default("Headphones"), "System default (Headphones)");
        assert_eq!(scale_percent(125), "125 %");
        assert_eq!(no_account_status(None), STATUS_NOT_JOINED);
        assert_eq!(no_account(Some(Notice::Removed)).0, REMOVED_TITLE);
        assert!(request_sent("Harbor", "Luca").starts_with("Sent as Luca. Harbor stays"));
        assert!(request_sent("Harbor", "").starts_with("Harbor stays"));
        assert_eq!(sentence("the name is empty"), "The name is empty.");
    }

    #[test]
    fn the_texts_of_a_share() {
        use junto_client_core::protocol::ids::AccountId;
        use junto_media::engine::ShareId;

        let mut share = ShareCard {
            id: ShareId::of(AccountId::generate(), 0),
            account_id: AccountId::generate(),
            name: Some("Carla".to_owned()),
            kind: Some(ShareKind::Screen),
            number: None,
            sound: Some(ShareAudio::System),
            sound_held: false,
            sound_setting: Default::default(),
            size: Some((1920, 1200)),
            frame_rate: Some(30),
            watched: true,
            viewers: Vec::new(),
            shows_the_client: false,
        };
        assert_eq!(share_title(&share, false), "Carla's screen");
        assert_eq!(share_title(&share, true), "Your screen");
        share.kind = Some(ShareKind::Window);
        assert_eq!(share_title(&share, false), "Carla's window");
        // Two windows of one person are told apart by their numbers.
        share.number = Some(2);
        assert_eq!(share_title(&share, false), "Carla's window 2");
        assert_eq!(share_title(&share, true), "Your window 2");
        assert_eq!(
            own_share_title(Some(ShareKind::Screen), None),
            "Your screen"
        );
        assert_eq!(own_share_title(None, None), "Your new share");
        assert!(
            share_ended(&CaptureError::TooMany, 3)
                .starts_with("Your new share did not start. You share 3 things")
        );
        assert!(
            share_ended(&CaptureError::TooMany, 1)
                .ends_with("This server lets a person run one share at a time. Stop your share to share another thing.")
        );
        share.number = None;
        share.kind = None;
        share.name = None;
        assert_eq!(share_title(&share, false), "Unknown person's share");
        assert_eq!(
            share_measure(Some(ShareKind::Screen), Some((1920, 1200)), Some(30)),
            "Entire screen · 1920 × 1200 · 30 fps"
        );
        assert_eq!(
            share_measure(None, Some((1280, 800)), Some(30)),
            "1280 × 800 · 30 fps"
        );
        assert_eq!(share_measure(Some(ShareKind::Window), None, None), "Window");
        assert_eq!(
            share_sound(Some(ShareAudio::System)),
            Some("with system sound")
        );
        assert_eq!(share_sound(None), None);
        assert_eq!(
            watched_sound(Some(ShareAudio::None)),
            Some("This share has no sound.")
        );
        assert_eq!(
            people_hidden(1),
            ("1 person without video".to_owned(), " is hidden.")
        );
        assert_eq!(
            people_hidden(3),
            ("3 people without video".to_owned(), " are hidden.")
        );
        assert_eq!(shares_count(2), "2 shares");
        assert_eq!(screen_name(1), "Screen 1");
        for error in [
            CaptureError::Cancelled,
            CaptureError::NotAllowed,
            CaptureError::SourceGone,
            CaptureError::StartedTheClient,
            CaptureError::CreatorsUnknown,
            CaptureError::Unsupported,
            CaptureError::Interrupted,
            CaptureError::Failed("the stream stopped".to_owned()),
        ] {
            assert!(capture_error(&error).ends_with('.'), "{error:?}");
            assert!(share_ended(&error, 3).starts_with("Your screen share ended. "));
        }
        assert!(
            capture_error(&CaptureError::Failed("the stream stopped".to_owned()))
                .ends_with("The stream stopped.")
        );
        let stopped = share_ended(&CaptureError::StopFailed("worker did not stop".into()), 3);
        assert!(stopped.contains("you can leave it."));
        assert!(stopped.contains("Restart Junto before sharing again."));
        assert!(!stopped.contains("Start the share again"));
        assert!(sound_of_window("Editor").contains("the sound of Editor,"));
        assert!(sound_includes_junto("Windows Explorer").starts_with(
            "Junto was started from Windows Explorer, so the sound of Windows Explorer includes"
        ));
    }

    #[test]
    fn the_texts_of_a_recording() {
        let since = time::OffsetDateTime::from_unix_timestamp(1_800_000_000 + 41 * 60).unwrap();
        let problem = |fault: RecordingFault| RecordingProblem {
            fault,
            since: Some(since),
            until: Some(since + time::Duration::minutes(36)),
            segments: 5,
            failed_segments: 2,
        };
        assert_eq!(
            recording_time(Duration::from_secs(39 * 60 + 2)),
            "REC 00:39:02"
        );
        let (strong, rest) =
            recording_details(&problem(RecordingFault::RecorderLost), Default::default());
        assert_eq!(strong, "The recorder lost its connection at 09:17 UTC.");
        assert!(
            rest.contains("from 08:41 UTC to 09:17 UTC (36 min)"),
            "{rest}"
        );
        assert!(
            rest.contains("Nothing after 09:17 UTC was recorded."),
            "{rest}"
        );
        assert!(rest.ends_with("To continue, start a new recording."));
        assert_eq!(
            recording_flag(&problem(RecordingFault::RecorderLost)),
            RECORDING_FAILED
        );
        assert_eq!(
            recording_flag(&problem(RecordingFault::StorageReserve)),
            RECORDING_STOPPED
        );
        let (_, rest) =
            recording_details(&problem(RecordingFault::PartlySaved), Default::default());
        assert!(rest.contains("2 of its 5 files failed"), "{rest}");
        // A recording that never started has no times.
        let never = RecordingProblem {
            fault: RecordingFault::RecorderUnavailable,
            since: None,
            until: None,
            segments: 0,
            failed_segments: 0,
        };
        let (strong, rest) = recording_details(&never, Default::default());
        assert_eq!(strong, "No recorder was available.");
        assert_eq!(
            rest,
            " Nothing was recorded. To continue, start a new recording."
        );
        for fault in [
            RecordingFault::RecorderLost,
            RecordingFault::StorageReserve,
            RecordingFault::SegmentLimit,
            RecordingFault::RecorderUnavailable,
            RecordingFault::NothingSaved,
            RecordingFault::PartlySaved,
            RecordingFault::Other,
        ] {
            let (strong, rest) = recording_details(&problem(fault), Default::default());
            assert!(strong.ends_with('.') && rest.ends_with('.'), "{fault:?}");
            assert!(rest.starts_with(' '), "{fault:?}");
        }
        assert!(recording_request_failed("No.").ends_with(" No."));
    }
}

#[cfg(test)]
mod clock_format_tests {
    use super::*;
    use junto_client_core::clock::HourCycle;
    #[test]
    fn account_admin_and_call_times_follow_the_cycle_and_keep_utc_labels() {
        let at = time::OffsetDateTime::from_unix_timestamp(1_791_626_640)
            .unwrap()
            .replace_time(time::Time::from_hms(23, 5, 0).unwrap());
        let cycle = HourCycle::Twelve;
        assert!(account::utc(at, cycle).ends_with("at 11:05 PM UTC"));
        assert!(admin::date_time(at, cycle).ends_with(", 11:05 PM"));
        assert!(
            admin::people::invite_times(at, at + time::Duration::minutes(3), cycle)
                .contains("11:08 PM")
        );
        assert!(connection_dropped(Some(at), "Daily", cycle).contains("11:05 PM UTC"));
        assert!(time_and_day(at, Some(at.date()), cycle).starts_with("11:05 PM"));
        let problem = RecordingProblem {
            fault: RecordingFault::RecorderLost,
            since: Some(at),
            until: Some(at + time::Duration::minutes(3)),
            segments: 1,
            failed_segments: 0,
        };
        let (strong, detail) = recording_details(&problem, cycle);
        assert!(strong.contains("11:08 PM UTC"));
        assert!(detail.contains("11:05 PM UTC"));
    }
}
