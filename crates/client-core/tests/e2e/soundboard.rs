//! The cache of the sounds of a server against the real server (ADR 0524): the client adds
//! two sounds through its API calls, fetches them into `sound-cache/`, replaces a cached file
//! that another program changed, follows a removal on the server, and deletes the files of a
//! server that leaves the book.

use junto_client_core::protocol::soundboard::encode;
use junto_client_core::sound_cache::SoundCache;
use sha2::{Digest, Sha256};

use crate::support::{Device, TestServer, claim};

fn tone(samples: usize, step: f64) -> Vec<u8> {
    let values: Vec<i16> = (0..samples)
        .map(|index| ((index as f64 * step).sin() * 4_000.0) as i16)
        .collect();
    encode(&values)
}

fn cached(device: &Device) -> Vec<(String, String)> {
    let directory = device.client.data_dir().root().join("sound-cache");
    let mut files: Vec<(String, String)> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let digest: String = Sha256::digest(std::fs::read(entry.path()).unwrap())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            (entry.file_name().to_string_lossy().into_owned(), digest)
        })
        .collect();
    files.sort();
    files
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cache_fetches_the_sounds_of_a_server_and_follows_their_removal() {
    let server = TestServer::start("Sounds").await;
    let device = Device::new();
    let owner = device.add(&server.address()).await;
    owner.dispatch(claim(&server, "Ada")).await.unwrap();
    let (api, server_id) = (owner.api(), owner.id());
    let drum = api
        .add_server_sound(tone(4_800, 0.05), "Drum", Some("🥁"))
        .await
        .unwrap();
    let bell = api
        .add_server_sound(tone(48_000, 0.07), "Bell", None)
        .await
        .unwrap();
    let cache = SoundCache::new(device.client.data_dir().clone());

    let (list, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(list, [drum.clone(), bell.clone()]);
    assert_eq!(fetched.downloaded, [drum.id, bell.id]);
    let mut expected = vec![
        (
            format!("{server_id}.{}.wav", drum.sha256),
            drum.sha256.clone(),
        ),
        (
            format!("{server_id}.{}.wav", bell.sha256),
            bell.sha256.clone(),
        ),
    ];
    expected.sort();
    let files = cached(&device);
    eprintln!("after the first list: {files:?}");
    assert_eq!(files, expected);
    assert_eq!(
        cache.samples(server_id, &bell).unwrap().unwrap().len(),
        48_000
    );

    let bell_file = device
        .client
        .data_dir()
        .root()
        .join("sound-cache")
        .join(format!("{server_id}.{}.wav", bell.sha256));
    std::fs::write(&bell_file, tone(48_000, 0.08)).unwrap();
    let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(fetched.downloaded, [bell.id]);
    let files = cached(&device);
    eprintln!("after the cached Bell was overwritten and the list read again: {files:?}");
    assert_eq!(files, expected);
    assert_eq!(
        cache.samples(server_id, &bell).unwrap().unwrap().len(),
        48_000
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bell_file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&bell_file).is_err() {
            let (_, fetched) = cache.refresh(&api, server_id).await.unwrap();
            assert_eq!(fetched.downloaded, [bell.id]);
            assert!(fetched.failed.is_empty() && !fetched.stopped);
            let files = cached(&device);
            eprintln!(
                "after the cached Bell lost its read permission and the list was read again: {files:?}"
            );
            assert_eq!(files, expected);
        } else {
            eprintln!("this user reads a file without read permission; the step is skipped");
            std::fs::set_permissions(&bell_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    api.remove_server_sound(drum.id).await.unwrap();
    let (list, fetched) = cache.refresh(&api, server_id).await.unwrap();
    assert_eq!(list, std::slice::from_ref(&bell));
    assert!(fetched.downloaded.is_empty() && fetched.failed.is_empty());
    let files = cached(&device);
    eprintln!("after the removal of Drum: {files:?}");
    assert_eq!(
        files,
        [(
            format!("{server_id}.{}.wav", bell.sha256),
            bell.sha256.clone()
        )]
    );

    device.client.remove_server(server_id).unwrap();
    let files = cached(&device);
    eprintln!("after the server left the book: {files:?}");
    assert!(files.is_empty());
}
