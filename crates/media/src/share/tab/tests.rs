//! The share of a tab against a stand-in of the extension: the host side of the link of the
//! client, and a WebRTC sender of a picture and a tone in this process (ADR 0737).
//!
//! The connections open sockets on the network interfaces; on Windows the first such socket
//! of a new program opens a prompt of the firewall that stays on the desktop (ADR 0915), so
//! the tests that connect do not run there.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use junto_client_core::browser::link::{BrowserLink, LinkState};
use junto_client_core::browser::messages::{
    EndReason, FromExtension, PictureLimit, Refusal, ToExtension,
};
use junto_client_core::paths::DataDir;
use tokio::sync::mpsc;

use super::stand_in::{Extension, Tab};
use super::*;
use crate::share::{NoCapture, ShareQuality, SoundChoice};

const WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Recorder {
    pictures: AtomicUsize,
    sounds: AtomicUsize,
    ended: Mutex<Option<CaptureError>>,
}

impl CaptureSink for Recorder {
    fn picture(&self, _buffer: Arc<dyn VideoBuffer>) {
        self.pictures.fetch_add(1, Ordering::Relaxed);
    }
    fn sound(&self, samples: &[f32], format: Format) {
        assert_eq!(format.channels, 2);
        if samples.iter().any(|sample| sample.abs() > 0.01) {
            self.sounds.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn ended(&self, error: CaptureError) {
        *self.ended.lock().unwrap() = Some(error);
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} did not happen"));
}

/// Connects the stand-in of the extension and waits until the client states it ready.
async fn connect(link: &BrowserLink, directory: &DataDir) -> Extension {
    let extension = Extension::connect(directory.root()).await.unwrap();
    let mut state = link.state();
    tokio::time::timeout(WAIT, state.wait_for(|now| *now == LinkState::Ready))
        .await
        .unwrap()
        .unwrap();
    extension
}

/// The next choice of the client, which asks for the share quality of the default.
async fn choose(extension: &mut Extension) -> u64 {
    let choice = extension.choose().await.unwrap();
    assert_eq!(choice.frame_rate, 30);
    assert_eq!(
        choice.limit,
        Some(PictureLimit {
            width: 1920,
            height: 1080
        })
    );
    choice.request
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn tab_request() -> CaptureRequest {
    CaptureRequest {
        picture: PictureSource::Tab,
        sound: SoundChoice::Tab,
        quality: ShareQuality::default(),
        dialog_parent: None,
    }
}

fn directory() -> (tempfile::TempDir, DataDir) {
    let root = tempfile::tempdir().unwrap();
    let directory = DataDir::open(root.path().join("profile")).unwrap();
    (root, directory)
}

#[test]
fn the_largest_picture_follows_the_share_quality() {
    assert_eq!(
        limit_of(Resolution::P720),
        Some(PictureLimit {
            width: 1280,
            height: 720
        })
    );
    assert_eq!(limit_of(Resolution::Source), None);
    assert_eq!(refusal(Refusal::NotATab, None), CaptureError::NotATab);
    assert_eq!(refusal(Refusal::Cancelled, None), CaptureError::Cancelled);
    assert!(matches!(
        refusal(Refusal::CaptureFailed, Some("no tab".into())),
        CaptureError::Failed(reason) if reason == "no tab"
    ));
}

#[test]
#[cfg_attr(windows, ignore = "opens sockets on the network interfaces (ADR 0915)")]
fn a_chosen_tab_arrives_with_its_pictures_and_sound_and_its_drop_stops_it_in_chrome() {
    let runtime = runtime();
    let (_root, directory) = directory();
    runtime.block_on(async {
        let link = BrowserLink::start(&directory, &tokio::runtime::Handle::current()).unwrap();
        let capture = WithTabs::new(Arc::new(NoCapture), Some(link.clone()));
        let mut extension = connect(&link, &directory).await;
        let recorder = Arc::new(Recorder::default());
        let starting = tokio::spawn(capture.start(tab_request(), recorder.clone()));
        let request = choose(&mut extension).await;
        let (mut tab, sdp) = Tab::offer(Some(1_000.0)).await.unwrap();
        extension
            .send(&FromExtension::Offer {
                request,
                share: "share-1".into(),
                sdp,
                sound: true,
            })
            .await
            .unwrap();
        let exchanging = async {
            let stopped = tab.exchange(&mut extension, "share-1").await.unwrap();
            (stopped, tab, extension)
        };
        let started = async {
            let stream = starting.await.unwrap().unwrap();
            assert_eq!((stream.width, stream.height), (640, 360));
            assert!(stream.has_sound);
            eventually("the pictures", || {
                recorder.pictures.load(Ordering::Relaxed) > 10
            })
            .await;
            eventually("the sound", || recorder.sounds.load(Ordering::Relaxed) > 10).await;
            drop(stream);
        };
        let ((stopped, _tab, _extension), ()) = tokio::join!(exchanging, started);
        assert_eq!(
            stopped,
            ToExtension::Stop {
                share: "share-1".into()
            }
        );
        assert!(recorder.ended.lock().unwrap().is_none());
    });
}

#[test]
#[cfg_attr(windows, ignore = "opens sockets on the network interfaces (ADR 0915)")]
fn a_tab_without_its_sound_is_a_share_without_sound_that_ends_with_its_tab() {
    let runtime = runtime();
    let (_root, directory) = directory();
    runtime.block_on(async {
        let link = BrowserLink::start(&directory, &tokio::runtime::Handle::current()).unwrap();
        let capture = WithTabs::new(Arc::new(NoCapture), Some(link.clone()));
        let mut extension = connect(&link, &directory).await;
        let recorder = Arc::new(Recorder::default());
        let starting = tokio::spawn(capture.start(tab_request(), recorder.clone()));
        let request = choose(&mut extension).await;
        let (mut tab, sdp) = Tab::offer(None).await.unwrap();
        extension
            .send(&FromExtension::Offer {
                request,
                share: "share-2".into(),
                sdp,
                sound: false,
            })
            .await
            .unwrap();
        let (sender, mut ended) = mpsc::unbounded_channel::<()>();
        let exchanging = async {
            tokio::select! {
                other = tab.exchange(&mut extension, "share-2") => panic!("unexpected {other:?}"),
                _ = ended.recv() => {}
            }
            extension
                .send(&FromExtension::Ended {
                    share: "share-2".into(),
                    reason: EndReason::SourceEnded,
                })
                .await
                .unwrap();
            (tab, extension)
        };
        let started = async {
            let stream = starting.await.unwrap().unwrap();
            assert!(!stream.has_sound);
            eventually("the pictures", || {
                recorder.pictures.load(Ordering::Relaxed) > 3
            })
            .await;
            sender.send(()).unwrap();
            eventually("the end", || recorder.ended.lock().unwrap().is_some()).await;
            stream
        };
        let (_held, _stream) = tokio::join!(exchanging, started);
        assert_eq!(
            *recorder.ended.lock().unwrap(),
            Some(CaptureError::SourceGone)
        );
        assert_eq!(recorder.sounds.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn a_refusal_of_the_extension_and_a_missing_extension_end_the_start() {
    let runtime = runtime();
    let (_root, directory) = directory();
    runtime.block_on(async {
        let link = BrowserLink::start(&directory, &tokio::runtime::Handle::current()).unwrap();
        let without = WithTabs::new(Arc::new(NoCapture), None);
        assert_eq!(
            without
                .start(tab_request(), Arc::new(Recorder::default()))
                .await
                .err(),
            Some(CaptureError::BrowserUnavailable)
        );
        let capture = WithTabs::new(Arc::new(NoCapture), Some(link.clone()));
        assert_eq!(
            capture
                .start(tab_request(), Arc::new(Recorder::default()))
                .await
                .err(),
            Some(CaptureError::BrowserUnavailable)
        );
        let mut extension = connect(&link, &directory).await;
        for (reason, error) in [
            (Refusal::NotATab, CaptureError::NotATab),
            (Refusal::Cancelled, CaptureError::Cancelled),
        ] {
            let starting =
                tokio::spawn(capture.start(tab_request(), Arc::new(Recorder::default())));
            let request = choose(&mut extension).await;
            extension
                .send(&FromExtension::Refused {
                    request,
                    reason,
                    detail: None,
                })
                .await
                .unwrap();
            assert_eq!(starting.await.unwrap().err(), Some(error));
        }
        // The host goes while the picker is open.
        let starting = tokio::spawn(capture.start(tab_request(), Arc::new(Recorder::default())));
        choose(&mut extension).await;
        drop(extension);
        assert_eq!(
            starting.await.unwrap().err(),
            Some(CaptureError::BrowserUnavailable)
        );
    });
}

/// A system that states all system sound without its sources, as macOS does before the
/// permission is given.
#[derive(Default)]
struct SoundWithoutSources {
    sources_read: AtomicUsize,
}

impl ScreenCapture for SoundWithoutSources {
    fn access(&self) -> ScreenAccess {
        ScreenAccess::NotAllowed
    }
    fn request_access(&self) {}
    fn open_settings(&self) {}
    fn sources(&self) -> Pending<Result<ShareSources, CaptureError>> {
        self.sources_read.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Err(CaptureError::NotAllowed) })
    }
    fn system_sound(&self) -> Pending<bool> {
        Box::pin(async { true })
    }
    fn start(
        &self,
        _request: CaptureRequest,
        _sink: Arc<dyn CaptureSink>,
    ) -> Pending<Result<CaptureStream, CaptureError>> {
        Box::pin(async { Err(CaptureError::NotAllowed) })
    }
}

#[test]
fn the_system_sound_is_the_answer_of_the_system_and_reads_no_sources() {
    let system = Arc::new(SoundWithoutSources::default());
    let capture = WithTabs::new(system.clone(), None);
    assert!(runtime().block_on(capture.system_sound()));
    assert_eq!(system.sources_read.load(Ordering::Relaxed), 0);
}

#[test]
fn a_start_that_is_dropped_while_the_picker_is_open_cancels_its_request() {
    let runtime = runtime();
    let (_root, directory) = directory();
    runtime.block_on(async {
        let link = BrowserLink::start(&directory, &tokio::runtime::Handle::current()).unwrap();
        let capture = WithTabs::new(Arc::new(NoCapture), Some(link.clone()));
        let mut extension = connect(&link, &directory).await;
        let starting = tokio::spawn(capture.start(tab_request(), Arc::new(Recorder::default())));
        let request = choose(&mut extension).await;
        starting.abort();
        assert_eq!(
            extension.receive().await.unwrap(),
            ToExtension::Cancel { request }
        );
    });
}

/// The share of a tab of a real Chrome through the real host program and the extension:
/// the check of the WebRTC offer of Chrome against the answer of the client (ADR 0737). It
/// needs a person or a driver to start Chrome with the built extension, the environment
/// variable `JUNTO_DATA_DIR` set to `JUNTO_TEST_BROWSER_DATA_DIR`, and a tab whose picker
/// choice Chrome makes (for example `--auto-select-tab-capture-source-by-title`). The test
/// writes the host manifest into `JUNTO_TEST_BROWSER_HOSTS` (the folder
/// `NativeMessagingHosts` of the profile of that Chrome), naming the program
/// `JUNTO_TEST_BROWSER_HOST`, and waits for the extension for 60 seconds. Without the three
/// variables the test states that it is skipped.
#[test]
#[ignore = "needs Chrome with the extension: see the documentation of the test"]
fn a_tab_of_chrome_arrives_through_the_host_and_the_extension() {
    let variables = [
        "JUNTO_TEST_BROWSER_DATA_DIR",
        "JUNTO_TEST_BROWSER_HOSTS",
        "JUNTO_TEST_BROWSER_HOST",
    ]
    .map(|name| std::env::var_os(name).map(std::path::PathBuf::from));
    let [Some(root), Some(hosts), Some(host)] = variables else {
        println!(
            "skipped: JUNTO_TEST_BROWSER_DATA_DIR, JUNTO_TEST_BROWSER_HOSTS and \
             JUNTO_TEST_BROWSER_HOST name no Chrome with the extension"
        );
        return;
    };
    let directory = DataDir::open(&root).unwrap();
    std::fs::create_dir_all(&hosts).unwrap();
    std::fs::write(
        hosts.join(junto_client_core::browser::install::MANIFEST_FILE),
        junto_client_core::browser::install::manifest(&host),
    )
    .unwrap();
    let runtime = runtime();
    runtime.block_on(async {
        let link = BrowserLink::start(&directory, &tokio::runtime::Handle::current()).unwrap();
        let mut state = link.state();
        tokio::time::timeout(
            Duration::from_secs(60),
            state.wait_for(|now| *now == LinkState::Ready),
        )
        .await
        .expect("the extension did not connect")
        .unwrap();
        let capture = WithTabs::new(Arc::new(NoCapture), Some(link.clone()));
        let recorder = Arc::new(Recorder::default());
        let stream = tokio::time::timeout(WAIT, capture.start(tab_request(), recorder.clone()))
            .await
            .expect("Chrome did not send the tab")
            .unwrap();
        println!(
            "the tab arrives at {} × {}, with sound: {}",
            stream.width, stream.height, stream.has_sound
        );
        assert!(stream.width <= 1920 && stream.height <= 1080);
        assert!(stream.has_sound);
        eventually("30 pictures of the tab", || {
            recorder.pictures.load(Ordering::Relaxed) >= 30
        })
        .await;
        eventually("the sound of the tab", || {
            recorder.sounds.load(Ordering::Relaxed) >= 50
        })
        .await;
        println!(
            "pictures: {}, blocks of sound: {}",
            recorder.pictures.load(Ordering::Relaxed),
            recorder.sounds.load(Ordering::Relaxed)
        );
        assert!(recorder.ended.lock().unwrap().is_none());
        drop(stream);
    });
}
