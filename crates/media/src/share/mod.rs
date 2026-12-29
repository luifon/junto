//! Screen share (ADR 0502, ADR 0736): the capture of a screen, a window or the windows of one
//! application, with its sound.
//!
//! The engine takes pictures and sound through one interface, [`ScreenCapture`]. The
//! product implements it with the capture of the operating system; the tests implement it
//! with a picture and a tone that the program makes. The engine knows no system.

#[cfg(any(target_os = "macos", test))]
pub(crate) mod area;
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) mod delivery;
pub(crate) mod life;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) mod listing;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos;
#[cfg(feature = "test-support")]
pub mod phases;
pub mod picture;
pub mod sound;
#[cfg(feature = "test-support")]
pub mod synthetic;
pub mod tab;
#[cfg(any(target_os = "windows", test))]
pub mod windows;
pub(crate) mod workers;

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use junto_client_core::protocol::call::{MAX_SHARES, ShareAudio};
use livekit::webrtc::video_frame::VideoBuffer;

use crate::audio::Format;

/// Whether the system lets this application record the screen and the sound of other
/// applications. macOS does not tell a permission that was never asked for from one that
/// was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenAccess {
    Allowed,
    NotAllowed,
    /// The desktop asks for authorisation when a share starts.
    AskOnStart,
}

/// An application as the system identifies it for a capture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ApplicationId {
    /// The owning process on macOS and Windows; zero for a Linux graph identity.
    pub process_id: i32,
    /// A macOS bundle identifier, the path of the program file in lower case on Windows, or
    /// the stable application identity of the Linux graph.
    pub bundle_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySource {
    pub id: u32,
    /// The size in pixels.
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSource {
    pub id: u32,
    pub title: String,
    pub application: ApplicationId,
    pub application_name: String,
    /// The size in pixels.
    pub width: u32,
    pub height: u32,
}

/// An application whose sound can be shared alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationSource {
    pub id: ApplicationId,
    pub name: String,
}

/// An application whose windows can be shared together: every window that it shows on one
/// screen, drawn at its place (ADR 0738).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationPicture {
    pub application: ApplicationId,
    pub name: String,
    /// The screen of the share: the screen that shows the largest part of the
    /// windows of the application when the list was read, the first listed of equal ones
    /// (`listing::application_pictures`).
    pub display: u32,
    /// The size of the picture in pixels when the list was read: on macOS the size of the area
    /// that holds the windows of the application, on Windows the size of that screen.
    pub width: u32,
    pub height: u32,
    /// The windows of the application on that screen when the list was read.
    pub windows: usize,
}

/// What a person can share now. The windows and the applications of the client itself are
/// listed for their picture; the sound of the client is never offered (ADR 0502, ADR 0736).
/// A desktop portal owns its chooser, which also lists the windows of the client (ADR 0751).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShareSources {
    pub displays: Vec<DisplaySource>,
    pub windows: Vec<WindowSource>,
    /// The system captures the windows of one application together: macOS and Windows. The
    /// desktop portal of Linux offers a screen or one window (ADR 0751).
    pub application_capture: bool,
    /// The applications whose windows can be shared together.
    pub application_pictures: Vec<ApplicationPicture>,
    /// The applications whose sound can be shared alone.
    pub applications: Vec<ApplicationSource>,
    /// Source kinds chosen by the desktop at start, without application-owned IDs.
    pub portal: Vec<ShareKind>,
    pub system_sound: bool,
    /// Applications of listed windows whose sound includes the sound of the client, so that
    /// their sound is not offered alone. On Windows these are the applications whose
    /// process started the client, directly or through other processes (ADR 0706); the
    /// other systems list none.
    pub started_the_client: Vec<ApplicationId>,
    /// On Windows, the processes that started the client could not be read, so that any
    /// application can have started it: no application is offered for its sound alone
    /// (ADR 0706). The other systems state false.
    pub creators_unknown: bool,
    /// Applications of listed windows that are the client: this process, or another start of
    /// the same program, as another profile. Their windows are offered for their picture. Their
    /// sound holds the sound of a call, so it is never offered alone (ADR 0502); and the picture
    /// of such a share is not drawn in the client that shares it, because a window that shows
    /// the call would show its own picture again inside itself (ADR 0738).
    pub clients: Vec<ApplicationId>,
}

