use std::fs;

use super::*;
use crate::paths::DataDir;

const SERVER: &str = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e01";
const OTHER_SERVER: &str = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e02";
const ACCOUNT: &str = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e11";
const OTHER_ACCOUNT: &str = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e12";

fn store() -> (tempfile::TempDir, DataDir, SoundboardSettingsStore) {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
    let store = SoundboardSettingsStore::new(data_dir.clone());
    (directory, data_dir, store)
}

fn server(id: &str) -> ServerId {
    id.parse().unwrap()
}

fn account(id: &str) -> AccountId {
    id.parse().unwrap()
}

fn write_file(data_dir: &DataDir, content: serde_json::Value) {
    fs::write(
        data_dir.root().join(SOUNDBOARD_SETTINGS_FILE),
        serde_json::to_vec(&content).unwrap(),
    )
    .unwrap();
}

#[test]
fn the_volume_is_full_and_nobody_is_muted_without_a_file() {
    let (_directory, data_dir, store) = store();
    let settings = store.load().unwrap();
    assert_eq!(settings.volume_percent, 100);
    assert!(settings.muted.is_empty());
    assert!(!settings.sounds_muted(server(SERVER), account(ACCOUNT)));
    assert!(!data_dir.root().join(SOUNDBOARD_SETTINGS_FILE).exists());
}

#[test]
fn a_change_is_kept_in_its_file_and_read_after_a_restart() {
    let (_directory, data_dir, store) = store();
    let written = store
        .update(|settings| {
            settings.set_volume(40);
            settings
                .set_sounds_muted(server(SERVER), account(ACCOUNT), true)
                .unwrap();
        })
        .unwrap();
    assert_eq!(written.volume_percent, 40);
    assert!(data_dir.root().join(SOUNDBOARD_SETTINGS_FILE).exists());
    let reopened = SoundboardSettingsStore::new(DataDir::open(data_dir.root()).unwrap());
    let read = reopened.load().unwrap();
    assert_eq!(read, written);
    assert!(read.sounds_muted(server(SERVER), account(ACCOUNT)));
    assert!(!read.sounds_muted(server(OTHER_SERVER), account(ACCOUNT)));
    assert!(!read.sounds_muted(server(SERVER), account(OTHER_ACCOUNT)));

    let unmuted = reopened
        .update(|settings| {
            settings
                .set_sounds_muted(server(SERVER), account(ACCOUNT), false)
                .unwrap();
        })
        .unwrap();
    assert!(unmuted.muted.is_empty(), "{unmuted:?}");
    assert_eq!(store.load().unwrap().volume_percent, 40);
}

#[test]
fn the_volume_stays_between_none_and_full() {
    let (_directory, data_dir, store) = store();
    assert_eq!(
        store
            .update(|settings| settings.set_volume(150))
            .unwrap()
            .volume_percent,
        100
    );
    assert_eq!(store.load().unwrap().volume_percent, 100);
    assert_eq!(
        store
            .update(|settings| settings.set_volume(-20))
            .unwrap()
            .volume_percent,
        0
    );
    assert_eq!(store.load().unwrap().volume_percent, 0);
    for (stored, read) in [(250, 100), (-5, 0), (0, 0), (100, 100), (73, 73)] {
        write_file(
            &data_dir,
            serde_json::json!({ "format_version": 1, "volume_percent": stored, "muted": {} }),
        );
        assert_eq!(store.load().unwrap().volume_percent, read, "{stored}");
    }
}

#[test]
fn a_value_that_is_not_known_reads_as_the_default_and_keeps_the_others() {
    let (_directory, data_dir, store) = store();
    for volume in [
        serde_json::json!("loud"),
        serde_json::json!(50.5),
        serde_json::json!(null),
        serde_json::json!([1]),
    ] {
        write_file(
            &data_dir,
            serde_json::json!({
                "format_version": 1,
                "volume_percent": volume,
                "muted": { SERVER: [ACCOUNT] },
            }),
        );
        let read = store.load().unwrap();
        assert_eq!(read.volume_percent, 100, "{volume}");
        assert!(
            read.sounds_muted(server(SERVER), account(ACCOUNT)),
            "{volume}"
        );
    }
    write_file(
        &data_dir,
        serde_json::json!({ "format_version": 1, "volume_percent": 30, "muted": "everyone" }),
    );
    let read = store.load().unwrap();
    assert_eq!(read.volume_percent, 30);
    assert!(read.muted.is_empty());
    write_file(&data_dir, serde_json::json!({ "format_version": 1 }));
    assert_eq!(store.load().unwrap(), SoundboardSettings::default());
}

#[test]
fn a_damaged_file_is_replaced_by_a_change_and_a_newer_one_stays() {
    let (_directory, data_dir, store) = store();
    let file = data_dir.root().join(SOUNDBOARD_SETTINGS_FILE);
    fs::write(&file, b"not json").unwrap();
    assert!(matches!(store.load(), Err(StorageError::Corrupted { .. })));
    let written = store.update(|settings| settings.set_volume(20)).unwrap();
    assert_eq!(written.volume_percent, 20);
    assert_eq!(store.load().unwrap().volume_percent, 20);

    write_file(
        &data_dir,
        serde_json::json!({ "format_version": 2, "volume_percent": 10, "muted": {} }),
    );
    assert!(matches!(
        store.update(|settings| settings.set_volume(90)),
        Err(StorageError::NewerFormat { .. })
    ));
    let kept: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept["format_version"], 2);
    assert_eq!(kept["volume_percent"], 10);
}

