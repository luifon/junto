//! The soundboard of the person: one per installation, for every server (ADR 0524). The
//! index is `soundboard.json` at the root of the data directory, and each sound is a file of
//! the canonical form in `soundboard/`, named by the identifier of the sound. No server
//! receives these files or the list.

use std::collections::BTreeSet;

use junto_protocol::ids::SoundId;
use junto_protocol::soundboard::{
    self, LARGEST_FILE_BYTES, MOST_SOUNDS, SoundFileError, SoundNameError,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::paths::{DataDir, SOUNDBOARD_DIR, SOUNDBOARD_FILE};
use crate::storage::{Dir, StorageError, Versioned};

pub const SOUNDBOARD_FORMAT_VERSION: u32 = 1;

const INDEX: Versioned = Versioned {
    name: SOUNDBOARD_FILE,
    kind: "soundboard",
    version: SOUNDBOARD_FORMAT_VERSION,
    migrations: &[],
    limit: 256 * 1024,
};

/// One sound of the soundboard of the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSound {
    pub id: SoundId,
    pub name: String,
    pub emoji: Option<String>,
    /// The name of its file in `soundboard/`: the identifier with `.wav`.
    pub file: String,
    pub duration_ms: u32,
    /// When it was added, in seconds since 1970.
    pub added_unix: i64,
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    format_version: u32,
    sounds: Vec<UserSound>,
}

#[derive(Debug, thiserror::Error)]
pub enum SoundboardError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("the file is not a sound of the canonical form: {0}")]
    NotCanonical(SoundFileError),
    #[error(transparent)]
    Name(SoundNameError),
    #[error("the soundboard has a sound of this name already")]
    NameTaken,
    #[error("the emoji of a sound is one standard emoji")]
    Emoji,
    #[error("the soundboard has {MOST_SOUNDS} sounds, which is the most that it holds")]
    Full,
    #[error("the soundboard has no such sound")]
    NotFound,
    /// The file of the sound is missing or is not of the canonical form; it is not played.
    #[error("the file of the sound is damaged")]
    Damaged,
}

fn file_name(id: SoundId) -> String {
    format!("{id}.wav")
}

fn emoji(text: Option<&str>) -> Result<Option<String>, SoundboardError> {
    text.map(|text| {
        junto_protocol::emoji::canonical(text)
            .map(str::to_owned)
            .ok_or(SoundboardError::Emoji)
    })
    .transpose()
}

fn check(sounds: &[UserSound]) -> Result<(), String> {
    if sounds.len() > MOST_SOUNDS {
        return Err(format!("more than {MOST_SOUNDS} sounds"));
    }
    let mut ids = BTreeSet::new();
    for (index, sound) in sounds.iter().enumerate() {
        let valid = ids.insert(sound.id)
            && sound.file == file_name(sound.id)
            && soundboard::name(&sound.name).as_deref() == Ok(sound.name.as_str())
            && emoji(sound.emoji.as_deref()).ok().flatten() == sound.emoji
            && !sounds[..index]
                .iter()
                .any(|other| soundboard::same_name(&other.name, &sound.name));
        if !valid {
            return Err(format!("sound {index} is not valid"));
        }
    }
    Ok(())
}

/// The soundboard of the person in one data directory. Every change reads the index again
/// under the lock of the data directory.
#[derive(Debug, Clone)]
pub struct UserSoundboard {
    data_dir: DataDir,
}

impl UserSoundboard {
    pub fn new(data_dir: DataDir) -> Self {
        Self { data_dir }
    }

    /// The sounds, the oldest first.
    pub fn list(&self) -> Result<Vec<UserSound>, StorageError> {
        let files = self.data_dir.files();
        let Some(index) = INDEX.load::<IndexFile>(files)? else {
            return Ok(Vec::new());
        };
        check(&index.sounds).map_err(|detail| INDEX.corrupted(files, detail))?;
        Ok(index.sounds)
    }

    fn directory(&self) -> Result<Dir, StorageError> {
        self.data_dir.files().subdirectory(SOUNDBOARD_DIR)
    }