impl ShareSources {
    /// The application that a picture of a window or of an application shows, as listed.
    pub fn application_of(&self, picture: PictureSource) -> Option<(&ApplicationId, &str)> {
        match picture {
            PictureSource::Window(id) => self
                .windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| (&window.application, window.application_name.as_str())),
            PictureSource::Application(process_id) => self
                .application_pictures
                .iter()
                .find(|listed| listed.application.process_id == process_id)
                .map(|listed| (&listed.application, listed.name.as_str())),
            PictureSource::Display(_) | PictureSource::Portal(_) | PictureSource::Tab => None,
        }
    }

    /// Whether a picture shows a window or the windows of the client itself.
    pub fn shows_the_client(&self, picture: PictureSource) -> bool {
        self.application_of(picture)
            .is_some_and(|(application, _)| self.clients.contains(application))
    }
}

/// The picture of a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PictureSource {
    Display(u32),
    Window(u32),
    /// Every window of the application of this process, as
    /// [`ShareSources::application_pictures`] lists it.
    Application(i32),
    Portal(ShareKind),
    /// One tab of Chrome, which the person chooses in the picker of Chrome through the
    /// browser extension (ADR 0737).
    Tab,
}

/// What a share shows: a whole screen, one window, every window of one application, or one
/// tab of a browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShareKind {
    Screen,
    Window,
    Application,
    Tab,
}

impl PictureSource {
    pub const fn kind(self) -> ShareKind {
        match self {
            Self::Display(_) => ShareKind::Screen,
            Self::Window(_) => ShareKind::Window,
            Self::Application(_) => ShareKind::Application,
            Self::Portal(kind) => kind,
            Self::Tab => ShareKind::Tab,
        }
    }
}

/// The sound of a share, as the sharer chose it (ADR 0502). Nothing is chosen for the
/// person, and no choice is replaced by another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundChoice {
    None,
    /// All system sound, without the sound of the client itself.
    System,
    /// The sound of one application.
    Application(ApplicationId),
    /// The sound of the shared tab, when the person lets Chrome share it.
    Tab,
}

impl SoundChoice {
    /// The choice as the server and the viewers are told it.
    pub const fn reported(&self) -> ShareAudio {
        match self {
            Self::None => ShareAudio::None,
            Self::System => ShareAudio::System,
            Self::Application(_) | Self::Tab => ShareAudio::Application,
        }
    }
}

/// The largest picture that a share sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Resolution {
    /// At most 1280 × 720.
    P720,
    /// At most 1920 × 1080.
    #[default]
    P1080,
    /// The size of the source.
    Source,
}

impl Resolution {
    /// The size of the picture of a source of `width` × `height` pixels: the source is
    /// made smaller until it fits, keeps its proportions, and has even sides, which the
    /// video encoders need. A source is never made larger.
    pub fn fit(self, width: u32, height: u32) -> (u32, u32) {
        let bound = match self {
            Self::P720 => Some((1280, 720)),
            Self::P1080 => Some((1920, 1080)),
            Self::Source => None,
        };
        let (width, height) = (width.max(2), height.max(2));
        let (fit_width, fit_height) = match bound {
            Some(bound) => picture::fit((width, height), bound),
            None => (width, height),
        };
        ((fit_width & !1).max(2), (fit_height & !1).max(2))
    }
}

/// The largest picture of a source in the dialog of a share.
pub const PREVIEW_BOUND: (u32, u32) = (320, 180);
/// A preview that the system has not made after this time fails, so that one window of an
/// application that does not answer does not hold the previews after it.
pub const PREVIEW_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The frame rates that a person chooses from.
pub const FRAME_RATES: [u32; 3] = [15, 30, 60];
pub const DEFAULT_FRAME_RATE: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareQuality {
    pub resolution: Resolution,
    /// Pictures per second, one of [`FRAME_RATES`].
    pub frame_rate: u32,
}

