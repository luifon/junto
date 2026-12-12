use super::*;
use crate::api::sounds::fake::{Failure, SoundServer};
use crate::book::testing::entry;
use junto_protocol::soundboard::encode;
use std::time::Duration;

fn open(directory: &tempfile::TempDir) -> (DataDir, SoundCache) {
    let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
    (data_dir.clone(), SoundCache::new(data_dir))
}

/// Saves a server in the book and returns its identifier.
fn booked(data_dir: &DataDir, address: &str) -> ServerId {
    ServerBook::new(data_dir.clone())
        .add(entry(address, "Sounds"))
        .unwrap()
        .server_id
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

fn path(data_dir: &DataDir, server_id: ServerId, sound: &ServerSound) -> std::path::PathBuf {
    data_dir
        .root()
        .join("sound-cache")
        .join(name(server_id, sound))
}

/// Waits until the fake server has seen `count` requests.
async fn requested(server: &SoundServer, count: usize) {
    for _ in 0..1_000 {
        if server.state().requests.len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the server saw {} requests", server.state().requests.len());
}

#[tokio::test]
async fn the_missing_files_of_a_list_are_fetched_once() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 4_800]));
    let bell = server.add("Bell", encode(&[-200; 960]));
    let api = server.api(server_id);
    let (list, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(list, [drum.clone(), bell.clone()]);
    assert_eq!(fetched.downloaded, [drum.id, bell.id]);
    assert!(fetched.failed.is_empty() && !fetched.stopped);
    let mut expected = vec![name(server_id, &drum), name(server_id, &bell)];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);
    assert_eq!(
        std::fs::read(path(&data_dir, server_id, &drum)).unwrap(),
        encode(&[100; 4_800])
    );
    assert_eq!(
        cache.samples(server_id, &bell).unwrap().unwrap(),
        vec![-200; 960]
    );

    let again = cache
        .fetch(&api, cache.list_turn(server_id).unwrap(), &list)
        .await
        .unwrap();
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
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    let list = vec![drum.clone()];
    let fetch = || cache.fetch(&api, cache.list_turn(server_id).unwrap(), &list);
    fetch().await.unwrap();
    let path = path(&data_dir, server_id, &drum);

    std::fs::write(&path, encode(&[101; 480])).unwrap();
    assert_eq!(cache.samples(server_id, &drum).unwrap(), None);
    assert!(!path.exists());
    let fetched = fetch().await.unwrap();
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
    let fetched = fetch().await.unwrap();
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
    let fetched = fetch().await.unwrap();
    assert_eq!(fetched.failed, [drum.id]);
    assert!(!path.exists());
}

/// A cached file that another program changed is found by the next fetch, which replaces it
/// without a read of its samples first.
#[tokio::test]
async fn a_fetch_replaces_a_cached_file_that_fails_its_checks() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    cache.refresh(&api, server_id).await.unwrap();
    let path = path(&data_dir, server_id, &drum);
    for damaged in [encode(&[101; 480]), b"junk".to_vec(), Vec::new()] {
        std::fs::write(&path, &damaged).unwrap();
        let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
        assert_eq!(fetched.downloaded, [drum.id]);
        assert_eq!(std::fs::read(&path).unwrap(), encode(&[100; 480]));
    }
    std::fs::write(&path, vec![0; LARGEST_FILE_BYTES + 1]).unwrap();
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.downloaded, [drum.id]);
    assert_eq!(std::fs::read(&path).unwrap(), encode(&[100; 480]));
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched, Fetched::default());
}

