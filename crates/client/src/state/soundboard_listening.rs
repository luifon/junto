//! What the listener set for the sounds that other people play (ADR 0524): the Soundboard
//! volume of the section "Soundboard" of the settings, and the people whose sounds are muted.
//! They are kept in their own file of the data directory.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(feature = "test-support")]
use gpui::App;
use gpui::Context;
use junto_client_core::Client;
use junto_client_core::flow::FlowError;
use junto_client_core::protocol::ids::{AccountId, ServerId};
use junto_client_core::soundboard_settings::{SoundboardSettings, SoundboardSettingsStore};

use crate::text;

/// What runs on the queue just before a write of the Soundboard volume, with the volume that
/// it writes, for a test.
#[cfg(feature = "test-support")]
type BeforeWrite = Arc<dyn Fn(u8) + Send + Sync>;

/// The volume that the next write of the Soundboard volume takes, shared with that write,
/// and the outcome of the newest write of the volume that finished.
#[derive(Default)]
struct VolumeSlot {
    percent: u8,
    /// A write of the volume waits on the ordered background queue and has not started.
    waiting: bool,
    /// How many writes of the volume finished.
    finished: u64,
    /// Why the newest finished write of the volume failed.
    refused: Option<String>,
}

fn slot(volume: &Mutex<VolumeSlot>) -> MutexGuard<'_, VolumeSlot> {
    volume.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stored settings as the window uses them, and why they are not in their file.
#[derive(Default)]
pub(super) struct Listening {
    settings: SoundboardSettings,
    volume: Arc<Mutex<VolumeSlot>>,
    /// Why the file was not read, until a write succeeds.
    load_failed: Option<String>,
    /// Why the volume that the window shows is not in the file.
    volume_failed: Option<String>,
    /// Why the newest change of a muted person is not in the file.
    mute_failed: Option<String>,
    /// The changes of muted people that are not known to be in the file, with the number of
    /// their change: each write of a change takes them all again.
    unwritten: BTreeMap<(ServerId, AccountId), (u64, bool)>,
    mute_changes: u64,
    #[cfg(feature = "test-support")]
    before_write: Option<BeforeWrite>,
    /// How many of the next writes fail, and how many writes were queued, for a test.
    #[cfg(test)]
    fail_writes: usize,
    #[cfg(test)]
    queued: usize,
    /// The results of the writes of the volume, kept with the number of their write until a
    /// test shows them in an order of its own.
    #[cfg(test)]
    deferred: Option<Vec<(usize, Deferred)>>,
}

#[cfg(test)]
type Deferred = Box<dyn FnOnce(&mut super::AppState, &mut Context<super::AppState>)>;

/// What a write of the changes of muted people did: the changes it wrote with their numbers,
/// and why the file refused one.
type MuteWrite = Result<(Vec<((ServerId, AccountId), u64)>, Option<String>), String>;

impl Listening {
    pub(super) fn load(client: &Client) -> Self {
        match SoundboardSettingsStore::new(client.data_dir().clone()).load() {
            Ok(settings) => Self {
                settings,
                ..Self::default()
            },
            Err(error) => {
                tracing::warn!(%error, "the soundboard settings were not read");
                Self {
                    load_failed: Some(text::flow_error(&FlowError::Storage(error.to_string()))),
                    ..Self::default()
                }
            }
        }
    }
}

#[cfg(test)]
impl Listening {
    fn take_failure(&mut self) -> bool {
        self.queued += 1;
        let fails = self.fail_writes > 0;
        self.fail_writes = self.fail_writes.saturating_sub(1);
        fails
    }
}

impl super::AppState {
    pub fn soundboard_listening(&self) -> &SoundboardSettings {
        &self.soundboard_listening.settings
    }

    /// Why the soundboard settings that the window shows are not in their file.
    pub fn soundboard_listening_error(&self) -> Option<&str> {
        let listening = &self.soundboard_listening;
        listening
            .volume_failed
            .as_deref()
            .or(listening.mute_failed.as_deref())
            .or(listening.load_failed.as_deref())
    }

    /// The Soundboard volume: the window shows it at once, and a change is written when
    /// `store` is set, as for every change of the person. The screens tool shows a volume
    /// without a write.
    pub fn set_soundboard_volume(&mut self, percent: i64, store: bool, cx: &mut Context<Self>) {
        let settings = &mut self.soundboard_listening.settings;
        let before = settings.volume_percent;
        settings.set_volume(percent);
        let changed = settings.volume_percent != before;
        cx.notify();
        if changed {
            self.soundboard_volume_changed();
        }
        if changed && store {
            self.write_soundboard_volume(cx);
        }
    }

