//! The key bindings of the person (ADR 0777): the one list of every action of Junto that a
//! key does, its default key, and the keys that the person chose. A later action of the
//! window joins this list. Every binding works while a window
//! of Junto is in front; a binding of a call action can also work while another application
//! is in front, through the keys of the system (ADR 0776).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::global_keys::{Key, KeyCombo};

/// An action that a key can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    ToggleMute,
    ToggleSoundOff,
    PushToTalk,
    PushToMute,
    ToggleCamera,
    ShareScreen,
    StopWatching,
    LeaveCall,
    AnswerCall,
    DeclineCall,
    ShowCall,
    ToggleCallPanel,
    Back,
    Forward,
    PreviousServer,
    NextServer,
    PreviousWorkspace,
    NextWorkspace,
    PreviousChannel,
    NextChannel,
    PreviousUnreadChannel,
    NextUnreadChannel,
    ToggleServerBook,
    Search,
    QuickSwitcher,
    Notices,
    JumpToNewest,
    MembersList,
    PinnedMessages,
    MarkChannelRead,
    MarkServerRead,
    ReplyToNewest,
    EditLastMessage,
    UploadFile,
    OpenDirectMessages,
    NewDirectMessage,
    OpenSettings,
    OpenAdministration,
    OpenKeybinds,
    ZoomIn,
    ZoomOut,
    ResetZoom,
}

/// The groups of the actions, in the order of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionGroup {
    Call,
    Navigation,
    Messages,
    App,
}

impl KeyAction {
    pub const ALL: [KeyAction; 42] = [
        KeyAction::ToggleMute,
        KeyAction::ToggleSoundOff,
        KeyAction::PushToTalk,
        KeyAction::PushToMute,
        KeyAction::ToggleCamera,
        KeyAction::ShareScreen,
        KeyAction::StopWatching,
        KeyAction::LeaveCall,
        KeyAction::AnswerCall,
        KeyAction::DeclineCall,
        KeyAction::ShowCall,
        KeyAction::ToggleCallPanel,
        KeyAction::Back,
        KeyAction::Forward,
        KeyAction::PreviousServer,
        KeyAction::NextServer,
        KeyAction::PreviousWorkspace,
        KeyAction::NextWorkspace,
        KeyAction::PreviousChannel,
        KeyAction::NextChannel,
        KeyAction::PreviousUnreadChannel,
        KeyAction::NextUnreadChannel,
        KeyAction::ToggleServerBook,
        KeyAction::Search,
        KeyAction::QuickSwitcher,
        KeyAction::Notices,
        KeyAction::JumpToNewest,
        KeyAction::MembersList,
        KeyAction::PinnedMessages,
        KeyAction::MarkChannelRead,
        KeyAction::MarkServerRead,
        KeyAction::ReplyToNewest,
        KeyAction::EditLastMessage,
        KeyAction::UploadFile,
        KeyAction::OpenDirectMessages,
        KeyAction::NewDirectMessage,
        KeyAction::OpenSettings,
        KeyAction::OpenAdministration,
        KeyAction::OpenKeybinds,
        KeyAction::ZoomIn,
        KeyAction::ZoomOut,
        KeyAction::ResetZoom,
    ];

    pub fn group(self) -> ActionGroup {
        use KeyAction::*;
        match self {
            ToggleMute | ToggleSoundOff | PushToTalk | PushToMute | ToggleCamera | ShareScreen
            | StopWatching | LeaveCall | AnswerCall | DeclineCall | ShowCall | ToggleCallPanel => {
                ActionGroup::Call
            }
            Back
            | Forward
            | PreviousServer
            | NextServer
            | PreviousWorkspace
            | NextWorkspace
            | PreviousChannel
            | NextChannel
            | PreviousUnreadChannel
            | NextUnreadChannel
            | ToggleServerBook
            | Search
            | QuickSwitcher
            | Notices
            | JumpToNewest
            | MembersList
            | PinnedMessages => ActionGroup::Navigation,
            MarkChannelRead | MarkServerRead | ReplyToNewest | EditLastMessage | UploadFile
            | OpenDirectMessages | NewDirectMessage => ActionGroup::Messages,
            OpenSettings | OpenAdministration | OpenKeybinds | ZoomIn | ZoomOut | ResetZoom => {
                ActionGroup::App
            }
        }
    }

