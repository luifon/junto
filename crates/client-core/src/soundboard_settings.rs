//! What the listener set for the sounds of the soundboard that other people play in a call
//! (ADR 0524): one Soundboard volume for every such sound, and per server the accounts whose
//! sounds the listener muted. The file is `soundboard-settings.json` at the root of the data
//! directory, apart from the sound settings, whose volumes of people every call reads.

use std::collections::{BTreeMap, BTreeSet};

use junto_protocol::ids::{AccountId, ServerId};
use serde::{Deserialize, Serialize};

use crate::paths::DataDir;
use crate::storage::{StorageError, Versioned};

pub const SOUNDBOARD_SETTINGS_FILE: &str = "soundboard-settings.json";
pub const SOUNDBOARD_SETTINGS_FORMAT_VERSION: u32 = 1;
pub const SOUNDBOARD_VOLUME_DEFAULT_PERCENT: u8 = 100;
/// The Soundboard volume never plays a sound louder than it was stored.
pub const SOUNDBOARD_VOLUME_MAX_PERCENT: u8 = 100;
/// The most muted accounts that the file holds, over every server: a new one is refused then.
pub const SOUND_MUTES_STORED: usize = 2048;

const FILE: Versioned = Versioned {
    name: SOUNDBOARD_SETTINGS_FILE,
    kind: "soundboard settings",
    version: SOUNDBOARD_SETTINGS_FORMAT_VERSION,
    migrations: &[],
    limit: 256 * 1024,
};

/// A new muted account is refused while the file holds the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the sounds of at most {SOUND_MUTES_STORED} people can be muted")]
pub struct MutesFull;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundboardSettings {
    /// From 0 (no sound of another person) to 100.
    pub volume_percent: u8,
    pub muted: BTreeMap<ServerId, BTreeSet<AccountId>>,
}

impl Default for SoundboardSettings {
    fn default() -> Self {
        Self {
            volume_percent: SOUNDBOARD_VOLUME_DEFAULT_PERCENT,
            muted: BTreeMap::new(),
        }
    }
}

impl SoundboardSettings {
    /// Sets the volume, held between none and full.
    pub fn set_volume(&mut self, percent: i64) {
        self.volume_percent = bounded_volume(percent);
    }

    pub fn sounds_muted(&self, server_id: ServerId, account_id: AccountId) -> bool {
        self.muted
            .get(&server_id)
            .is_some_and(|accounts| accounts.contains(&account_id))
    }

    pub fn set_sounds_muted(
        &mut self,
        server_id: ServerId,
        account_id: AccountId,
        muted: bool,
    ) -> Result<(), MutesFull> {
        if muted {
            if self.sounds_muted(server_id, account_id) {
                return Ok(());
            }
            if self.muted.values().map(BTreeSet::len).sum::<usize>() >= SOUND_MUTES_STORED {
                return Err(MutesFull);
            }
            self.muted.entry(server_id).or_default().insert(account_id);
        } else if let Some(accounts) = self.muted.get_mut(&server_id) {
            accounts.remove(&account_id);
            if accounts.is_empty() {
                self.muted.remove(&server_id);
            }
        }
        Ok(())
    }

    fn bounded(mut self) -> Self {
        self.volume_percent = self.volume_percent.min(SOUNDBOARD_VOLUME_MAX_PERCENT);
        let mut room = SOUND_MUTES_STORED;
        self.muted.retain(|_, accounts| {
            while accounts.len() > room {
                accounts.pop_last();
            }
            room -= accounts.len();
            !accounts.is_empty()
        });
        self
    }
}

fn bounded_volume(percent: i64) -> u8 {
    u8::try_from(percent.clamp(0, i64::from(SOUNDBOARD_VOLUME_MAX_PERCENT)))
        .unwrap_or(SOUNDBOARD_VOLUME_DEFAULT_PERCENT)
}

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    format_version: u32,
    #[serde(default = "default_volume", deserialize_with = "stored_volume")]
    volume_percent: u8,
    #[serde(default, deserialize_with = "known_or_default")]
    muted: BTreeMap<ServerId, BTreeSet<AccountId>>,
}

fn default_volume() -> u8 {
    SOUNDBOARD_VOLUME_DEFAULT_PERCENT
}

/// A whole number is held between none and full, whatever its size; any other value reads as
/// the default.
fn stored_volume<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_number()
        .and_then(whole_volume)
        .unwrap_or(SOUNDBOARD_VOLUME_DEFAULT_PERCENT))
}

/// The volume of a whole number, held between none and full. JSON reads a whole number
/// beyond the 64-bit range as a floating-point number.
fn whole_volume(number: &serde_json::Number) -> Option<u8> {
    if let Some(percent) = number.as_i64() {
        return Some(bounded_volume(percent));
    }
    if number.is_u64() {
        return Some(SOUNDBOARD_VOLUME_MAX_PERCENT);
    }
    let value = number.as_f64()?;
    (value.fract() == 0.0).then_some(if value < 0.0 {
        0
    } else {
        SOUNDBOARD_VOLUME_MAX_PERCENT
    })
}

/// A value that this client does not know reads as the default, so that it does not make the
/// other settings of the file unreadable.
fn known_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[derive(Debug, Clone)]
pub struct SoundboardSettingsStore {
    data_dir: DataDir,
}

impl SoundboardSettingsStore {
    pub fn new(data_dir: DataDir) -> Self {
        Self { data_dir }
    }

    /// The stored settings, or the defaults when there is no file.
    pub fn load(&self) -> Result<SoundboardSettings, StorageError> {
        let Some(file) = FILE.load::<SettingsFile>(self.data_dir.files())? else {
            return Ok(SoundboardSettings::default());
        };
        Ok(SoundboardSettings {
            volume_percent: file.volume_percent,
            muted: file.muted,
        }
        .bounded())
    }

    /// Changes the stored settings in one step under the lock of the data directory: the
    /// file is read again, changed and written. A damaged file is replaced with the defaults
    /// and the change; a file of a newer format, or one larger than this client reads, stays,
    /// and the change fails. Returns what was written.
    pub fn update(
        &self,
        change: impl FnOnce(&mut SoundboardSettings),
    ) -> Result<SoundboardSettings, StorageError> {
        let _lock = self.data_dir.lock()?;
        let mut settings = match self.load() {
            Ok(settings) => settings,
            Err(StorageError::Corrupted { .. }) => SoundboardSettings::default(),
            Err(other) => return Err(other),
        };
        change(&mut settings);
        let settings = settings.bounded();
        FILE.store(
            self.data_dir.files(),
            &SettingsFile {
                format_version: SOUNDBOARD_SETTINGS_FORMAT_VERSION,
                volume_percent: settings.volume_percent,
                muted: settings.muted.clone(),
            },
        )?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests;
