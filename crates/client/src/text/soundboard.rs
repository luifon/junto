//! The texts of the soundboard of a call, of the section "Soundboard" of the settings and of
//! the page "Soundboard" of the administration (ADR 0524, ADR 0709).

use junto_client_core::protocol::soundboard::SoundNameError;
use junto_client_core::soundboard::SoundboardError;

use crate::state::soundboard::Unusable;

pub const SOUNDBOARD: &str = "Soundboard";
pub const MY_SOUNDS: &str = "My sounds";
pub const SERVER_SOUNDS: &str = "Server sounds";
pub const NO_OWN_SOUNDS: &str = "You have no sounds yet. Add them in Settings, Soundboard.";
pub const NO_SERVER_SOUNDS: &str = "This server has no sounds.";
pub const READING: &str = "Reading the sounds…";
pub const STOP: &str = "Stop";
pub const UNSUPPORTED: &str = "This server does not support the soundboard.";
pub const NOT_ALLOWED: &str =
    "You do not have the permission to use the soundboard on this server.";
pub const BLOCKED: &str = "Your microphone is blocked in this call, so no sound can be played.";
pub const JOINING: &str =
    "You are still joining the call. A sound can be played once you have joined.";
pub const REMOVED: &str = "This sound is not on the server any more.";
pub const NOT_DOWNLOADED: &str =
    "The file of this sound could not be downloaded. Open the soundboard again to try again.";
pub const UNREADABLE: &str = "The file of this sound could not be read, so it was not played.";
/// A play that waited behind a report of the microphone that did not reach the server.
pub const STATE_NOT_TOLD: &str =
    "Your microphone setting did not reach the server, so the sound was not played.";
pub const NOT_READ: &str = "Your sounds could not be read from this computer.";
pub const NOT_STORED: &str = "The sounds of this server could not be stored on this computer.";
pub const PLAYS_A_SOUND: &str = "Playing a sound";
pub const MUTE_PERSON_SOUNDS: &str = "Mute this person's sounds";
pub const UNMUTE_PERSON_SOUNDS: &str = "Unmute this person's sounds";

/// The item of the menu of a person that mutes or unmutes the sounds the person plays.
pub const fn person_sounds_item(muted: bool) -> &'static str {
    if muted {
        UNMUTE_PERSON_SOUNDS
    } else {
        MUTE_PERSON_SOUNDS
    }
}

/// Why the soundboard cannot play a sound now.
pub const fn reason(unusable: Unusable) -> &'static str {
    match unusable {
        Unusable::Unsupported => UNSUPPORTED,
        Unusable::NotAllowed => NOT_ALLOWED,
        Unusable::Joining => JOINING,
        Unusable::Reconnecting => crate::text::MICROPHONE_PAUSED,
        Unusable::Blocked => BLOCKED,
    }
}

/// The accessible label of the Soundboard button: its name, and the reason while it is
/// disabled.
pub fn button_label(unusable: Option<Unusable>) -> String {
    match unusable {
        Some(unusable) => format!("{SOUNDBOARD}. {}", reason(unusable)),
        None => SOUNDBOARD.to_owned(),
    }
}

/// The accessible label of the Soundboard button of a person without "use soundboard".
pub fn button_label_without_permission() -> String {
    format!("{SOUNDBOARD}. {NOT_ALLOWED}")
}

/// A sound as its button names it: the emoji and the name.
pub fn sound_label(name: &str, emoji: Option<&str>) -> String {
    match emoji {
        Some(emoji) => format!("{emoji} {name}"),
        None => name.to_owned(),
    }
}

/// The accessible label of the button of the sound that plays.
pub fn playing_label(name: &str, emoji: Option<&str>) -> String {
    format!(
        "{}, {}",
        sound_label(name, emoji),
        PLAYS_A_SOUND.to_lowercase()
    )
}

/// The words of the mark of a person who plays a sound.
pub fn plays(emoji: Option<&str>) -> String {
    match emoji {
        Some(emoji) => format!("{PLAYS_A_SOUND} {emoji}"),
        None => PLAYS_A_SOUND.to_owned(),
    }
}

/// The fixed line under the heading of the section of the settings.
pub const SETTINGS_HELP: &str =
    "Your sounds play in calls on servers where you may use the soundboard.";