    /// The name of the action in the settings file and in the shortcuts of a desktop portal.
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// What the action does, in the dialog of a desktop that confirms the shortcuts that
    /// Junto binds through its portal (ADR 0776).
    pub fn description(self) -> &'static str {
        use KeyAction::*;
        match self {
            ToggleMute => "Mute or unmute the microphone in a call of Junto",
            ToggleSoundOff => "Turn the sound of a call of Junto off or on",
            PushToTalk => "Push to talk in a call of Junto",
            PushToMute => "Push to mute in a call of Junto",
            ToggleCamera => "Turn the camera on or off in a call of Junto",
            ShareScreen => "Share a screen or a window in a call of Junto",
            StopWatching => "Stop watching a screen share in a call of Junto",
            LeaveCall => "Leave the call of Junto",
            AnswerCall => "Answer a call of Junto",
            DeclineCall => "Decline a call of Junto",
            ShowCall => "Show the call of Junto",
            PreviousServer
            | NextServer
            | PreviousWorkspace
            | NextWorkspace
            | PreviousChannel
            | NextChannel
            | PreviousUnreadChannel
            | NextUnreadChannel
            | ToggleServerBook
            | Search
            | QuickSwitcher
            | Notices
            | JumpToNewest
            | MembersList
            | PinnedMessages
            | MarkChannelRead
            | MarkServerRead
            | ReplyToNewest
            | EditLastMessage
            | UploadFile
            | OpenSettings
            | OpenAdministration
            | OpenKeybinds
            | ToggleCallPanel
            | Back
            | Forward
            | OpenDirectMessages
            | NewDirectMessage
            | ZoomIn
            | ZoomOut
            | ResetZoom => "An action of the window of Junto",
        }
    }

    /// True for an action that lasts while its key is held: push to talk and push to mute.
    /// Every other action happens once at each press.
    pub fn holds(self) -> bool {
        matches!(self, KeyAction::PushToTalk | KeyAction::PushToMute)
    }

    /// True for an action whose key may also work while another application is in front:
    /// the actions of a call. Showing the call and sharing bring Junto to the front first.
    pub fn may_work_outside(self) -> bool {
        use KeyAction::*;
        matches!(
            self,
            ToggleMute
                | ToggleSoundOff
                | PushToTalk
                | PushToMute
                | ToggleCamera
                | ShareScreen
                | StopWatching
                | LeaveCall
                | AnswerCall
                | DeclineCall
                | ShowCall
        )
    }

    /// True when a new binding of the action works while another application is in front:
    /// the microphone and the sound, as in Discord. The others are switched on by the person.
    fn outside_by_default(self) -> bool {
        use KeyAction::*;
        matches!(self, ToggleMute | ToggleSoundOff | PushToTalk | PushToMute)
    }

    /// The default keys, as Discord's where Discord has the action. The actions of the
    /// window use Command on macOS where they use Control elsewhere; the actions of a call
    /// use Control and Shift on every system, as Discord. Push to talk has the key of the
    /// sound settings (ADR 0507) and is not here.
    pub fn default_keys(self, macos: bool) -> Option<KeyCombo> {
        use Key::*;
        use KeyAction::*;
        let main = if macos { Meta } else { Control };
        let keys: &[Key] = match self {
            ToggleMute => &[Control, Shift, Letter('M')],
            ToggleSoundOff => &[Control, Shift, Letter('D')],
            PushToTalk | PushToMute | StopWatching => return None,
            ToggleCamera => &[Control, Shift, Letter('E')],
            ShareScreen => &[Control, Shift, Letter('S')],
            LeaveCall => &[Control, Shift, Letter('H')],
            AnswerCall => &[Control, Enter],
            DeclineCall => &[Control, Shift, Backspace],
            ShowCall => &[Control, Alt, Letter('A')],
            ToggleCallPanel => &[Control, Shift, Letter('P')],
            // Discord and Slack: Alt and the arrows, Command and the brackets on macOS.
            Back if macos => &[Meta, BracketLeft],
            Back => &[Alt, Left],
            Forward if macos => &[Meta, BracketRight],
            Forward => &[Alt, Right],
            PreviousServer => &[main, Alt, Up],
            NextServer => &[main, Alt, Down],
            PreviousWorkspace => &[main, Shift, Up],
            NextWorkspace => &[main, Shift, Down],
            PreviousChannel => &[Alt, Up],
            NextChannel => &[Alt, Down],
            PreviousUnreadChannel => &[Alt, Shift, Up],
            NextUnreadChannel => &[Alt, Shift, Down],
            ToggleServerBook => &[main, Shift, Letter('B')],
            Search => &[main, Letter('F')],
            QuickSwitcher => &[main, Letter('K')],
            Notices => &[main, Letter('I')],
            JumpToNewest => &[Shift, PageDown],
            MembersList => &[main, Letter('U')],
            PinnedMessages => &[main, Letter('P')],
            MarkChannelRead => &[Shift, Escape],
            MarkServerRead => &[main, Shift, Escape],
            ReplyToNewest => &[main, Shift, Letter('R')],
            // Slack: Command or Control with the arrow up edits the last own message.
            EditLastMessage => &[main, Up],
            UploadFile => &[main, Shift, Letter('U')],
            // Slack: the direct messages at Command+Shift+K.
            OpenDirectMessages => &[main, Shift, Letter('K')],
            NewDirectMessage => &[main, Letter('N')],
            OpenSettings => &[main, Comma],
            OpenAdministration => &[main, Shift, Comma],
            OpenKeybinds => &[main, Slash],
            ZoomIn => &[main, Equal],
            ZoomOut => &[main, Minus],
            ResetZoom => &[main, Digit(0)],
        };
        KeyCombo::new(keys.iter().copied()).ok()
    }
}