impl Default for ShareQuality {
    fn default() -> Self {
        Self {
            resolution: Resolution::default(),
            frame_rate: DEFAULT_FRAME_RATE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    pub picture: PictureSource,
    pub sound: SoundChoice,
    pub quality: ShareQuality,
    /// The window of the client over which a system that shows its own dialog of the share
    /// shows it, as a window identifier of the desktop portal: `x11:` with the XID in
    /// hexadecimal, or `wayland:` with a handle that the window exported. Only the portal of
    /// Linux reads it (ADR 0751).
    pub dialog_parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("screen sharing was cancelled")]
    Cancelled,
    /// The system does not let this application record the screen.
    #[error("the system does not allow this application to record the screen")]
    NotAllowed,
    /// The screen, the window or the application of the request is not there any more.
    #[error("the screen, the window or the application is not available any more")]
    SourceGone,
    /// The sound of the requested application includes the sound of the client: on
    /// Windows, the application started the client (ADR 0706).
    #[error("the sound of this application includes the sound of Junto")]
    StartedTheClient,
    /// Windows, the processes that started the client could not be read (ADR 0706).
    #[error("the applications that started Junto could not be read")]
    CreatorsUnknown,
    /// This build has no capture for the system that it runs on.
    #[error("screen share is not available on this system")]
    Unsupported,
    /// The media connection that carried the share ended.
    #[error("the media connection of the call ended")]
    Interrupted,
    /// The person runs as many shares as one person can (`MAX_SHARES`).
    #[error("a person runs at most {} shares at once", MAX_SHARES)]
    TooMany,
    #[error("the capture failed: {0}")]
    Failed(String),
    #[error("capture cleanup failed: {0}")]
    StopFailed(String),
    /// The person chose a window or a screen in the picker of Chrome, which a share of a tab
    /// does not take.
    #[error("only a tab of Chrome is shared from the browser")]
    NotATab,
    /// The browser extension is not connected to the client.
    #[error("the Junto extension of Chrome is not connected")]
    BrowserUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Share,
    Camera,
    Microphone,
    SoundOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureNotice {
    pub generation: u64,
    pub kind: CaptureKind,
    pub error: CaptureError,
}

impl CaptureNotice {
    pub fn new(error: CaptureError) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            generation: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            kind: CaptureKind::Share,
            error,
        }
    }
}

impl fmt::Display for CaptureNotice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.error, formatter)
    }
}

/// What a capture gives, on its picture and sound threads.
pub trait CaptureSink: Send + Sync + 'static {
    /// One picture of the screen or the window.
    fn picture(&self, buffer: Arc<dyn VideoBuffer>);

    /// Interleaved samples of the sound of the share. A capture without sound never calls
    /// this.
    fn sound(&self, samples: &[f32], format: Format);

    /// The capture ended by itself: the window was closed, or the system stopped it. No
    /// further picture or sound follows.
    fn ended(&self, error: CaptureError);

    /// Cleanup failed after cancellation; delivery has stopped, but native resources may remain.
    fn stop_failed(&self, _notice: CaptureNotice) {}
}

/// A running capture. Dropping it requests shutdown; `stop` also awaits its cleanup result.
pub struct CaptureStream {
    /// The size of the pictures in pixels.
    pub width: u32,
    pub height: u32,
    /// The picture shows a window or the windows of the client itself
    /// ([`ShareSources::clients`]). The system capture decides it at the start.
    pub shows_the_client: bool,
    /// The capture gives sound. A share of a tab has sound only when the person lets
    /// Chrome share it; its sound choice then counts as none.
    pub has_sound: bool,
    _stream: Box<dyn Any + Send>,
    stopped: Option<tokio::sync::oneshot::Receiver<Result<(), CaptureError>>>,
}

impl CaptureStream {
    pub fn new(width: u32, height: u32, stream: impl Any + Send) -> Self {
        Self {
            width,
            height,
            shows_the_client: false,
            has_sound: true,
            _stream: Box::new(stream),
            stopped: None,
        }
    }

    /// States whether the picture shows the client itself.
    pub fn showing_the_client(mut self, shows: bool) -> Self {
        self.shows_the_client = shows;
        self
    }

    /// States that the capture gives no sound, whatever the request chose.
    pub fn without_sound(mut self) -> Self {
        self.has_sound = false;
        self
    }

    pub(crate) fn with_stop_result(
        mut self,
        stopped: tokio::sync::oneshot::Receiver<Result<(), CaptureError>>,
    ) -> Self {
        self.stopped = Some(stopped);
        self
    }

    /// Cancels the capture and awaits its cleanup acknowledgement when one is provided.
    pub fn stop(mut self) -> Pending<Result<(), CaptureError>> {
        let stopped = self.stopped.take();
        drop(self);
        Box::pin(async move {
            let result = match stopped {
                Some(stopped) => match tokio::time::timeout(std::time::Duration::from_secs(3), stopped).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(CaptureError::StopFailed("capture cleanup ended without a result".into())),
                    Err(_) => Err(CaptureError::StopFailed("capture cleanup did not answer within 3 seconds; restart Junto to release its remaining capture resources".into())),
                },
                None => Ok(()),
            };
            if let Err(error) = &result {
                tracing::error!(%error, "screen capture cleanup failed");
            }
            result
        })
    }
}