/// `samples` read a damaged file, and a fetch put a valid one in its place before `samples`
/// took the lock to delete it: the valid file stays.
#[test]
fn samples_never_delete_a_file_that_was_replaced_after_their_read() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server_id = booked(&data_dir, "one.example.test");
    let valid = encode(&[100; 480]);
    let sound = ServerSound {
        id: junto_protocol::ids::SoundId::generate(),
        name: "Drum".to_owned(),
        emoji: None,
        duration_ms: 10,
        size: valid.len() as u32,
        sha256: super::sha256(&valid),
    };
    let path = path(&data_dir, server_id, &sound);
    data_dir.files().subdirectory("sound-cache").unwrap();
    std::fs::write(&path, b"junk").unwrap();
    let (has_paused, resume) = crate::storage::pause_next_lock(data_dir.files());
    let reader = {
        let (cache, sound) = (cache.clone(), sound.clone());
        std::thread::spawn(move || cache.samples(server_id, &sound).unwrap())
    };
    has_paused.recv_timeout(Duration::from_secs(10)).unwrap();
    std::fs::write(&path, &valid).unwrap();
    resume.send(()).unwrap();
    assert_eq!(reader.join().unwrap(), None);
    assert_eq!(std::fs::read(&path).unwrap(), valid);
    assert_eq!(
        cache.samples(server_id, &sound).unwrap().unwrap(),
        [100; 480]
    );

    std::fs::write(&path, b"junk").unwrap();
    assert_eq!(cache.samples(server_id, &sound).unwrap(), None);
    assert!(!path.exists());
    std::fs::write(&path, vec![0; LARGEST_FILE_BYTES + 1]).unwrap();
    assert_eq!(cache.samples(server_id, &sound).unwrap(), None);
    assert!(!path.exists());
}

/// An answer larger than a sound can be is a failed download, as a wrong SHA-256 is: the
/// file is fetched once more.
#[tokio::test]
async fn an_answer_larger_than_a_sound_is_fetched_once_more() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    server.state().garbled.push(vec![0; LARGEST_FILE_BYTES + 1]);
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.downloaded, [drum.id]);
    assert_eq!(server.state().downloads.len(), 2);
    assert_eq!(
        std::fs::read(path(&data_dir, server_id, &drum)).unwrap(),
        encode(&[100; 480])
    );

    let bell = server.add("Bell", encode(&[7; 480]));
    server.state().garbled.extend([
        vec![0; LARGEST_FILE_BYTES + 1],
        vec![0; LARGEST_FILE_BYTES + 1],
    ]);
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.failed, [bell.id]);
    assert_eq!(server.state().downloads.len(), 4);
}

#[tokio::test]
async fn a_new_list_deletes_the_files_that_it_no_longer_names_of_its_server_only() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let (one, other) = (SoundServer::default(), SoundServer::default());
    let one_id = booked(&data_dir, "one.example.test");
    let other_id = booked(&data_dir, "other.example.test");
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
    assert!(
        cache
            .keep_only(cache.list_turn(one_id).unwrap(), &[])
            .unwrap()
    );
    let mut expected = vec!["notes.txt".to_owned(), name(other_id, &same)];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);
}

/// The server leaves the book while a file of it is downloaded: the fetch writes nothing.
#[tokio::test]
async fn a_server_removed_during_a_download_gets_no_file() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let book = ServerBook::new(data_dir.clone());
    let saved = book.add(entry("one.example.test", "Sounds")).unwrap();
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(saved.server_id);
    let permits = server.hold_answer("/file");
    let fetching = {
        let cache = cache.clone();
        tokio::spawn(async move { cache.refresh(&api, saved.server_id).await })
    };
    requested(&server, 2).await;
    book.remove(saved.key(), || Ok::<(), crate::book::BookError>(()))
        .unwrap();
    permits.add_permits(1);
    let (_, fetched) = fetching.await.unwrap().unwrap();
    assert!(fetched.stopped);
    assert!(fetched.downloaded.is_empty());
    assert!(!path(&data_dir, saved.server_id, &drum).exists());
    assert!(cached(&data_dir).is_empty());
}

/// A newer list drops a sound while an older fetch downloads it: the older fetch does not
/// write the file that the newer list no longer names.
#[tokio::test]
async fn a_fetch_of_an_older_list_does_not_write_what_a_newer_list_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    let permits = server.hold_answer("/file");
    let older = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, 2).await;
    server.remove(drum.id);
    let (list, newer) = cache.refresh(&api, server_id).await.unwrap();
    assert!(list.is_empty() && !newer.stopped);
    permits.add_permits(1);
    let (_, fetched) = older.await.unwrap().unwrap();
    assert!(fetched.stopped);
    assert!(!path(&data_dir, server_id, &drum).exists());
    assert!(cached(&data_dir).is_empty());
}

