//! The samples of a sound of a soundboard, read again before a play (ADR 0524): the file of
//! a sound of the person, or the cached file of a sound of a server, after it passed its
//! checks again.

use std::sync::Arc;

use junto_client_core::protocol::ids::ServerId;
use junto_client_core::protocol::soundboard::ServerSound;
use junto_client_core::sound_cache::SoundCache;
use junto_client_core::soundboard::{UserSound, UserSoundboard};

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
    /// The samples, after the file passed its checks again. `None` when the file is gone or
    /// fails them.
    pub fn samples(&self, server_id: ServerId) -> Option<Arc<[i16]>> {
        let samples = match self {
            Self::User { board, sound } => board.samples(sound.id).ok(),
            Self::Server { cache, sound } => cache.samples(server_id, sound).ok().flatten(),
        };
        samples.filter(|samples| !samples.is_empty()).map(Arc::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use junto_client_core::paths::DataDir;
    use junto_client_core::protocol::ids::SoundId;
    use junto_client_core::protocol::soundboard::encode;

    #[test]
    fn a_sound_of_the_person_is_read_again_and_a_removed_file_gives_none() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let board = UserSoundboard::new(data_dir);
        let samples: Vec<i16> = (0..4_800).map(|index| (index % 200) as i16 - 100).collect();
        let sound = board.add(&encode(&samples), "Bell", None).unwrap();
        let play = SoundToPlay::User {
            board: board.clone(),
            sound: sound.clone(),
        };
        assert_eq!(
            play.samples(ServerId::generate()).as_deref(),
            Some(&samples[..])
        );
        board.remove(sound.id).unwrap();
        assert_eq!(play.samples(ServerId::generate()), None);
    }

    #[test]
    fn a_sound_of_a_server_that_the_cache_does_not_hold_gives_none() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let file = encode(&[100; 480]);
        let play = SoundToPlay::Server {
            cache: SoundCache::new(data_dir),
            sound: ServerSound {
                id: SoundId::generate(),
                name: "Drum".to_owned(),
                emoji: None,
                duration_ms: 10,
                size: u32::try_from(file.len()).unwrap(),
                sha256: "0".repeat(64),
            },
        };
        assert_eq!(play.samples(ServerId::generate()), None);
    }

    #[test]
    fn a_valid_cached_file_of_a_server_sound_gives_its_samples() {
        use sha2::{Digest, Sha256};

        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let samples: Vec<i16> = (0..960).map(|index| (index % 50) as i16 * 3 - 70).collect();
        let file = encode(&samples);
        let sha256: String = Sha256::digest(&file)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let server_id = ServerId::generate();
        let name = junto_client_core::sound_cache::file_name(server_id, &sha256).unwrap();
        let path = data_dir.root().join("sound-cache").join(name);
        let play = SoundToPlay::Server {
            cache: SoundCache::new(data_dir),
            sound: ServerSound {
                id: SoundId::generate(),
                name: "Drum".to_owned(),
                emoji: None,
                duration_ms: 20,
                size: u32::try_from(file.len()).unwrap(),
                sha256,
            },
        };
        assert_eq!(play.samples(server_id), None);
        std::fs::write(&path, &file).unwrap();
        assert_eq!(play.samples(server_id).as_deref(), Some(&samples[..]));
        assert_eq!(play.samples(ServerId::generate()), None);
        assert_eq!(std::fs::read(&path).unwrap(), file);
    }
}