    fn store(&self, sounds: Vec<UserSound>) -> Result<(), StorageError> {
        let index = IndexFile {
            format_version: SOUNDBOARD_FORMAT_VERSION,
            sounds,
        };
        INDEX.store(self.data_dir.files(), &index)?;
        #[cfg(test)]
        failed_store::after_index_store(self.data_dir.files())?;
        Ok(())
    }

    /// Adds a file of the canonical form with a name and an optional emoji.
    pub fn add(
        &self,
        bytes: &[u8],
        name: &str,
        emoji_text: Option<&str>,
    ) -> Result<UserSound, SoundboardError> {
        let canonical = soundboard::validate(bytes).map_err(SoundboardError::NotCanonical)?;
        let name = soundboard::name(name).map_err(SoundboardError::Name)?;
        let emoji = emoji(emoji_text)?;
        let _lock = self.data_dir.lock()?;
        let mut sounds = self.list()?;
        if sounds.len() >= MOST_SOUNDS {
            return Err(SoundboardError::Full);
        }
        if sounds
            .iter()
            .any(|sound| soundboard::same_name(&sound.name, &name))
        {
            return Err(SoundboardError::NameTaken);
        }
        let directory = self.directory()?;
        self.tidy_locked(&directory, &sounds)?;
        let id = SoundId::generate();
        let sound = UserSound {
            id,
            name,
            emoji,
            file: file_name(id),
            duration_ms: canonical.duration_ms(),
            added_unix: OffsetDateTime::now_utc().unix_timestamp(),
        };
        if !directory.create(&sound.file, bytes)? {
            return Err(StorageError::io(
                "create",
                &directory.path().join(&sound.file),
                std::io::Error::from(std::io::ErrorKind::AlreadyExists),
            )
            .into());
        }
        sounds.push(sound.clone());
        if let Err(error) = self.store(sounds) {
            // The index may be in place although its write failed, as after a failed sync
            // of the directory; the file stays when the index on disk names the sound.
            let named = self
                .list()
                .map(|sounds| sounds.iter().any(|stored| stored.id == sound.id));
            if matches!(named, Ok(false)) {
                let _ = directory.remove(&sound.file);
            }
            return Err(error.into());
        }
        Ok(sound)
    }

    fn change(
        &self,
        id: SoundId,
        change: impl FnOnce(&[UserSound], &mut UserSound) -> Result<(), SoundboardError>,
    ) -> Result<UserSound, SoundboardError> {
        let _lock = self.data_dir.lock()?;
        let mut sounds = self.list()?;
        let index = sounds
            .iter()
            .position(|sound| sound.id == id)
            .ok_or(SoundboardError::NotFound)?;
        let mut changed = sounds[index].clone();
        change(&sounds, &mut changed)?;
        if changed != sounds[index] {
            sounds[index] = changed.clone();
            self.store(sounds)?;
        }
        Ok(changed)
    }

    pub fn rename(&self, id: SoundId, name: &str) -> Result<UserSound, SoundboardError> {
        let name = soundboard::name(name).map_err(SoundboardError::Name)?;
        self.change(id, |sounds, sound| {
            if sounds
                .iter()
                .any(|other| other.id != id && soundboard::same_name(&other.name, &name))
            {
                return Err(SoundboardError::NameTaken);
            }
            sound.name = name;
            Ok(())
        })
    }

    /// Sets the emoji of a sound; `None` removes it.
    pub fn set_emoji(
        &self,
        id: SoundId,
        emoji_text: Option<&str>,
    ) -> Result<UserSound, SoundboardError> {
        let emoji = emoji(emoji_text)?;
        self.change(id, |_, sound| {
            sound.emoji = emoji;
            Ok(())
        })
    }

    /// Removes a sound from the index, then its file. A file that cannot be deleted now
    /// is deleted by a later change.
    pub fn remove(&self, id: SoundId) -> Result<(), SoundboardError> {
        let _lock = self.data_dir.lock()?;
        let mut sounds = self.list()?;
        let index = sounds
            .iter()
            .position(|sound| sound.id == id)
            .ok_or(SoundboardError::NotFound)?;
        let removed = sounds.remove(index);
        self.store(sounds.clone())?;
        let directory = self.directory()?;
        let _ = directory.remove(&removed.file);
        let _ = self.tidy_locked(&directory, &sounds);
        Ok(())
    }

