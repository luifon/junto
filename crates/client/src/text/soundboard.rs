//! The texts of the soundboard of a call (ADR 0524).

use crate::state::soundboard::Unusable;

pub const SOUNDBOARD: &str = "Soundboard";
pub const MY_SOUNDS: &str = "My sounds";
pub const SERVER_SOUNDS: &str = "Server sounds";
pub const NO_OWN_SOUNDS: &str = "You have no sounds yet. Add them in Settings, Soundboard.";
pub const NO_SERVER_SOUNDS: &str = "This server has no sounds.";
pub const READING: &str = "Reading the sounds…";
pub const STOP: &str = "Stop";
pub const UNSUPPORTED: &str = "This server does not support the soundboard.";
pub const MUTED: &str = "Your microphone is muted. Open it to play a sound.";
pub const BLOCKED: &str = "Your microphone is blocked in this call, so no sound can be played.";
pub const NO_MICROPHONE: &str =
    "No microphone can be used, and a sound is sent with the microphone.";
pub const NOT_DOWNLOADED: &str =
    "The file of this sound could not be downloaded. Open the soundboard again to try again.";
pub const UNREADABLE: &str = "The file of this sound could not be read, so it was not played.";
pub const NOT_READ: &str = "Your sounds could not be read from this computer.";
pub const NOT_STORED: &str = "The sounds of this server could not be stored on this computer.";
pub const PLAYS_A_SOUND: &str = "Playing a sound";

/// Why the soundboard cannot play a sound now.
pub const fn reason(unusable: Unusable) -> &'static str {
    match unusable {
        Unusable::Unsupported => UNSUPPORTED,
        Unusable::Muted => MUTED,
        Unusable::Blocked => BLOCKED,
        Unusable::NoMicrophone => NO_MICROPHONE,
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
