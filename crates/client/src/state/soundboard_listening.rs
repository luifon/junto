//! What the listener set for the sounds that other people play (ADR 0524): the Soundboard
//! volume of the section "Soundboard" of the settings, and the people whose sounds are muted.
//! They are kept in their own file of the data directory.

use gpui::{App, Context, WeakEntity};
use junto_client_core::Client;
use junto_client_core::flow::FlowError;
use junto_client_core::soundboard_settings::{SoundboardSettings, SoundboardSettingsStore};

use crate::text;

/// What runs on the queue just before a write of the Soundboard volume, for a test.
#[cfg(feature = "test-support")]
type BeforeWrite = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The stored settings as the window uses them, and why they are not in their file.
#[derive(Default)]
pub(super) struct Listening {
    settings: SoundboardSettings,
    /// The volume of the file as far as the window knows: read at the start, or written by
    /// the latest write that succeeded. None while the file could not be read.
    stored: Option<u8>,
    /// The person changed the volume in this window. Until then nothing is written, so that
    /// a file that could not be read stays as it is.
    changed: bool,
    writes: VolumeWrites,
    failed: Option<String>,
    #[cfg(feature = "test-support")]
    before_write: Option<BeforeWrite>,
    /// How many of the next writes fail, and how many writes were queued, for a test.
    #[cfg(test)]
    fail_writes: usize,
    #[cfg(test)]
    queued: usize,
}

/// The writes of the volume, numbered in the order of the queue.
#[derive(Default)]
struct VolumeWrites {
    asked: u64,
    /// The latest write whose result has not come, with its volume.
    waiting: Option<(u64, u8)>,
    /// The write that gave `stored`, and the latest whose result the window took.
    stored_by: u64,
    answered: u64,
}

/// The states whose Soundboard volume the person changed, for the write at quit.
#[derive(Default)]
struct Changed(Vec<WeakEntity<super::AppState>>);

impl gpui::Global for Changed {}

impl Listening {
    pub(super) fn load(client: &Client) -> Self {
        match SoundboardSettingsStore::new(client.data_dir().clone()).load() {
            Ok(settings) => Self {
                stored: Some(settings.volume_percent),
                settings,
                ..Self::default()
            },
            Err(error) => {
                tracing::warn!(%error, "the soundboard settings were not read");
                Self {
                    failed: Some(text::flow_error(&FlowError::Storage(error.to_string()))),
                    ..Self::default()
                }
            }
        }
    }

    /// The volume to write: a change of the person that the file does not hold, and that no
    /// write on the queue holds unless `again`.
    fn to_write(&self, again: bool) -> Option<u8> {
        let percent = self.settings.volume_percent;
        let waiting = self
            .writes
            .waiting
            .is_some_and(|(_, queued)| queued == percent);
        (self.changed && self.stored != Some(percent) && (again || !waiting)).then_some(percent)
    }