    /// The samples of a sound, after its file passed the check of the canonical form
    /// again. A missing or failing file is [`SoundboardError::Damaged`].
    pub fn samples(&self, id: SoundId) -> Result<Vec<i16>, SoundboardError> {
        let sound = self
            .list()?
            .into_iter()
            .find(|sound| sound.id == id)
            .ok_or(SoundboardError::NotFound)?;
        let bytes = match self
            .directory()?
            .read(&sound.file, LARGEST_FILE_BYTES as u64)
        {
            Ok(Some(bytes)) => bytes,
            Ok(None) | Err(StorageError::TooLarge { .. }) => return Err(SoundboardError::Damaged),
            Err(error) => return Err(error.into()),
        };
        samples_of(&bytes).ok_or(SoundboardError::Damaged)
    }

    /// Deletes the files of `soundboard/` that the index does not name: a sound file whose
    /// add stopped before its index was written, and what an interrupted write left.
    pub fn tidy(&self) -> Result<(), StorageError> {
        let _lock = self.data_dir.lock()?;
        let sounds = self.list()?;
        self.tidy_locked(&self.directory()?, &sounds)
    }

    fn tidy_locked(&self, directory: &Dir, sounds: &[UserSound]) -> Result<(), StorageError> {
        directory.remove_leftovers()?;
        for name in directory.names()? {
            let Some(name) = name.to_str() else {
                continue;
            };
            let unnamed = name
                .strip_suffix(".wav")
                .and_then(|id| id.parse::<SoundId>().ok())
                .is_some_and(|id| file_name(id) == name && !sounds.iter().any(|s| s.id == id));
            if unnamed {
                directory.remove(name)?;
            }
        }
        Ok(())
    }
}

/// The samples of a file of the canonical form, or `None`.
pub fn samples_of(bytes: &[u8]) -> Option<Vec<i16>> {
    soundboard::validate(bytes).ok()?;
    let (pairs, _) = bytes[soundboard::HEADER_BYTES..].as_chunks::<2>();
    Some(pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect())
}

#[cfg(test)]
mod tests;

/// A one-shot failure of `UserSoundboard::store` after the index was stored, as after a failed
/// sync of its directory.
#[cfg(test)]
mod failed_store {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn after_index_store(files: &Dir) -> Result<(), StorageError> {
        if !ARMED.with(|armed| armed.replace(false)) {
            return Ok(());
        }
        Err(StorageError::io(
            "sync",
            files.path(),
            std::io::Error::other("the injected failure after the index was stored"),
        ))
    }

    fn tone(samples: usize) -> Vec<u8> {
        let values: Vec<i16> = (0..samples)
            .map(|index| ((index as f64 * 0.05).sin() * 3_000.0) as i16)
            .collect();
        soundboard::encode(&values)
    }

    /// The index is stored and the store then fails: the add answers the error, and the file
    /// of the sound stays because the index on disk names it.
    #[test]
    fn a_failure_after_the_index_was_stored_keeps_the_file_of_the_sound() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let board = UserSoundboard::new(data_dir.clone());
        let first = board.add(&tone(480), "Drum", None).unwrap();
        ARMED.with(|armed| armed.set(true));
        let failed = board.add(&tone(960), "Bell", None);
        assert!(
            matches!(failed, Err(SoundboardError::Storage(_))),
            "{failed:?}"
        );
        assert!(!ARMED.with(Cell::get));
        let sounds = board.list().unwrap();
        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0], first);
        let bell = &sounds[1];
        assert_eq!(bell.name, "Bell");
        assert_eq!(
            std::fs::read(data_dir.root().join(SOUNDBOARD_DIR).join(&bell.file)).unwrap(),
            tone(960)
        );
        assert_eq!(board.samples(bell.id).unwrap().len(), 960);
    }
}
