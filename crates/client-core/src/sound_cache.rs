//! The cache of the sounds of the soundboards of servers (ADR 0524): `sound-cache/` at the
//! root of the data directory, one file per sound, named `<server id>.<SHA-256>.wav`. The
//! list of a server is the index; the cache has no index file.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use junto_protocol::ids::{ServerId, SoundId};
use junto_protocol::soundboard::{self, LARGEST_FILE_BYTES, ServerSound};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, ServerApi};
use crate::book::ServerBook;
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
    /// The fetch ended early: a newer list of the server started, the server left the book,
    /// or the caller no longer allowed its requests. It wrote, deleted and asked for nothing
    /// after that.
    pub stopped: bool,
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

/// The newest list of each server, by a number that grows with each list that the cache
/// starts. A data directory holds one, which every clone of it shares.
#[derive(Debug, Default)]
pub(crate) struct Lists(Mutex<(u64, HashMap<ServerId, u64>)>);

impl Lists {
    fn state(&self) -> std::sync::MutexGuard<'_, (u64, HashMap<ServerId, u64>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One list of a server, taken before the list is requested, with the generation of the
/// entry of the server in the book at that time. A list that is not the newest of its server,
/// or whose entry left the book, writes and deletes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListTurn {
    server_id: ServerId,
    number: u64,
    generation: Option<u64>,
}

impl ListTurn {
    pub fn server_id(&self) -> ServerId {
        self.server_id
    }
}

/// A cached file as it was read.
#[derive(PartialEq, Eq)]
enum Content {
    Missing,
    TooLarge,
    Bytes(Vec<u8>),
}

fn content(directory: &Dir, name: &str) -> Result<Content, StorageError> {
    match directory.read(name, LARGEST_FILE_BYTES as u64) {
        Ok(Some(bytes)) => Ok(Content::Bytes(bytes)),
        Ok(None) => Ok(Content::Missing),
        Err(StorageError::TooLarge { .. }) => Ok(Content::TooLarge),
        Err(error) => Err(error),
    }
}