    /// Mutes or unmutes the sounds that a person of a server plays: the call of this device
    /// follows at once, and the change is written on the ordered background queue with every
    /// earlier change that is not in the file yet.
    pub fn set_person_sounds_muted(
        &mut self,
        server_id: ServerId,
        account_id: AccountId,
        muted: bool,
        cx: &mut Context<Self>,
    ) {
        let listening = &mut self.soundboard_listening;
        if let Err(full) = listening
            .settings
            .set_sounds_muted(server_id, account_id, muted)
        {
            listening.mute_changes += 1;
            listening.mute_failed = Some(text::flow_error(&FlowError::Storage(full.to_string())));
            cx.notify();
            return;
        }
        listening.mute_changes += 1;
        let number = listening.mute_changes;
        listening
            .unwritten
            .insert((server_id, account_id), (number, muted));
        // An unmute is written before a mute, so that the room that it makes is there.
        let mut changes: Vec<_> = listening
            .unwritten
            .iter()
            .map(|(key, change)| (*key, *change))
            .collect();
        changes.sort_by_key(|(_, (_, muted))| *muted);
        self.soundboard_mute_changed(server_id, account_id, muted);
        let store = SoundboardSettingsStore::new(self.client.data_dir().clone());
        #[cfg(test)]
        let fails = self.soundboard_listening.take_failure();
        #[cfg(test)]
        let queued = self.soundboard_listening.queued;
        Self::queue_write(
            cx,
            move || {
                #[cfg(test)]
                if fails {
                    return Err(tests::refused().to_string());
                }
                let mut written = Vec::new();
                let mut full = None;
                store
                    .update(|stored| {
                        for ((server_id, account_id), (number, muted)) in changes {
                            match stored.set_sounds_muted(server_id, account_id, muted) {
                                Ok(()) => written.push(((server_id, account_id), number)),
                                Err(error) => full = Some(error.to_string()),
                            }
                        }
                    })
                    .map_err(|error| error.to_string())?;
                Ok((written, full))
            },
            move |this, outcome, cx| {
                #[cfg(test)]
                if let Some(deferred) = &mut this.soundboard_listening.deferred {
                    deferred.push((
                        queued,
                        Box::new(move |this, cx| this.show_mute_written(number, outcome, cx)),
                    ));
                    return;
                }
                this.show_mute_written(number, outcome, cx);
            },
        );
        cx.notify();
    }

    /// Takes the outcome of the write of the change of a muted person with this number: the
    /// changes that it wrote are known to be in the file, and its error is shown only when no
    /// newer change was made.
    fn show_mute_written(&mut self, number: u64, outcome: MuteWrite, cx: &mut Context<Self>) {
        let listening = &mut self.soundboard_listening;
        let refused = match outcome {
            Ok((written, full)) => {
                listening.load_failed = None;
                for (key, change) in written {
                    if listening
                        .unwritten
                        .get(&key)
                        .is_some_and(|(held, _)| *held == change)
                    {
                        listening.unwritten.remove(&key);
                    }
                }
                full
            }
            Err(error) => Some(error),
        };
        if let Some(error) = &refused {
            tracing::warn!(%error, "a muted person of the soundboard was not written");
        }
        if number == listening.mute_changes {
            listening.mute_failed =
                refused.map(|error| text::flow_error(&FlowError::Storage(error)));
        }
        cx.notify();
    }

    /// Runs `before` on the queue just before each write of the Soundboard volume, with the
    /// volume that the write takes.
    #[cfg(feature = "test-support")]
    pub fn before_soundboard_volume_write(&mut self, before: impl Fn(u8) + Send + Sync + 'static) {
        self.soundboard_listening.before_write = Some(Arc::new(before));
    }