    /// The result of the write `number`: a success of an older write than the one that the
    /// file holds, or a failure, changes nothing that a newer write told.
    fn written(&mut self, number: u64, percent: u8, result: Result<(), String>) {
        if self
            .writes
            .waiting
            .is_some_and(|(waiting, _)| waiting == number)
        {
            self.writes.waiting = None;
        }
        if result.is_ok() && number > self.writes.stored_by {
            self.stored = Some(percent);
            self.writes.stored_by = number;
        }
        if number > self.writes.answered {
            self.writes.answered = number;
            self.failed = result.err();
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
        self.soundboard_listening.failed.as_deref()
    }

    /// The Soundboard volume: the window shows it at once, and the file is written when
    /// `store` is set, at the release of the slider.
    pub fn set_soundboard_volume(&mut self, percent: i64, store: bool, cx: &mut Context<Self>) {
        let listening = &mut self.soundboard_listening;
        let before = listening.settings.volume_percent;
        listening.settings.set_volume(percent);
        if listening.settings.volume_percent != before && !listening.changed {
            listening.changed = true;
            let own = cx.entity().downgrade();
            let changed = &mut cx.default_global::<Changed>().0;
            changed.retain(|state| state.upgrade().is_some());
            changed.push(own);
        }
        cx.notify();
        if store {
            self.store_soundboard_volume(cx);
        }
    }

    /// Writes at quit, after the drafts of every window (`shell::draft_storage::flush`), the
    /// Soundboard volume that the person changed, unless a write of it has succeeded: also
    /// when a write of it waits on the queue, whose result is not known yet.
    pub(crate) fn store_soundboard_volume_at_quit(cx: &mut App) {
        let changed = cx.default_global::<Changed>().0.clone();
        for state in changed {
            let _ = state.update(cx, |state, cx| state.write_soundboard_volume(true, cx));
        }
    }

    /// Runs `before` on the queue just before each write of the Soundboard volume.
    #[cfg(feature = "test-support")]
    pub fn before_soundboard_volume_write(&mut self, before: impl Fn() + Send + Sync + 'static) {
        self.soundboard_listening.before_write = Some(std::sync::Arc::new(before));
    }

    /// Writes the Soundboard volume that the person changed on the ordered background queue,
    /// unless the file holds it or a write of it waits on the queue: at the release of the
    /// slider, and when the slider goes away during a drag.
    pub fn store_soundboard_volume(&mut self, cx: &mut Context<Self>) {
        self.write_soundboard_volume(false, cx);
    }

    fn write_soundboard_volume(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some(percent) = self.soundboard_listening.to_write(again) else {
            return;
        };
        let writes = &mut self.soundboard_listening.writes;
        writes.asked += 1;
        let number = writes.asked;
        writes.waiting = Some((number, percent));
        let store = SoundboardSettingsStore::new(self.client.data_dir().clone());
        #[cfg(feature = "test-support")]
        let before = self.soundboard_listening.before_write.clone();
        #[cfg(test)]
        let fails = self.soundboard_listening.take_failure();
        Self::queue_write(
            cx,
            move || {
                #[cfg(feature = "test-support")]
                if let Some(before) = before {
                    before();
                }
                #[cfg(test)]
                if fails {
                    return Err(tests::refused());
                }
                store.update(|stored| stored.set_volume(i64::from(percent)))
            },
            move |this, written, cx| {
                let result = written
                    .map(|_| ())
                    .map_err(|error| text::flow_error(&FlowError::Storage(error.to_string())));
                this.soundboard_listening.written(number, percent, result);
                cx.notify();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Entity, TestAppContext};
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

    /// A release at 35 % whose write fails, and a quit before the failure is known: the quit
    /// writes 35.
    #[gpui::test]
    fn a_write_that_fails_is_written_again_at_quit(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, cx| {
            state.soundboard_listening.fail_writes = 1;
            state.set_soundboard_volume(35, true, cx);
        });
        assert_eq!(queued(&state, cx), 1);
        cx.update(crate::app::save_drafts_at_quit);
        assert_eq!(store.load().unwrap().volume_percent, 35);
    }

    /// A release writes once: the store when the slider goes away writes nothing more,
    /// before and after the result of the write.
    #[gpui::test]
    fn a_release_writes_the_volume_once(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, cx| {
            state.set_soundboard_volume(50, true, cx);
            state.store_soundboard_volume(cx);
        });
        cx.update(crate::state::finish_writes);
        cx.run_until_parked();
        state.update(cx, |state, cx| state.store_soundboard_volume(cx));
        cx.update(crate::app::save_drafts_at_quit);
        assert_eq!(queued(&state, cx), 1);
        assert_eq!(store.load().unwrap().volume_percent, 50);
    }

    /// A write of 30 that fails, then a write of 40 that succeeds: the quit writes nothing
    /// more.
    #[gpui::test]
    fn an_older_failure_does_not_write_a_stored_volume_again(cx: &mut TestAppContext) {
        let (_directory, state, store) = open(cx);
        state.update(cx, |state, cx| {
            state.soundboard_listening.fail_writes = 1;
            state.set_soundboard_volume(30, true, cx);
            state.set_soundboard_volume(40, true, cx);
        });
        cx.update(crate::state::finish_writes);
        cx.run_until_parked();
        assert_eq!(store.load().unwrap().volume_percent, 40);
        assert_eq!(queued(&state, cx), 2);
        cx.update(crate::app::save_drafts_at_quit);
        assert_eq!(queued(&state, cx), 2, "no third write");
        assert_eq!(store.load().unwrap().volume_percent, 40);
    }
}
