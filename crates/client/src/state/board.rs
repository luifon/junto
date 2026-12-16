//! The soundboard of the person in the section "Soundboard" of the settings (ADR 0709): the
//! import of a file, the changes of the store of the data directory, and Listen, which is not
//! available yet. Nothing of it is sent to a server, and it needs no server and no call.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext as _, Context};
use junto_client_core::protocol::ids::SoundId;
use junto_client_core::protocol::soundboard::LONGEST_NAME_CHARACTERS;
use junto_client_core::soundboard::{SoundboardError, UserSound, UserSoundboard};
use junto_media::audio::import::{LARGEST_INPUT_BYTES, import_sound};
use junto_media::calls::Phase;

use crate::text;

/// A file that the import made into a sound of the canonical form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFile {
    pub bytes: Arc<[u8]>,
    pub duration_ms: u32,
    /// The name of the file without its extension, cut to the longest name of a sound.
    pub suggested: String,
}

/// The import of a chosen file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Import {
    Reading,
    Ready(ImportedFile),
}

/// The part of the section that a refusal belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardPlace {
    /// The button that chooses a file: a refusal of the import.
    Import,
    /// The form of the new sound: a refusal of the store.
    New,
    Sound(SoundId),
}

/// What the section shows beside the list of the sounds, which is
/// [`super::soundboard::SoundboardKnown::user`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardSettings {
    pub import: Option<Import>,
    pub refused: Option<(BoardPlace, String)>,
    /// The change of the place whose answer has not arrived.
    pub busy: Option<BoardPlace>,
    /// A change was done: the form of the place closes.
    pub done: Option<BoardPlace>,
}

/// A change of the soundboard of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardChange {
    Add { name: String, emoji: Option<String> },
    Rename(SoundId, String),
    Emoji(SoundId, Option<String>),
    Remove(SoundId),
}

impl BoardChange {
    fn place(&self) -> BoardPlace {
        match self {
            Self::Add { .. } => BoardPlace::New,
            Self::Rename(id, _) | Self::Emoji(id, _) | Self::Remove(id) => BoardPlace::Sound(*id),
        }
    }
}