impl KeyAction {
    /// Every application shortcut belongs to the configurable action list.
    pub fn reserved(_macos: bool) -> Vec<KeyCombo> {
        Vec::new()
    }
}

/// The keys of one action and whether they also work while another application is in front.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// Absent: the action has no key.
    pub keys: Option<KeyCombo>,
    #[serde(default)]
    pub outside: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
}

/// The bindings that the person changed. An action that is not here has its default.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Keybinds {
    #[serde(deserialize_with = "readable")]
    changed: BTreeMap<KeyAction, Binding>,
}

/// The bindings of a settings file that this client can read: a binding of an action or with a
/// key that a later client knows is left out, and the others are kept.
fn readable<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<KeyAction, Binding>, D::Error> {
    let all = BTreeMap::<String, serde_json::Value>::deserialize(deserializer)?;
    Ok(all
        .into_iter()
        .filter_map(|(name, binding)| {
            let action = serde_json::from_value(serde_json::Value::String(name)).ok()?;
            Some((action, serde_json::from_value(binding).ok()?))
        })
        .collect())
}

/// The most bindings that a settings file holds: one per action.
pub const MOST_BINDINGS: usize = KeyAction::ALL.len();

impl Keybinds {
    /// The default binding of an action on this system.
    pub fn default_binding(action: KeyAction) -> Binding {
        Binding {
            keys: action.default_keys(cfg!(target_os = "macos")),
            outside: action.outside_by_default(),
            inherited: action == KeyAction::PushToTalk,
        }
    }

    /// The binding of an action now.
    pub fn get(&self, action: KeyAction) -> Binding {
        self.changed
            .get(&action)
            .cloned()
            .unwrap_or_else(|| Self::default_binding(action))
    }

    /// True when the person changed the binding of the action.
    pub fn is_changed(&self, action: KeyAction) -> bool {
        self.changed.contains_key(&action)
    }

    fn store(&mut self, action: KeyAction, binding: Binding) {
        if binding == Self::default_binding(action) {
            self.changed.remove(&action);
        } else {
            self.changed.insert(action, binding);
        }
    }

    /// Gives the action these keys; absent: no key. A key without a modifier is refused,
    /// except for an action that is held, so that typing does not fire an action.
    pub fn set(&mut self, action: KeyAction, keys: Option<KeyCombo>) -> Result<(), KeybindError> {
        if let Some(keys) = &keys
            && !action.holds()
            && !keys.is_shortcut()
        {
            return Err(KeybindError::NeedsModifier);
        }
        let outside = self.get(action).outside;
        self.store(
            action,
            Binding {
                keys,
                outside,
                inherited: false,
            },
        );
        Ok(())
    }

