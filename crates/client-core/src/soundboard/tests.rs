use super::*;

fn tone(samples: usize) -> Vec<u8> {
    let values: Vec<i16> = (0..samples)
        .map(|index| ((index as f64 * 0.05).sin() * 3_000.0) as i16)
        .collect();
    soundboard::encode(&values)
}

fn open(directory: &tempfile::TempDir) -> (DataDir, UserSoundboard) {
    let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
    (data_dir.clone(), UserSoundboard::new(data_dir))
}

#[test]
fn sounds_are_added_renamed_given_an_emoji_listed_read_and_removed() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    assert!(board.list().unwrap().is_empty());
    let first = board.add(&tone(4_800), "  Drum roll ", Some("🥁")).unwrap();
    assert_eq!(first.name, "Drum roll");
    assert_eq!(first.emoji.as_deref(), Some("🥁"));
    assert_eq!(first.duration_ms, 100);
    assert_eq!(first.file, format!("{}.wav", first.id));
    let second = board.add(&tone(48_000), "Bell", None).unwrap();
    assert_eq!(board.list().unwrap(), [first.clone(), second.clone()]);
    assert_eq!(
        std::fs::read(data_dir.root().join("soundboard").join(&second.file)).unwrap(),
        tone(48_000)
    );

    let renamed = board.rename(first.id, "Drums").unwrap();
    assert_eq!(renamed.name, "Drums");
    let changed = board.set_emoji(first.id, Some("🔔")).unwrap();
    assert_eq!(changed.emoji.as_deref(), Some("🔔"));
    let cleared = board.set_emoji(first.id, None).unwrap();
    assert_eq!(cleared.emoji, None);
    assert_eq!(board.list().unwrap()[0].name, "Drums");

    let samples = board.samples(second.id).unwrap();
    assert_eq!(samples.len(), 48_000);
    assert_eq!(samples_of(&tone(48_000)).unwrap(), samples);

    board.remove(first.id).unwrap();
    assert_eq!(board.list().unwrap(), std::slice::from_ref(&second));
    assert!(
        !data_dir
            .root()
            .join("soundboard")
            .join(&first.file)
            .exists()
    );
    assert!(matches!(
        board.remove(first.id),
        Err(SoundboardError::NotFound)
    ));
    assert!(matches!(
        board.rename(first.id, "Other"),
        Err(SoundboardError::NotFound)
    ));
}

#[test]
fn the_51st_sound_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let file = tone(480);
    for number in 0..MOST_SOUNDS {
        board.add(&file, &format!("Sound {number}"), None).unwrap();
    }
    assert!(matches!(
        board.add(&file, "One more", None),
        Err(SoundboardError::Full)
    ));
    assert_eq!(board.list().unwrap().len(), MOST_SOUNDS);
    let files = std::fs::read_dir(data_dir.root().join("soundboard"))
        .unwrap()
        .count();
    assert_eq!(files, MOST_SOUNDS);
}

#[test]
fn a_name_is_unique_without_case_and_follows_the_rules_of_a_sound_name() {
    let directory = tempfile::tempdir().unwrap();
    let (_, board) = open(&directory);
    let horn = board.add(&tone(480), "Air Horn", None).unwrap();
    assert!(matches!(
        board.add(&tone(480), "air horn", None),
        Err(SoundboardError::NameTaken)
    ));
    let other = board.add(&tone(480), "Siren", None).unwrap();
    assert!(matches!(
        board.rename(other.id, "AIR HORN"),
        Err(SoundboardError::NameTaken)
    ));
    assert_eq!(board.rename(horn.id, "air horn").unwrap().name, "air horn");
    for refused in ["", "   ", "two\nlines", "tab\tinside", &"x".repeat(33)] {
        assert!(
            matches!(
                board.add(&tone(480), refused, None),
                Err(SoundboardError::Name(_))
            ),
            "{refused:?}"
        );
    }
    assert_eq!(board.list().unwrap().len(), 2);
}

#[test]
fn an_emoji_that_is_not_one_standard_emoji_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (_, board) = open(&directory);
    for refused in ["x", "🥁🥁", ":drum:", ""] {
        assert!(
            matches!(
                board.add(&tone(480), "Drum", Some(refused)),
                Err(SoundboardError::Emoji)
            ),
            "{refused:?}"
        );
    }
    let drum = board.add(&tone(480), "Drum", None).unwrap();
    assert!(matches!(
        board.set_emoji(drum.id, Some("no")),
        Err(SoundboardError::Emoji)
    ));
    assert_eq!(board.list().unwrap()[0].emoji, None);
}

#[test]
fn bytes_that_are_not_of_the_canonical_form_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let mut stereo = tone(480);
    stereo[22] = 2;
    let mut extra = tone(480);
    extra.push(0);
    for refused in [Vec::new(), b"RIFF".to_vec(), stereo, extra, tone(480_001)] {
        assert!(matches!(
            board.add(&refused, "Bad", None),
            Err(SoundboardError::NotCanonical(_))
        ));
    }
    assert!(board.list().unwrap().is_empty());
    assert!(!data_dir.root().join("soundboard.json").exists());
}