#[test]
fn the_file_holds_a_bounded_number_of_muted_accounts() {
    let (_directory, _data_dir, store) = store();
    let written = store
        .update(|settings| {
            for index in 0..SOUND_MUTES_STORED + 5 {
                let id = format!("0198f1c2-7d3a-7b1e-9c55-{index:012x}");
                let _ = settings.set_sounds_muted(server(SERVER), account(&id), true);
            }
        })
        .unwrap();
    let count: usize = written.muted.values().map(BTreeSet::len).sum();
    assert_eq!(count, SOUND_MUTES_STORED);
    assert_eq!(store.load().unwrap(), written);
}

fn numbered(index: usize) -> AccountId {
    account(&format!("0198f1c2-7d3a-7b1e-9c55-{index:012x}"))
}

#[test]
fn a_new_mute_is_refused_when_the_file_holds_the_most_and_a_held_one_is_kept() {
    let (_directory, _data_dir, store) = store();
    let full = store
        .update(|settings| {
            for index in 1..=SOUND_MUTES_STORED / 2 {
                let held = settings.set_sounds_muted(server(SERVER), numbered(index), true);
                assert!(held.is_ok(), "{index}");
            }
            for index in SOUND_MUTES_STORED / 2 + 1..=SOUND_MUTES_STORED {
                let held = settings.set_sounds_muted(server(OTHER_SERVER), numbered(index), true);
                assert!(held.is_ok(), "{index}");
            }
        })
        .unwrap();
    let lower = numbered(0);
    let higher = numbered(SOUND_MUTES_STORED + 1);
    let mut refusals = Vec::new();
    let after = store
        .update(|settings| {
            for (server_id, account_id) in [
                (server(SERVER), lower),
                (server(SERVER), higher),
                (server(OTHER_SERVER), lower),
                (server(OTHER_SERVER), higher),
            ] {
                refusals.push(settings.set_sounds_muted(server_id, account_id, true));
            }
            assert_eq!(
                settings.set_sounds_muted(server(SERVER), numbered(1), true),
                Ok(())
            );
        })
        .unwrap();
    assert_eq!(refusals, vec![Err(MutesFull); 4]);
    assert_eq!(after, full);
    assert_eq!(store.load().unwrap(), full);
    assert!(!after.sounds_muted(server(SERVER), lower));
    assert!(!after.sounds_muted(server(SERVER), higher));
    assert!(after.sounds_muted(server(SERVER), numbered(1)));
    assert!(after.sounds_muted(server(OTHER_SERVER), numbered(SOUND_MUTES_STORED)));

    let freed = store
        .update(|settings| {
            assert_eq!(
                settings.set_sounds_muted(server(SERVER), numbered(1), false),
                Ok(())
            );
            assert_eq!(
                settings.set_sounds_muted(server(SERVER), higher, true),
                Ok(())
            );
        })
        .unwrap();
    assert!(freed.sounds_muted(server(SERVER), higher));
    assert!(!freed.sounds_muted(server(SERVER), numbered(1)));
}

#[test]
fn a_whole_number_of_any_size_reads_as_the_nearest_bound_and_a_fraction_as_full() {
    let (_directory, data_dir, store) = store();
    for (stored, read) in [
        ("-9223372036854775809", 0),
        ("-100000000000000000000000000000", 0),
        ("-1", 0),
        ("18446744073709551616", 100),
        ("100000000000000000000000000000", 100),
        ("101", 100),
        ("-0.5", 100),
        ("12.5", 100),
        ("1e3", 100),
        ("-1e3", 0),
    ] {
        fs::write(
            data_dir.root().join(SOUNDBOARD_SETTINGS_FILE),
            format!(r#"{{ "format_version": 1, "volume_percent": {stored}, "muted": {{}} }}"#),
        )
        .unwrap();
        assert_eq!(store.load().unwrap().volume_percent, read, "{stored}");
    }
}

#[test]
fn a_whole_number_written_as_a_float_reads_as_that_number_and_a_fraction_as_full() {
    let (_directory, data_dir, store) = store();
    for (stored, read) in [
        ("35.0", 35),
        ("3.5e1", 35),
        ("-0.0", 0),
        ("100.0", 100),
        ("250.0", 100),
        ("-3.0", 0),
        ("35.5", 100),
        ("-0.5", 100),
    ] {
        fs::write(
            data_dir.root().join(SOUNDBOARD_SETTINGS_FILE),
            format!(r#"{{ "format_version": 1, "volume_percent": {stored}, "muted": {{}} }}"#),
        )
        .unwrap();
        assert_eq!(store.load().unwrap().volume_percent, read, "{stored}");
    }
}

#[test]
fn a_file_with_more_muted_accounts_than_the_bound_is_read_with_the_bound() {
    let (_directory, data_dir, store) = store();
    let accounts: Vec<String> = (0..SOUND_MUTES_STORED + 3)
        .map(|index| numbered(index).to_string())
        .collect();
    write_file(
        &data_dir,
        serde_json::json!({
            "format_version": 1,
            "volume_percent": 60,
            "muted": { SERVER: accounts },
        }),
    );
    let read = store.load().unwrap();
    let count: usize = read.muted.values().map(BTreeSet::len).sum();
    assert_eq!(count, SOUND_MUTES_STORED);
    assert!(read.sounds_muted(server(SERVER), numbered(SOUND_MUTES_STORED - 1)));
    assert!(!read.sounds_muted(server(SERVER), numbered(SOUND_MUTES_STORED)));
    assert_eq!(read.volume_percent, 60);
}