/// The name that a file suggests: its name without the extension and control characters,
/// trimmed and cut to the longest name of a sound.
pub fn suggested_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    stem.chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(LONGEST_NAME_CHARACTERS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Reads a file and imports it, off the thread of the window. A file larger than the import
/// takes is not read to its end. The refusal is the text that the person reads.
pub fn import_file(path: &Path) -> Result<ImportedFile, String> {
    let bytes = junto_client_core::profile::read_chosen_file(path, LARGEST_INPUT_BYTES)
        .map_err(|_| text::soundboard::FILE_NOT_READ.to_owned())?;
    let imported = import_sound(&bytes).map_err(|error| error.to_string())?;
    Ok(ImportedFile {
        bytes: imported.bytes.into(),
        duration_ms: imported.duration_ms,
        suggested: suggested_name(path),
    })
}

/// The number of the last import and change of the section, so that a late answer does
/// not replace a later one.
#[derive(Default)]
pub(super) struct BoardWork {
    imports: u64,
    changes: u64,
    lists: u64,
    listed: u64,
    /// The number of the newest Listen press.
    listens: u64,
    /// A window test: the next reads of Listen wait for these after the read.
    #[cfg(feature = "test-support")]
    listen_holds: std::collections::VecDeque<futures_channel::oneshot::Receiver<()>>,
    /// A window test: how many results of Listen reads the window dropped.
    #[cfg(feature = "test-support")]
    listens_dropped: usize,
}

impl super::AppState {
    /// The soundboard as the window knows it: the sounds of the person, those of the
    /// servers and the section of the settings.
    pub fn known_soundboard(&self) -> &super::soundboard::SoundboardKnown {
        &self.known.soundboard
    }

    /// A window test: the reads of the sounds of the person that the window started.
    #[cfg(feature = "test-support")]
    pub fn user_sound_reads_for_test(&self) -> u64 {
        self.board_work.lists
    }

    fn board(&self) -> UserSoundboard {
        UserSoundboard::new(self.client.data_dir().clone())
    }

    /// Reads the sounds of the person again: the section opens, or the call panel opens.
    pub fn read_user_sounds(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "test-support")]
        if self.fixture.is_some() {
            return;
        }
        self.board_work.lists += 1;
        let number = self.board_work.lists;
        let board = self.board();
        let reading = cx.background_spawn(async move { board.list() });
        cx.spawn(async move |this, cx| {
            let listed = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.take_user_list(number, listed.map_err(SoundboardError::from), cx);
            });
        })
        .detach();
    }

    fn take_user_list(
        &mut self,
        number: u64,
        listed: Result<Vec<UserSound>, SoundboardError>,
        cx: &mut Context<Self>,
    ) {
        if number < self.board_work.listed {
            return;
        }
        self.board_work.listed = number;
        self.known.soundboard.user =
            Some(listed.map_err(|_| text::soundboard::NOT_READ.to_owned()));
        cx.notify();
    }

    /// Imports a chosen file for a new sound of the person. The form of the new sound opens
    /// with its result; a refusal of the import is stated at the button.
    pub fn import_user_sound(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.board_work.imports += 1;
        let number = self.board_work.imports;
        let board = &mut self.known.soundboard.board;
        board.import = Some(Import::Reading);
        board.refused = None;
        board.done = None;
        let importing = cx.background_spawn(async move { import_file(&path) });
        cx.spawn(async move |this, cx| {
            let imported = importing.await;
            let _ = this.update(cx, |this, cx| {
                if this.board_work.imports != number {
                    return;
                }
                let board = &mut this.known.soundboard.board;
                match imported {
                    Ok(file) => board.import = Some(Import::Ready(file)),
                    Err(reason) => {
                        board.import = None;
                        board.refused = Some((BoardPlace::Import, reason));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts away the form of the new sound and the refusals of the section.
    pub fn cancel_user_import(&mut self, cx: &mut Context<Self>) {
        self.board_work.imports += 1;
        let board = &mut self.known.soundboard.board;
        board.import = None;
        board.refused = None;
        cx.notify();
    }

    /// Puts away the refusal and the result of a place, as the person opens or puts away a
    /// form.
    pub fn dismiss_board_place(&mut self, place: BoardPlace, cx: &mut Context<Self>) {
        let board = &mut self.known.soundboard.board;
        if board
            .refused
            .as_ref()
            .is_some_and(|(held, _)| *held == place)
        {
            board.refused = None;
        }
        if board.done == Some(place) {
            board.done = None;
        }
        cx.notify();
    }

    /// Makes a change of the soundboard of the person off the thread of the window, and
    /// reads the list again after it. A refusal of the store is stated at its place.
    pub fn change_user_sounds(&mut self, change: BoardChange, cx: &mut Context<Self>) {
        let place = change.place();
        let file = match (&change, &self.known.soundboard.board.import) {
            (BoardChange::Add { .. }, Some(Import::Ready(file))) => Some(file.bytes.clone()),
            (BoardChange::Add { .. }, _) => return,
            _ => None,
        };
        self.board_work.changes += 1;
        self.board_work.lists += 1;
        let (number, list_number) = (self.board_work.changes, self.board_work.lists);
        let board = &mut self.known.soundboard.board;
        board.busy = Some(place);
        board.refused = None;
        board.done = None;
        let store = self.board();
        let working = cx.background_spawn(async move {
            let done = match change {
                BoardChange::Add { name, emoji } => store
                    .add(file.as_deref().unwrap_or_default(), &name, emoji.as_deref())
                    .map(|_| ()),
                BoardChange::Rename(id, name) => store.rename(id, &name).map(|_| ()),
                BoardChange::Emoji(id, emoji) => store.set_emoji(id, emoji.as_deref()).map(|_| ()),
                BoardChange::Remove(id) => store.remove(id),
            };
            (done, store.list().map_err(SoundboardError::from))
        });
        cx.spawn(async move |this, cx| {
            let (done, listed) = working.await;
            let _ = this.update(cx, |this, cx| {
                this.take_user_list(list_number, listed, cx);
                if this.board_work.changes != number {
                    return;
                }
                let board = &mut this.known.soundboard.board;
                board.busy = None;
                match done {
                    Ok(()) => {
                        board.done = Some(place);
                        if place == BoardPlace::New {
                            board.import = None;
                        }
                    }
                    Err(error) => {
                        board.refused =
                            Some((place, text::soundboard::store_refusal(&error).into()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Listen plays a sound only for the person, through the call of this device: without a
    /// connected call the buttons are disabled (ADR 0524).
    pub fn may_listen(&self) -> bool {
        self.known
            .media
            .calls
            .call
            .as_ref()
            .is_some_and(|call| call.phase == Phase::Connected)
    }

    /// Listen to a sound of the person in the call of this device; a file that cannot be read
    /// is stated on the row of the sound. The read is used only for the newest press, in the
    /// same call, still connected.
    pub fn listen_to_user_sound(&mut self, id: SoundId, cx: &mut Context<Self>) {
        if !self.may_listen() {
            return;
        }
        let Some(Ok(sounds)) = &self.known.soundboard.user else {
            return;
        };
        let Some(sound) = sounds.iter().find(|sound| sound.id == id).cloned() else {
            return;
        };
        self.board_work.listens += 1;
        let number = self.board_work.listens;
        let identity = self.call_identity();
        let board = UserSoundboard::new(self.client.data_dir().clone());
        #[cfg(feature = "test-support")]
        let hold = self.board_work.listen_holds.pop_front();
        let read = self
            .client
            .runtime()
            .handle()
            .spawn_blocking(move || board.samples(sound.id).ok());
        cx.spawn(async move |this, cx| {
            let samples = read
                .await
                .ok()
                .flatten()
                .filter(|samples| !samples.is_empty());
            #[cfg(feature = "test-support")]
            if let Some(hold) = hold {
                let _ = hold.await;
            }
            let _ = this.update(cx, |this, cx| {
                if number != this.board_work.listens
                    || !this.may_listen()
                    || this.call_identity() != identity
                {
                    #[cfg(feature = "test-support")]
                    {
                        this.board_work.listens_dropped += 1;
                    }
                    return;
                }
                match samples {
                    Some(samples) => {
                        this.board_engine(super::soundboard::BoardCommand::Listen(Arc::from(
                            samples,
                        )));
                    }
                    None => {
                        this.known.soundboard.board.refused = Some((
                            BoardPlace::Sound(id),
                            text::soundboard::UNREADABLE.to_owned(),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A window test: how many results of Listen reads the window dropped.
    #[cfg(feature = "test-support")]
    pub fn listen_reads_dropped_for_test(&self) -> usize {
        self.board_work.listens_dropped
    }

    /// A window test: the result of the next read of Listen reaches the window only after the
    /// returned sender is used or dropped.
    #[cfg(feature = "test-support")]
    pub fn hold_next_listen_read_for_test(&mut self) -> futures_channel::oneshot::Sender<()> {
        let (release, released) = futures_channel::oneshot::channel();
        self.board_work.listen_holds.push_back(released);
        release
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_suggests_its_name_without_the_extension_cut_to_32_characters() {
        assert_eq!(suggested_name(Path::new("dir/Air horn.wav")), "Air horn");
        assert_eq!(
            suggested_name(Path::new(" Quite a long name of a sound file here.mp3")),
            "Quite a long name of a sound fil"
        );
        assert_eq!(suggested_name(Path::new(".wav")), ".wav");
        assert_eq!(suggested_name(Path::new("")), "");
    }
}
