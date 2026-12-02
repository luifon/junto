use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::frames::{MAX_FRAME, read_frame, write_frame};
use super::greeting::{Side, prove, proves};
use super::host::{ReachError, reach, run};
use super::install::{
    Installed, Placement, Registration, chrome_data, extension_installed, host_of, install,
    manifest, manifest_file, remove,
};
use super::link::{ANOTHER_HOST, BrowserLink, LINK_FILE, LinkEvent, LinkState, remove_file};
use super::messages::{
    EndReason, FromExtension, PROTOCOL_VERSION, PictureLimit, Refusal, ToExtension,
};
use super::{EXTENSION_IDS, HOST_PROGRAM};
use crate::paths::{DataDir, System};

const WAIT: Duration = Duration::from_secs(5);

fn directory() -> (tempfile::TempDir, DataDir) {
    let root = tempfile::tempdir().unwrap();
    let directory = DataDir::open(root.path().join("profile")).unwrap();
    (root, directory)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_frame_reads_back_and_a_frame_beyond_the_limit_is_refused() {
    let mut written = Vec::new();
    write_frame(&mut written, br#"{"kind":"hello","version":2}"#).unwrap();
    assert_eq!(&written[..4], &28u32.to_le_bytes());
    let mut reader = io::Cursor::new(written);
    assert_eq!(
        read_frame(&mut reader).unwrap().unwrap(),
        br#"{"kind":"hello","version":2}"#
    );
    assert!(read_frame(&mut reader).unwrap().is_none());

    let mut large = ((MAX_FRAME + 1) as u32).to_le_bytes().to_vec();
    large.extend([0; 8]);
    assert!(read_frame(&mut io::Cursor::new(large)).is_err());
    assert!(write_frame(&mut Vec::new(), &vec![b' '; MAX_FRAME + 1]).is_err());
    assert!(read_frame(&mut io::Cursor::new(vec![3, 0])).is_err());
}

#[test]
fn the_messages_have_the_forms_of_the_extension() {
    let choose = ToExtension::Choose {
        request: 4,
        frame_rate: 30,
        limit: Some(PictureLimit {
            width: 1920,
            height: 1080,
        }),
    };
    assert_eq!(
        serde_json::to_value(&choose).unwrap(),
        json!({ "kind": "choose", "request": 4, "frameRate": 30, "limit": { "width": 1920, "height": 1080 } })
    );
    assert_eq!(
        serde_json::to_value(ToExtension::ClientEnded).unwrap(),
        json!({ "kind": "client-ended" })
    );
    let refused: FromExtension = serde_json::from_value(
        json!({ "kind": "refused", "request": 4, "reason": "not-a-tab", "detail": "window" }),
    )
    .unwrap();
    assert_eq!(
        refused,
        FromExtension::Refused {
            request: 4,
            reason: Refusal::NotATab,
            detail: Some("window".into())
        }
    );
    let ended: FromExtension =
        serde_json::from_value(json!({ "kind": "ended", "share": "s", "reason": "source-ended" }))
            .unwrap();
    assert_eq!(
        ended,
        FromExtension::Ended {
            share: "s".into(),
            reason: EndReason::SourceEnded
        }
    );
    let offer: FromExtension = serde_json::from_value(
        json!({ "kind": "offer", "request": 1, "share": "s", "sdp": "v=0", "sound": false }),
    )
    .unwrap();
    assert!(matches!(offer, FromExtension::Offer { sound: false, .. }));
}

#[test]
fn a_proof_belongs_to_its_token_its_side_and_both_nonces() {
    let (host, client) = ([1; 32], [2; 32]);
    let proof = prove("token", Side::Client, &host, &client).unwrap();
    assert!(proves("token", Side::Client, &host, &client, &proof));
    assert!(!proves("other", Side::Client, &host, &client, &proof));
    assert!(!proves("token", Side::Host, &host, &client, &proof));
    assert!(!proves("token", Side::Client, &client, &host, &proof));
    assert!(!proves("token", Side::Client, &host, &[3; 32], &proof));
    let mut changed = proof;
    changed[31] ^= 1;
    assert!(!proves("token", Side::Client, &host, &client, &changed));
}

/// A stand-in of the host: the client side of `host::reach`.
struct TestHost {
    stream: std::net::TcpStream,
}

impl TestHost {
    fn reach(root: &Path) -> Result<Self, ReachError> {
        let stream = reach(root)?;
        stream.set_read_timeout(Some(WAIT)).unwrap();
        Ok(Self { stream })
    }
    fn send(&mut self, message: &FromExtension) {
        write_frame(&mut self.stream, &serde_json::to_vec(message).unwrap()).unwrap();
    }
    fn receive(&mut self) -> ToExtension {
        serde_json::from_slice(&read_frame(&mut self.stream).unwrap().unwrap()).unwrap()
    }
}

fn wait_for(
    state: &mut tokio::sync::watch::Receiver<LinkState>,
    runtime: &tokio::runtime::Runtime,
    wanted: LinkState,
) {
    runtime.block_on(async {
        tokio::time::timeout(WAIT, state.wait_for(|now| *now == wanted))
            .await
            .unwrap_or_else(|_| panic!("the link did not reach {wanted:?}"))
            .unwrap();
    });
}

#[test]
fn a_host_with_the_token_is_taken_and_the_messages_pass_both_ways() {
    let runtime = runtime();
    let (_root, directory) = directory();
    let link = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let mut state = link.state();
    let mut events = link.subscribe();
    assert_eq!(link.current(), LinkState::NoHost);
    assert!(matches!(
        link.send(ToExtension::Stop { share: "s".into() }),
        Err(super::link::LinkError::NotConnected)
    ));

    let mut host = TestHost::reach(directory.root()).unwrap();
    assert_eq!(
        host.receive(),
        ToExtension::Hello {
            version: PROTOCOL_VERSION
        }
    );
    wait_for(&mut state, &runtime, LinkState::Waiting);
    host.send(&FromExtension::Hello {
        version: PROTOCOL_VERSION,
    });
    wait_for(&mut state, &runtime, LinkState::Ready);

    let request = link.next_request();
    assert_ne!(request, link.next_request());
    link.send(ToExtension::Choose {
        request,
        frame_rate: 30,
        limit: None,
    })
    .unwrap();
    assert_eq!(
        host.receive(),
        ToExtension::Choose {
            request,
            frame_rate: 30,
            limit: None
        }
    );
    let refused = FromExtension::Refused {
        request,
        reason: Refusal::Cancelled,
        detail: None,
    };
    host.send(&refused);
    runtime.block_on(async {
        loop {
            match tokio::time::timeout(WAIT, events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                LinkEvent::Message(FromExtension::Hello { .. }) => {}
                LinkEvent::Message(message) => {
                    assert_eq!(message, refused);
                    break;
                }
                LinkEvent::Lost => panic!("the host was lost"),
            }
        }
    });

    drop(host);
    wait_for(&mut state, &runtime, LinkState::NoHost);
    runtime.block_on(async {
        assert_eq!(
            tokio::time::timeout(WAIT, events.recv())
                .await
                .unwrap()
                .unwrap(),
            LinkEvent::Lost
        );
    });
}

#[test]
fn a_second_host_is_refused_with_its_reason_and_a_wrong_proof_is_closed() {
    let runtime = runtime();
    let (_root, directory) = directory();
    let link = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let mut state = link.state();
    let mut first = TestHost::reach(directory.root()).unwrap();
    first.receive();
    wait_for(&mut state, &runtime, LinkState::Waiting);
    match TestHost::reach(directory.root()) {
        Err(ReachError::Refused(reason)) => assert_eq!(reason, ANOTHER_HOST),
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("a second host was taken"),
    }
    first.send(&FromExtension::Hello { version: 1 });
    wait_for(&mut state, &runtime, LinkState::OtherVersion(1));

    // A host that does not know the token is not taken.
    let mut buffer = [0u8; 256];
    let count = directory
        .files()
        .read_private(LINK_FILE, &mut buffer)
        .unwrap()
        .unwrap();
    let endpoint: serde_json::Value = serde_json::from_slice(&buffer[..count]).unwrap();
    let port = endpoint["port"].as_u64().unwrap() as u16;
    let proof = "A".repeat(43);
    for (answer, sees) in [
        (json!({ "kind": "proof", "proof": proof }), 1),
        (json!({ "kind": "host", "nonce": proof }), 1),
        (json!({ "kind": "proof", "proof": "A" }), 1),
    ] {
        let mut stranger = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stranger.set_read_timeout(Some(WAIT)).unwrap();
        stranger
            .write_all(&frame(&json!({ "kind": "host", "nonce": proof })))
            .unwrap();
        let mut answers = 0;
        stranger.write_all(&frame(&answer)).unwrap();
        while let Ok(Some(told)) = read_frame(&mut stranger) {
            let told: serde_json::Value = serde_json::from_slice(&told).unwrap();
            assert_eq!(told["kind"], "client", "{told}");
            answers += 1;
        }
        assert_eq!(answers, sees);
    }
    assert_eq!(link.current(), LinkState::OtherVersion(1));
}

#[test]
fn the_link_file_is_private_and_goes_with_the_link() {
    let runtime = runtime();
    let (_root, directory) = directory();
    let path = directory.root().join(LINK_FILE);
    let link = BrowserLink::start(&directory, runtime.handle()).unwrap();
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // A later client of the directory replaces the file; the earlier one leaves it.
    let later = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let kept = std::fs::read(&path).unwrap();
    drop(link);
    remove_file(&directory, b"the file of the earlier link");
    assert_eq!(std::fs::read(&path).unwrap(), kept);
    drop(later);
    wait_for_removal(&path);
    assert!(matches!(
        TestHost::reach(directory.root()),
        Err(ReachError::NoClient)
    ));
}

fn wait_for_removal(path: &Path) {
    let until = std::time::Instant::now() + WAIT;
    while path.exists() {
        assert!(
            std::time::Instant::now() < until,
            "the link file is still there"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_dropped_link_does_not_wait_for_the_lock_of_the_data_directory() {
    let runtime = runtime();
    let (_root, directory) = directory();
    let path = directory.root().join(LINK_FILE);
    let link = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let held = directory.lock().unwrap();
    let (dropped, ended) = mpsc::channel();
    let dropping = std::thread::spawn(move || {
        drop(link);
        let _ = dropped.send(());
    });
    assert!(
        ended.recv_timeout(WAIT).is_ok(),
        "the drop of the link waits for the lock"
    );
    assert!(path.is_file());
    drop(held);
    dropping.join().unwrap();
    wait_for_removal(&path);
}

/// The standard input of the host in a test: frames that the test sends, and its end.
struct Input(mpsc::Receiver<Vec<u8>>, Vec<u8>);

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(bytes) => self.1 = bytes,
                Err(_) => return Ok(0),
            }
        }
        let count = buffer.len().min(self.1.len());
        buffer[..count].copy_from_slice(&self.1[..count]);
        self.1.drain(..count);
        Ok(count)
    }
}

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Output {
    /// The messages written so far.
    fn messages(&self) -> Vec<serde_json::Value> {
        let bytes = self.0.lock().unwrap().clone();
        let mut reader = io::Cursor::new(bytes);
        let mut messages = Vec::new();
        while let Ok(Some(frame)) = read_frame(&mut reader) {
            messages.push(serde_json::from_slice(&frame).unwrap());
        }
        messages
    }
    fn wait_for(&self, wanted: &serde_json::Value) {
        let until = std::time::Instant::now() + WAIT;
        while !self.messages().contains(wanted) {
            assert!(
                std::time::Instant::now() < until,
                "the host did not write {wanted}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn frame(message: &serde_json::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &serde_json::to_vec(message).unwrap()).unwrap();
    bytes
}

#[test]
fn the_host_relays_both_ways_waits_for_a_client_and_tells_the_extension_when_it_goes() {
    let runtime = runtime();
    let (_root, directory) = directory();
    let (send, input) = mpsc::channel();
    let output = Output::default();
    let root = directory.root().to_owned();
    let written = output.clone();
    let host = std::thread::spawn(move || {
        run(
            Input(input, Vec::new()),
            written,
            root,
            Duration::from_millis(50),
            None,
        )
    });
    // No client yet: a message of the extension has nobody to go to.
    send.send(frame(&json!({ "kind": "hello", "version": 2 })))
        .unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert!(output.messages().is_empty());

    let link = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let mut state = link.state();
    output.wait_for(&json!({ "kind": "hello", "version": 2 }));
    send.send(frame(&json!({ "kind": "hello", "version": 2 })))
        .unwrap();
    wait_for(&mut state, &runtime, LinkState::Ready);
    link.send(ToExtension::Stop { share: "s".into() }).unwrap();
    output.wait_for(&json!({ "kind": "stop", "share": "s" }));

    drop(link);
    output.wait_for(&json!({ "kind": "client-ended" }));

    let again = BrowserLink::start(&directory, runtime.handle()).unwrap();
    let mut state = again.state();
    wait_for(&mut state, &runtime, LinkState::Waiting);
    drop(send);
    host.join().unwrap().unwrap();
    wait_for(&mut state, &runtime, LinkState::NoHost);
}

/// What a listener on the port of a link file that a client left behind does.
#[derive(Clone, Copy, Debug)]
enum Impostor {
    /// It accepts the host without a proof.
    Accepts,
    /// It sends a proof that it invents.
    InventsProof,
    /// It sends what the host sent back to it.
    Reflects,
    /// It sends a message of which it never sends the end.
    Trickles,
}

/// Runs the host against a listener that has the port of the link file but not its token.
/// Returns everything that the listener received and everything that Chrome received.
fn run_against(impostor: Impostor) -> (Vec<u8>, Vec<serde_json::Value>, String) {
    let (_root, directory) = directory();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let token = "5e".repeat(32);
    {
        let _writing = directory.lock().unwrap();
        let left = json!({ "port": listener.local_addr().unwrap().port(), "token": token });
        directory
            .files()
            .write(LINK_FILE, &serde_json::to_vec(&left).unwrap())
            .unwrap();
    }
    let (send, input) = mpsc::channel();
    let output = Output::default();
    let (root, written) = (directory.root().to_owned(), output.clone());
    send.send(frame(
        &json!({ "kind": "offer", "request": 1, "share": "s", "sdp": "v=0", "sound": true }),
    ))
    .unwrap();
    let host = std::thread::spawn(move || {
        run(
            Input(input, Vec::new()),
            written,
            root,
            Duration::from_secs(60),
            None,
        )
    });
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut received = read_frame(&mut stream).unwrap().unwrap();
    let choose = json!({ "kind": "choose", "request": 1, "frameRate": 30, "limit": null });
    let answers = match impostor {
        Impostor::Accepts => vec![frame(&json!({ "kind": "accepted" })), frame(&choose)],
        Impostor::InventsProof => vec![
            frame(&json!({ "kind": "client", "nonce": "A".repeat(43), "proof": "A".repeat(43) })),
            frame(&json!({ "kind": "accepted" })),
            frame(&choose),
        ],
        Impostor::Reflects => {
            let greeting: serde_json::Value = serde_json::from_slice(&received).unwrap();
            vec![
                frame(
                    &json!({ "kind": "client", "nonce": greeting["nonce"], "proof": greeting["nonce"] }),
                ),
                frame(&json!({ "kind": "accepted" })),
                frame(&choose),
            ]
        }
        Impostor::Trickles => Vec::new(),
    };
    for answer in answers {
        // The host may have closed the connection already.
        let _ = stream.write_all(&answer);
    }
    if matches!(impostor, Impostor::Trickles) {
        let until = std::time::Instant::now() + WAIT;
        let _ = stream.write_all(&200u32.to_le_bytes());
        while stream.write_all(b" ").is_ok() {
            assert!(
                std::time::Instant::now() < until,
                "the host kept a listener that did not prove the token"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
    received.extend(rest);
    drop(send);
    drop(stream);
    host.join().unwrap().unwrap();
    (received, output.messages(), token)
}

#[test]
fn a_listener_on_the_port_of_a_client_that_crashed_gets_neither_the_token_nor_a_message() {
    for impostor in [
        Impostor::Accepts,
        Impostor::InventsProof,
        Impostor::Reflects,
        Impostor::Trickles,
    ] {
        let (received, to_chrome, token) = run_against(impostor);
        let received = String::from_utf8_lossy(&received).into_owned();
        assert!(!received.contains(&token), "{impostor:?}: {received}");
        assert!(!received.contains("offer"), "{impostor:?}: {received}");
        assert!(to_chrome.is_empty(), "{impostor:?}: {to_chrome:?}");
    }
}

#[test]
fn the_host_ends_at_the_mark_of_the_removal_with_and_without_a_client() {
    let runtime = runtime();
    for with_client in [false, true] {
        let (root, directory) = directory();
        let mark = root.path().join(super::STOP_MARK);
        let (send, input) = mpsc::channel();
        let (data, output, stop) = (directory.root().to_owned(), Output::default(), mark.clone());
        let host = std::thread::spawn(move || {
            run(
                Input(input, Vec::new()),
                output,
                data,
                Duration::from_millis(50),
                Some(stop),
            )
        });
        let link = with_client.then(|| BrowserLink::start(&directory, runtime.handle()).unwrap());
        let mut state = link.as_ref().map(BrowserLink::state);
        if let Some(state) = &mut state {
            wait_for(state, &runtime, LinkState::Waiting);
        }
        assert!(!host.is_finished());
        std::fs::write(&mark, b"").unwrap();
        let until = std::time::Instant::now() + WAIT;
        while !host.is_finished() {
            assert!(
                std::time::Instant::now() < until,
                "the host did not end, with a client: {with_client}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        host.join().unwrap().unwrap();
        if let Some(state) = &mut state {
            wait_for(state, &runtime, LinkState::NoHost);
        }
        drop(send);
    }
}

fn placement(root: &Path, system: System) -> Placement {
    let data_dir = root.join("junto");
    let host = root.join("install").join(HOST_PROGRAM);
    std::fs::create_dir_all(host.parent().unwrap()).unwrap();
    std::fs::write(&host, b"host").unwrap();
    Placement {
        system,
        data_dir: data_dir.clone(),
        normal_data_dir: Some(data_dir),
        chrome_data: Some(root.join("chrome")),
        host,
    }
}

#[derive(Default)]
struct FakeRegistration(Mutex<Option<String>>);

impl Registration for FakeRegistration {
    fn registered(&self) -> io::Result<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn register(&self, manifest: &Path) -> io::Result<()> {
        *self.0.lock().unwrap() = Some(manifest.to_string_lossy().into_owned());
        Ok(())
    }
    fn unregister(&self) -> io::Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

#[test]
fn the_manifest_names_the_host_and_the_extension() {
    let text = manifest(Path::new("/opt/junto/junto-browser-host"));
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["name"], "junto.browser");
    assert_eq!(value["type"], "stdio");
    assert_eq!(value["path"], "/opt/junto/junto-browser-host");
    assert_eq!(
        value["allowed_origins"],
        json!(
            EXTENSION_IDS
                .iter()
                .map(|id| format!("chrome-extension://{id}/"))
                .collect::<Vec<_>>()
        )
    );
}

#[test]
fn the_manifest_is_written_once_and_again_when_the_installation_moves() {
    for system in [System::Linux, System::MacOs, System::Windows] {
        let root = tempfile::tempdir().unwrap();
        let mut placement = placement(root.path(), system);
        let registration = FakeRegistration::default();
        assert_eq!(
            install(&placement, &registration).unwrap(),
            Installed::NoChrome
        );
        std::fs::create_dir_all(placement.chrome_data.as_ref().unwrap()).unwrap();
        let Installed::Written(file) = install(&placement, &registration).unwrap() else {
            panic!("the manifest was not written on {system:?}");
        };
        assert_eq!(
            file,
            manifest_file(
                system,
                placement.chrome_data.as_ref().unwrap(),
                &placement.data_dir
            )
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            manifest(&placement.host)
        );
        assert_eq!(
            install(&placement, &registration).unwrap(),
            Installed::Unchanged(file.clone()),
            "{system:?}"
        );

        let moved = root.path().join("moved").join(HOST_PROGRAM);
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::write(&moved, b"host").unwrap();
        placement.host = moved.clone();
        assert_eq!(
            install(&placement, &registration).unwrap(),
            Installed::Written(file.clone())
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), manifest(&moved));
        assert_eq!(
            install(&placement, &registration).unwrap(),
            Installed::Unchanged(file.clone()),
            "{system:?}"
        );

        placement.host = root.path().join("missing").join(HOST_PROGRAM);
        assert_eq!(
            install(&placement, &registration).unwrap(),
            Installed::NoHost
        );
    }
}

#[test]
fn a_profile_of_junto_data_dir_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut placement = placement(root.path(), System::current());
    std::fs::create_dir_all(placement.chrome_data.as_ref().unwrap()).unwrap();
    placement.data_dir = root.path().join("chosen-profile");
    let registration = FakeRegistration::default();
    assert_eq!(
        install(&placement, &registration).unwrap(),
        Installed::OtherProfile
    );
    placement.normal_data_dir = None;
    assert_eq!(
        install(&placement, &registration).unwrap(),
        Installed::OtherProfile
    );
    assert!(registration.registered().unwrap().is_none());
    let mut written = Vec::new();
    for entry in walk(root.path()) {
        written.push(entry);
    }
    assert!(
        written
            .iter()
            .all(|path| !path.ends_with(super::install::MANIFEST_FILE)),
        "{written:?}"
    );
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found
}

#[test]
fn a_start_of_the_client_removes_the_mark_of_a_removal_that_did_not_end() {
    let root = tempfile::tempdir().unwrap();
    let placement = placement(root.path(), System::Windows);
    std::fs::create_dir_all(placement.chrome_data.as_ref().unwrap()).unwrap();
    let mark = placement.host.with_file_name(super::STOP_MARK);
    std::fs::write(&mark, b"").unwrap();
    install(&placement, &FakeRegistration::default()).unwrap();
    assert!(!mark.exists());
    install(&placement, &FakeRegistration::default()).unwrap();
}

#[test]
fn on_windows_the_registry_value_names_the_manifest_in_the_data_directory() {
    let root = tempfile::tempdir().unwrap();
    let placement = placement(root.path(), System::Windows);
    std::fs::create_dir_all(placement.chrome_data.as_ref().unwrap()).unwrap();
    let registration = FakeRegistration::default();
    let file = placement.data_dir.join(super::install::MANIFEST_FILE);
    assert_eq!(
        install(&placement, &registration).unwrap(),
        Installed::Written(file.clone())
    );
    assert_eq!(
        registration.registered().unwrap().as_deref(),
        Some(file.to_string_lossy().as_ref())
    );
    assert_eq!(
        install(&placement, &registration).unwrap(),
        Installed::Unchanged(file.clone())
    );
    // A registry value that names another file is written again.
    *registration.0.lock().unwrap() = Some("C:\\elsewhere\\junto.browser.json".into());
    assert_eq!(
        install(&placement, &registration).unwrap(),
        Installed::Written(file.clone())
    );
    remove(&file, &registration).unwrap();
    assert!(!file.exists());
    assert!(registration.registered().unwrap().is_none());
    remove(&file, &registration).unwrap();
}

#[test]
fn the_data_folder_of_chrome_on_each_system() {
    let variable = |name: &str| match name {
        "HOME" => Some("/home/example".into()),
        "LOCALAPPDATA" => Some(r"C:\Users\example\AppData\Local".into()),
        _ => None,
    };
    assert_eq!(
        chrome_data(System::Linux, variable),
        Some(PathBuf::from("/home/example/.config/google-chrome"))
    );
    assert_eq!(
        chrome_data(System::Linux, |name| (name == "XDG_CONFIG_HOME")
            .then(|| "/home/example/settings".into())),
        Some(PathBuf::from("/home/example/settings/google-chrome"))
    );
    assert_eq!(
        chrome_data(System::MacOs, variable),
        Some(PathBuf::from(
            "/home/example/Library/Application Support/Google/Chrome"
        ))
    );
    assert!(
        chrome_data(System::Windows, variable)
            .unwrap()
            .ends_with(Path::new("Google").join("Chrome").join("User Data"))
    );
    assert_eq!(chrome_data(System::Linux, |_| None), None);
}

#[test]
fn the_extension_is_installed_when_a_profile_holds_its_folder() {
    let root = tempfile::tempdir().unwrap();
    assert!(!extension_installed(&root.path().join("missing")));
    std::fs::create_dir_all(root.path().join("Default").join("Extensions").join("abc")).unwrap();
    std::fs::create_dir_all(
        root.path()
            .join("Other")
            .join("Extensions")
            .join(EXTENSION_IDS[0]),
    )
    .unwrap();
    assert!(!extension_installed(root.path()));
    std::fs::create_dir_all(
        root.path()
            .join("Profile 2")
            .join("Extensions")
            .join(EXTENSION_IDS[0]),
    )
    .unwrap();
    assert!(extension_installed(root.path()));
}

#[test]
fn an_appimage_copies_its_host_into_the_data_directory() {
    let root = tempfile::tempdir().unwrap();
    let program = root.path().join("mount").join("junto");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(program.with_file_name(HOST_PROGRAM), b"host one").unwrap();
    let data = root.path().join("data");
    assert_eq!(
        host_of(&program, false, &data).unwrap(),
        program.with_file_name(HOST_PROGRAM)
    );
    let copy = host_of(&program, true, &data).unwrap();
    assert_eq!(
        copy,
        data.join(super::install::HOST_FOLDER).join(HOST_PROGRAM)
    );
    assert_eq!(std::fs::read(&copy).unwrap(), b"host one");
    std::fs::write(program.with_file_name(HOST_PROGRAM), b"host two").unwrap();
    assert_eq!(
        std::fs::read(host_of(&program, true, &data).unwrap()).unwrap(),
        b"host two"
    );
}
