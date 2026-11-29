//! The Browser tab of the dialog of a share (ADR 0738): the state of the Junto extension of
//! Chrome, which a stand-in of the extension plays on the link of the window, as the native
//! messaging host does.

use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use gpui::TestAppContext;
use junto_client::shell::share::{BrowserTabView, ShareTab};
use junto_client_core::browser::frames::{read_frame, write_frame};
use junto_client_core::browser::link::LinkState;
use junto_client_core::browser::messages::{FromExtension, PROTOCOL_VERSION, ToExtension};
use junto_media::share::{PictureSource, SoundChoice};

use crate::calls::{connected_call, voice_channel};
use crate::harness::{Window, World, member};

/// The extension in a test: the host side of the link of the window.
pub(crate) struct Extension {
    stream: TcpStream,
}

impl Extension {
    /// Connects as the host does, and reads the hello of the client.
    pub(crate) fn connect(data_dir: &Path) -> Self {
        let stream = junto_client_core::browser::host::reach(data_dir).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut extension = Self { stream };
        assert_eq!(
            extension.receive(),
            ToExtension::Hello {
                version: PROTOCOL_VERSION
            }
        );
        extension
    }

    pub(crate) fn send(&mut self, message: &FromExtension) {
        write_frame(&mut self.stream, &serde_json::to_vec(message).unwrap()).unwrap();
    }

    pub(crate) fn receive(&mut self) -> ToExtension {
        serde_json::from_slice(&read_frame(&mut self.stream).unwrap().unwrap()).unwrap()
    }
}

fn data_dir(window: &mut Window) -> std::path::PathBuf {
    window.state.read_with(&window.cx, |state, _| {
        state.client().data_dir().root().to_path_buf()
    })
}

fn browser(window: &mut Window) -> BrowserTabView {
    window
        .in_shell(|shell, _, _| shell.share_picker_browser())
        .unwrap()
}

/// Opens the dialog of a share in a call of a fixture, with the data folder of Chrome at
/// `chrome`.
fn dialog(cx: &mut TestAppContext, chrome: &Path) -> (tempfile::TempDir, Window) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    let state = window.state.clone();
    let chrome = chrome.to_owned();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_chrome_data(Some(chrome));
            state.show_media_fixture(media, cx);
        });
    });
    window.settle();
    window.click("call-share");
    window.until("the dialog lists the sources", |window| {
        window.shows("share-display:1")
    });
    (directory, window)
}

/// The Browser tab states that the extension is missing and links to it; that it is
/// installed and not connected; that it connects; that it speaks another version; and that
/// Chrome is ready, which allows the share. A host that goes leaves the tab not connected.
#[gpui::test]
fn the_browser_tab_follows_the_state_of_the_extension(cx: &mut TestAppContext) {
    let chrome = tempfile::tempdir().unwrap();
    let (_directory, mut window) = dialog(cx, chrome.path());
    window.click("share-tab-browser");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_tabs()),
        Some((
            ShareTab::Browser,
            vec![
                ShareTab::Screen,
                ShareTab::Window,
                ShareTab::Application,
                ShareTab::Browser
            ]
        ))
    );
    assert_eq!(
        browser(&mut window),
        BrowserTabView {
            link: LinkState::NoHost,
            installed: false,
            waiting: false,
            error: None,
        }
    );
    assert!(window.shows("browser-state"));
    assert!(window.shows("get-the-extension"));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );

    // The extension is in a profile of Chrome; the dialog reads it when it opens.
    std::fs::create_dir_all(
        chrome
            .path()
            .join("Default")
            .join("Extensions")
            .join(junto_client_core::browser::EXTENSION_IDS[0]),
    )
    .unwrap();
    window.click("share-cancel");
    window.click("call-share");
    window.click("share-tab-browser");
    assert!(browser(&mut window).installed);
    assert!(!window.shows("get-the-extension"));

    // The host connects; the extension has not answered yet.
    let root = data_dir(&mut window);
    let mut extension = Extension::connect(&root);
    window.until("the dialog connects", |window| {
        browser(window).link == LinkState::Waiting
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );
    extension.send(&FromExtension::Hello { version: 1 });
    window.until("the dialog states another version", |window| {
        browser(window).link == LinkState::OtherVersion(1)
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );
    extension.send(&FromExtension::Hello {
        version: PROTOCOL_VERSION,
    });
    window.until("Chrome is ready", |window| {
        browser(window).link == LinkState::Ready
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        Some((PictureSource::Tab, SoundChoice::Tab))
    );
    assert!(window.shows("start-share"));

    // A second host is refused with its reason while the first is connected.
    match junto_client_core::browser::host::reach(&root) {
        Err(junto_client_core::browser::host::ReachError::Refused(reason)) => {
            assert_eq!(reason, junto_client_core::browser::link::ANOTHER_HOST);
        }
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("a second host was taken"),
    }

    drop(extension);
    window.until("the extension is not connected", |window| {
        browser(window).link == LinkState::NoHost
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );
    window.click("share-tab-screen");
    assert!(window.shows("share-display:1"));
    window.click("share-cancel");
}

/// The calls of the fixture with the own share of `slot` in `state` and the statement of an
/// ended share.
fn with_share(
    window: &mut Window,
    call: &junto_media::calls::ActiveCall,
    shares: Vec<(u8, junto_media::engine::ShareState)>,
    ended: Option<junto_media::share::CaptureNotice>,
) {
    let mut call = call.clone();
    call.own_shares = shares.into_iter().collect();
    call.share_ended = ended;
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_media_fixture(media, cx));
    });
    window.settle();
}