#[test]
fn the_index_is_replaced_by_a_rename_and_read_after_the_directory_is_opened_again() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let drum = board.add(&tone(480), "Drum", Some("🥁")).unwrap();
    let index = data_dir.root().join("soundboard.json");
    #[cfg(unix)]
    let before = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&index).unwrap().ino()
    };
    let held = std::fs::read(&index).unwrap();
    let bell = board.add(&tone(960), "Bell", None).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(std::fs::metadata(&index).unwrap().ino(), before);
    }
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    assert_eq!(stored["format_version"], 1);
    assert_eq!(stored["sounds"].as_array().unwrap().len(), 2);
    assert_eq!(stored["sounds"][0]["file"], format!("{}.wav", drum.id));
    assert_ne!(held, std::fs::read(&index).unwrap());
    let leftover = data_dir
        .root()
        .join(".soundboard.json.0123456789abcdef.tmp");
    std::fs::write(&leftover, b"{").unwrap();
    drop(board);
    drop(data_dir);

    let (_, reopened) = open(&directory);
    assert!(!leftover.exists());
    assert_eq!(reopened.list().unwrap(), [drum, bell.clone()]);
    assert_eq!(reopened.samples(bell.id).unwrap().len(), 960);
}

#[test]
fn an_index_of_a_newer_version_is_not_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let newer = r#"{"format_version":2,"sounds":[]}"#;
    std::fs::write(data_dir.root().join("soundboard.json"), newer).unwrap();
    assert!(matches!(
        board.add(&tone(480), "Drum", None),
        Err(SoundboardError::Storage(StorageError::NewerFormat { .. }))
    ));
    assert_eq!(
        std::fs::read_to_string(data_dir.root().join("soundboard.json")).unwrap(),
        newer
    );
}

#[test]
fn a_sound_whose_file_is_missing_or_damaged_is_listed_and_not_played() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let missing = board.add(&tone(480), "Missing", None).unwrap();
    let damaged = board.add(&tone(480), "Damaged", None).unwrap();
    let files = data_dir.root().join("soundboard");
    std::fs::remove_file(files.join(&missing.file)).unwrap();
    let mut bytes = tone(480);
    bytes[24] = 0x44;
    std::fs::write(files.join(&damaged.file), bytes).unwrap();
    assert_eq!(board.list().unwrap(), [missing.clone(), damaged.clone()]);
    assert!(matches!(
        board.samples(missing.id),
        Err(SoundboardError::Damaged)
    ));
    assert!(matches!(
        board.samples(damaged.id),
        Err(SoundboardError::Damaged)
    ));
    board.remove(missing.id).unwrap();
    board.remove(damaged.id).unwrap();
    assert!(board.list().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(&files).unwrap().count(), 0);
}

#[test]
fn a_file_that_the_index_does_not_name_is_deleted_by_the_next_change() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let kept = board.add(&tone(480), "Kept", None).unwrap();
    let files = data_dir.root().join("soundboard");
    let unnamed = format!("{}.wav", SoundId::generate());
    std::fs::write(files.join(&unnamed), tone(480)).unwrap();
    std::fs::write(files.join("notes.txt"), b"not a sound").unwrap();
    assert_eq!(board.list().unwrap(), std::slice::from_ref(&kept));
    assert!(files.join(&unnamed).exists());
    board.add(&tone(480), "Next", None).unwrap();
    assert!(!files.join(&unnamed).exists());
    assert!(files.join(&kept.file).exists());
    assert!(files.join("notes.txt").exists());

    std::fs::write(files.join(&unnamed), tone(480)).unwrap();
    board.tidy().unwrap();
    assert!(!files.join(&unnamed).exists());
}

#[test]
fn an_index_that_breaks_the_rules_is_reported_as_damaged() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let drum = board.add(&tone(480), "Drum", None).unwrap();
    let index = data_dir.root().join("soundboard.json");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    stored["sounds"][0]["file"] = "../keys/server.key".into();
    std::fs::write(&index, serde_json::to_vec(&stored).unwrap()).unwrap();
    assert!(matches!(board.list(), Err(StorageError::Corrupted { .. })));
    stored["sounds"][0]["file"] = format!("{}.wav", drum.id).into();
    let other = SoundId::generate();
    let mut twin = stored["sounds"][0].clone();
    twin["id"] = other.to_string().into();
    twin["file"] = format!("{other}.wav").into();
    twin["name"] = "DRUM".into();
    stored["sounds"].as_array_mut().unwrap().push(twin);
    std::fs::write(&index, serde_json::to_vec(&stored).unwrap()).unwrap();
    assert!(matches!(board.list(), Err(StorageError::Corrupted { .. })));
}

/// The index is renamed into place and the sync of its directory fails: the add answers the
/// error, and the file of the sound stays because the index on disk names it.
#[test]
fn a_failed_sync_after_the_index_was_renamed_keeps_the_file_of_the_sound() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, board) = open(&directory);
    let first = board.add(&tone(480), "Drum", None).unwrap();
    crate::storage::fail_next_sync_after_rename();
    let failed = board.add(&tone(960), "Bell", None);
    assert!(
        matches!(failed, Err(SoundboardError::Storage(_))),
        "{failed:?}"
    );
    let sounds = board.list().unwrap();
    assert_eq!(sounds.len(), 2);
    assert_eq!(sounds[0], first);
    let bell = &sounds[1];
    assert_eq!(bell.name, "Bell");
    assert_eq!(
        std::fs::read(data_dir.root().join("soundboard").join(&bell.file)).unwrap(),
        tone(960)
    );
    assert_eq!(board.samples(bell.id).unwrap().len(), 960);
}
