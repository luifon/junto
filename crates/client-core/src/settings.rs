//! The settings of the interface that belong to one installation and to no server: the
//! interface scale, the theme, the form of the server book, the widths of the panels,
//! whether the panel of a call is closed (ADR 0703, ADR 0710) and the key bindings
//! (ADR 0777).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::keybinds::Keybinds;
use crate::paths::{DataDir, SETTINGS_FILE};
use crate::storage::{StorageError, Versioned};

pub const SETTINGS_FORMAT_VERSION: u32 = 3;

/// The narrowest and the widest interface scale, in percent (ADR 0703).
pub const SCALE_MIN_PERCENT: u32 = 90;
pub const SCALE_MAX_PERCENT: u32 = 150;

const SETTINGS: Versioned = Versioned {
    name: SETTINGS_FILE,
    kind: "settings",
    version: SETTINGS_FORMAT_VERSION,
    migrations: &[key_bindings, inherited_talk_key],
    limit: 64 * 1024,
};

/// Version 1 had no key bindings: every action has its default.
fn key_bindings(mut value: serde_json::Value) -> Result<serde_json::Value, String> {
    value
        .as_object_mut()
        .ok_or("the settings are not an object")?
        .entry("keybinds")
        .or_insert(serde_json::json!({}));
    Ok(value)
}

fn inherited_talk_key(mut value: serde_json::Value) -> Result<serde_json::Value, String> {
    let object = value
        .as_object_mut()
        .ok_or("the settings are not an object")?;
    if let Some(binding) = object
        .get_mut("keybinds")
        .and_then(|bindings| bindings.get_mut("push_to_talk"))
        .and_then(serde_json::Value::as_object_mut)
        && binding.get("keys").is_none_or(serde_json::Value::is_null)
    {
        binding.insert("inherited".to_owned(), serde_json::Value::Bool(true));
    }
    Ok(value)
}

/// The theme that the person chose. `System` follows the light or dark appearance of the
/// system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    Light,
    Dark,
    System,
}

/// A panel beside the main area whose width the person sets by dragging its edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    ServerBook,
    Channels,
    Thread,
    Pins,
    Notices,
    Search,
    Members,
    Transcript,
    /// The panel of the call beside its stage in the main window.
    Call,
    /// The panel of the call in the separate call window.
    CallWindow,
}

impl Panel {
    pub const ALL: [Self; 10] = [
        Self::ServerBook,
        Self::Channels,
        Self::Thread,
        Self::Pins,
        Self::Notices,
        Self::Search,
        Self::Members,
        Self::Transcript,
        Self::Call,
        Self::CallWindow,
    ];