/// After Share in the Browser tab the dialog stays while the person chooses in the picker
/// of Chrome. A window chosen there is stated in the dialog, not in the call, and the person
/// can share again; a share that runs closes the dialog (ADR 0738). The engine of a call of
/// a fixture is not in the call, so the fixture states what the engine states.
#[gpui::test]
fn the_dialog_waits_for_chrome_and_states_a_window_that_is_not_a_tab(cx: &mut TestAppContext) {
    use junto_media::engine::ShareState;
    use junto_media::share::{CaptureError, CaptureNotice};
    let chrome = tempfile::tempdir().unwrap();
    let (_directory, mut window) = dialog(cx, chrome.path());
    let call = window
        .state
        .read_with(&window.cx, |state, _| state.media_calls().call)
        .unwrap();
    window.click("share-tab-browser");
    let root = data_dir(&mut window);
    let mut extension = Extension::connect(&root);
    extension.send(&FromExtension::Hello {
        version: PROTOCOL_VERSION,
    });
    window.until("Chrome is ready", |window| {
        browser(window).link == LinkState::Ready
    });
    window.click("start-share");
    assert!(window.shows("share-picker"));
    assert!(browser(&mut window).waiting);
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );
    // While Chrome shows its picker, the other tabs stay closed.
    window.click("share-tab-screen");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_tabs().map(|(open, _)| open)),
        Some(ShareTab::Browser)
    );

    with_share(&mut window, &call, vec![(0, ShareState::Starting)], None);
    assert!(browser(&mut window).waiting);
    with_share(
        &mut window,
        &call,
        Vec::new(),
        Some(CaptureNotice::new(CaptureError::NotATab)),
    );
    let view = browser(&mut window);
    assert!(!view.waiting);
    assert_eq!(view.error.as_deref(), Some(junto_client::text::NOT_A_TAB));
    assert!(window.shows("browser-error"));
    assert!(!window.shows("share-notice"));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        Some((PictureSource::Tab, SoundChoice::Tab))
    );

    // The person shares again and chooses a tab.
    window.click("start-share");
    assert!(browser(&mut window).waiting);
    assert_eq!(browser(&mut window).error, None);
    let running = ShareState::Running(junto_media::engine::ShareInfo {
        id: uuid::Uuid::now_v7(),
        kind: junto_media::share::ShareKind::Tab,
        sound: junto_client_core::protocol::call::ShareAudio::Application,
        sound_held: false,
        size: (1280, 720),
        frame_rate: 30,
        shows_the_client: false,
    });
    with_share(&mut window, &call, vec![(0, running)], None);
    assert!(!window.shows("share-picker"));
}