pub const SETTINGS_EMPTY: &str = "You have no sounds yet.";
pub const VOLUME: &str = "Soundboard volume";
pub const VOLUME_HELP: &str = "How loud other people's sounds play for you.";
pub const ADD_SOUND: &str = "Add sound";
pub const ADD: &str = "Add";
pub const NEW_SOUND: &str = "New sound";
pub const NAME_FIELD: &str = "Name";
pub const NAME_HELP: &str = "1 to 32 characters. Each name is used once.";
pub const LISTEN: &str = "Listen";
pub const LISTEN_IN_A_CALL: &str = "Join a call to listen to a sound.";
pub const RENAME: &str = "Rename";
pub const EMOJI: &str = "Emoji";
pub const CHOOSE_EMOJI: &str = "Choose emoji";
pub const NO_EMOJI: &str = "No emoji";
pub const READING_FILE: &str = "Reading the file…";
pub const FILE_NOT_READ: &str = "The file could not be read.";
pub const NAME_LENGTH: &str = "A name has 1 to 32 characters.";
pub const NAME_LINE_BREAK: &str = "A name has no line break.";
pub const NAME_CONTROL: &str = "A name has no control character.";
pub const NAME_TAKEN: &str = "You have a sound with this name already.";
pub const FULL: &str = "You have 50 sounds, which is the most. Remove one first.";
pub const NOT_AN_EMOJI: &str = "Only one standard emoji can be chosen.";
pub const GONE: &str = "This sound is gone.";
pub const DAMAGED: &str = "The file of this sound is damaged.";
pub const NOT_CANONICAL: &str = "The imported file is not a sound that can be stored.";
pub const NOT_SAVED: &str = "Your sounds could not be stored on this computer.";

/// Why the soundboard of the person refused a change.
pub fn store_refusal(error: &SoundboardError) -> &'static str {
    match error {
        SoundboardError::Name(SoundNameError::Length) => NAME_LENGTH,
        SoundboardError::Name(SoundNameError::LineBreak) => NAME_LINE_BREAK,
        SoundboardError::Name(SoundNameError::Control) => NAME_CONTROL,
        SoundboardError::NameTaken => NAME_TAKEN,
        SoundboardError::Full => FULL,
        SoundboardError::Emoji => NOT_AN_EMOJI,
        SoundboardError::NotFound => GONE,
        SoundboardError::Damaged => DAMAGED,
        SoundboardError::NotCanonical(_) => NOT_CANONICAL,
        SoundboardError::Storage(_) => NOT_SAVED,
    }
}

/// Why a name typed for a sound of the server is not sent.
pub const fn name_refusal(error: SoundNameError) -> &'static str {
    match error {
        SoundNameError::Length => NAME_LENGTH,
        SoundNameError::LineBreak => NAME_LINE_BREAK,
        SoundNameError::Control => NAME_CONTROL,
    }
}

/// The length of a sound, in seconds with one decimal.
pub fn duration(duration_ms: u32) -> String {
    let tenths = (duration_ms + 50) / 100;
    format!("{}.{} s", tenths / 10, tenths % 10)
}

/// The accessible label of an action of one sound, with its name.
pub fn action_label(action: &str, name: &str) -> String {
    format!("{action} “{name}”")
}

pub fn remove_question(name: &str) -> String {
    format!("Remove the sound “{name}”?")
}

/// The texts of the page "Soundboard" of the administration.
pub mod admin {
    pub const PAGE_HELP: &str = "The sounds of this server, which the people who may use the \
         soundboard play in its calls. A server holds at most 50 sounds.";
    pub const SOUNDS: &str = "Sounds";
    pub const EMPTY: &str = "This server has no sounds.";
    pub const NAME_TAKEN: &str = "This server has a sound with this name already.";
    pub const OUTDATED: &str =
        "Someone changed this sound meanwhile. The page now shows it as it is; try again.";
    pub const CONFLICT_NOT_READ: &str = "The server refused this change: another sound has this \
         name, or someone changed this sound meanwhile. The sounds could not be read again to \
         tell which.";
    pub const SOUND_ADDED: &str = "The sound is added.";
    pub const NAME_SAVED: &str = "The new name is saved.";
    pub const EMOJI_SAVED: &str = "The emoji is saved.";
    pub const SOUND_REMOVED: &str = "The sound is removed.";
    pub const FULL: &str = "This server has 50 sounds, which is the most. Remove one first.";
    pub const NOT_READ: &str = "The sounds of this server could not be read.";

    pub fn count(sounds: usize) -> String {
        match sounds {
            1 => "1 sound of 50".to_owned(),
            _ => format!("{sounds} sounds of 50"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duration_is_told_in_tenths_of_a_second() {
        assert_eq!(duration(0), "0.0 s");
        assert_eq!(duration(1_234), "1.2 s");
        assert_eq!(duration(9_960), "10.0 s");
        assert_eq!(duration(10_000), "10.0 s");
    }
}