impl fmt::Debug for CaptureStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CaptureStream")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("shows_the_client", &self.shows_the_client)
            .field("has_sound", &self.has_sound)
            .finish_non_exhaustive()
    }
}

pub type Pending<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// The capture of screens, windows and their sound on one system. The crate calls the
/// functions that return a future, and polls those futures, only in tasks of the runtime of
/// the client (ADR 0733); the window reads the sources through [`crate::Calls`].
pub trait ScreenCapture: Send + Sync + 'static {
    /// Whether this build has a capture for the system that it runs on.
    fn supported(&self) -> bool {
        true
    }

    /// The permission of the system now. The call shows no question.
    fn access(&self) -> ScreenAccess;

    /// Makes the system list this application among the ones that ask for the permission,
    /// and show its question when it has not shown it before. The person gives the
    /// permission in the settings of the system (ADR 0502).
    fn request_access(&self);

    /// Opens the part of the settings of the system that holds the permission.
    fn open_settings(&self);

    /// The screens, windows and applications that can be shared now.
    fn sources(&self) -> Pending<Result<ShareSources, CaptureError>>;

    /// Whether the system can capture all system sound now. It asks the person for nothing.
    fn system_sound(&self) -> Pending<bool> {
        let sources = self.sources();
        Box::pin(async move { sources.await.is_ok_and(|sources| sources.system_sound) })
    }

    /// One still picture of a listed screen or window for the dialog in which the person
    /// chooses what to share, at most `bound` pixels with the proportions of the source.
    /// A system without such a picture answers [`CaptureError::Unsupported`]: on Linux the
    /// desktop portal shows its own dialog (ADR 0736).
    fn preview(
        &self,
        source: PictureSource,
        bound: (u32, u32),
    ) -> Pending<Result<picture::PictureFrame, CaptureError>> {
        let _ = (source, bound);
        Box::pin(async { Err(CaptureError::Unsupported) })
    }

    /// Starts a capture. Pictures and sound go to `sink` until the stream is dropped or
    /// the capture ends by itself.
    fn start(
        &self,
        request: CaptureRequest,
        sink: Arc<dyn CaptureSink>,
    ) -> Pending<Result<CaptureStream, CaptureError>>;
}

/// A system without a capture in this build.
pub struct NoCapture;

impl ScreenCapture for NoCapture {
    fn supported(&self) -> bool {
        false
    }

    fn access(&self) -> ScreenAccess {
        ScreenAccess::NotAllowed
    }

    fn request_access(&self) {}

    fn open_settings(&self) {}

    fn sources(&self) -> Pending<Result<ShareSources, CaptureError>> {
        Box::pin(async { Err(CaptureError::Unsupported) })
    }

    fn start(
        &self,
        _request: CaptureRequest,
        _sink: Arc<dyn CaptureSink>,
    ) -> Pending<Result<CaptureStream, CaptureError>> {
        Box::pin(async { Err(CaptureError::Unsupported) })
    }
}

/// The capture of the system that this build runs on.
pub fn system() -> Arc<dyn ScreenCapture> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::SystemCapture::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::SystemCapture)
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows::SystemCapture::new())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Arc::new(NoCapture)
    }
}

/// What the name of the picture track of a share states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackName {
    pub kind: ShareKind,
    pub frame_rate: u32,
    /// The slot of the share among the shares of its person.
    pub slot: u8,
}

/// The name of the track of a share picture. It states what is shared, at which frame
/// rate and in which slot: `screen/30` for slot 0, which a client of one share reads, and
/// `window/30/1` for slot 1 (ADR 0737). The server reads the slot from it (ADR 0510). A share
/// of an application has the name of a window share, which a client and a server of 0.1.0
/// read with its slot; the report to the server states the application. A share of a tab
/// has the name of a window share too.
pub fn track_name(kind: ShareKind, frame_rate: u32, slot: u8) -> String {
    let kind = match kind {
        ShareKind::Screen => "screen",
        ShareKind::Window | ShareKind::Application | ShareKind::Tab => "window",
    };
    match slot {
        0 => format!("{kind}/{frame_rate}"),
        slot => format!("{kind}/{frame_rate}/{slot}"),
    }
}