    /// The narrowest and the widest width of the panel, in pixels of the design.
    pub const fn bounds(self) -> (u16, u16) {
        match self {
            Self::ServerBook => (160, 360),
            Self::Channels => (200, 420),
            Self::Call | Self::CallWindow => (280, 720),
            Self::Thread
            | Self::Pins
            | Self::Notices
            | Self::Search
            | Self::Members
            | Self::Transcript => (280, 720),
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// The widths that the person gave the panels, in pixels of the design. A panel without
/// one has the width of the design.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PanelWidths([Option<u16>; Panel::ALL.len()]);

impl PanelWidths {
    pub fn get(&self, panel: Panel) -> Option<u16> {
        self.0[panel.index()]
    }

    /// Keeps `width` for `panel`, within the bounds of the panel.
    pub fn set(&mut self, panel: Panel, width: u16) {
        let (least, most) = panel.bounds();
        self.0[panel.index()] = Some(width.clamp(least, most));
    }

    fn of(stored: &BTreeMap<Panel, u16>) -> Self {
        let mut widths = Self::default();
        for (panel, width) in stored {
            widths.set(*panel, *width);
        }
        widths
    }

    fn stored(&self) -> BTreeMap<Panel, u16> {
        Panel::ALL
            .into_iter()
            .filter_map(|panel| self.get(panel).map(|width| (panel, width)))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceSettings {
    /// The interface scale in percent, from 90 to 150.
    pub scale_percent: u32,
    /// The server book shows icons only.
    pub server_book_collapsed: bool,
    pub theme: ThemeChoice,
    pub panel_widths: PanelWidths,
    /// The person closed the panel of a call beside its stage in the main window.
    pub call_panel_closed: bool,
    /// The same for the separate call window.
    pub call_window_panel_closed: bool,
    pub keep_running_after_close: bool,
    pub clock_format: crate::clock::ClockFormat,
    /// The version of the client that started last, for the release notes of the versions
    /// after it (ADR 0727). Absent in a file of 0.1.0.
    pub last_build: Option<crate::updates::Version>,
}

impl Default for InterfaceSettings {
    fn default() -> Self {
        Self {
            scale_percent: 100,
            server_book_collapsed: false,
            theme: ThemeChoice::default(),
            panel_widths: PanelWidths::default(),
            call_panel_closed: false,
            call_window_panel_closed: false,
            keep_running_after_close: true,
            clock_format: Default::default(),
            last_build: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    format_version: u32,
    scale_percent: u32,
    #[serde(default)]
    server_book_collapsed: bool,
    #[serde(default)]
    theme: ThemeChoice,
    #[serde(default)]
    keybinds: Keybinds,
    /// The bindings with a button of the mouse, which a client of 0.3.0 does not read
    /// (ADR 0777).
    #[serde(default, skip_serializing_if = "Keybinds::is_empty")]
    mouse_keybinds: Keybinds,
    /// A panel that this client does not know is left out of the file at the next write.
    #[serde(default, deserialize_with = "known_panels")]
    panel_widths: BTreeMap<Panel, u16>,
    #[serde(default)]
    call_panel_closed: bool,
    #[serde(default)]
    call_window_panel_closed: bool,
    #[serde(default = "enabled")]
    keep_running_after_close: bool,
    #[serde(default)]
    clock_format: crate::clock::ClockFormat,
    /// 0.1.0 does not know it and ignores it (ADR 0710).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_build: Option<String>,
}

fn enabled() -> bool {
    true
}

/// The widths of the panels that this client knows; a panel of a later client is skipped.
fn known_panels<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Panel, u16>, D::Error> {
    let all = BTreeMap::<String, u16>::deserialize(deserializer)?;
    Ok(all
        .into_iter()
        .filter_map(|(name, width)| {
            serde_json::from_value::<Panel>(serde_json::Value::String(name))
                .ok()
                .map(|panel| (panel, width))
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct SettingsStore {
    data_dir: DataDir,
}

impl SettingsStore {
    pub fn new(data_dir: DataDir) -> Self {
        Self { data_dir }
    }

    /// The stored settings, or the defaults when there is no file. A scale outside its
    /// range is read as the nearest bound.
    pub fn load(&self) -> Result<InterfaceSettings, StorageError> {
        Ok(self.load_all()?.0)
    }

    /// The stored key bindings, or the defaults when there is no file.
    pub fn load_keybinds(&self) -> Result<Keybinds, StorageError> {
        Ok(self.load_all()?.1)
    }

    fn load_all(&self) -> Result<(InterfaceSettings, Keybinds), StorageError> {
        let Some(file) = SETTINGS.load::<SettingsFile>(self.data_dir.files())? else {
            return Ok((InterfaceSettings::default(), Keybinds::default()));
        };
        let settings = InterfaceSettings {
            scale_percent: file
                .scale_percent
                .clamp(SCALE_MIN_PERCENT, SCALE_MAX_PERCENT),
            server_book_collapsed: file.server_book_collapsed,
            theme: file.theme,
            panel_widths: PanelWidths::of(&file.panel_widths),
            call_panel_closed: file.call_panel_closed,
            call_window_panel_closed: file.call_window_panel_closed,
            keep_running_after_close: file.keep_running_after_close,
            clock_format: file.clock_format,
            last_build: file
                .last_build
                .as_deref()
                .and_then(|text| crate::updates::Version::parse(text).ok()),
        };
        Ok((
            settings,
            file.keybinds.with_mouse(file.mouse_keybinds).checked(),
        ))
    }

    /// Replaces the stored settings. See [`SettingsStore::update`] for a file that cannot
    /// be read.
    pub fn save(&self, settings: InterfaceSettings) -> Result<(), StorageError> {
        self.update(|stored| *stored = settings).map(|_| ())
    }

    /// Changes the stored settings in one step under the lock of the data directory: the
    /// file is read again, changed and written, so that a change of one setting keeps what
    /// another program wrote of the others meanwhile. Returns what was written.
    ///
    /// A file that is not a settings file is replaced with the defaults and the change:
    /// the settings hold nothing that a person cannot set again. Every other file that
    /// cannot be read stays as it is, and the change fails: a file of a newer format, a
    /// file that is larger than this client reads, a file that cannot be opened.
    pub fn update(
        &self,
        change: impl FnOnce(&mut InterfaceSettings),
    ) -> Result<InterfaceSettings, StorageError> {
        Ok(self.update_all(|settings, _| change(settings))?.0)
    }

    /// Moves the key of push to talk out of the voice settings into its key binding, once
    /// (ADR 0777): a binding that still takes the key of the voice settings gets that key,
    /// and the voice settings keep the default key, which a client of 0.2 reads only while
    /// the binding takes it. Nothing is written when the binding has its own keys.
    pub fn adopt_talk_key(&self, voice: &crate::voice::VoiceStore) -> Result<(), StorageError> {
        if !self
            .load_keybinds()?
            .get(crate::keybinds::KeyAction::PushToTalk)
            .inherited
        {
            return Ok(());
        }
        let talk_key = voice.load()?.talk_key;
        self.update_keybinds(|keybinds| {
            keybinds.adopt_talk_key(talk_key.combo());
        })?;
        if talk_key != crate::voice::TalkKey::default() {
            voice.update(|settings| settings.talk_key = crate::voice::TalkKey::default())?;
        }
        Ok(())
    }

    /// As [`SettingsStore::update`], for the key bindings.
    pub fn update_keybinds(
        &self,
        change: impl FnOnce(&mut Keybinds),
    ) -> Result<Keybinds, StorageError> {
        Ok(self.update_all(|_, keybinds| change(keybinds))?.1)
    }

    fn update_all(
        &self,
        change: impl FnOnce(&mut InterfaceSettings, &mut Keybinds),
    ) -> Result<(InterfaceSettings, Keybinds), StorageError> {
        let _lock = self.data_dir.lock()?;
        let (mut settings, mut keybinds) = match self.load_all() {
            Ok(stored) => stored,
            Err(StorageError::Corrupted { .. }) => Default::default(),
            Err(other) => return Err(other),
        };
        change(&mut settings, &mut keybinds);
        settings.scale_percent = settings
            .scale_percent
            .clamp(SCALE_MIN_PERCENT, SCALE_MAX_PERCENT);
        let keybinds = keybinds.checked();
        let (keys, mouse_keybinds) = keybinds.split_mouse();
        SETTINGS.store(
            self.data_dir.files(),
            &SettingsFile {
                format_version: SETTINGS_FORMAT_VERSION,
                scale_percent: settings.scale_percent,
                server_book_collapsed: settings.server_book_collapsed,
                theme: settings.theme,
                keybinds: keys,
                mouse_keybinds,
                panel_widths: settings.panel_widths.stored(),
                call_panel_closed: settings.call_panel_closed,
                call_window_panel_closed: settings.call_window_panel_closed,
                keep_running_after_close: settings.keep_running_after_close,
                clock_format: settings.clock_format,
                last_build: settings.last_build.map(|build| build.to_string()),
            },
        )?;
        Ok((settings, keybinds))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_last_build_is_kept_at_version_3_and_a_file_of_0_1_0_has_none() {
        let (_directory, data_dir, store) = store();
        let build = crate::updates::Version::new(0, 2, 0);
        store
            .update(|settings| settings.last_build = Some(build))
            .unwrap();
        assert_eq!(store.load().unwrap().last_build, Some(build));
        let file = data_dir.root().join(SETTINGS_FILE);
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(value["format_version"], 3);
        assert_eq!(value["last_build"], "0.2.0");
        // 0.1.0 writes the file without it.
        value.as_object_mut().unwrap().remove("last_build");
        fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(store.load().unwrap().last_build, None);
    }

    fn store() -> (tempfile::TempDir, DataDir, SettingsStore) {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let store = SettingsStore::new(data_dir.clone());
        (directory, data_dir, store)
    }

    #[test]
    fn the_key_of_push_to_talk_moves_into_its_binding_once() {
        use crate::keybinds::KeyAction;
        use crate::voice::{TalkKey, VoiceStore};
        let (_directory, data_dir, store) = store();
        let voice = VoiceStore::new(data_dir.clone());
        voice
            .update(|settings| settings.talk_key = TalkKey::Control)
            .unwrap();
        assert!(
            store
                .load_keybinds()
                .unwrap()
                .get(KeyAction::PushToTalk)
                .inherited
        );
        store.adopt_talk_key(&voice).unwrap();
        let binding = store.load_keybinds().unwrap().get(KeyAction::PushToTalk);
        assert!(!binding.inherited);
        assert_eq!(binding.keys, Some(TalkKey::Control.combo()));
        // The voice settings keep the default key, which a client of 0.2 reads only while
        // its binding takes it.
        assert_eq!(voice.load().unwrap().talk_key, TalkKey::default());

        // A binding with its own keys is not changed, and nothing is written.
        let file = data_dir.root().join(SETTINGS_FILE);
        let written = fs::metadata(&file).unwrap().modified().unwrap();
        voice
            .update(|settings| settings.talk_key = TalkKey::Control)
            .unwrap();
        store.adopt_talk_key(&voice).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);
        assert_eq!(
            store
                .load_keybinds()
                .unwrap()
                .get(KeyAction::PushToTalk)
                .keys,
            Some(TalkKey::Control.combo())
        );

        // A binding that kept only its outside switch keeps it at the move.
        let (_other, other_dir, other) = self::store();
        other
            .update_keybinds(|keys| keys.set_outside(KeyAction::PushToTalk, false).unwrap())
            .unwrap();
        other.adopt_talk_key(&VoiceStore::new(other_dir)).unwrap();
        let binding = other.load_keybinds().unwrap().get(KeyAction::PushToTalk);
        assert!(!binding.outside);
        assert_eq!(binding.keys, Some(TalkKey::Alt.combo()));
    }

    #[test]
    fn the_settings_start_with_their_defaults_and_keep_what_is_saved() {
        let (_directory, data_dir, store) = store();
        assert_eq!(store.load().unwrap(), InterfaceSettings::default());
        assert!(!data_dir.root().join(SETTINGS_FILE).exists());

        let mut panel_widths = PanelWidths::default();
        panel_widths.set(Panel::Call, 420);
        panel_widths.set(Panel::ServerBook, 900);
        let chosen = InterfaceSettings {
            scale_percent: 125,
            server_book_collapsed: true,
            theme: ThemeChoice::Dark,
            panel_widths,
            call_panel_closed: true,
            call_window_panel_closed: false,
            keep_running_after_close: false,
            clock_format: crate::clock::ClockFormat::TwelveHour,
            last_build: Some(crate::updates::Version::new(0, 2, 0)),
        };
        store.save(chosen).unwrap();
        assert_eq!(store.load().unwrap(), chosen);
        let loaded = store.load().unwrap().panel_widths;
        assert_eq!(loaded.get(Panel::Call), Some(420));
        // A width beyond the bounds of its panel is kept as the nearest bound.
        assert_eq!(
            loaded.get(Panel::ServerBook),
            Some(Panel::ServerBook.bounds().1)
        );
        assert_eq!(loaded.get(Panel::Thread), None);
        let text = fs::read_to_string(data_dir.root().join(SETTINGS_FILE)).unwrap();
        assert!(text.contains("\"format_version\": 3"), "{text}");
    }

    #[test]
    fn the_width_of_a_panel_that_this_client_does_not_know_is_skipped() {
        let (_directory, data_dir, store) = store();
        fs::write(
            data_dir.root().join(SETTINGS_FILE),
            r#"{"format_version":1,"scale_percent":100,"panel_widths":{"call":400,"later_panel":300,"thread":10}}"#,
        )
        .unwrap();
        let widths = store.load().unwrap().panel_widths;
        assert_eq!(widths.get(Panel::Call), Some(400));
        assert_eq!(widths.get(Panel::Thread), Some(Panel::Thread.bounds().0));
    }

    #[test]
    fn a_scale_outside_its_range_becomes_the_nearest_bound() {
        let (_directory, data_dir, store) = store();
        store
            .save(InterfaceSettings {
                scale_percent: 400,
                ..InterfaceSettings::default()
            })
            .unwrap();
        assert_eq!(store.load().unwrap().scale_percent, SCALE_MAX_PERCENT);
        fs::write(
            data_dir.root().join(SETTINGS_FILE),
            r#"{"format_version":1,"scale_percent":10}"#,
        )
        .unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.scale_percent, SCALE_MIN_PERCENT);
        assert!(!loaded.server_book_collapsed);
        assert!(loaded.keep_running_after_close);
        // A file of a client without themes has the light theme.
        assert_eq!(loaded.theme, ThemeChoice::Light);
    }

    #[test]
    fn a_file_of_a_newer_format_stays_and_an_unreadable_file_is_replaced() {
        let (_directory, data_dir, store) = store();
        let file = data_dir.root().join(SETTINGS_FILE);
        let newer = r#"{"format_version":4,"scale_percent":110,"later":true}"#;
        fs::write(&file, newer).unwrap();
        assert!(matches!(
            store.load(),
            Err(StorageError::NewerFormat {
                found: 4,
                supported: 3,
                ..
            })
        ));
        assert!(matches!(
            store.save(InterfaceSettings::default()),
            Err(StorageError::NewerFormat { .. })
        ));
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);

        fs::write(&file, "not json").unwrap();
        assert!(matches!(store.load(), Err(StorageError::Corrupted { .. })));
        store.save(InterfaceSettings::default()).unwrap();
        assert_eq!(store.load().unwrap(), InterfaceSettings::default());
    }

    #[test]
    fn a_file_whose_format_cannot_be_read_from_its_start_is_not_replaced() {
        let (_directory, data_dir, store) = store();
        let file = data_dir.root().join(SETTINGS_FILE);
        // A file of a later format that holds more than this client reads of a settings file.
        let later = format!(
            r#"{{"format_version":4,"scale_percent":110,"later":"{}"}}"#,
            "x".repeat(70 * 1024)
        );
        fs::write(&file, &later).unwrap();
        assert!(matches!(store.load(), Err(StorageError::TooLarge { .. })));
        assert!(matches!(
            store.save(InterfaceSettings::default()),
            Err(StorageError::TooLarge { .. })
        ));
        assert_eq!(fs::read_to_string(&file).unwrap(), later);
    }

    /// A file of version 1 has no key bindings: every action has its default. A change of
    /// the bindings keeps the interface settings, and the reverse (ADR 0777).
    #[test]
    fn a_file_of_version_1_has_the_default_bindings_and_each_change_keeps_the_other_part() {
        use crate::keybinds::KeyAction;
        let (_directory, data_dir, store) = store();
        let file = data_dir.root().join(SETTINGS_FILE);
        fs::write(
            &file,
            r#"{"format_version":1,"scale_percent":120,"server_book_collapsed":true,"theme":"dark"}"#,
        )
        .unwrap();
        assert_eq!(store.load_keybinds().unwrap(), Keybinds::default());
        let keys: crate::global_keys::KeyCombo = "control+alt+c".parse().unwrap();
        store
            .update_keybinds(|keybinds| {
                keybinds
                    .set(KeyAction::ToggleCamera, Some(keys.clone()))
                    .unwrap();
            })
            .unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"format_version\": 3"), "{text}");
        assert!(text.contains("\"toggle_camera\""), "{text}");
        let settings = store.load().unwrap();
        assert_eq!(
            (
                settings.scale_percent,
                settings.server_book_collapsed,
                settings.theme
            ),
            (120, true, ThemeChoice::Dark)
        );
        store
            .update(|settings| settings.scale_percent = 100)
            .unwrap();
        assert_eq!(
            store
                .load_keybinds()
                .unwrap()
                .get(KeyAction::ToggleCamera)
                .keys,
            Some(keys)
        );
    }

    /// A binding with a button of the mouse is written apart from the bindings of keys, so that
    /// a client of 0.3.0, which reads every key name of the bindings of keys and fails on the
    /// whole file at one that it does not know, reads the action without keys (ADR 0777).
    #[test]
    fn a_binding_with_a_button_of_the_mouse_is_read_again_and_a_client_of_0_3_0_reads_no_keys() {
        use crate::global_keys::KeyCombo;
        use crate::keybinds::KeyAction;
        let (_directory, data_dir, store) = store();
        let file = data_dir.root().join(SETTINGS_FILE);
        let button: KeyCombo = "mouse4".parse().unwrap();
        store
            .update_keybinds(|keybinds| {
                keybinds
                    .set(KeyAction::PushToTalk, Some(button.clone()))
                    .unwrap();
                keybinds
                    .set(
                        KeyAction::ToggleCamera,
                        Some("control+alt+c".parse().unwrap()),
                    )
                    .unwrap();
            })
            .unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written["format_version"], 3);
        assert_eq!(
            written["keybinds"]["push_to_talk"],
            serde_json::json!({"keys": null, "outside": true})
        );
        assert_eq!(
            written["keybinds"]["toggle_camera"]["keys"],
            "control+alt+c"
        );
        assert_eq!(written["mouse_keybinds"]["push_to_talk"]["keys"], "mouse4");
        // The names of the keys that a client of 0.3.0 reads have no button.
        for binding in written["keybinds"].as_object().unwrap().values() {
            if let Some(keys) = binding["keys"].as_str() {
                assert!(!keys.parse::<KeyCombo>().unwrap().has_mouse(), "{keys}");
            }
        }
        let reopened = SettingsStore::new(data_dir.clone());
        let keybinds = reopened.load_keybinds().unwrap();
        assert_eq!(keybinds.get(KeyAction::PushToTalk).keys, Some(button));
        // A client of 0.3.0 writes the file again without the part that it does not know: the
        // action keeps no keys.
        let mut earlier = written.clone();
        earlier.as_object_mut().unwrap().remove("mouse_keybinds");
        fs::write(&file, earlier.to_string()).unwrap();
        let keybinds = reopened.load_keybinds().unwrap();
        assert_eq!(keybinds.get(KeyAction::PushToTalk).keys, None);
        assert!(!keybinds.get(KeyAction::PushToTalk).inherited);
    }

    /// A binding that this client cannot read is left out, and the rest of the file is read.
    #[test]
    fn a_binding_of_a_later_client_leaves_the_rest_of_the_file() {
        use crate::keybinds::KeyAction;
        let (_directory, data_dir, store) = store();
        fs::write(
            data_dir.root().join(SETTINGS_FILE),
            r#"{"format_version":3,"scale_percent":120,"keybinds":{"search":{"keys":"control+hyper","outside":false},"notices":{"keys":"control+n","outside":false}},"mouse_keybinds":{"toggle_mute":{"keys":"mouse9","outside":true}}}"#,
        )
        .unwrap();
        assert_eq!(store.load().unwrap().scale_percent, 120);
        let keybinds = store.load_keybinds().unwrap();
        assert_eq!(
            keybinds.get(KeyAction::Notices).keys,
            Some("control+n".parse().unwrap())
        );
        assert!(!keybinds.is_changed(KeyAction::Search));
        assert!(!keybinds.is_changed(KeyAction::ToggleMute));
    }

    #[test]
    fn version_two_outside_only_push_to_talk_keeps_inheritance() {
        use crate::keybinds::KeyAction;
        let (_directory, data_dir, store) = store();
        fs::write(data_dir.root().join(SETTINGS_FILE),
            r#"{"format_version":2,"scale_percent":100,"keybinds":{"push_to_talk":{"keys":null,"outside":false}}}"#).unwrap();
        let binding = store.load_keybinds().unwrap().get(KeyAction::PushToTalk);
        assert!(binding.inherited);
        assert!(!binding.outside);
        store
            .update_keybinds(|keys| keys.set(KeyAction::PushToTalk, None).unwrap())
            .unwrap();
        let reopened = SettingsStore::new(data_dir);
        assert!(
            !reopened
                .load_keybinds()
                .unwrap()
                .get(KeyAction::PushToTalk)
                .inherited
        );
    }

    #[test]
    fn a_change_of_one_setting_keeps_what_another_program_wrote_of_the_others() {
        let (_directory, data_dir, first) = store();
        let second = SettingsStore::new(data_dir);
        // Both programs read the defaults. The first collapses the server book, and then the
        // second, which still holds the defaults, changes the scale.
        let (held_by_first, held_by_second) = (first.load().unwrap(), second.load().unwrap());
        assert_eq!(held_by_first, held_by_second);
        first
            .update(|settings| settings.server_book_collapsed = true)
            .unwrap();
        let written = second
            .update(|settings| settings.scale_percent = 125)
            .unwrap();
        let both = InterfaceSettings {
            scale_percent: 125,
            server_book_collapsed: true,
            theme: ThemeChoice::Light,
            panel_widths: PanelWidths::default(),
            call_panel_closed: false,
            call_window_panel_closed: false,
            keep_running_after_close: true,
            clock_format: Default::default(),
            last_build: None,
        };
        assert_eq!(written, both);
        assert_eq!(first.load().unwrap(), both);
        // A scale outside its range is written as the nearest bound.
        assert_eq!(
            first
                .update(|settings| settings.scale_percent = 10)
                .unwrap()
                .scale_percent,
            SCALE_MIN_PERCENT
        );
    }
}