/// A list that was requested first and answered last is older: it deletes nothing.
#[tokio::test]
async fn an_older_list_that_arrives_after_a_newer_one_deletes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);
    let permits = server.hold_answer("/api/v1/server/sounds");
    let older = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, 1).await;
    let bell = server.add("Bell", encode(&[7; 480]));
    let (list, newer) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(list, [drum.clone(), bell.clone()]);
    assert_eq!(newer.downloaded, [drum.id, bell.id]);
    permits.add_permits(1);
    let (list, fetched) = older.await.unwrap().unwrap();
    assert_eq!(list, std::slice::from_ref(&drum));
    assert!(fetched.stopped);
    assert!(path(&data_dir, server_id, &drum).exists());
    assert!(path(&data_dir, server_id, &bell).exists());
}

/// An older list has passed its check and holds the lock before it deletes the files that it
/// no longer names. A newer turn, taken on another thread, waits until the older list has
/// deleted them: Horn, which neither list names, and Bell, which the newer list names again
/// and fetches again. The lock does not pass to the waiting thread, so the older fetch can take
/// it again for its last check before the newer turn: either value of its `stopped` is right.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_turn_waits_until_an_older_list_has_made_its_change() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let bell = server.add("Bell", encode(&[7; 480]));
    let horn = server.add("Horn", encode(&[-9; 480]));
    let api = server.api(server_id);
    cache.refresh(&api, server_id).await.unwrap();
    let bell_path = path(&data_dir, server_id, &bell);
    let horn_path = path(&data_dir, server_id, &horn);
    assert!(bell_path.exists() && horn_path.exists());

    server.remove(bell.id);
    server.remove(horn.id);
    let (has_paused, resume) = super::pause_after_next_check(&data_dir);
    let older = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    has_paused.recv_timeout(Duration::from_secs(10)).unwrap();
    server.add("Bell", encode(&[7; 480]));
    let (turns, turn) = std::sync::mpsc::channel();
    let newer = {
        let cache = cache.clone();
        std::thread::spawn(move || turns.send(cache.list_turn(server_id).unwrap()).unwrap())
    };
    assert!(
        turn.recv_timeout(Duration::from_millis(300)).is_err(),
        "a newer turn started while the older list held its check"
    );
    assert!(bell_path.exists() && horn_path.exists());
    resume.send(()).unwrap();
    let newer_turn = turn.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!horn_path.exists(), "the older list did not delete Horn");
    assert!(!bell_path.exists(), "the older list did not delete Bell");
    newer.join().unwrap();
    let (list, older_fetched) = older.await.unwrap().unwrap();
    assert_eq!(list, std::slice::from_ref(&drum));
    assert!(older_fetched.downloaded.is_empty() && older_fetched.failed.is_empty());
    assert!(!bell_path.exists());

    let list = api.server_sounds().await.unwrap();
    let newer_fetched = cache.fetch(&api, newer_turn, &list).await.unwrap();
    assert!(!newer_fetched.stopped);
    assert_eq!(newer_fetched.downloaded, [list[1].id]);
    assert!(bell_path.exists());
    assert!(path(&data_dir, server_id, &drum).exists());
    assert!(!horn_path.exists());
}

