//! What the listener set for the sounds that other people play (ADR 0524): the Soundboard
//! volume of the section "Soundboard" of the settings, and the people whose sounds are muted.
//! They are kept in their own file of the data directory.

use gpui::Context;
use junto_client_core::Client;
use junto_client_core::flow::FlowError;
use junto_client_core::soundboard_settings::{SoundboardSettings, SoundboardSettingsStore};

use crate::text;

/// The stored settings as the window uses them, and why they are not in their file.
#[derive(Debug, Clone, Default)]
pub(super) struct Listening {
    settings: SoundboardSettings,
    failed: Option<String>,
}

impl Listening {
    pub(super) fn load(client: &Client) -> Self {
        match SoundboardSettingsStore::new(client.data_dir().clone()).load() {
            Ok(settings) => Self {
                settings,
                failed: None,
            },
            Err(error) => {
                tracing::warn!(%error, "the soundboard settings were not read");
                Self {
                    settings: SoundboardSettings::default(),
                    failed: Some(text::flow_error(&FlowError::Storage(error.to_string()))),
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
        cx.notify();
        if !store {
            return;
        }
        let store = SoundboardSettingsStore::new(self.client.data_dir().clone());
        Self::queue_write(
            cx,
            move || store.update(|stored| stored.set_volume(percent)),
            |this, written, cx| {
                this.soundboard_listening.failed = written
                    .err()
                    .map(|error| text::flow_error(&FlowError::Storage(error.to_string())));
                cx.notify();
            },
        );
    }
}