/// Reads [`track_name`]. A name of another form, as another client gives it, states
/// nothing; its track is the share of slot 0.
pub fn read_track_name(name: &str) -> Option<TrackName> {
    let mut parts = name.split('/');
    let kind = match parts.next()? {
        "screen" => ShareKind::Screen,
        "window" => ShareKind::Window,
        _ => return None,
    };
    let frame_rate = parts
        .next()?
        .parse()
        .ok()
        .filter(|rate| (1..=240).contains(rate))?;
    let slot = match parts.next() {
        None => 0,
        Some(slot) => slot.parse().ok().filter(|slot| *slot < MAX_SHARES)?,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(TrackName {
        kind,
        frame_rate,
        slot,
    })
}

/// The name of the sound track of a share: `share-sound` for slot 0, as a client of one
/// share names it, and `share-sound/1` for slot 1.
pub fn sound_name(slot: u8) -> String {
    match slot {
        0 => "share-sound".to_owned(),
        slot => format!("share-sound/{slot}"),
    }
}

/// The slot of the share of a sound track. Every name other than [`sound_name`] of a slot
/// is slot 0.
pub fn read_sound_name(name: &str) -> u8 {
    name.strip_prefix("share-sound/")
        .and_then(|slot| slot.parse().ok())
        .filter(|slot| *slot < MAX_SHARES)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fits_its_bound_keeps_its_proportions_and_has_even_sides() {
        assert_eq!(Resolution::P1080.fit(1920, 1080), (1920, 1080));
        assert_eq!(Resolution::P1080.fit(3024, 1964), (1662, 1080));
        assert_eq!(Resolution::P720.fit(3024, 1964), (1108, 720));
        // A tall window is bound by its height, a wide one by its width.
        assert_eq!(Resolution::P720.fit(1000, 2000), (360, 720));
        assert_eq!(Resolution::P720.fit(4000, 500), (1280, 160));
        // A source is never made larger, and odd sides become even.
        assert_eq!(Resolution::P1080.fit(641, 481), (640, 480));
        assert_eq!(Resolution::Source.fit(3025, 1965), (3024, 1964));
        assert_eq!(Resolution::Source.fit(0, 1), (2, 2));
    }

    #[test]
    fn the_name_of_a_share_track_states_its_kind_its_frame_rate_and_its_slot() {
        let named = |kind, frame_rate, slot| TrackName {
            kind,
            frame_rate,
            slot,
        };
        // Slot 0 keeps the name that a client of one share reads.
        assert_eq!(track_name(ShareKind::Screen, 30, 0), "screen/30");
        assert_eq!(
            read_track_name("screen/30"),
            Some(named(ShareKind::Screen, 30, 0))
        );
        assert_eq!(track_name(ShareKind::Window, 60, 2), "window/60/2");
        // A client and a server of 0.1.0 read the name of an application share with its slot.
        assert_eq!(track_name(ShareKind::Application, 30, 1), "window/30/1");
        assert_eq!(track_name(ShareKind::Tab, 60, 2), "window/60/2");
        assert_eq!(
            read_track_name(&track_name(ShareKind::Application, 30, 1)),
            Some(named(ShareKind::Window, 30, 1))
        );
        assert_eq!(
            read_track_name(&track_name(ShareKind::Window, 60, 2)),
            Some(named(ShareKind::Window, 60, 2))
        );
        for other in [
            "",
            "screen",
            "camera/30",
            "screen/0",
            "screen/fast",
            "window/999",
            "screen/30/3",
            "screen/30/x",
            "screen/30/1/1",
        ] {
            assert_eq!(read_track_name(other), None, "{other}");
        }
        assert_eq!(sound_name(0), "share-sound");
        assert_eq!(sound_name(1), "share-sound/1");
        for (name, slot) in [
            ("share-sound", 0),
            ("share-sound/2", 2),
            ("share-sound/3", 0),
            ("other", 0),
        ] {
            assert_eq!(read_sound_name(name), slot, "{name}");
        }
    }

    #[test]
    fn the_sound_choice_is_reported_as_the_server_names_it() {
        let application = ApplicationId {
            process_id: 7,
            bundle_id: "example.player".to_owned(),
        };
        assert_eq!(SoundChoice::None.reported(), ShareAudio::None);
        assert_eq!(SoundChoice::Tab.reported(), ShareAudio::Application);
        assert_eq!(SoundChoice::System.reported(), ShareAudio::System);
        assert_eq!(
            SoundChoice::Application(application).reported(),
            ShareAudio::Application
        );
    }
}