/// The server leaves the book and is added again while a list of the removed entry is
/// under way: the list of the removed entry writes and deletes nothing in the new entry.
#[tokio::test]
async fn a_list_of_a_removed_entry_changes_nothing_after_the_server_is_added_again() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let book = ServerBook::new(data_dir.clone());
    let saved = book.add(entry("one.example.test", "Sounds")).unwrap();
    let server_id = saved.server_id;
    let drum = server.add("Drum", encode(&[100; 480]));
    let api = server.api(server_id);

    let permits = server.hold_answer("/file");
    let fetching = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, 2).await;
    let removed = book
        .remove(saved.key(), || Ok::<(), crate::book::BookError>(()))
        .unwrap();
    let again = book.add(removed).unwrap();
    assert_ne!(again.generation, saved.generation);
    permits.add_permits(1);
    let (_, fetched) = fetching.await.unwrap().unwrap();
    assert!(fetched.stopped);
    assert!(fetched.downloaded.is_empty());
    assert!(cached(&data_dir).is_empty());

    let permits = server.hold_answer("/api/v1/server/sounds");
    let before = server.state().requests.len();
    let late = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, before + 1).await;
    let removed = book
        .remove(again.key(), || Ok::<(), crate::book::BookError>(()))
        .unwrap();
    book.add(removed).unwrap();
    let bell_bytes = encode(&[7; 480]);
    let bell = server.add("Bell", bell_bytes.clone());
    std::fs::write(path(&data_dir, server_id, &bell), &bell_bytes).unwrap();
    permits.add_permits(1);
    let (list, fetched) = late.await.unwrap().unwrap();
    assert_eq!(list, std::slice::from_ref(&drum));
    assert!(fetched.stopped);
    assert_eq!(cached(&data_dir), [name(server_id, &bell)]);
}

/// A newer turn starts while a download of an older list is held, and the download then
/// fails: the older fetch reports that it stopped, and asks the server nothing more, neither a
/// second attempt nor the next sound.
#[tokio::test]
async fn a_fetch_whose_download_fails_after_a_newer_turn_reports_that_it_stopped() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let drum = server.add("Drum", encode(&[100; 480]));
    let bell = server.add("Bell", encode(&[7; 480]));
    let api = server.api(server_id);

    server
        .state()
        .garbled
        .extend([b"junk".to_vec(), b"junk".to_vec()]);
    let permits = server.hold_answer("/file");
    let older = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, 2).await;
    cache.list_turn(server_id).unwrap();
    permits.add_permits(1);
    let (_, fetched) = older.await.unwrap().unwrap();
    assert_eq!(server.state().requests.len(), 2);
    assert!(fetched.stopped);
    assert!(fetched.downloaded.is_empty());
    assert!(!path(&data_dir, server_id, &drum).exists());
    assert!(!path(&data_dir, server_id, &bell).exists());
}

/// A newer turn starts while a download of an older list is held, and the download then finds
/// the sound gone: the older fetch reports that it stopped and does not ask for the next sound.
#[tokio::test]
async fn a_fetch_whose_sound_is_gone_after_a_newer_turn_reports_that_it_stopped() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server_id = booked(&data_dir, "one.example.test");
    let server = SoundServer::default();
    let gone = server.add("Gone", encode(&[5; 480]));
    let kept = server.add("Kept", encode(&[6; 480]));
    let api = server.api(server_id);
    let list_permits = server.hold_answer("/api/v1/server/sounds");
    let file_permits = server.hold_answer("/file");
    let older = {
        let (cache, api) = (cache.clone(), api.clone());
        tokio::spawn(async move { cache.refresh(&api, server_id).await })
    };
    requested(&server, 1).await;
    server.remove(gone.id);
    list_permits.add_permits(1);
    requested(&server, 2).await;
    cache.list_turn(server_id).unwrap();
    file_permits.add_permits(1);
    let (list, fetched) = older.await.unwrap().unwrap();
    assert_eq!(list, [gone.clone(), kept.clone()]);
    assert_eq!(server.state().requests.len(), 2);
    assert!(fetched.stopped);
    assert!(fetched.downloaded.is_empty());
    assert!(cached(&data_dir).is_empty());
}

