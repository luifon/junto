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
    /// The volume that was last given to the file. While the volume of the window differs,
    /// it is a change that is not written yet.
    written: Option<u8>,
    failed: Option<String>,
    #[cfg(feature = "test-support")]
    before_write: Option<BeforeWrite>,
}

/// The states whose Soundboard volume the person changed, for the write at quit.
#[derive(Default)]
struct Changed(Vec<WeakEntity<super::AppState>>);

impl gpui::Global for Changed {}

impl Listening {
    pub(super) fn load(client: &Client) -> Self {
        match SoundboardSettingsStore::new(client.data_dir().clone()).load() {
            Ok(settings) => Self {
                written: Some(settings.volume_percent),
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
        self.soundboard_listening.settings.set_volume(percent);
        let own = cx.entity().downgrade();
        let changed = &mut cx.default_global::<Changed>().0;
        changed.retain(|state| state.upgrade().is_some() && *state != own);
        changed.push(own);
        cx.notify();
        if store {
            self.store_soundboard_volume(cx);
        }
    }

    /// Writes at quit the Soundboard volume that is not written yet, after the drafts of
    /// every window (`shell::draft_storage::flush`).
    pub(crate) fn store_soundboard_volume_at_quit(cx: &mut App) {
        let changed = std::mem::take(&mut cx.default_global::<Changed>().0);
        for state in changed {
            let _ = state.update(cx, |state, cx| state.store_soundboard_volume(cx));
        }
    }

    /// Runs `before` on the queue just before each write of the Soundboard volume.
    #[cfg(feature = "test-support")]
    pub fn before_soundboard_volume_write(&mut self, before: impl Fn() + Send + Sync + 'static) {
        self.soundboard_listening.before_write = Some(std::sync::Arc::new(before));
    }

    /// Writes the Soundboard volume of the window on the ordered background queue, unless it
    /// was the last one written: at the release of the slider, when the slider goes away
    /// during a drag, and at quit.
    pub fn store_soundboard_volume(&mut self, cx: &mut Context<Self>) {
        let percent = self.soundboard_listening.settings.volume_percent;
        if self.soundboard_listening.written == Some(percent) {
            return;
        }
        self.soundboard_listening.written = Some(percent);
        let store = SoundboardSettingsStore::new(self.client.data_dir().clone());
        #[cfg(feature = "test-support")]
        let before = self.soundboard_listening.before_write.clone();
        Self::queue_write(
            cx,
            move || {
                #[cfg(feature = "test-support")]
                if let Some(before) = before {
                    before();
                }
                store.update(|stored| stored.set_volume(i64::from(percent)))
            },
            |this, written, cx| {
                this.soundboard_listening.failed = match written {
                    Ok(_) => None,
                    Err(error) => {
                        this.soundboard_listening.written = None;
                        Some(text::flow_error(&FlowError::Storage(error.to_string())))
                    }
                };
                cx.notify();
            },
        );
    }
}
