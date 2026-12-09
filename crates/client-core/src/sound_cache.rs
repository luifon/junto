//! The cache of the sounds of the soundboards of servers (ADR 0524): `sound-cache/` at the
//! root of the data directory, one file per sound, named `<server id>.<SHA-256>.wav`. The
//! list of a server is the index; the cache has no index file.

use junto_protocol::ids::{ServerId, SoundId};
use junto_protocol::soundboard::{self, LARGEST_FILE_BYTES, ServerSound};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, ServerApi};
use crate::paths::{DataDir, SOUND_CACHE_DIR};
use crate::soundboard::samples_of;
use crate::storage::{Dir, StorageError};

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Api(#[from] ApiError),
}

/// What a fetch did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The sounds whose files were downloaded.
    pub downloaded: Vec<SoundId>,
    /// The sounds whose files could not be fetched, or did not pass the checks twice.
    pub failed: Vec<SoundId>,
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The name of the cached file of a sound, built from the server identifier and the
/// SHA-256 only, and only when the SHA-256 is 64 lowercase hexadecimal digits.
pub fn file_name(server_id: ServerId, sha256: &str) -> Option<String> {
    is_sha256(sha256).then(|| format!("{server_id}.{sha256}.wav"))
}

/// The server and the SHA-256 that a name of the cache states.
fn parts(name: &str) -> Option<(ServerId, &str)> {
    let (server, rest) = name.split_once('.')?;
    let sha256 = rest.strip_suffix(".wav")?;
    let server_id = server.parse::<ServerId>().ok()?;
    (file_name(server_id, sha256).as_deref() == Some(name)).then_some((server_id, sha256))
}

/// Whether a file holds the sound of this SHA-256 in the canonical form.
fn passes(bytes: &[u8], sha256_text: &str) -> bool {
    sha256(bytes) == sha256_text && soundboard::validate(bytes).is_ok()
}

/// The cache of one data directory.
#[derive(Debug, Clone)]
pub struct SoundCache {
    data_dir: DataDir,
}

impl SoundCache {
    pub fn new(data_dir: DataDir) -> Self {
        Self { data_dir }
    }

    fn directory(&self) -> Result<Dir, StorageError> {
        self.data_dir.files().subdirectory(SOUND_CACHE_DIR)
    }

    /// The samples of a cached sound, after the file passed the check of its SHA-256 and
    /// of the canonical form. `None` when it is not cached; a file that fails is deleted and
    /// is `None` too, so that the next fetch downloads it again.
    pub fn samples(
        &self,
        server_id: ServerId,
        sound: &ServerSound,
    ) -> Result<Option<Vec<i16>>, StorageError> {
        let Some(name) = file_name(server_id, &sound.sha256) else {
            return Ok(None);
        };
        let directory = self.directory()?;
        let bytes = match directory.read(&name, LARGEST_FILE_BYTES as u64) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(StorageError::TooLarge { .. }) => {
                directory.remove(&name)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if !passes(&bytes, &sound.sha256) {
            directory.remove(&name)?;
            return Ok(None);
        }
        Ok(samples_of(&bytes))
    }

    /// Deletes the files of a server that its list no longer names. The files of other
    /// servers stay.
    pub fn keep_only(&self, server_id: ServerId, list: &[ServerSound]) -> Result<(), StorageError> {
        let _lock = self.data_dir.lock()?;
        let directory = self.directory()?;
        directory.remove_leftovers()?;
        for name in directory.names()? {
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some((server, sha256)) = parts(name) else {
                continue;
            };
            if server == server_id && !list.iter().any(|sound| sound.sha256 == sha256) {
                directory.remove(name)?;
            }
        }
        Ok(())
    }

    /// Fetches the files of a list that the cache does not hold, after it deleted the files
    /// of the server that the list no longer names. A file is written only after its
    /// SHA-256 and its form passed; one that fails is fetched once more.
    pub async fn fetch(
        &self,
        api: &ServerApi,
        server_id: ServerId,
        list: &[ServerSound],
    ) -> Result<Fetched, CacheError> {
        self.keep_only(server_id, list)?;
        let directory = self.directory()?;
        let mut fetched = Fetched::default();
        for sound in list {
            let Some(name) = file_name(server_id, &sound.sha256) else {
                fetched.failed.push(sound.id);
                continue;
            };
            if directory.contains_private(&name)? {
                continue;
            }
            let mut stored = false;
            for _ in 0..2 {
                let bytes = match api.server_sound_file(sound.id).await {
                    Ok(bytes) => bytes,
                    Err(error) if error.is_unavailable() => return Err(error.into()),
                    Err(_) => break,
                };
                if passes(&bytes, &sound.sha256) {
                    let _lock = self.data_dir.lock()?;
                    directory.write(&name, &bytes)?;
                    stored = true;
                    break;
                }
            }
            if stored {
                fetched.downloaded.push(sound.id);
            } else {
                fetched.failed.push(sound.id);
            }
        }
        Ok(fetched)
    }

    /// Reads the list of a server and fetches what the cache does not hold. Returns the
    /// list. A server that does not answer ends the fetch with its error.
    pub async fn refresh(
        &self,
        api: &ServerApi,
        server_id: ServerId,
    ) -> Result<(Vec<ServerSound>, Fetched), CacheError> {
        let list = api.server_sounds().await?;
        let fetched = self.fetch(api, server_id, &list).await?;
        Ok((list, fetched))
    }
}

/// Deletes the cached files of one server, or of every server. The server book calls it
/// when a server leaves the book. The caller holds the lock of the data directory.
pub(crate) fn remove_files(
    data_dir: &DataDir,
    server_id: Option<ServerId>,
) -> Result<(), StorageError> {
    let directory = data_dir.files().subdirectory(SOUND_CACHE_DIR)?;
    directory.remove_leftovers()?;
    for name in directory.names()? {
        let Some(name) = name.to_str() else {
            continue;
        };
        if parts(name).is_some_and(|(server, _)| server_id.is_none_or(|id| id == server)) {
            directory.remove(name)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
