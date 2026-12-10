//! A sound of a soundboard that the person plays in the call of this device (ADR 0524). The
//! server is asked first; the samples are read and the engine sends them only after its
//! answer.

use std::sync::Arc;

use junto_client_core::api::ApiError;
use junto_client_core::protocol::ids::{ServerId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlaySound, ServerSound, SoundKind};
use junto_client_core::sound_cache::SoundCache;
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use tokio::sync::oneshot;

/// A sound to play and where its samples are read.
#[derive(Debug, Clone)]
pub enum SoundToPlay {
    /// A sound of the soundboard of the person. Its name stays on the device.
    User {
        board: UserSoundboard,
        sound: UserSound,
    },
    /// A sound of the soundboard of the server, read from the cache of its files.
    Server {
        cache: SoundCache,
        sound: ServerSound,
    },
}

impl SoundToPlay {
    pub(crate) fn request(&self) -> PlaySound {
        match self {
            Self::User { sound, .. } => user_request(sound),
            Self::Server { sound, .. } => PlaySound {
                kind: SoundKind::Server,
                sound_id: Some(sound.id),
                emoji: None,
                duration_ms: None,
            },
        }
    }

    /// The samples, after the file passed its checks again. `None` when the file is gone or
    /// fails them.
    pub(crate) fn samples(&self, server_id: ServerId) -> Option<Arc<[i16]>> {
        let samples = match self {
            Self::User { board, sound } => board.samples(sound.id).ok(),
            Self::Server { cache, sound } => cache.samples(server_id, sound).ok().flatten(),
        };
        samples.filter(|samples| !samples.is_empty()).map(Arc::from)
    }
}

/// The request for a sound of the person: its emoji and its duration, not its name.
fn user_request(sound: &UserSound) -> PlaySound {
    PlaySound {
        kind: SoundKind::User,
        sound_id: None,
        emoji: sound.emoji.clone(),
        duration_ms: Some(sound.duration_ms),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    #[error("this device is in no call")]
    NotInCall,
    /// The server refused the play; the error carries its reason.
    #[error(transparent)]
    Refused(ApiError),
    /// The server accepted the play and the file could not be read: the play was stopped.
    #[error("the file of the sound could not be read")]
    Unreadable,
    #[error("the call ended")]
    Ended,
}

pub(crate) type PlayReply = oneshot::Sender<Result<SoundPlayId, PlayError>>;

/// A play that the server accepted, with its samples, for the session to start.
pub(crate) struct Accepted {
    pub play_id: SoundPlayId,
    pub samples: Arc<[i16]>,
    pub reply: PlayReply,
}

/// The play of this device: the identifier of the server and the number of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OwnSound {
    pub play_id: SoundPlayId,
    pub engine_play: u64,
}

/// What the participant of this device states of its play. The statement of a play can
/// arrive before the answer to its request, and its end too.
#[derive(Debug, Default)]
pub(crate) struct Stated {
    now: Option<SoundPlayId>,
    /// The play that was stated last and is stated no more.
    ended: Option<SoundPlayId>,
}

impl Stated {
    pub fn take(&mut self, stated: Option<SoundPlayId>) {
        if self.now != stated {
            if let Some(was) = self.now {
                self.ended = Some(was);
            }
            self.now = stated;
        }
    }

    /// Whether the server ended `play` after it stated it.
    pub fn ended(&self, play: SoundPlayId) -> bool {
        self.ended == Some(play)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_play_ends_when_a_statement_without_it_follows_one_with_it() {
        let (first, second) = (SoundPlayId::generate(), SoundPlayId::generate());
        let mut stated = Stated::default();
        stated.take(None);
        assert!(!stated.ended(first));
        stated.take(Some(first));
        stated.take(Some(first));
        assert!(!stated.ended(first));
        stated.take(None);
        assert!(stated.ended(first));
        stated.take(Some(second));
        assert!(stated.ended(first));
        assert!(!stated.ended(second));
        stated.take(Some(first));
        assert!(stated.ended(second));
    }

    #[test]
    fn the_request_of_a_sound_of_the_person_has_no_name_and_no_identifier() {
        let sound = UserSound {
            id: junto_client_core::protocol::ids::SoundId::generate(),
            name: "Private name".to_owned(),
            emoji: Some("🔔".to_owned()),
            file: "x.wav".to_owned(),
            duration_ms: 1_250,
            added_unix: 0,
        };
        let request = user_request(&sound);
        let text = serde_json::to_string(&request).unwrap();
        assert!(!text.contains("Private name"), "{text}");
        assert_eq!(request.duration_ms, Some(1_250));
        assert_eq!(request.sound_id, None);
        assert_eq!(request.kind, SoundKind::User);
    }
}