    /// Holds the writes that are queued on the ordered background queue after this call
    /// until the returned sender is dropped, for a test.
    #[cfg(feature = "test-support")]
    pub fn hold_writes(cx: &mut App) -> futures_channel::oneshot::Sender<()> {
        let before = cx.default_global::<super::Writes>().last.take();
        let (release, released) = futures_channel::oneshot::channel::<()>();
        let hold = cx.background_executor().spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            let _ = released.await;
        });
        cx.default_global::<super::Writes>().last = Some(hold);
        release
    }

    /// Writes the volume on the ordered background queue: one write waits there at most, and
    /// it takes the latest volume when it runs, with the muted accounts as stored.
    fn write_soundboard_volume(&mut self, cx: &mut Context<Self>) {
        let listening = &mut self.soundboard_listening;
        {
            let mut next = slot(&listening.volume);
            next.percent = listening.settings.volume_percent;
            if std::mem::replace(&mut next.waiting, true) {
                return;
            }
        }
        let taken = listening.volume.clone();
        #[cfg(feature = "test-support")]
        let before = listening.before_write.clone();
        #[cfg(test)]
        let fails = listening.take_failure();
        #[cfg(test)]
        let number = listening.queued;
        let store = SoundboardSettingsStore::new(self.client.data_dir().clone());
        Self::queue_write(
            cx,
            move || {
                let percent = {
                    let mut next = slot(&taken);
                    next.waiting = false;
                    next.percent
                };
                #[cfg(feature = "test-support")]
                if let Some(before) = before {
                    before(percent);
                }
                let write = || store.update(|stored| stored.set_volume(i64::from(percent)));
                #[cfg(test)]
                let written = if fails {
                    Err(tests::refused())
                } else {
                    write()
                };
                #[cfg(not(test))]
                let written = write();
                let refused = written.err().map(|error| error.to_string());
                let finished = {
                    let mut outcome = slot(&taken);
                    outcome.finished += 1;
                    outcome.refused.clone_from(&refused);
                    outcome.finished
                };
                if let Some(error) = refused {
                    tracing::warn!(%error, finished, "the soundboard volume was not written");
                }
            },
            move |this, (), cx| {
                #[cfg(test)]
                if let Some(deferred) = &mut this.soundboard_listening.deferred {
                    deferred.push((number, Box::new(Self::show_volume_written)));
                    return;
                }
                this.show_volume_written(cx);
            },
        );
    }

    /// Shows the outcome of the newest finished write of the volume, whichever write this
    /// result is of: no error while a newer write waits.
    fn show_volume_written(&mut self, cx: &mut Context<Self>) {
        let listening = &mut self.soundboard_listening;
        let (refused, written) = {
            let outcome = slot(&listening.volume);
            if outcome.waiting {
                (None, false)
            } else {
                (outcome.refused.clone(), outcome.refused.is_none())
            }
        };
        if written {
            listening.load_failed = None;
        }
        listening.volume_failed = refused.map(|error| text::flow_error(&FlowError::Storage(error)));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use gpui::{AppContext as _, Entity, TestAppContext};
    use junto_client_core::protocol::ids::{AccountId, ServerId};
    use junto_client_core::soundboard_settings::SoundboardSettingsStore;
    use junto_client_core::storage::StorageError;
    use junto_client_core::{Client, ClientOptions};

    use crate::state::AppState;

    /// The error of a write that the test refuses.
    pub(super) fn refused() -> StorageError {
        StorageError::Io {
            action: "write",
            path: "soundboard-settings.json".into(),
            source: std::io::Error::other("refused by the test"),
        }
    }

    /// The state and a window of a client on a new data directory.
    fn open(
        cx: &mut TestAppContext,
    ) -> (tempfile::TempDir, Entity<AppState>, SoundboardSettingsStore) {
        cx.executor().allow_parking();
        let directory = tempfile::tempdir().unwrap();
        let client = Client::open(ClientOptions::new(directory.path().join("junto"))).unwrap();
        let store = SoundboardSettingsStore::new(client.data_dir().clone());
        let media = junto_media::calls::MediaOptions {
            camera: std::sync::Arc::new(junto_media::camera::synthetic::SyntheticCamera::new()),
            host: std::sync::Arc::new(junto_media::audio::synthetic::SyntheticHost::with_tone(
                440.0,
            )),
            permission: std::sync::Arc::new(junto_media::permission::FixedPermission::allowed()),
            capture: std::sync::Arc::new(junto_media::share::synthetic::SyntheticCapture::new()),
            timing: junto_media::calls::CallTiming::default(),
        };
        let state = cx.update(|cx| {
            crate::app::init(cx).unwrap();
            crate::app::state_with_media(client, crate::app::WindowStart::default(), media, cx)
        });
        let shown = state.clone();
        cx.add_window(move |window, cx| {
            let shell = cx.new(|cx| crate::shell::Shell::new(shown, window, cx));
            gpui_base::Root::new(shell, window, cx)
        });
        cx.run_until_parked();
        (directory, state, store)
    }

    fn queued(state: &Entity<AppState>, cx: &mut TestAppContext) -> usize {
        state.read_with(cx, |state, _| state.soundboard_listening.queued)
    }

    fn error(state: &Entity<AppState>, cx: &mut TestAppContext) -> Option<String> {
        state.read_with(cx, |state, _| {
            state.soundboard_listening_error().map(str::to_owned)
        })
    }

    fn set(state: &Entity<AppState>, percent: i64, cx: &mut TestAppContext) {
        state.update(cx, |state, cx| {
            state.set_soundboard_volume(percent, true, cx)
        });
    }

    /// Runs the queue and the results of its writes.
    fn finish(cx: &mut TestAppContext) {
        cx.update(crate::state::finish_writes);
        cx.run_until_parked();
    }

    /// The volumes that the writes of the volume took, in their order.
    fn record(state: &Entity<AppState>, cx: &mut TestAppContext) -> Arc<Mutex<Vec<u8>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        state.update(cx, |state, _| {
            state.before_soundboard_volume_write(move |percent| {
                kept.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(percent);
            });
        });
        seen
    }

    fn taken(seen: &Mutex<Vec<u8>>) -> Vec<u8> {
        seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Runs the tasks one at a time until `count` writes of the volume have run. The result
    /// of the last of them has not reached the window then.
    fn step_until_written(seen: &Mutex<Vec<u8>>, count: usize, cx: &mut TestAppContext) {
        for _ in 0..100_000 {
            if taken(seen).len() >= count || !cx.executor().tick() {
                break;
            }
        }
        assert_eq!(taken(seen).len(), count, "{:?}", taken(seen));
    }

    /// A change queues one write, and a call that does not change the volume queues none.
    #[gpui::test]
    fn a_change_queues_one_write_and_a_call_without_a_change_none(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        set(&state, 100, cx);
        assert_eq!(queued(&state, cx), 0);
        set(&state, 50, cx);
        assert_eq!(queued(&state, cx), 1);
        set(&state, 50, cx);
        finish(cx);
        set(&state, 50, cx);
        finish(cx);
        assert_eq!(queued(&state, cx), 1);
        assert_eq!(store.load().unwrap().volume_percent, 50);
    }

    /// The changes made while a write of the volume waits on the queue are written by that
    /// one write, with the latest volume.
    #[gpui::test]
    fn changes_while_a_write_waits_are_written_by_that_write(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        let seen = record(&state, cx);
        let hold = cx.update(AppState::hold_writes);
        for percent in [30, 40, 50] {
            set(&state, percent, cx);
        }
        cx.run_until_parked();
        assert_eq!(queued(&state, cx), 1);
        assert_eq!(store.load().unwrap().volume_percent, 100);
        drop(hold);
        finish(cx);
        assert_eq!(taken(&seen), vec![50]);
        assert_eq!(store.load().unwrap().volume_percent, 50);
    }

    /// Stored 100, a write of 30 has run and its result has not come, and the volume returns
    /// to 100: 100 is written after 30.
    #[gpui::test]
    fn a_change_back_while_the_first_write_runs_is_written(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        let seen = record(&state, cx);
        set(&state, 30, cx);
        step_until_written(&seen, 1, cx);
        set(&state, 100, cx);
        finish(cx);
        assert_eq!(taken(&seen), vec![30, 100]);
        assert_eq!(queued(&state, cx), 2);
        assert_eq!(store.load().unwrap().volume_percent, 100);
    }

    /// A write that fails and a later write that succeeds leave no error.
    #[gpui::test]
    fn a_failed_write_and_then_a_successful_one_leave_no_error(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        set(&state, 30, cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        set(&state, 40, cx);
        finish(cx);
        assert_eq!(error(&state, cx), None);
        assert_eq!(store.load().unwrap().volume_percent, 40);
    }

    /// A write that fails while a newer write of the volume waits on the queue shows no
    /// error: the newer write tells its own result.
    #[gpui::test]
    fn a_failure_while_a_newer_write_waits_shows_no_error(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        let seen = record(&state, cx);
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        set(&state, 30, cx);
        step_until_written(&seen, 1, cx);
        let hold = cx.update(AppState::hold_writes);
        set(&state, 40, cx);
        cx.run_until_parked();
        assert_eq!(error(&state, cx), None, "the failure of 30 while 40 waits");
        drop(hold);
        finish(cx);
        assert_eq!(error(&state, cx), None);
        assert_eq!(taken(&seen), vec![30, 40]);
        assert_eq!(store.load().unwrap().volume_percent, 40);
    }

    /// The failure of the last write shows the error, and the volume is not written again by
    /// itself, also not at quit.
    #[gpui::test]
    fn a_failed_last_write_shows_the_error_and_is_not_written_again_by_itself(
        cx: &mut TestAppContext,
    ) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        set(&state, 30, cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        cx.update(crate::app::save_drafts_at_quit);
        cx.run_until_parked();
        assert_eq!(queued(&state, cx), 1);
        assert!(error(&state, cx).is_some());
        assert_eq!(store.load().unwrap().volume_percent, 100);
    }

    /// Keeps the results of the next writes of the volume from the window.
    fn defer_results(state: &Entity<AppState>, cx: &mut TestAppContext) {
        state.update(cx, |state, _| {
            state.soundboard_listening.deferred = Some(Vec::new());
        });
    }

    /// Shows the kept results of the writes of the volume, the newest write first.
    fn show_results_newest_first(state: &Entity<AppState>, count: usize, cx: &mut TestAppContext) {
        state.update(cx, |state, cx| {
            let mut deferred = state.soundboard_listening.deferred.take().unwrap();
            assert_eq!(deferred.len(), count);
            deferred.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
            for (_, show) in deferred {
                show(state, cx);
            }
        });
    }

    /// Two writes of the volume, of 30 and then of 40, each run on its own; `fail` names the
    /// one that fails. Their results reach the window in the order 40, then 30.
    fn two_writes_shown_newest_first(fail: u8, cx: &mut TestAppContext) -> (Option<String>, u8) {
        let (_directory, state, store) = open(cx);
        let seen = record(&state, cx);
        defer_results(&state, cx);
        state.update(cx, |state, _| {
            state.soundboard_listening.fail_writes = usize::from(fail == 30);
        });
        set(&state, 30, cx);
        step_until_written(&seen, 1, cx);
        state.update(cx, |state, _| {
            state.soundboard_listening.fail_writes = usize::from(fail == 40);
        });
        set(&state, 40, cx);
        finish(cx);
        assert_eq!(taken(&seen), vec![30, 40]);
        state.read_with(cx, |state, _| {
            assert_eq!(super::slot(&state.soundboard_listening.volume).finished, 2);
        });
        show_results_newest_first(&state, 2, cx);
        (error(&state, cx), store.load().unwrap().volume_percent)
    }

    /// The write of 30 fails, the newer write of 40 succeeds, and the result of 30 reaches the
    /// window last: no error.
    #[gpui::test]
    fn a_late_result_of_an_older_failed_write_shows_no_error(cx: &mut TestAppContext) {
        let (error, stored) = two_writes_shown_newest_first(30, cx);
        assert_eq!(error, None);
        assert_eq!(stored, 40);
    }

    /// The write of 30 succeeds, the newer write of 40 fails, and the result of 30 reaches the
    /// window last: the error stays.
    #[gpui::test]
    fn a_late_result_of_an_older_successful_write_keeps_the_error(cx: &mut TestAppContext) {
        let (error, stored) = two_writes_shown_newest_first(40, cx);
        assert!(error.is_some());
        assert_eq!(stored, 30);
    }

    fn mute(
        state: &Entity<AppState>,
        server_id: ServerId,
        account_id: AccountId,
        cx: &mut TestAppContext,
    ) {
        state.update(cx, |state, cx| {
            state.set_person_sounds_muted(server_id, account_id, true, cx);
        });
    }

    /// Fix round 1 of S3b, item 9: a write of a muted person fails, and the next one succeeds:
    /// the error of the first is gone, and both people are stored.
    #[gpui::test]
    fn a_successful_mute_write_clears_the_error_of_a_failed_one(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        let server_id = ServerId::generate();
        let (first, second) = (AccountId::generate(), AccountId::generate());
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        mute(&state, server_id, first, cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        mute(&state, server_id, second, cx);
        finish(cx);
        assert_eq!(error(&state, cx), None);
        let stored = store.load().unwrap();
        assert!(stored.sounds_muted(server_id, first) && stored.sounds_muted(server_id, second));
    }

    /// Fix round 1 of S3b, item 9: a write of the volume fails, and a later write of a muted
    /// person succeeds. The volume is still not in the file, so its error stays.
    #[gpui::test]
    fn a_successful_mute_write_keeps_the_error_of_a_failed_volume_write(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        set(&state, 30, cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        mute(&state, ServerId::generate(), AccountId::generate(), cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        assert_eq!(store.load().unwrap().volume_percent, 100);
    }

    /// Fix round 1 of S3b, item 9: the file holds the most muted people, which the window did
    /// not read. A new muted person passes the bound of the window, and the merge with the
    /// file refuses it: the window states the error.
    #[gpui::test]
    fn a_merge_with_the_file_that_hits_the_bound_states_the_error(cx: &mut TestAppContext) {
        use junto_client_core::soundboard_settings::SOUND_MUTES_STORED;
        let (_directory, state, store) = open(cx);
        let server_id = ServerId::generate();
        store
            .update(|stored| {
                for _ in 0..SOUND_MUTES_STORED {
                    stored
                        .set_sounds_muted(server_id, AccountId::generate(), true)
                        .unwrap();
                }
            })
            .unwrap();
        let newest = AccountId::generate();
        mute(&state, server_id, newest, cx);
        finish(cx);
        assert!(error(&state, cx).is_some());
        assert!(!store.load().unwrap().sounds_muted(server_id, newest));
    }

    /// Fix round 2 of S3b, item 8: the file holds the most muted people, and the unmute of one
    /// of them was not written. A new mute of a person who sorts before that one is written
    /// with it: the unmute first, so that the mute finds room.
    #[gpui::test]
    fn an_unmute_that_waits_makes_room_for_a_new_mute_in_a_full_file(cx: &mut TestAppContext) {
        use junto_client_core::soundboard_settings::SOUND_MUTES_STORED;
        let (_directory, state, store) = open(cx);
        let server_id = ServerId::generate();
        let (first, second) = (AccountId::generate(), AccountId::generate());
        let (newer, held) = if first < second {
            (first, second)
        } else {
            (second, first)
        };
        store
            .update(|stored| {
                stored.set_sounds_muted(server_id, held, true).unwrap();
                for _ in 1..SOUND_MUTES_STORED {
                    stored
                        .set_sounds_muted(server_id, AccountId::generate(), true)
                        .unwrap();
                }
            })
            .unwrap();
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        state.update(cx, |state, cx| {
            state.set_person_sounds_muted(server_id, held, false, cx);
        });
        finish(cx);
        assert!(error(&state, cx).is_some());
        mute(&state, server_id, newer, cx);
        finish(cx);
        assert_eq!(error(&state, cx), None);
        let stored = store.load().unwrap();
        assert!(stored.sounds_muted(server_id, newer));
        assert!(!stored.sounds_muted(server_id, held));
    }

    /// Fix round 2 of S3b, item 8: the write of a first muted person fails, the write of a
    /// second one succeeds, and the result of the first reaches the window last: no error.
    #[gpui::test]
    fn a_late_result_of_an_older_failed_mute_write_shows_no_error(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        let server_id = ServerId::generate();
        let (first, second) = (AccountId::generate(), AccountId::generate());
        defer_results(&state, cx);
        state.update(cx, |state, _| state.soundboard_listening.fail_writes = 1);
        mute(&state, server_id, first, cx);
        mute(&state, server_id, second, cx);
        finish(cx);
        show_results_newest_first(&state, 2, cx);
        assert_eq!(error(&state, cx), None);
        let stored = store.load().unwrap();
        assert!(stored.sounds_muted(server_id, first) && stored.sounds_muted(server_id, second));
    }

    /// Fix round 3 of S3b, item 4: the window holds one muted person fewer than its bound. A
    /// mute of A is queued, and a mute of B is refused as full: the later success of the write
    /// of A keeps the error for B.
    #[gpui::test]
    fn a_refusal_as_full_keeps_its_error_after_an_older_successful_write(cx: &mut TestAppContext) {
        use junto_client_core::soundboard_settings::SOUND_MUTES_STORED;
        let (_directory, state, store) = open(cx);
        let server_id = ServerId::generate();
        state.update(cx, |state, _| {
            for _ in 1..SOUND_MUTES_STORED {
                state
                    .soundboard_listening
                    .settings
                    .set_sounds_muted(server_id, AccountId::generate(), true)
                    .unwrap();
            }
        });
        let (first, second) = (AccountId::generate(), AccountId::generate());
        defer_results(&state, cx);
        mute(&state, server_id, first, cx);
        mute(&state, server_id, second, cx);
        assert!(error(&state, cx).is_some());
        finish(cx);
        show_results_newest_first(&state, 1, cx);
        assert!(error(&state, cx).is_some(), "the error for B was erased");
        let stored = store.load().unwrap();
        assert!(stored.sounds_muted(server_id, first) && !stored.sounds_muted(server_id, second));
    }
}