/// A newer turn starts while a download of an older list is held, and the download then
/// fails with a server error or a cut connection: the older fetch reports that it stopped,
/// not the error, and asks the server nothing more. A fetch whose list may still change the
/// files fails that sound and fetches the others.
#[tokio::test]
async fn an_unavailable_download_after_a_newer_turn_reports_that_it_stopped() {
    for failure in [Failure::Status(503), Failure::Transport] {
        let directory = tempfile::tempdir().unwrap();
        let (data_dir, cache) = open(&directory);
        let server = SoundServer::default();
        let server_id = booked(&data_dir, "one.example.test");
        server.add("Drum", encode(&[100; 480]));
        server.add("Bell", encode(&[7; 480]));
        let api = server.api(server_id);
        server.state().failing.push(failure);
        let permits = server.hold_answer("/file");
        let older = {
            let (cache, api) = (cache.clone(), api.clone());
            tokio::spawn(async move { cache.refresh(&api, server_id).await })
        };
        requested(&server, 2).await;
        cache.list_turn(server_id).unwrap();
        permits.add_permits(1);
        let (_, fetched) = older.await.unwrap().unwrap();
        assert!(fetched.stopped, "{failure:?}");
        assert!(fetched.downloaded.is_empty() && fetched.failed.is_empty());
        assert_eq!(server.state().requests.len(), 2, "{failure:?}");
        assert!(cached(&data_dir).is_empty());

        server.state().failing.push(failure);
        let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
        assert!(!fetched.stopped, "{failure:?}");
        assert_eq!(fetched.failed.len(), 1, "{failure:?}");
        assert_eq!(fetched.downloaded.len(), 1, "{failure:?}");
        assert_eq!(server.state().requests.len(), 5, "{failure:?}");
    }
}

/// A cached file that cannot be read counts as a damaged one: the fetch downloads the sound
/// and replaces the file. A file that cannot be replaced either is failed, and the fetch goes
/// on with the sounds after it.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_cached_file_is_replaced_and_the_fetch_goes_on() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    let sounds = [
        server.add("Drum", encode(&[100; 480])),
        server.add("Bell", encode(&[7; 480])),
        server.add("Horn", encode(&[-9; 480])),
    ];
    let api = server.api(server_id);
    cache.refresh(&api, server_id).await.unwrap();
    let [drum, bell, horn] = sounds
        .each_ref()
        .map(|sound| path(&data_dir, server_id, sound));
    std::fs::set_permissions(&drum, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&drum).is_ok() {
        eprintln!("skipped: this user reads a file without read permission");
        return;
    }
    std::fs::remove_file(&bell).unwrap();
    std::fs::remove_file(&horn).unwrap();
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.downloaded, sounds.each_ref().map(|sound| sound.id));
    assert!(fetched.failed.is_empty() && !fetched.stopped);
    assert_eq!(std::fs::read(&drum).unwrap(), encode(&[100; 480]));
    assert!(bell.exists() && horn.exists());

    std::fs::remove_file(&drum).unwrap();
    std::fs::create_dir(&drum).unwrap();
    std::fs::write(drum.join("inside"), b"kept").unwrap();
    std::fs::remove_file(&horn).unwrap();
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.failed, [sounds[0].id]);
    assert_eq!(fetched.downloaded, [sounds[2].id]);
    assert!(!fetched.stopped);
    assert_eq!(std::fs::read(&horn).unwrap(), encode(&[-9; 480]));
}

/// Two tests that pause the lock of their own directories, run at the same time 50 times
/// in one process: each pause stops only its own directory.
#[test]
#[ignore]
fn the_pause_tests_run_together() {
    for _ in 0..50 {
        let one =
            std::thread::spawn(samples_never_delete_a_file_that_was_replaced_after_their_read);
        let other = std::thread::spawn(
            crate::storage::tests::a_try_waits_for_a_thread_that_is_taking_the_file,
        );
        one.join().unwrap();
        other.join().unwrap();
    }
}

/// A delete that fails does not stop the others; the first error is returned at the end.
#[test]
fn a_removal_deletes_every_file_it_can() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, _) = open(&directory);
    let server_id = ServerId::generate();
    let folder = data_dir.root().join("sound-cache");
    data_dir.files().subdirectory("sound-cache").unwrap();
    let names: Vec<String> = ['a', 'b', 'c', 'd']
        .iter()
        .map(|digit| format!("{server_id}.{}.wav", digit.to_string().repeat(64)))
        .collect();
    std::fs::create_dir(folder.join(&names[1])).unwrap();
    for name in [&names[0], &names[2], &names[3]] {
        std::fs::write(folder.join(name), b"cached").unwrap();
    }
    let _lock = data_dir.lock().unwrap();
    assert!(remove_files(&data_dir, Some(server_id)).is_err());
    assert_eq!(cached(&data_dir), [names[1].clone()]);
}