/// The cache of one data directory. Every clone of the data directory shares its lists,
/// so a cache made from any of them knows which list of a server is the newest.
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
    /// is `None` too, so that the next fetch downloads it again. The file is deleted under
    /// the lock of the data directory, and only when it still holds what was read, so a
    /// file that a fetch put in its place meanwhile stays.
    pub fn samples(
        &self,
        server_id: ServerId,
        sound: &ServerSound,
    ) -> Result<Option<Vec<i16>>, StorageError> {
        let Some(name) = file_name(server_id, &sound.sha256) else {
            return Ok(None);
        };
        let directory = self.directory()?;
        let read = content(&directory, &name)?;
        match &read {
            Content::Missing => return Ok(None),
            Content::Bytes(bytes) if passes(bytes, &sound.sha256) => return Ok(samples_of(bytes)),
            Content::Bytes(_) | Content::TooLarge => {}
        }
        let _lock = self.data_dir.lock()?;
        if content(&directory, &name)? == read {
            directory.remove(&name)?;
        }
        Ok(None)
    }

    /// Starts a list of a server: it becomes the newest one. Take it before the list is
    /// requested, so that a list that was requested earlier and answered later is older. The
    /// turn is taken under the lock of the data directory, which every check of a turn and the
    /// change after it hold, so that no newer turn starts between the two. A turn of a server
    /// that is not in the book changes nothing.
    pub fn list_turn(&self, server_id: ServerId) -> Result<ListTurn, StorageError> {
        let _lock = self.data_dir.lock()?;
        let generation = ServerBook::new(self.data_dir.clone())
            .entry(server_id)?
            .map(|entry| entry.generation);
        let mut state = self.data_dir.sound_lists().state();
        state.0 += 1;
        let number = state.0;
        state.1.insert(server_id, number);
        Ok(ListTurn {
            server_id,
            number,
            generation,
        })
    }

    /// Whether a list may change the files of its server: it is the newest list of the
    /// server, and the book holds the entry of the server that it held when the turn was
    /// taken. The caller holds the lock of the data directory, which a turn and a change of
    /// the book take too.
    fn may_change(&self, turn: ListTurn) -> Result<bool, StorageError> {
        let newest =
            self.data_dir.sound_lists().state().1.get(&turn.server_id) == Some(&turn.number);
        let may = newest
            && turn.generation.is_some()
            && ServerBook::new(self.data_dir.clone())
                .entry(turn.server_id)?
                .map(|entry| entry.generation)
                == turn.generation;
        #[cfg(test)]
        if may {
            pause_after_check(&self.data_dir);
        }
        Ok(may)
    }

    /// Whether a list may still change the files of its server, under the lock.
    fn may_still_change(&self, turn: ListTurn) -> Result<bool, StorageError> {
        let _lock = self.data_dir.lock()?;
        self.may_change(turn)
    }

    /// Deletes the files of a server that its list no longer names. The files of other
    /// servers stay. False, and nothing is deleted, when the list may not change the files
    /// of its server.
    pub fn keep_only(&self, turn: ListTurn, list: &[ServerSound]) -> Result<bool, StorageError> {
        let _lock = self.data_dir.lock()?;
        if !self.may_change(turn)? {
            return Ok(false);
        }
        let directory = self.directory()?;
        directory.remove_leftovers()?;
        for name in directory.names()? {
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some((server, sha256)) = parts(name) else {
                continue;
            };
            if server == turn.server_id && !list.iter().any(|sound| sound.sha256 == sha256) {
                directory.remove(name)?;
            }
        }
        Ok(true)
    }

    /// Fetches the files of a list that the cache does not hold, that fail their checks or
    /// that cannot be read, after it deleted the files of the server that the list no longer
    /// names. A file is written only after its SHA-256 and its form passed; one that fails, or
    /// an answer that is not a valid file, is fetched once more. A file that cannot be written,
    /// or whose download fails, also by a server that does not answer, is failed, and the fetch
    /// goes on with the others. Each write and the deletion happen only while the list may
    /// change the files of its server, which is checked again after each download attempt and
    /// before the fetch returns: when a newer list of the server started or the server left the
    /// book, the fetch ends with `stopped`, also after a download that failed.
    pub async fn fetch(
        &self,
        api: &ServerApi,
        turn: ListTurn,
        list: &[ServerSound],
    ) -> Result<Fetched, CacheError> {
        self.fetch_while(api, turn, list, &|| true).await
    }

    /// As [`SoundCache::fetch`], asking for each file only while `allowed` holds: when it no
    /// longer holds, the fetch ends with `stopped` and asks for nothing more.
    async fn fetch_while(
        &self,
        api: &ServerApi,
        turn: ListTurn,
        list: &[ServerSound],
        allowed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Fetched, CacheError> {
        let mut fetched = Fetched::default();
        if !self.keep_only(turn, list)? {
            fetched.stopped = true;
            return Ok(fetched);
        }
        let directory = self.directory()?;
        for sound in list {
            let Some(name) = file_name(turn.server_id, &sound.sha256) else {
                fetched.failed.push(sound.id);
                continue;
            };
            if let Ok(Content::Bytes(bytes)) = content(&directory, &name)
                && passes(&bytes, &sound.sha256)
            {
                continue;
            }
            let mut stored = false;
            for _ in 0..2 {
                if !allowed() {
                    fetched.stopped = true;
                    return Ok(fetched);
                }
                let answer = api.server_sound_file(sound.id).await;
                let _lock = self.data_dir.lock()?;
                if !self.may_change(turn)? {
                    fetched.stopped = true;
                    return Ok(fetched);
                }
                let bytes = match answer {
                    Ok(bytes) => bytes,
                    Err(error) if error.is_unavailable() => break,
                    Err(ApiError::InvalidResponse { .. }) => continue,
                    Err(_) => break,
                };
                if passes(&bytes, &sound.sha256) {
                    stored = directory.write(&name, &bytes).is_ok();
                    break;
                }
            }
            if stored {
                fetched.downloaded.push(sound.id);
            } else {
                fetched.failed.push(sound.id);
            }
        }
        fetched.stopped = !self.may_still_change(turn)?;
        Ok(fetched)
    }

    /// Reads the list of a server and fetches what the cache does not hold. Returns the
    /// list. A list that the server does not give ends the refresh with its error, before a
    /// file changes.
    pub async fn refresh(
        &self,
        api: &ServerApi,
        server_id: ServerId,
    ) -> Result<(Vec<ServerSound>, Fetched), CacheError> {
        self.refresh_while(api, server_id, &|| true).await
    }

    /// As [`SoundCache::refresh`], making each request only while `allowed` holds, such as
    /// while the person holds the permission that the requests need: when it no longer holds,
    /// the refresh ends with `stopped` and asks for nothing more.
    pub async fn refresh_while(
        &self,
        api: &ServerApi,
        server_id: ServerId,
        allowed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<(Vec<ServerSound>, Fetched), CacheError> {
        let turn = self.list_turn(server_id)?;
        if !allowed() {
            let stopped = Fetched {
                stopped: true,
                ..Fetched::default()
            };
            return Ok((Vec::new(), stopped));
        }
        let list = api.server_sounds().await?;
        let fetched = self.fetch_while(api, turn, &list, allowed).await?;
        Ok((list, fetched))
    }
}

/// Deletes the cached files of one server, or of every server. The server book calls it
/// when a server leaves the book. The caller holds the lock of the data directory. A file
/// that cannot be deleted does not stop the others; the first error is returned at the end.
pub(crate) fn remove_files(
    data_dir: &DataDir,
    server_id: Option<ServerId>,
) -> Result<(), StorageError> {
    remove_files_where(data_dir, |server| server_id.is_none_or(|id| id == server))
}

/// Deletes the cached files of the servers that are not in the book: those of a removal
/// that stopped before its files were deleted. The data directory calls it when it opens,
/// under its lock. A book that cannot be read deletes nothing.
pub(crate) fn remove_files_of_unbooked_servers(data_dir: &DataDir) -> Result<(), StorageError> {
    let present = data_dir
        .files()
        .names()?
        .iter()
        .any(|name| name == SOUND_CACHE_DIR);
    if !present {
        return Ok(());
    }
    let booked: Vec<ServerId> = ServerBook::new(data_dir.clone())
        .entries()?
        .iter()
        .map(|entry| entry.server_id)
        .collect();
    remove_files_where(data_dir, |server| !booked.contains(&server))
}

fn remove_files_where(
    data_dir: &DataDir,
    removed: impl Fn(ServerId) -> bool,
) -> Result<(), StorageError> {
    let directory = data_dir.files().subdirectory(SOUND_CACHE_DIR)?;
    let mut first_error = directory.remove_leftovers().err();
    for name in directory.names()? {
        let Some(name) = name.to_str() else {
            continue;
        };
        if parts(name).is_some_and(|(server, _)| removed(server))
            && let Err(error) = directory.remove(name)
        {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// A pause of the next list of a data directory that passes its check, under the lock and
/// before its change: it tells `paused` and waits for `resume`. One slot per data directory.
#[cfg(test)]
type CheckPause = (
    std::path::PathBuf,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);
#[cfg(test)]
static CHECK_PAUSES: Mutex<Vec<CheckPause>> = Mutex::new(Vec::new());

/// Pauses the next list of `data_dir` that passes its check, before its change. Returns the
/// receiver that tells that it paused and the sender that resumes it.
#[cfg(test)]
pub(crate) fn pause_after_next_check(
    data_dir: &DataDir,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (paused, has_paused) = std::sync::mpsc::channel();
    let (resume, resumed) = std::sync::mpsc::channel();
    CHECK_PAUSES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((data_dir.root().to_owned(), paused, resumed));
    (has_paused, resume)
}

#[cfg(test)]
fn pause_after_check(data_dir: &DataDir) {
    let pause = {
        let mut pauses = CHECK_PAUSES.lock().unwrap_or_else(PoisonError::into_inner);
        pauses
            .iter()
            .position(|(root, ..)| root == data_dir.root())
            .map(|index| pauses.remove(index))
    };
    if let Some((_, paused, resume)) = pause {
        let _ = paused.send(());
        let _ = resume.recv();
    }
}

#[cfg(test)]
mod tests;
