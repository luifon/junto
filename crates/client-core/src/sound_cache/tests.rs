use super::*;
use crate::api::sounds::fake::SoundServer;
use junto_protocol::soundboard::encode;

fn open(directory: &tempfile::TempDir) -> (DataDir, SoundCache) {
    let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
    (data_dir.clone(), SoundCache::new(data_dir))
}

fn cached(data_dir: &DataDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(data_dir.root().join("sound-cache"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn name(server_id: ServerId, sound: &ServerSound) -> String {
    format!("{server_id}.{}.wav", sound.sha256)
}

#[tokio::test]
async fn the_missing_files_of_a_list_are_fetched_once() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = ServerId::generate();
    let drum = server.add("Drum", encode(&[100; 4_800]));
    let bell = server.add("Bell", encode(&[-200; 960]));
    let api = server.api(server_id);
    let (list, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(list, [drum.clone(), bell.clone()]);
    assert_eq!(fetched.downloaded, [drum.id, bell.id]);
    assert!(fetched.failed.is_empty());
    let mut expected = vec![name(server_id, &drum), name(server_id, &bell)];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);
    assert_eq!(
        std::fs::read(
            data_dir
                .root()
                .join("sound-cache")
                .join(name(server_id, &drum))
        )
        .unwrap(),
        encode(&[100; 4_800])
    );
    assert_eq!(
        cache.samples(server_id, &bell).unwrap().unwrap(),
        vec![-200; 960]
    );

    let again = cache.fetch(&api, server_id, &list).await.unwrap();
    assert_eq!(again, Fetched::default());
    assert_eq!(server.state().downloads.len(), 2);
    let added = server.add("Horn", encode(&[5; 480]));
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.downloaded, [added.id]);
    assert_eq!(server.state().downloads.len(), 3);
}

#[tokio::test]
async fn a_file_that_fails_its_sha256_or_its_form_is_deleted_and_fetched_again() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = ServerId::generate();
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    let list = vec![drum.clone()];
    cache.fetch(&api, server_id, &list).await.unwrap();
    let path = data_dir
        .root()
        .join("sound-cache")
        .join(name(server_id, &drum));

    std::fs::write(&path, encode(&[101; 480])).unwrap();
    assert_eq!(cache.samples(server_id, &drum).unwrap(), None);
    assert!(!path.exists());
    let fetched = cache.fetch(&api, server_id, &list).await.unwrap();
    assert_eq!(fetched.downloaded, [drum.id]);
    assert_eq!(
        cache.samples(server_id, &drum).unwrap().unwrap(),
        [100; 480]
    );

    let mut not_canonical = encode(&[100; 480]);
    not_canonical[22] = 2;
    std::fs::write(&path, &not_canonical).unwrap();
    assert_eq!(cache.samples(server_id, &drum).unwrap(), None);
    assert!(!path.exists());

    let mut changed = drum.clone();
    changed.sha256 = super::sha256(&not_canonical);
    std::fs::write(
        data_dir
            .root()
            .join("sound-cache")
            .join(name(server_id, &changed)),
        &not_canonical,
    )
    .unwrap();
    assert_eq!(cache.samples(server_id, &changed).unwrap(), None);

    server.state().garbled.push(encode(&[9; 480]));
    let fetched = cache.fetch(&api, server_id, &list).await.unwrap();
    assert_eq!(fetched.downloaded, [drum.id]);
    assert_eq!(
        cache.samples(server_id, &drum).unwrap().unwrap(),
        [100; 480]
    );

    std::fs::remove_file(&path).unwrap();
    server
        .state()
        .garbled
        .extend([b"junk".to_vec(), b"junk".to_vec()]);
    let fetched = cache.fetch(&api, server_id, &list).await.unwrap();
    assert_eq!(fetched.failed, [drum.id]);
    assert!(!path.exists());
}

#[tokio::test]
async fn a_new_list_deletes_the_files_that_it_no_longer_names_of_its_server_only() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let (one, other) = (SoundServer::default(), SoundServer::default());
    let (one_id, other_id) = (ServerId::generate(), ServerId::generate());
    let kept = one.add("Kept", encode(&[1; 480]));
    let gone = one.add("Gone", encode(&[2; 480]));
    let same = other.add("Gone", encode(&[2; 480]));
    cache.refresh(&one.api(one_id), one_id).await.unwrap();
    cache.refresh(&other.api(other_id), other_id).await.unwrap();
    assert_eq!(cached(&data_dir).len(), 3);

    one.remove(gone.id);
    cache.refresh(&one.api(one_id), one_id).await.unwrap();
    let mut expected = vec![name(one_id, &kept), name(other_id, &same)];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);

    std::fs::write(
        data_dir.root().join("sound-cache").join("notes.txt"),
        b"other",
    )
    .unwrap();
    cache.keep_only(one_id, &[]).unwrap();
    let mut expected = vec!["notes.txt".to_owned(), name(other_id, &same)];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);
}

#[test]
fn a_name_is_made_only_of_the_server_identifier_and_a_sha256() {
    let server_id = ServerId::generate();
    let sha = "a".repeat(64);
    assert_eq!(
        file_name(server_id, &sha),
        Some(format!("{server_id}.{sha}.wav"))
    );
    for refused in [
        "../keys",
        "A".repeat(64).as_str(),
        "a".repeat(63).as_str(),
        "",
    ] {
        assert_eq!(file_name(server_id, refused), None, "{refused}");
    }
    let named = format!("{server_id}.{sha}.wav");
    assert_eq!(parts(&named), Some((server_id, sha.as_str())));
    assert_eq!(parts("notes.txt"), None);
    assert_eq!(parts(&format!("{server_id}.{sha}.wav.tmp")), None);
}