/// The data directory deletes, when it opens, the cached files of servers that are not in
/// the book: those of a removal that stopped before its files were deleted.
#[test]
fn the_files_of_a_server_that_is_not_in_the_book_are_deleted_at_the_start() {
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, _) = open(&directory);
    let saved = booked(&data_dir, "one.example.test");
    let gone = ServerId::generate();
    let folder = data_dir.root().join("sound-cache");
    data_dir.files().subdirectory("sound-cache").unwrap();
    let file = |server_id: ServerId| format!("{server_id}.{}.wav", "a".repeat(64));
    for name in [file(saved), file(gone), "notes.txt".to_owned()] {
        std::fs::write(folder.join(name), b"cached").unwrap();
    }
    drop(data_dir);
    let (data_dir, _) = open(&directory);
    let mut expected = vec![file(saved), "notes.txt".to_owned()];
    expected.sort();
    assert_eq!(cached(&data_dir), expected);

    let fresh = tempfile::tempdir().unwrap();
    let (data_dir, _) = open(&fresh);
    assert!(!data_dir.root().join("sound-cache").exists());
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

/// Step 7a fix 7: a file whose download answers a server fault, or whose connection is cut,
/// is failed, and the fetch goes on with the files after it; the list is returned.
#[tokio::test]
async fn a_failed_download_fails_its_sound_and_the_fetch_goes_on() {
    for failure in [
        Failure::Status(500),
        Failure::Status(503),
        Failure::Transport,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let (data_dir, cache) = open(&directory);
        let server = SoundServer::default();
        let server_id = booked(&data_dir, "one.example.test");
        let drum = server.add("Drum", encode(&[100; 480]));
        let bell = server.add("Bell", encode(&[7; 480]));
        let api = server.api(server_id);
        server.state().failing.push(failure);
        let (list, fetched) = cache.refresh(&api, server_id).await.unwrap();
        assert_eq!(list.len(), 2, "{failure:?}");
        assert_eq!(fetched.failed, vec![drum.id], "{failure:?}");
        assert_eq!(fetched.downloaded, vec![bell.id], "{failure:?}");
        assert!(!fetched.stopped, "{failure:?}");
        assert!(cache.samples(server_id, &bell).unwrap().is_some());
        assert!(cache.samples(server_id, &drum).unwrap().is_none());
    }
}

/// A refresh whose caller no longer allows its requests, such as after the permission of the
/// person ended, asks for no further file and reports that it stopped.
#[tokio::test]
async fn a_refresh_that_is_no_longer_allowed_asks_for_no_further_file() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let directory = tempfile::tempdir().unwrap();
    let (data_dir, cache) = open(&directory);
    let server = SoundServer::default();
    let server_id = booked(&data_dir, "one.example.test");
    for (name, sample) in [("Drum", 100), ("Bell", 7), ("Gong", 40)] {
        server.add(name, encode(&[sample; 480]));
    }
    let api = server.api(server_id);
    let permits = server.hold_answer("/file");
    let allowed = Arc::new(AtomicBool::new(true));
    let refresh = {
        let (cache, api, allowed) = (cache.clone(), api.clone(), allowed.clone());
        tokio::spawn(async move {
            let still = move || allowed.load(Ordering::SeqCst);
            cache.refresh_while(&api, server_id, &still).await
        })
    };
    requested(&server, 2).await;
    allowed.store(false, Ordering::SeqCst);
    permits.add_permits(1);
    let (list, fetched) = refresh.await.unwrap().unwrap();
    assert_eq!(list.len(), 3);
    assert!(fetched.stopped);
    assert_eq!(server.state().requests.len(), 2);

    let refused = cache
        .refresh_while(&api, server_id, &|| false)
        .await
        .unwrap();
    assert!(refused.1.stopped);
    assert_eq!(server.state().requests.len(), 2);
}