    /// Lets the keys of an action work while another application is in front, or only while
    /// a window of Junto is.
    pub fn set_outside(&mut self, action: KeyAction, outside: bool) -> Result<(), KeybindError> {
        if outside && !action.may_work_outside() {
            return Err(KeybindError::NotOutside);
        }
        let mut binding = self.get(action);
        binding.outside = outside;
        self.store(action, binding);
        Ok(())
    }

    /// Gives push to talk the key of the voice settings when it still takes that key, as
    /// clients before 0.3 stored it (ADR 0777). True when the binding changed.
    pub fn adopt_talk_key(&mut self, keys: KeyCombo) -> bool {
        let binding = self.get(KeyAction::PushToTalk);
        if !binding.inherited {
            return false;
        }
        self.store(
            KeyAction::PushToTalk,
            Binding {
                keys: Some(keys),
                outside: binding.outside,
                inherited: false,
            },
        );
        true
    }

    pub fn reset(&mut self, action: KeyAction) {
        self.changed.remove(&action);
    }

    pub fn reset_all(&mut self) {
        self.changed.clear();
    }

    /// The other actions with the same keys as `action`.
    pub fn conflicts(&self, action: KeyAction) -> Vec<KeyAction> {
        let Some(keys) = self.get(action).keys else {
            return Vec::new();
        };
        KeyAction::ALL
            .into_iter()
            .filter(|other| *other != action && self.get(*other).keys.as_ref() == Some(&keys))
            .collect()
    }

    /// The action of a key press while a window of Junto is in front: the first action in
    /// the order of the settings whose keys are these.
    pub fn action_for(&self, pressed: &KeyCombo) -> Option<KeyAction> {
        KeyAction::ALL
            .into_iter()
            .find(|action| self.get(*action).keys.as_ref() == Some(pressed))
    }

    /// The bindings that work while another application is in front, with keys.
    pub fn outside(&self) -> Vec<(KeyAction, KeyCombo)> {
        KeyAction::ALL
            .into_iter()
            .filter_map(|action| {
                let binding = self.get(action);
                (binding.outside && action.may_work_outside())
                    .then_some(binding.keys)
                    .flatten()
                    .map(|keys| (action, keys))
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }

    /// The two parts of the bindings in the settings file (ADR 0777): the bindings of keys, and
    /// the bindings with a button of the mouse. A client of 0.3.0 reads only the first part and
    /// fails on the whole file at a key name that it does not know, so the first part holds an
    /// action of the second without keys.
    pub fn split_mouse(&self) -> (Keybinds, Keybinds) {
        let (mut keys, mut mouse) = (Keybinds::default(), Keybinds::default());
        for (action, binding) in &self.changed {
            if binding.keys.as_ref().is_some_and(KeyCombo::has_mouse) {
                keys.changed.insert(
                    *action,
                    Binding {
                        keys: None,
                        outside: binding.outside,
                        inherited: false,
                    },
                );
                mouse.changed.insert(*action, binding.clone());
            } else {
                keys.changed.insert(*action, binding.clone());
            }
        }
        (keys, mouse)
    }

    /// The bindings of the two parts of the settings file: a binding with a button of the
    /// mouse goes before the binding of the same action without keys.
    pub fn with_mouse(mut self, mouse: Keybinds) -> Self {
        for (action, binding) in mouse.changed {
            if binding.keys.as_ref().is_some_and(KeyCombo::has_mouse) {
                self.changed.insert(action, binding);
            }
        }
        self
    }

    /// Drops what a settings file may not hold: an action that may not work outside marked
    /// so, and a key without a modifier for an action that is not held.
    pub fn checked(mut self) -> Self {
        self.changed.retain(|action, binding| {
            binding
                .keys
                .as_ref()
                .is_none_or(|keys| action.holds() || keys.is_shortcut())
        });
        for (action, binding) in &mut self.changed {
            binding.outside &= action.may_work_outside();
            binding.inherited &= *action == KeyAction::PushToTalk && binding.keys.is_none();
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeybindError {
    #[error("a key of this action needs Control, Alt, Shift or the system key")]
    NeedsModifier,
    #[error("this action works only while a window of Junto is in front")]
    NotOutside,
}

#[cfg(test)]
mod tests;
