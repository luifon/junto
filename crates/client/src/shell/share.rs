//! Screen shares in the window (ADR 0738): the dialog in which a person chooses what to
//! share and its sound, and the stage of a call with a share: the bar of shares, the line
//! about the watched share, its picture, and the strip of the people.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Hsla, InteractiveElement,
    IntoElement, ParentElement, RenderImage, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, StyledText, Window, anchored, canvas,
    deferred, div, prelude::FluentBuilder,
};
use gpui_base::slider::{SliderEvent, SliderState};
use junto_client_core::browser::link::LinkState;
use junto_client_core::protocol::call::ShareAudio;
use junto_client_core::voice::{
    ChosenShareSound, ShareStartSound, SharedApplication, VoiceSettings,
};
use junto_media::calls::{ActiveCall, CallsView, Seat};
use junto_media::engine::{Person, ShareId};
use junto_media::share::picture::PictureFrame;
use junto_media::share::{
    ApplicationId, CaptureError, PictureSource, ScreenAccess, ShareKind, ShareSources, SoundChoice,
};

use super::call::tile_marks;
use super::channels::occupant_name;
use super::{Layer, Shell, prepared};
use crate::assets::Icon;
use crate::state::view::{CallPanel, Microphone, ShareCard, ShareStage};
use crate::text;
use crate::theme::{Theme, theme, u};
use crate::ui::{
    Button, ButtonKind, Dialog, DrawnPicture, Menu, MenuItem, Notice, PersonTile, ScrollArea,
    Segmented, StyleExt, Tab, TabRow, VolumeSlider, dialog_footer, focus_ring, focus_ring_inside,
    icon, menu_separator, tooltip,
};

fn share_action_button(button: Button) -> AnyElement {
    div()
        .flex_none()
        .on_key_down(|event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
            }
        })
        .child(button)
        .into_any_element()
}

/// The kinds of sound that a share can have (ADR 0502).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    None,
    System,
    Application,
}

const SOUND_KINDS: [SoundKind; 3] = [SoundKind::None, SoundKind::System, SoundKind::Application];

/// The picture of a screen or a window in the dialog of a share (ADR 0738).
#[derive(Clone)]
pub(crate) enum Preview {
    Loading,
    Shown(Arc<RenderImage>),
    /// The system gives no picture of the source.
    Absent,
}

/// The height of the list of sources, and what the rest of the dialog and its margins need
/// under the top of the dialog, in design pixels (ADR 0738).
const LIST_HEIGHT: f32 = 220.0;
const LIST_HEIGHT_LEAST: f32 = 100.0;
const REST_HEIGHT: f32 = 350.0;

/// The size in which the dialog draws the picture of a source, in design pixels.
const PREVIEW_SIZE: (f32, f32) = (96.0, 54.0);

/// The tabs of the dialog of a share (ADR 0738). The dialog shows the sources of one tab at a
/// time, and the chosen picture is always one of the shown tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShareTab {
    Screen,
    Window,
    Application,
    /// One tab of Chrome, through the browser extension.
    Browser,
}

impl ShareTab {
    /// The tab that lists a source.
    pub const fn of(source: PictureSource) -> Self {
        match source {
            PictureSource::Display(_) | PictureSource::Portal(ShareKind::Screen) => Self::Screen,
            PictureSource::Window(_) | PictureSource::Portal(ShareKind::Window) => Self::Window,
            PictureSource::Application(_) | PictureSource::Portal(ShareKind::Application) => {
                Self::Application
            }
            PictureSource::Tab | PictureSource::Portal(ShareKind::Tab) => Self::Browser,
        }
    }
}

/// What the system lists for a share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Listed {
    Reading,
    Sources(ShareSources),
    Failed(CaptureError),
}

/// What the Browser tab of the dialog of a share knows, as a test reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTabView {
    pub link: LinkState,
    pub installed: bool,
    /// A share of a tab waits for the picker of Chrome.
    pub waiting: bool,
    /// Why the last share of a tab from the dialog did not start.
    pub error: Option<SharedString>,
}

/// A share of a tab that the dialog started, while the person chooses the tab in the picker
/// of Chrome (ADR 0738).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserWait {
    /// The slots of the own shares when Share was pressed.
    pub slots: BTreeSet<u8>,
    /// The statement of an ended own share at that moment.
    pub ended: Option<u64>,
}

/// The sound that the settings of the person give a new share, before the system has listed
/// what it offers (ADR 0502).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WantedStart {
    sound: ChosenShareSound,
    /// The setting is "No sound", or the start is all system sound: without it a shared
    /// application has no sound either.
    none_holds: bool,
}

impl WantedStart {
    pub(crate) fn of(voice: &VoiceSettings) -> Self {
        let sound = match voice.share_start_sound {
            ShareStartSound::LastChoice => voice
                .last_share_sound
                .clone()
                .unwrap_or(ChosenShareSound::None),
            ShareStartSound::NoSound => ChosenShareSound::None,
            ShareStartSound::SystemSound => ChosenShareSound::System,
        };
        Self {
            none_holds: voice.share_start_sound == ShareStartSound::NoSound
                || sound == ChosenShareSound::System,
            sound,
        }
    }

    fn none(&self) -> StartSound {
        StartSound::None {
            holds: self.none_holds,
        }
    }

    /// The start sound with what the system offers now: a sound that it does not offer, and
    /// the sound of an application that is not listed, become no sound.
    fn offered(&self, sources: &ShareSources) -> StartSound {
        match &self.sound {
            ChosenShareSound::System if sources.system_sound => StartSound::System,
            ChosenShareSound::None | ChosenShareSound::System => self.none(),
            ChosenShareSound::Application(stored) => listed_application(stored, sources)
                .map_or_else(|| self.none(), StartSound::Application),
        }
    }
}

/// The sound that the dialog has while the person has not chosen one in it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartSound {
    /// `holds`: also for a shared application, which has its own sound otherwise.
    None {
        holds: bool,
    },
    System,
    Application(ApplicationId),
}

/// The listed application that a stored choice names: the same process, or else the only one
/// with the identity and the name. Of several the client does not choose one, and the sound
/// of an application that holds the sound of the call is not offered (ADR 0502, ADR 0706).
fn listed_application(stored: &SharedApplication, sources: &ShareSources) -> Option<ApplicationId> {
    if sources.creators_unknown {
        return None;
    }
    let mut same = sources
        .applications
        .iter()
        .filter(|listed| {
            listed.id.bundle_id == stored.identity
                && listed.name == stored.name
                && !sources.clients.contains(&listed.id)
                && !sources.started_the_client.contains(&listed.id)
        })
        .map(|listed| &listed.id);
    if let Some(id) = same.clone().find(|id| id.process_id == stored.process_id) {
        return Some(id.clone());
    }
    let only = same.next()?;
    same.next().is_none().then(|| only.clone())
}

/// The dialog in which a person chooses what to share. It starts with the sound that the
/// settings give a new share, and with the screen when the system lists one screen, so that
/// one screen is shared with two clicks (ADR 0502).
pub(crate) struct SharePicker {
    pub access: ScreenAccess,
    pub listed: Listed,
    /// The tab that the dialog shows. It opens on the screens.
    pub tab: ShareTab,
    pub picture: Option<PictureSource>,
    pub sound: SoundKind,
    /// The person chose the sound. Until then the sound follows the start sound and the
    /// picture (`follow_start`).
    pub sound_chosen: bool,
    wanted: WantedStart,
    start: StartSound,
    /// The application whose sound is shared with a screen.
    pub application: Option<ApplicationId>,
    scroll: ScrollHandle,
    /// Counts the reads of the lists. The answer of an earlier read is not used.
    read: u64,
    /// The call and the seat that the dialog was opened for. What the person chooses in it
    /// is shared there and nowhere else (ADR 0788).
    seat: Seat,
    /// The pictures of the listed screens and windows. They are released from the GPU when
    /// the dialog closes or is replaced (`Shell::release_share_previews`).
    previews: HashMap<PictureSource, Preview>,
    /// What the client knows of the browser extension, as the state of the application
    /// states it.
    pub browser: LinkState,
    /// A profile of Chrome holds the folder of the extension.
    pub extension_installed: bool,
    /// A share of a tab started from the dialog and waits for the picker of Chrome.
    pub waiting: Option<BrowserWait>,
    /// Why the last share of a tab from the dialog did not start.
    pub browser_error: Option<SharedString>,
}

impl SharePicker {
    fn new(
        access: ScreenAccess,
        listed: Listed,
        read: u64,
        seat: Seat,
        wanted: WantedStart,
    ) -> Self {
        Self {
            access,
            listed,
            tab: ShareTab::Screen,
            picture: None,
            sound: SoundKind::None,
            sound_chosen: false,
            start: wanted.none(),
            wanted,
            application: None,
            scroll: ScrollHandle::new(),
            read,
            seat,
            previews: HashMap::new(),
            browser: LinkState::NoHost,
            extension_installed: false,
            waiting: None,
            browser_error: None,
        }
    }

    /// The images of the pictures that the dialog holds, taken out of it.
    fn take_preview_images(&mut self) -> Vec<Arc<RenderImage>> {
        self.previews
            .drain()
            .filter_map(|(_, preview)| match preview {
                Preview::Shown(image) => Some(image),
                Preview::Loading | Preview::Absent => None,
            })
            .collect()
    }

    /// True while the device is in the call, at the seat, that the dialog was opened for.
    pub(crate) fn belongs_to(&self, calls: &CallsView) -> bool {
        calls.call.as_ref().map(ActiveCall::seat).as_ref() == Some(&self.seat)
    }

    /// Takes the picture that the person picked, and shows its tab. The sound of one
    /// application names an application through the picture: the application of a window
    /// or of a shared application, or the one chosen with a screen. With another picture
    /// that choice is not the choice of the person any more, and the sound is asked again
    /// (ADR 0502). An application that is shared has the sound of that application when the
    /// person has chosen no sound yet.
    pub(crate) fn pick_picture(&mut self, picture: PictureSource) {
        if self.picture != Some(picture) {
            self.forget_application_sound();
        }
        self.tab = ShareTab::of(picture);
        self.picture = Some(picture);
        self.follow_start();
    }

    /// The sound of one application that the person chose named the application of the
    /// picture that ends: the dialog returns to "No sound" until the person chooses again. It
    /// does not return to a start sound that holds more than the person chose.
    fn forget_application_sound(&mut self) {
        if self.sound_chosen && self.sound == SoundKind::Application {
            self.sound = SoundKind::None;
            self.sound_chosen = false;
            self.application = None;
            self.start = self.wanted.none();
        }
    }

    /// Gives the chosen picture the start sound while the person has chosen no sound. The
    /// start sound of one application holds for a screen and for the pictures of that
    /// application. A shared application has its own sound in the place of no sound and of
    /// the sound of another application; Junto itself has none to share.
    fn follow_start(&mut self) {
        if self.sound_chosen {
            return;
        }
        let shown = self.picture.and_then(|picture| {
            let (application, _) = self.sources()?.application_of(picture)?;
            Some(application.clone())
        });
        let own_sound =
            matches!(self.picture, Some(PictureSource::Application(_))) && !self.shows_the_client();
        (self.sound, self.application) = match &self.start {
            StartSound::System => (SoundKind::System, None),
            StartSound::Application(named)
                if shown.as_ref().is_none_or(|shown| shown == named)
                    && (shown.is_some() || !own_sound) =>
            {
                (SoundKind::Application, Some(named.clone()))
            }
            StartSound::None { holds: true } => (SoundKind::None, None),
            StartSound::Application(_) | StartSound::None { .. } if own_sound => {
                (SoundKind::Application, None)
            }
            StartSound::Application(_) | StartSound::None { .. } => (SoundKind::None, None),
        };
    }

    /// The person chose the application whose sound goes with a screen.
    pub(crate) fn pick_application(&mut self, application: ApplicationId) {
        self.application = Some(application);
        self.sound_chosen = true;
    }

    /// The sound that the person chose in the dialog, as it is kept for the next share. A
    /// sound that the dialog gave is not a choice of the person.
    fn sound_to_keep(&self) -> Option<ChosenShareSound> {
        if !self.sound_chosen {
            return None;
        }
        Some(match self.chosen()?.1 {
            SoundChoice::None => ChosenShareSound::None,
            SoundChoice::System => ChosenShareSound::System,
            // Chrome asks for the sound of a tab (ADR 0738).
            SoundChoice::Tab => return None,
            SoundChoice::Application(id) => {
                let sources = self.sources()?;
                let name = sources
                    .applications
                    .iter()
                    .find(|listed| listed.id == id)
                    .map(|listed| listed.name.as_str())
                    .or_else(|| Some(self.picture_application(sources)?.1))?;
                ChosenShareSound::Application(SharedApplication {
                    process_id: id.process_id,
                    name: name.to_owned(),
                    identity: id.bundle_id,
                })
            }
        })
    }

    /// The person chose a sound.
    pub(crate) fn pick_sound(&mut self, sound: SoundKind) {
        self.sound = sound;
        self.sound_chosen = true;
    }

    /// Takes what the system listed, and chooses the screen when it lists one screen and
    /// nothing else of the tab of the screens.
    pub(crate) fn take_listed(&mut self, listed: Listed) {
        self.listed = listed;
        if let Some(start) = self.sources().map(|sources| self.wanted.offered(sources)) {
            self.start = start;
        }
        self.follow_start();
        let only = self
            .sources()
            .and_then(|sources| match sources.displays.as_slice() {
                [display] if sources.portal.is_empty() => Some(display.id),
                _ => None,
            });
        if let (Some(id), None, ShareTab::Screen) = (only, self.picture, self.tab) {
            self.pick_picture(PictureSource::Display(id));
        }
    }

    /// Whether the chosen picture shows a window or the windows of Junto itself, this start
    /// or another one. Its sound is not offered (ADR 0502).
    pub(crate) fn shows_the_client(&self) -> bool {
        self.sources()
            .zip(self.picture)
            .is_some_and(|(sources, picture)| sources.shows_the_client(picture))
    }

    /// Shows another tab. The chosen picture belongs to the tab that was shown, so it ends,
    /// with a sound of one application that it named.
    pub(crate) fn pick_tab(&mut self, tab: ShareTab) {
        if self.tab == tab || self.waiting.is_some() {
            return;
        }
        self.tab = tab;
        self.browser_error = None;
        if self
            .picture
            .is_some_and(|picture| ShareTab::of(picture) != tab)
        {
            self.forget_application_sound();
            self.picture = None;
            self.follow_start();
        }
        if tab == ShareTab::Browser {
            self.picture = Some(PictureSource::Tab);
        }
    }

    /// The tabs that the dialog offers: an application on a system that captures the windows
    /// of one application together, and a tab of Chrome on every system.
    pub(crate) fn tabs(&self) -> Vec<ShareTab> {
        let applications = self
            .sources()
            .is_some_and(|sources| sources.application_capture);
        [
            ShareTab::Screen,
            ShareTab::Window,
            ShareTab::Application,
            ShareTab::Browser,
        ]
        .into_iter()
        .filter(|tab| *tab != ShareTab::Application || applications)
        .collect()
    }

    /// The application whose sound "this application" names with the chosen picture: the
    /// application of a shared window or the shared application, with its name.
    fn picture_application<'a>(
        &self,
        sources: &'a ShareSources,
    ) -> Option<(&'a ApplicationId, &'a str)> {
        sources.application_of(self.picture?)
    }

    fn sources(&self) -> Option<&ShareSources> {
        match &self.listed {
            Listed::Sources(sources) => Some(sources),
            Listed::Reading | Listed::Failed(_) => None,
        }
    }

    fn sound_help(&self, sources: &ShareSources) -> SharedString {
        let shared = self.picture_application(sources);
        let started_the_client =
            shared.is_some_and(|(application, _)| sources.started_the_client.contains(application));
        let whole_application = matches!(self.picture, Some(PictureSource::Application(_)));
        let client = self.shows_the_client();
        match (self.sound, shared) {
            (SoundKind::None | SoundKind::Application, _) if client => {
                text::SOUND_OF_JUNTO_NOT_SHARED.into()
            }
            (SoundKind::None, _) => text::SOUND_NONE_HELP.into(),
            (SoundKind::System, _) => text::SOUND_SYSTEM_HELP.into(),
            (SoundKind::Application, _) if sources.creators_unknown => {
                text::SOUND_CREATORS_UNKNOWN.into()
            }
            (SoundKind::Application, Some((_, name))) if started_the_client => {
                text::sound_includes_junto(name).into()
            }
            (SoundKind::Application, Some((_, name))) if whole_application => {
                text::sound_of_shared_application(name).into()
            }
            (SoundKind::Application, Some((_, name))) => text::sound_of_window(name).into(),
            (SoundKind::Application, None) => text::SOUND_APPLICATION_HELP.into(),
        }
    }

    fn sound_kinds(&self) -> Vec<SoundKind> {
        let Some(sources) = self.sources() else {
            return vec![SoundKind::None];
        };
        SOUND_KINDS
            .into_iter()
            .filter(|kind| match kind {
                SoundKind::None => true,
                SoundKind::System => sources.system_sound,
                // macOS and Windows list the applications with a window, and offer the
                // choice also with an empty list, which states why it is empty. Linux
                // lists the applications that play now. A picture of Junto itself has no
                // sound of its application (ADR 0502).
                SoundKind::Application => {
                    !self.shows_the_client()
                        && (cfg!(any(target_os = "macos", target_os = "windows"))
                            || !sources.applications.is_empty()
                            || !sources.windows.is_empty())
                }
            })
            .collect()
    }

    /// The share that the choices of the person describe, when they are complete. The
    /// sound of one application is the application of a shared window, and the chosen
    /// application with a shared screen.
    pub(crate) fn chosen(&self) -> Option<(PictureSource, SoundChoice)> {
        // Chrome asks for the tab and its sound; the extension must be ready (ADR 0738).
        if self.tab == ShareTab::Browser {
            return (self.picture == Some(PictureSource::Tab)
                && self.browser == LinkState::Ready
                && self.waiting.is_none())
            .then_some((PictureSource::Tab, SoundChoice::Tab));
        }
        let sources = self.sources()?;
        let picture = self.picture?;
        let listed = match picture {
            PictureSource::Portal(kind) => sources.portal.contains(&kind),
            PictureSource::Display(id) => sources.displays.iter().any(|held| held.id == id),
            PictureSource::Window(id) => sources.windows.iter().any(|held| held.id == id),
            PictureSource::Application(process_id) => {
                sources.application_capture
                    && sources
                        .application_pictures
                        .iter()
                        .any(|held| held.application.process_id == process_id)
            }
            PictureSource::Tab => false,
        };
        if !listed || ShareTab::of(picture) != self.tab {
            return None;
        }
        let sound = match (self.sound, picture) {
            (SoundKind::None, _) => SoundChoice::None,
            (SoundKind::System, _) if sources.system_sound => SoundChoice::System,
            (SoundKind::System, _) => return None,
            (SoundKind::Application, PictureSource::Window(_) | PictureSource::Application(_)) => {
                let (application, _) = self.picture_application(sources)?;
                // Its sound includes the sound of the call, or can include it (ADR 0706); the
                // dialog states why. The sound of Junto itself is never shared (ADR 0502).
                if sources.creators_unknown
                    || sources.started_the_client.contains(application)
                    || sources.clients.contains(application)
                {
                    return None;
                }
                SoundChoice::Application(application.clone())
            }
            (SoundKind::Application, PictureSource::Tab) => return None,
            (SoundKind::Application, PictureSource::Display(_) | PictureSource::Portal(_)) => {
                let application = self.application.as_ref()?;
                sources
                    .applications
                    .iter()
                    .find(|held| held.id == *application)?;
                SoundChoice::Application(application.clone())
            }
        };
        Some((picture, sound))
    }
}

/// The pictures of the shares as the window draws them.
#[derive(Default)]
pub(crate) struct ShownPictures {
    pub main: Option<(ShareId, DrawnPicture)>,
    pub small: prepared::Shown,
}

/// Waits until one of the three sources of pictures has a newer one, or the window asks
/// for all pictures again, and returns which sources have a newer picture and whether the
/// window asked. Absent when a source has ended: the calls are gone.
async fn newer_pictures<E>(
    main: impl Future<Output = Result<(), E>>,
    small: impl Future<Output = Result<(), E>>,
    cameras: impl Future<Output = Result<(), E>>,
    again: impl Future<Output = ()>,
) -> Option<([bool; 3], bool)> {
    use std::task::Poll;
    let (mut main, mut small, mut cameras, mut again) = (
        std::pin::pin!(main),
        std::pin::pin!(small),
        std::pin::pin!(cameras),
        std::pin::pin!(again),
    );
    std::future::poll_fn(|cx| {
        let polled = [
            main.as_mut().poll(cx),
            small.as_mut().poll(cx),
            cameras.as_mut().poll(cx),
        ];
        if polled
            .iter()
            .any(|source| matches!(source, Poll::Ready(Err(_))))
        {
            return Poll::Ready(None);
        }
        let asked = again.as_mut().poll(cx).is_ready();
        let newer = polled.map(|source| source.is_ready());
        if asked || newer.contains(&true) {
            Poll::Ready(Some((newer, asked)))
        } else {
            Poll::Pending
        }
    })
    .await
}

/// A picture of the media engine as an image of the window. The image takes the pixels of
/// the picture without a copy. The picture is made on a blocking thread of the runtime, not
/// on the thread of the window (ADR 0730).
pub(crate) fn render_image(frame: PictureFrame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

impl Shell {
    /// Follows the pictures of the call of this device: the watched share, the small
    /// pictures of the shares and the cameras. A picture that arrives is converted, with
    /// the newest picture of each other source that has a new one, on a blocking thread of
    /// the runtime of the client; then the follower asks for the next frame of the display,
    /// and that frame puts the converted pictures in place of the ones that the window
    /// holds. One conversion and one drawing run at a time, so the pictures of all sources
    /// together cause at most one drawing per frame, and a picture that a newer one
    /// replaced before its conversion started is not converted (ADR 0793). An image that
    /// is replaced is released from the GPU of every window (ADR 0774): a window keeps
    /// each image that it drew until it is told otherwise.
    pub(crate) fn follow_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let calls = state.calls().clone();
        let runtime = state.client().runtime().handle().clone();
        let (mut main, mut small, mut cameras) = (
            calls.main_picture(),
            calls.small_pictures(),
            calls.camera_pictures(),
        );
        let again = Arc::new(tokio::sync::Notify::new());
        self.pictures_again = again.clone();
        let software_video = self.software_video;
        let follow = cx.spawn_in(window, async move |this, cx| {
            // Without a graphics processor the cameras are taken at most once in 200 ms,
            // whatever the shares do: after a take the cameras rest for that time, and
            // the pictures of the shares are taken as they arrive.
            let mut rest = None;
            loop {
                let cameras_newer = async {
                    match rest.as_mut() {
                        Some(rest) => {
                            rest.await;
                            Ok(())
                        }
                        None => cameras.changed().await,
                    }
                };
                let Some((mut sources, asked)) = newer_pictures(
                    main.changed(),
                    small.changed(),
                    cameras_newer,
                    again.notified(),
                )
                .await
                else {
                    break;
                };
                if sources[2] {
                    if rest.take().is_some() {
                        // The rest has ended. A picture of a camera that arrived in it is
                        // found in the next turn.
                        sources[2] = false;
                    } else if software_video {
                        rest = Some(
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(200)),
                        );
                    }
                }
                // The window draws the call again: it holds no picture, and takes all.
                if asked {
                    sources = [true; 3];
                }
                if sources == [false; 3] {
                    continue;
                }
                let mut wanted = prepared::Wanted {
                    main: sources[0].then(|| main.borrow_and_update().clone()),
                    small: sources[1].then(|| small.borrow_and_update().clone()),
                    cameras: sources[2].then(|| cameras.borrow_and_update().clone()),
                };
                // A window that does not draw the call converts nothing and asks for no
                // frame. When it starts to draw the call it asks for all pictures again.
                let Ok(held) = this.update(cx, |this, cx| {
                    let held = this
                        .wants_call_pictures(cx)
                        .then(|| (this.held_pictures(), this.draws_call(cx)));
                    this.pictures_converting = held.is_some();
                    held
                }) else {
                    break;
                };
                let Some((held, stage)) = held else {
                    continue;
                };
                // A window that shows only the devices of the person converts only the own
                // camera, the picture of their preview.
                if !stage {
                    wanted.main = None;
                    wanted.small = None;
                    if let Some(cameras) = &mut wanted.cameras {
                        cameras.retain(|person, _| *person == Person::Own);
                    }
                }
                let Ok(converted) = runtime.spawn_blocking(move || wanted.prepare(&held)).await
                else {
                    let _ = this.update(cx, |this, _| this.pictures_converting = false);
                    break;
                };
                let (taken, frame) = futures_channel::oneshot::channel::<()>();
                let asked = this.update_in(cx, |this, window, cx| {
                    this.pictures_converting = false;
                    this.pictures_prepared = Some(converted);
                    let shell = cx.entity().downgrade();
                    window.on_next_frame(move |_, cx| {
                        let _ = shell.update(cx, |this, cx| this.take_pictures(cx));
                        let _ = taken.send(());
                    });
                });
                // Until the frame has taken the pictures, further ones ask for nothing.
                if asked.is_err() || frame.await.is_err() {
                    break;
                }
            }
        });
        self.picture_tasks = vec![follow];
    }

    /// The pictures that the window holds, so that a conversion leaves them as they are.
    fn held_pictures(&self) -> prepared::Held {
        prepared::Held {
            main: self.main_taken.clone(),
            small: self
                .pictures
                .small
                .iter()
                .map(|(share, (frame, _))| (*share, frame.clone()))
                .collect(),
            cameras: self
                .cameras
                .iter()
                .map(|(id, (frame, _))| (*id, frame.clone()))
                .collect(),
        }
    }

    /// Puts the pictures that the follower converted in place of the ones that the window
    /// holds, in the frame of the display that was asked for.
    fn take_pictures(&mut self, cx: &mut Context<Self>) {
        let Some(converted) = self.pictures_prepared.take() else {
            return;
        };
        if !self.wants_call_pictures(cx) {
            return;
        }
        let mut drawn = false;
        if let Some(main) = converted.main {
            // A frame that was asked for a picture that an earlier frame took draws nothing.
            let same = match (&main.frame, &self.main_taken) {
                (Some(now), Some(taken)) => Arc::ptr_eq(now, taken),
                (None, None) => true,
                _ => false,
            };
            if !same {
                self.main_taken = main.frame;
                let shown =
                    (main.shown).and_then(|(share, picture)| Some((share, picture.picture()?)));
                self.show_main(shown, cx);
                drawn = true;
            }
        }
        if let Some(small) = converted.small {
            drawn |= self.show_small(small, cx);
        }
        if let Some(cameras) = converted.cameras {
            drawn |= self.show_cameras(cameras, cx);
        }
        #[cfg(feature = "test-support")]
        {
            self.picture_draws += usize::from(drawn);
        }
        #[cfg(not(feature = "test-support"))]
        let _ = drawn;
    }

    /// Follows whether this window draws the call. A window that stops drawing it releases
    /// its pictures; a window that starts asks the follower for all pictures, which it
    /// converts off the thread of the window.
    pub(crate) fn refresh_picture_owner(&mut self, cx: &mut Context<Self>) {
        let drawing = self.wants_call_pictures(cx);
        // A window that showed only the devices took only the own camera: when it starts to
        // draw the call it asks for all pictures again.
        let stage = self.draws_call(cx);
        let stage_starts = stage && !self.drawing_stage;
        self.drawing_stage = stage;
        if self.drawing_call == drawing {
            if stage_starts {
                self.pictures_again.notify_one();
            }
            return;
        }
        self.drawing_call = drawing;
        if drawing {
            self.pictures_again.notify_one();
        } else {
            self.pictures_prepared = None;
            self.main_taken = None;
            self.show_main(None, cx);
            self.show_small(HashMap::new(), cx);
            self.show_cameras(HashMap::new(), cx);
        }
    }

    pub(crate) fn show_main(
        &mut self,
        shown: Option<(ShareId, DrawnPicture)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, before)) = std::mem::replace(&mut self.pictures.main, shown)
            && let Some(image) = before.image()
        {
            crate::images::release(image.clone(), cx);
        }
        cx.notify();
    }

    /// Holds the small pictures of these shares: a picture that the window holds is kept,
    /// and a converted one is taken. Returns whether the window holds other pictures than
    /// before, and is drawn for them.
    pub(crate) fn show_small(
        &mut self,
        pictures: prepared::ConvertedPictures,
        cx: &mut Context<Self>,
    ) -> bool {
        prepared::take(&mut self.pictures.small, pictures, cx)
    }

    /// The share button of the strip of the call: it opens the dialog, or, while this
    /// device shares, the menu of its shares.
    pub(crate) fn toggle_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A click on the button of an open menu closes the menu: the press closed it, and
        // the click must not open it again.
        if std::mem::take(&mut self.share_menu_closed_by_press) {
            return;
        }
        // The button does what it shows: the view that the window draws decides.
        let sharing = self
            .drawn_view(cx)
            .call
            .is_some_and(|strip| !strip.own_shares.is_empty());
        if sharing {
            self.open_layer(Layer::ShareMenu, window, cx);
        } else {
            self.open_share_picker(window, cx);
        }
    }

    /// The menu of the shares of this device, under the share button: each share with its
    /// stop, "Share another" while the person runs fewer than the most shares, and a stop
    /// of every share. It holds the keyboard focus while it is open.
    pub(crate) fn render_share_menu(
        &mut self,
        shares: &[crate::state::view::OwnShareItem],
        limit: u8,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let full = shares.len() >= usize::from(limit);
        let items: Vec<AnyElement> = shares
            .iter()
            .map(|share| {
                let slot = share.slot;
                let item = MenuItem::new(("share-stop", usize::from(slot)), {
                    text::own_share_title(share.kind, share.number)
                })
                .icon(Icon::Screen)
                .trailing(text::STOP)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.state
                        .update(cx, |state, _| state.stop_share(Some(slot)));
                    this.close_layer(window, cx);
                }));
                let item = if share.kind.is_none() {
                    item.detail(text::SHARE_STARTS)
                } else {
                    item
                };
                div()
                    .flex_none()
                    .debug_selector(move || format!("share-stop:{slot}"))
                    .child(item)
                    .into_any_element()
            })
            .collect();
        let another = MenuItem::new("share-another", text::SHARE_ANOTHER)
            .icon(Icon::Screen)
            .shortcut(junto_client_core::keybinds::KeyAction::ShareScreen)
            .disabled(full)
            .selector("share-another")
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_layer(window, cx);
                this.open_share_picker(window, cx);
            }));
        div()
            .absolute()
            .left_0()
            .top(u(34.0))
            .child(deferred(
                anchored().snap_to_window().child(
                    Menu::new("share-menu", text::YOUR_SHARES, self.layer_focus())
                        .width(theme.metrics.call_panel_width - 28.0)
                        .selector("share-menu")
                        .on_close(Self::handler(cx, |this, window, cx| {
                            this.share_menu_closed_by_press = !window.last_input_was_keyboard();
                            this.close_layer(window, cx);
                        }))
                        .children(items)
                        .child(menu_separator(cx))
                        .child(if full {
                            div()
                                .flex_none()
                                .id("share-another-limit")
                                .tooltip(tooltip(text::share_limit(limit)))
                                .child(another)
                                .into_any_element()
                        } else {
                            another.into_any_element()
                        })
                        // "Stop all shares" only where it stops more than the item of the one
                        // share does.
                        .when(shares.len() > 1, |menu| {
                            menu.child(
                                MenuItem::new("share-stop-all", text::STOP_ALL_SHARES)
                                    .icon(Icon::Stop)
                                    .selector("share-stop-all")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.state.update(cx, |state, _| state.stop_share(None));
                                        this.close_layer(window, cx);
                                    })),
                            )
                        })
                        .child(div().h(u(4.0))),
                ),
            ))
            .into_any_element()
    }

    /// Opens the dialog of a share, and reads what the system lists. Without the
    /// permission of the system the dialog tells how the person gives it, and nothing is
    /// read: the system would show its own question (ADR 0736).
    pub(crate) fn open_share_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog belongs to the call that the window shows when the person opens it.
        let Some(seat) = self.drawn_view(cx).controls.seat else {
            return;
        };
        let now = self.state.read(cx).media_calls().call;
        // The permissions of the channel do not allow a share (ADR 0790).
        if now.as_ref().is_some_and(|call| call.withheld.share) {
            return;
        }
        if now.as_ref().map(ActiveCall::seat).as_ref() != Some(&seat) {
            // The device is in another call than the one that is drawn, or in none.
            if now.is_some() {
                let told = text::unused_action(junto_media::calls::Unused::Share);
                self.state.update(cx, |state, cx| state.tell_call(told, cx));
            }
            return;
        }
        let wanted = WantedStart::of(self.state.read(cx).voice());
        let calls = self.state.read(cx).calls().clone();
        self.share_reads += 1;
        let read = self.share_reads;
        if !calls.can_share() {
            let listed = Listed::Failed(CaptureError::Unsupported);
            let picker = self.with_browser(
                SharePicker::new(ScreenAccess::NotAllowed, listed, read, seat, wanted),
                cx,
            );
            self.open_layer(Layer::SharePicker(Box::new(picker)), window, cx);
            return;
        }
        let access = calls.screen_access();
        let picker = self.with_browser(
            SharePicker::new(access, Listed::Reading, read, seat, wanted),
            cx,
        );
        self.open_layer(Layer::SharePicker(Box::new(picker)), window, cx);
        if access == ScreenAccess::NotAllowed {
            return;
        }
        let reading = calls.share_sources();
        cx.spawn(async move |this, cx| {
            let listed = reading.await;
            let wanted: Vec<PictureSource> = match &listed {
                Ok(sources) => sources
                    .displays
                    .iter()
                    .map(|display| PictureSource::Display(display.id))
                    .chain(
                        sources
                            .windows
                            .iter()
                            .map(|window| PictureSource::Window(window.id)),
                    )
                    .chain(
                        sources
                            .application_pictures
                            .iter()
                            .filter(|_| sources.application_capture)
                            .map(|listed| {
                                PictureSource::Application(listed.application.process_id)
                            }),
                    )
                    .collect(),
                Err(_) => Vec::new(),
            };
            let open = this
                .update(cx, |this, cx| {
                    let Layer::SharePicker(picker) = &mut this.layer else {
                        return false;
                    };
                    if picker.read != read {
                        return false;
                    }
                    picker.take_listed(match listed {
                        Ok(sources) => Listed::Sources(sources),
                        Err(error) => Listed::Failed(error),
                    });
                    picker.previews = wanted
                        .iter()
                        .map(|source| (*source, Preview::Loading))
                        .collect();
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !open {
                return;
            }
            // One picture at a time: a system with many windows is not asked for all of
            // them at once. A system without pictures is asked once.
            let mut unsupported = false;
            for source in wanted {
                let taken = if unsupported {
                    Err(CaptureError::Unsupported)
                } else {
                    calls
                        .share_preview(source, junto_media::share::PREVIEW_BOUND)
                        .await
                };
                unsupported = matches!(taken, Err(CaptureError::Unsupported));
                let image = taken.ok().and_then(render_image);
                let still_open = this
                    .update(cx, |this, cx| {
                        match &mut this.layer {
                            Layer::SharePicker(picker) if picker.read == read => {
                                picker
                                    .previews
                                    .insert(source, image.map_or(Preview::Absent, Preview::Shown));
                                cx.notify();
                                true
                            }
                            // The dialog closed: its pictures are not kept.
                            _ => false,
                        }
                    })
                    .unwrap_or(false);
                if !still_open {
                    return;
                }
            }
        })
        .detach();
    }

    /// Releases the pictures of the dialog of a share from the GPU of every window: the
    /// dialog closes or another layer replaces it (ADR 0774).
    pub(crate) fn release_share_previews(&mut self, cx: &mut Context<Self>) {
        if let Layer::SharePicker(picker) = &mut self.layer {
            for image in picker.take_preview_images() {
                crate::images::release(image, cx);
            }
        }
    }

    /// The picture of a screen or a window beside its name in the dialog of a share.
    fn render_share_preview(&self, source: PictureSource, name: &str, theme: &Theme) -> AnyElement {
        let colors = theme.colors;
        let preview = match &self.layer {
            Layer::SharePicker(picker) => picker.previews.get(&source).cloned(),
            _ => None,
        };
        let key = match source {
            PictureSource::Display(id) => format!("display:{id}"),
            PictureSource::Window(id) => format!("window:{id}"),
            PictureSource::Application(process_id) => format!("application:{process_id}"),
            PictureSource::Portal(_) => "portal".to_owned(),
            PictureSource::Tab => "tab".to_owned(),
        };
        let (label, shown) = match &preview {
            Some(Preview::Shown(_)) => (text::share_preview(name), true),
            Some(Preview::Loading) => (text::SHARE_PREVIEW_LOADING.to_owned(), false),
            Some(Preview::Absent) | None => (text::SHARE_PREVIEW_NONE.to_owned(), false),
        };
        let selector = if shown {
            format!("share-preview-image:{key}")
        } else {
            format!("share-preview:{key}")
        };
        div()
            .id(SharedString::from(format!("share-preview-{key}")))
            .role(Role::Image)
            .aria_label(label)
            .debug_selector(move || selector.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(u(PREVIEW_SIZE.0))
            .h(u(PREVIEW_SIZE.1))
            .overflow_hidden()
            .rounded(u(theme.metrics.radius_small))
            .border_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.basalt_2))
            .map(|frame| match preview {
                Some(Preview::Shown(image)) => frame.child(
                    gpui::img(image)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain),
                ),
                Some(Preview::Loading) => frame.child(icon(Icon::Retry, 15.0, colors.bone_2)),
                Some(Preview::Absent) | None => frame,
            })
            .into_any_element()
    }

    /// True while the dialog of a share is open.
    pub fn share_picker_is_open(&self) -> bool {
        matches!(self.layer, Layer::SharePicker(_))
    }

    /// True when the dialog of a share shows what the system lists.
    pub fn share_picker_is_listed(&self) -> bool {
        self.share_picker_sources().is_some()
    }

    /// What the system lists in the dialog of a share, when the dialog has read it.
    pub fn share_picker_sources(&self) -> Option<&ShareSources> {
        match &self.layer {
            Layer::SharePicker(picker) => picker.sources(),
            _ => None,
        }
    }

    /// The sound description used by the open share dialog for its current selection.
    pub fn share_picker_sound_help(&self) -> Option<SharedString> {
        match &self.layer {
            Layer::SharePicker(picker) => Some(picker.sound_help(picker.sources()?)),
            _ => None,
        }
    }

    /// Chooses the picture of the share in its dialog, as a click on its row does.
    pub fn pick_share_picture(&mut self, picture: PictureSource, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker() {
            picker.pick_picture(picture);
            cx.notify();
        }
    }

    /// The share that the choices in the dialog describe, when they are complete: what
    /// "Share" starts.
    pub fn share_picker_choice(&self) -> Option<(PictureSource, SoundChoice)> {
        match &self.layer {
            Layer::SharePicker(picker) => picker.chosen(),
            _ => None,
        }
    }

    /// Shows a tab of the dialog of a share, as a click on the tab does.
    pub fn pick_share_tab(&mut self, tab: ShareTab, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker() {
            picker.pick_tab(tab);
            cx.notify();
        }
    }

    /// The tab that the dialog of a share shows, and the tabs that it offers.
    pub fn share_picker_tabs(&self) -> Option<(ShareTab, Vec<ShareTab>)> {
        match &self.layer {
            Layer::SharePicker(picker) => Some((picker.tab, picker.tabs())),
            _ => None,
        }
    }

    /// Draws the Browser tab of an open dialog of a share waiting for the picker of Chrome, or
    /// with the statement of a share that did not start. The screen tool uses it.
    #[cfg(feature = "test-support")]
    pub fn show_browser_tab_fixture(
        &mut self,
        waiting: bool,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if let Some(picker) = self.picker() {
            picker.waiting = waiting.then(|| BrowserWait {
                slots: BTreeSet::new(),
                ended: None,
            });
            picker.browser_error = error;
            cx.notify();
        }
    }

    /// The Browser tab of an open dialog of a share (ADR 0738).
    pub fn share_picker_browser(&self) -> Option<BrowserTabView> {
        match &self.layer {
            Layer::SharePicker(picker) => Some(BrowserTabView {
                link: picker.browser,
                installed: picker.extension_installed,
                waiting: picker.waiting.is_some(),
                error: picker.browser_error.clone(),
            }),
            _ => None,
        }
    }

    /// Chooses the sound of the share in its dialog, as a click on its control does.
    pub fn pick_share_sound(&mut self, sound: SoundKind, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker() {
            picker.pick_sound(sound);
            cx.notify();
        }
    }

    /// Chooses the application whose sound is shared with a screen.
    pub fn pick_share_application(&mut self, application: ApplicationId, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker() {
            picker.pick_application(application);
            cx.notify();
        }
    }

    /// Draws these pictures in place of the pictures of the call. The screen tool uses it
    /// to draw a share without a media server.
    #[cfg(feature = "test-support")]
    pub fn show_pictures_fixture(
        &mut self,
        main: Option<(ShareId, PictureFrame)>,
        small: Vec<(ShareId, PictureFrame)>,
        cx: &mut Context<Self>,
    ) {
        self.picture_tasks.clear();
        let main = main
            .and_then(|(share, frame)| Some((share, DrawnPicture::Image(render_image(frame)?))));
        self.show_main(main, cx);
        let small = small
            .into_iter()
            .filter_map(|(share, frame)| {
                let picture = Arc::new(junto_media::share::picture::VideoPicture::of_bgra(&frame)?);
                let converted = prepared::ConvertedPicture::of(&picture);
                Some((share, (picture, converted)))
            })
            .collect();
        self.show_small(small, cx);
    }

    /// True while the follower converts pictures, or converted pictures wait for the next
    /// frame of the display. A test waits for both to end: the conversion runs on a thread
    /// of the runtime (ADR 0793).
    #[cfg(feature = "test-support")]
    pub fn pictures_pending(&self) -> bool {
        self.pictures_converting || self.pictures_prepared.is_some()
    }

    #[cfg(feature = "test-support")]
    pub fn pictures_waiting_for_frame(&self) -> bool {
        self.pictures_prepared.is_some()
    }

    /// Takes the pictures of the call as on a system whose graphics processor is emulated in
    /// software, or as on one with a graphics processor, for a test: the follower of the
    /// pictures starts again with the choice.
    #[cfg(feature = "test-support")]
    pub fn set_software_video(
        &mut self,
        software: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.software_video = software;
        self.follow_pictures(window, cx);
    }

    /// The width at which each camera picture that the window holds was sent.
    #[cfg(feature = "test-support")]
    pub fn camera_widths(&self) -> HashMap<Person, u32> {
        self.cameras
            .iter()
            .map(|(id, (frame, _))| (*id, frame.source.0))
            .collect()
    }

    /// The width at which each small picture of a share that the window holds was sent.
    #[cfg(feature = "test-support")]
    pub fn small_widths(&self) -> HashMap<ShareId, u32> {
        self.pictures
            .small
            .iter()
            .map(|(id, (frame, _))| (*id, frame.source.0))
            .collect()
    }

    /// The images of the pictures of the call that the window holds now: the watched
    /// share, the small pictures of the shares and the cameras that are drawn as images.
    #[cfg(feature = "test-support")]
    pub fn picture_images(&self) -> Vec<Arc<RenderImage>> {
        let main = (self.pictures.main.iter()).filter_map(|(_, picture)| picture.image());
        let small = (self.pictures.small.values()).filter_map(|(_, picture)| picture.image());
        let cameras = self
            .cameras
            .values()
            .filter_map(|(_, picture)| picture.image());
        main.chain(small).chain(cameras).cloned().collect()
    }

    fn picker(&mut self) -> Option<&mut SharePicker> {
        match &mut self.layer {
            Layer::SharePicker(picker) => Some(picker),
            _ => None,
        }
    }

    /// Starts the share that the dialog describes at the seat that the dialog was opened
    /// for, and closes the dialog, as a click on its button does.
    pub fn start_chosen_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let call = self.state.read(cx).media_calls().call;
        let Some(picker) = self.picker() else {
            return;
        };
        let Some((picture, sound)) = picker.chosen() else {
            return;
        };
        let seat = picker.seat.clone();
        // The dialog stays while the person chooses the tab in the picker of Chrome, and
        // states a refusal itself (ADR 0738).
        if picture == PictureSource::Tab {
            picker.waiting = Some(BrowserWait {
                slots: call
                    .as_ref()
                    .map(|call| call.own_shares.keys().copied().collect())
                    .unwrap_or_default(),
                ended: call
                    .as_ref()
                    .and_then(|call| call.share_ended.as_ref())
                    .map(|notice| notice.generation),
            });
            picker.browser_error = None;
            self.start_share_over(&seat, picture, sound, None, cx);
            cx.notify();
            return;
        }
        if let Some(kept) = picker.sound_to_keep() {
            self.state
                .update(cx, |state, cx| state.keep_share_sound(kept, cx));
        }
        // The portal of Linux shows its own dialog, over the window that asked for it.
        let parent = match picture {
            PictureSource::Portal(_) => crate::dialog_parent::DialogParent::of(window),
            _ => crate::dialog_parent::Pending::Ready(None),
        };
        match parent {
            crate::dialog_parent::Pending::Ready(parent) => {
                self.start_share_over(&seat, picture, sound, parent, cx);
            }
            crate::dialog_parent::Pending::Waiting(parent) => {
                cx.spawn(async move |this, cx| {
                    let parent = parent.await;
                    let _ = this.update(cx, |this, cx| {
                        this.start_share_over(&seat, picture, sound, parent, cx);
                    });
                })
                .detach();
            }
        }
        self.close_layer(window, cx);
    }

    fn start_share_over(
        &mut self,
        seat: &Seat,
        picture: PictureSource,
        sound: SoundChoice,
        parent: Option<crate::dialog_parent::DialogParent>,
        cx: &mut Context<Self>,
    ) {
        let identifier = parent
            .as_ref()
            .map(crate::dialog_parent::DialogParent::identifier);
        self.share_dialog_parent = parent;
        self.state.update(cx, |state, _| {
            state.start_share(seat, picture, sound, identifier);
        });
    }

    /// The dialog with what the state of the application knows of the browser extension.
    fn with_browser(&self, mut picker: SharePicker, cx: &Context<Self>) -> SharePicker {
        let state = self.state.read(cx);
        picker.browser = state.browser_state();
        picker.extension_installed = state.browser_extension_installed();
        picker
    }

    /// The slots of the own shares that the dialog started while it waits for the picker of
    /// Chrome, with their states.
    fn browser_wait_shares(
        &self,
        cx: &Context<Self>,
    ) -> Option<Vec<(u8, junto_media::engine::ShareState)>> {
        let Layer::SharePicker(picker) = &self.layer else {
            return None;
        };
        let wait = picker.waiting.as_ref()?;
        let call = self.state.read(cx).media_calls().call?;
        Some(
            call.own_shares
                .iter()
                .filter(|(slot, _)| !wait.slots.contains(slot))
                .map(|(slot, state)| (*slot, state.clone()))
                .collect(),
        )
    }

    /// Follows the state of the application in the dialog of a share: the state of the
    /// browser extension, and the share of a tab that waits for the picker of Chrome. A
    /// share that runs closes the dialog; a share that ended without running is stated in
    /// the dialog, and its statement in the call is put away.
    pub(crate) fn follow_share_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.state.read(cx).browser_state();
        let started = self.browser_wait_shares(cx);
        let ended = self
            .state
            .read(cx)
            .media_calls()
            .call
            .and_then(|call| call.share_ended);
        let Some(picker) = self.picker() else {
            return;
        };
        if picker.browser != browser {
            picker.browser = browser;
            cx.notify();
        }
        let Some(wait) = picker.waiting.clone() else {
            return;
        };
        let runs = started.as_ref().is_some_and(|started| {
            started
                .iter()
                .any(|(_, state)| matches!(state, junto_media::engine::ShareState::Running(_)))
        });
        if runs {
            self.close_layer(window, cx);
            return;
        }
        let Some(notice) = ended.filter(|notice| Some(notice.generation) != wait.ended) else {
            return;
        };
        picker.waiting = None;
        picker.browser_error = Some(
            match notice.error {
                CaptureError::Cancelled => text::BROWSER_TAB_NOT_CHOSEN.to_owned(),
                ref error => text::capture_error(error),
            }
            .into(),
        );
        self.state.update(cx, |state, cx| {
            state.dismiss_share_notice(notice.generation, cx);
        });
        cx.notify();
    }

    /// The dialog closes while it waits for the picker of Chrome: the share that it started
    /// is stopped, and the extension is told (ADR 0738).
    pub(crate) fn abandon_browser_wait(&mut self, cx: &mut Context<Self>) {
        let Some(started) = self.browser_wait_shares(cx) else {
            return;
        };
        for (slot, state) in started {
            if matches!(state, junto_media::engine::ShareState::Starting) {
                self.state
                    .update(cx, |state, _| state.stop_share(Some(slot)));
            }
        }
    }

    /// Closes the dialog of a share when the device is not in the call, at the seat, that
    /// the dialog was opened for, and tells the person that nothing is shared.
    pub(crate) fn drop_stale_share_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Layer::SharePicker(picker) = &self.layer else {
            return;
        };
        // The calls as the state of the application has taken them: the state puts away
        // what it told about a call when the call ends, and that is done by then.
        let calls = self.state.read(cx).shown_calls();
        if picker.belongs_to(&calls) {
            return;
        }
        self.state.update(cx, |state, cx| {
            state.tell_call(text::SHARE_DIALOG_CLOSED, cx)
        });
        self.close_layer(window, cx);
    }

    /// The tabs of the dialog of a share. A press opens a tab only in the dialog that drew
    /// it. Opening a tab acts on the dialog alone, so the press does not wait for the call
    /// that the calls hold (`call_listener`): the dialog checks its seat itself.
    fn share_tab_row(&self, open: ShareTab, tabs: &[ShareTab], cx: &mut Context<Self>) -> TabRow {
        let Layer::SharePicker(picker) = &self.layer else {
            return TabRow::new("share-tabs", text::SHARE_TABS, Vec::new());
        };
        let (seat, read) = (picker.seat.clone(), picker.read);
        let tabs: Vec<Tab> = tabs
            .iter()
            .map(|tab| {
                let (icon, label, selector) = match tab {
                    ShareTab::Screen => (Icon::Screen, text::SHARE_TAB_SCREEN, "share-tab-screen"),
                    ShareTab::Window => {
                        (Icon::AppWindow, text::SHARE_TAB_WINDOW, "share-tab-window")
                    }
                    ShareTab::Application => (
                        Icon::AppWindow,
                        text::SHARE_TAB_APPLICATION,
                        "share-tab-application",
                    ),
                    ShareTab::Browser => {
                        (Icon::Layers, text::SHARE_TAB_BROWSER, "share-tab-browser")
                    }
                };
                let (tab, seat) = (*tab, seat.clone());
                Tab::new(selector, icon, label)
                    .on(open == tab)
                    .selector(selector)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(picker) = this.picker()
                            && picker.seat == seat
                            && picker.read == read
                        {
                            picker.pick_tab(tab);
                            cx.notify();
                        }
                    }))
            })
            .collect();
        TabRow::new("share-tabs", text::SHARE_TABS, tabs)
    }

    /// The state of the browser extension in the Browser tab of the dialog of a share: ready,
    /// connecting, not connected, not installed with a link to install it, another version,
    /// or the wait for the picker of Chrome (ADR 0738).
    fn browser_state_block(
        &self,
        picker: &SharePicker,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let (shown, title, help, install): (Icon, &'static str, SharedString, bool) =
            if picker.waiting.is_some() {
                (
                    Icon::Layers,
                    text::BROWSER_CHOOSING_TITLE,
                    text::BROWSER_CHOOSING_HELP.into(),
                    false,
                )
            } else {
                match picker.browser {
                    LinkState::Ready => (
                        Icon::Check,
                        text::BROWSER_READY_TITLE,
                        text::BROWSER_READY_HELP.into(),
                        false,
                    ),
                    LinkState::Waiting => (Icon::Plug, text::BROWSER_CONNECTING, "".into(), false),
                    LinkState::OtherVersion(theirs) => (
                        Icon::Warning,
                        text::BROWSER_OTHER_VERSION_TITLE,
                        text::browser_other_version(
                            theirs,
                            junto_client_core::browser::messages::PROTOCOL_VERSION,
                        )
                        .into(),
                        false,
                    ),
                    LinkState::NoHost if picker.extension_installed => (
                        Icon::Plug,
                        text::BROWSER_NOT_CONNECTED_TITLE,
                        text::BROWSER_NOT_CONNECTED_HELP.into(),
                        false,
                    ),
                    LinkState::NoHost => (
                        Icon::Plug,
                        text::BROWSER_NOT_INSTALLED_TITLE,
                        text::BROWSER_NOT_INSTALLED_HELP.into(),
                        true,
                    ),
                }
            };
        div()
            .id("browser-state")
            .role(Role::Status)
            .aria_label(title)
            .debug_selector(|| "browser-state".to_owned())
            .flex()
            .gap(u(10.0))
            .child(
                div()
                    .mt(u(2.0))
                    .child(icon(shown, 17.0, colors.terracotta_deep)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeface(theme.types.heading, theme)
                            .ink(colors.ink)
                            .child(title),
                    )
                    .when(!help.is_empty(), |block| {
                        block.child(
                            div()
                                .mt(u(3.0))
                                .typeface(theme.types.notice, theme)
                                .ink(colors.ink_2)
                                .child(help),
                        )
                    })
                    .when(install, |block| {
                        block.child(
                            div().mt(u(10.0)).flex().child(
                                Button::new("get-the-extension")
                                    .label(text::GET_THE_EXTENSION)
                                    .icon(Icon::Open)
                                    .selector("get-the-extension")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        if let Some(page) = junto_client_core::link::Link::parse(
                                            junto_client_core::browser::EXTENSION_PAGE,
                                        ) {
                                            crate::opening::open_link(&page, cx);
                                        }
                                    })),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn share_source_choice(
        &self,
        frame: gpui::Stateful<gpui::Div>,
        source: PictureSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Layer::SharePicker(picker) = &self.layer else {
            return frame;
        };
        let (seat, read) = (picker.seat.clone(), picker.read);
        let select = std::rc::Rc::new(self.call_listener(cx, move |this, _, _, cx| {
            if let Some(picker) = this.picker()
                && picker.seat == seat
                && picker.read == read
            {
                picker.pick_picture(source);
                cx.notify();
            }
        }));
        let by_menu = select.clone();
        crate::ui::bind_action_menu(
            frame
                .relative()
                .on_click(move |event, window, cx| select(event, window, cx)),
            SharedString::from(format!("share-source-menu:{source:?}")),
            vec![crate::ui::RowAction::new(
                text::SELECT_SOURCE,
                move |event, window, cx| by_menu(event, window, cx),
            )],
            window,
            cx,
        )
    }

    pub(crate) fn render_share_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let quality = self.share_quality_controls("share-dialog", cx);
        let Layer::SharePicker(picker) = &self.layer else {
            return div().into_any_element();
        };
        let dialog = Dialog::new(text::SHARE_PICKER_TITLE, self.layer_focus())
            .selector("share-picker")
            .on_close(Self::handler(cx, |this, window, cx| {
                this.close_layer(window, cx);
            }));
        let cancel = |cx: &mut Context<Self>| {
            Button::new("share-cancel")
                .label(text::CANCEL)
                .selector("share-cancel")
                .on_click(cx.listener(|this, _, window, cx| this.close_layer(window, cx)))
                .into_any_element()
        };
        let note = |sentence: SharedString| {
            div()
                .typeface(theme.types.small, &theme)
                .ink(colors.ink_2)
                .child(sentence)
        };
        let label = |title: &'static str| {
            div()
                .mb(u(4.0))
                .typeface(theme.types.control, &theme)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .ink(colors.ink)
                .child(title)
        };

        if let Listed::Failed(CaptureError::Unsupported) = &picker.listed {
            return dialog
                .child(Notice::new(text::SHARE_UNSUPPORTED).selector("share-unsupported"))
                .child(dialog_footer([cancel(cx)]))
                .into_any_element();
        }
        // The list, and the panel of the Browser tab, give no height to the rest of the dialog,
        // which scrolls instead.
        let rem = window.rem_size();
        let list_height = (self.layer_height(window, cx)
            - u(super::title_bar::cover_top(window, cx) + REST_HEIGHT).to_pixels(rem))
        .clamp(
            u(LIST_HEIGHT_LEAST).to_pixels(rem),
            u(LIST_HEIGHT).to_pixels(rem),
        );
        let (tab, tabs) = (picker.tab, picker.tabs());
        if tab == ShareTab::Browser {
            let ready = picker.chosen().is_some();
            let error = picker.browser_error.clone();
            let state = self.browser_state_block(picker, &theme, cx);
            return dialog
                .child(label(text::WHAT_TO_SHARE))
                .child(self.share_tab_row(tab, &tabs, cx))
                .child(
                    div()
                        .id("share-tab-panel")
                        .role(Role::TabPanel)
                        .aria_label(text::SHARE_TAB_BROWSER)
                        .debug_selector(|| "share-tab-panel".to_owned())
                        .flex()
                        .flex_col()
                        .flex_none()
                        .gap(u(10.0))
                        .min_h(list_height)
                        .p(u(14.0))
                        .overflow_hidden()
                        .rounded(u(theme.metrics.radius))
                        .border_1()
                        .border_color(Hsla::from(colors.rule))
                        .bg(Hsla::from(colors.travertine_hi))
                        .children(error.map(|error| {
                            Notice::error(error)
                                .selector("browser-error")
                                .into_any_element()
                        }))
                        .child(state),
                )
                .child(div().mt(u(14.0)).child(label(text::SHARE_SOUND)))
                .child(
                    div()
                        .id("share-sound-help")
                        .debug_selector(|| "share-sound-help".to_owned())
                        .child(note(text::BROWSER_SOUND_HELP.into())),
                )
                .child(div().mt(u(14.0)).child(label(text::SHARE_QUALITY)))
                .child(
                    div()
                        .id("share-quality")
                        .debug_selector(|| "share-quality".to_owned())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(u(8.0))
                        .child(quality.0)
                        .child(quality.1),
                )
                .child(dialog_footer([
                    cancel(cx),
                    Button::new("start-share")
                        .kind(ButtonKind::Primary)
                        .icon(Icon::Screen)
                        .label(text::SHARE)
                        .disabled(!ready)
                        .selector("start-share")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_chosen_share(window, cx);
                        }))
                        .into_any_element(),
                ]))
                .into_any_element();
        }
        if picker.access == ScreenAccess::NotAllowed {
            return dialog
                .child(label(text::WHAT_TO_SHARE))
                .child(self.share_tab_row(tab, &tabs, cx))
                .child(
                    div()
                        .id("screen-access")
                        .role(Role::Status)
                        .aria_label(text::SCREEN_ACCESS_TITLE)
                        .debug_selector(|| "screen-access".to_owned())
                        .mt(u(10.0))
                        .flex()
                        .gap(u(10.0))
                        .child(div().mt(u(2.0)).child(icon(
                            Icon::Lock,
                            17.0,
                            colors.terracotta_deep,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .typeface(theme.types.heading, &theme)
                                        .ink(colors.ink)
                                        .child(text::SCREEN_ACCESS_TITLE),
                                )
                                .child(
                                    div()
                                        .mt(u(3.0))
                                        .typeface(theme.types.notice, &theme)
                                        .ink(colors.ink_2)
                                        .child(text::SCREEN_ACCESS_HELP),
                                ),
                        ),
                )
                .child(dialog_footer([
                    cancel(cx),
                    Button::new("check-screen-access")
                        .label(text::CHECK_AGAIN)
                        .icon(Icon::Retry)
                        .selector("check-screen-access")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.layer = Layer::None;
                            this.open_share_picker(window, cx);
                        }))
                        .into_any_element(),
                    Button::new("open-system-settings")
                        .kind(ButtonKind::Primary)
                        .label(text::OPEN_SYSTEM_SETTINGS)
                        .selector("open-system-settings")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.read(cx).calls().ask_for_screen_access();
                        }))
                        .into_any_element(),
                ]))
                .into_any_element();
        }
        let sources = match &picker.listed {
            Listed::Reading => {
                return dialog
                    .child(label(text::WHAT_TO_SHARE))
                    .child(self.share_tab_row(tab, &tabs, cx))
                    .child(
                        div()
                            .id("share-reading")
                            .role(Role::Status)
                            .aria_label(text::SHARE_READING)
                            .debug_selector(|| "share-reading".to_owned())
                            .mt(u(10.0))
                            .child(note(text::SHARE_READING.into())),
                    )
                    .child(dialog_footer([cancel(cx)]))
                    .into_any_element();
            }
            Listed::Failed(error) => {
                return dialog
                    .child(label(text::WHAT_TO_SHARE))
                    .child(self.share_tab_row(tab, &tabs, cx))
                    .child(div().mt(u(10.0)).child(
                        Notice::error(text::capture_error(error)).selector("share-list-error"),
                    ))
                    .child(dialog_footer([
                        cancel(cx),
                        Button::new("share-read-again")
                            .label(text::TRY_AGAIN)
                            .icon(Icon::Retry)
                            .selector("share-read-again")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.layer = Layer::None;
                                this.open_share_picker(window, cx);
                            }))
                            .into_any_element(),
                    ]))
                    .into_any_element();
            }
            Listed::Sources(sources) => sources.clone(),
        };
        let (picture, sound, application) =
            (picker.picture, picker.sound, picker.application.clone());
        let scroll = picker.scroll.clone();
        let ready = picker.chosen().is_some();
        let sound_kinds = picker.sound_kinds();

        // One row of a list in which the person chooses one entry.
        let row = |id: (&'static str, usize),
                   selector: String,
                   shown: Icon,
                   preview: Option<AnyElement>,
                   title: SharedString,
                   detail: SharedString,
                   on: bool| {
            let ring = focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
            div()
                .id(id)
                .role(Role::RadioButton)
                .aria_label(title.clone())
                .aria_selected(on)
                .debug_selector(move || selector.clone())
                .flex()
                .flex_none()
                .items_center()
                .gap(u(9.0))
                .py(u(5.0))
                .px(u(10.0))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .when(on, |row| row.bg(Hsla::from(colors.limestone_lo)))
                .when(!on, |row| {
                    row.hover(move |style| style.bg(Hsla::from(colors.travertine)))
                })
                .focus_visible(move |style| style.shadow(ring))
                .child(icon(
                    if on { Icon::Check } else { shown },
                    15.0,
                    if on {
                        colors.terracotta_deep
                    } else {
                        colors.ink_2
                    },
                ))
                .children(preview)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .typeface(theme.types.control, &theme)
                                .font_weight(if on {
                                    gpui::FontWeight::BOLD
                                } else {
                                    gpui::FontWeight::SEMIBOLD
                                })
                                .ink(colors.ink)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .typeface(theme.types.small, &theme)
                                .ink(colors.ink_2)
                                .child(detail),
                        ),
                )
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let empty = |sentence: &'static str| {
            div()
                .flex_none()
                .px(u(10.0))
                .py(u(4.0))
                .child(note(sentence.into()))
                .into_any_element()
        };
        match tab {
            ShareTab::Screen => {
                if sources.portal.contains(&ShareKind::Screen) {
                    let source = PictureSource::Portal(ShareKind::Screen);
                    rows.push(
                        row(
                            ("share-portal-screen", 0),
                            "share-portal-screen".into(),
                            Icon::Screen,
                            None,
                            text::SHARE_DESKTOP_SCREEN.into(),
                            text::SHARE_DESKTOP_HELP.into(),
                            picture == Some(source),
                        )
                        .map(|row| self.share_source_choice(row, source, window, cx))
                        .into_any_element(),
                    );
                }
                for (index, display) in sources.displays.iter().enumerate() {
                    let source = PictureSource::Display(display.id);
                    let name = text::screen_name(index + 1);
                    rows.push(
                        row(
                            ("share-display", index),
                            format!("share-display:{}", display.id),
                            Icon::Screen,
                            Some(self.render_share_preview(source, &name, &theme)),
                            name.into(),
                            text::pixels((display.width, display.height)).into(),
                            picture == Some(source),
                        )
                        .map(|row| self.share_source_choice(row, source, window, cx))
                        .into_any_element(),
                    );
                }
            }
            ShareTab::Window => {
                if sources.portal.contains(&ShareKind::Window) {
                    let source = PictureSource::Portal(ShareKind::Window);
                    rows.push(
                        row(
                            ("share-portal-window", 0),
                            "share-portal-window".into(),
                            Icon::AppWindow,
                            None,
                            text::SHARE_DESKTOP_WINDOW.into(),
                            text::SHARE_DESKTOP_HELP.into(),
                            picture == Some(source),
                        )
                        .map(|row| self.share_source_choice(row, source, window, cx))
                        .into_any_element(),
                    );
                }
                if sources.windows.is_empty() && !sources.portal.contains(&ShareKind::Window) {
                    rows.push(empty(text::NO_WINDOWS));
                }
                for (index, shared) in sources.windows.iter().enumerate() {
                    let source = PictureSource::Window(shared.id);
                    let title: SharedString = if shared.title.is_empty() {
                        shared.application_name.clone().into()
                    } else {
                        shared.title.clone().into()
                    };
                    let mut detail = format!(
                        "{} · {}",
                        shared.application_name,
                        text::pixels((shared.width, shared.height))
                    );
                    if sources.clients.contains(&shared.application) {
                        detail = text::without_the_sound_of_junto(&detail);
                    }
                    let preview = self.render_share_preview(source, &title, &theme);
                    rows.push(
                        row(
                            ("share-window", index),
                            format!("share-window:{}", shared.id),
                            Icon::AppWindow,
                            Some(preview),
                            title,
                            detail.into(),
                            picture == Some(source),
                        )
                        .map(|row| self.share_source_choice(row, source, window, cx))
                        .into_any_element(),
                    );
                }
            }
            ShareTab::Browser => {}
            ShareTab::Application => {
                if sources.application_pictures.is_empty() {
                    rows.push(empty(text::NO_APPLICATION_WINDOWS));
                }
                for (index, shared) in sources.application_pictures.iter().enumerate() {
                    let source = PictureSource::Application(shared.application.process_id);
                    let screen = sources
                        .displays
                        .iter()
                        .position(|display| display.id == shared.display)
                        .map_or(1, |index| index + 1);
                    let mut detail = text::application_picture_detail(
                        shared.windows,
                        screen,
                        (shared.width, shared.height),
                    );
                    if sources.clients.contains(&shared.application) {
                        detail = text::without_the_sound_of_junto(&detail);
                    }
                    let preview = self.render_share_preview(source, &shared.name, &theme);
                    rows.push(
                        row(
                            ("share-application-picture", index),
                            format!(
                                "share-application-picture:{}",
                                shared.application.process_id
                            ),
                            Icon::AppWindow,
                            Some(preview),
                            shared.name.clone().into(),
                            detail.into(),
                            picture == Some(source),
                        )
                        .map(|row| self.share_source_choice(row, source, window, cx))
                        .into_any_element(),
                    );
                }
            }
        }
        let tab_row = self.share_tab_row(tab, &tabs, cx);
        // The sound: the kind, and with a screen the application.
        let window_application = picker
            .picture_application(&sources)
            .map(|(_, name)| name.to_owned());
        let kinds: Vec<SharedString> = sound_kinds
            .iter()
            .map(|kind| match kind {
                SoundKind::None => text::SOUND_NONE.into(),
                SoundKind::System => text::SOUND_SYSTEM.into(),
                SoundKind::Application if window_application.is_some() => {
                    text::SOUND_THIS_APPLICATION.into()
                }
                SoundKind::Application => text::SOUND_ONE_APPLICATION.into(),
            })
            .collect();
        // The sound of a share needs "speak" too (ADR 0510, ADR 0790).
        let sound_help = if self
            .state
            .read(cx)
            .media_calls()
            .call
            .is_some_and(|call| call.withheld.microphone)
        {
            SharedString::from(text::SHARE_SOUND_NOT_PERMITTED)
        } else {
            picker.sound_help(&sources)
        };
        let applications: Vec<AnyElement> =
            if sound == SoundKind::Application && window_application.is_none() {
                let mut listed: Vec<AnyElement> = sources
                    .applications
                    .iter()
                    .enumerate()
                    .map(|(index, shared)| {
                        let id = shared.id.clone();
                        row(
                            ("share-application", index),
                            if shared.id.process_id == 0 {
                                format!("share-application-index:{index}")
                            } else {
                                format!("share-application:{}", shared.id.process_id)
                            },
                            Icon::AppWindow,
                            None,
                            shared.name.clone().into(),
                            if shared.id.process_id == 0 {
                                "".into()
                            } else {
                                shared.id.bundle_id.clone().into()
                            },
                            application.as_ref() == Some(&shared.id),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(picker) = this.picker() {
                                picker.pick_application(id.clone());
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                    })
                    .collect();
                if listed.is_empty() {
                    let empty = if sources.creators_unknown {
                        text::SOUND_CREATORS_UNKNOWN
                    } else {
                        text::NO_APPLICATIONS
                    };
                    listed.push(note(empty.into()).into_any_element());
                }
                listed
            } else {
                Vec::new()
            };
        let list_frame = |children: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(u(theme.metrics.radius))
                .border_1()
                .border_color(Hsla::from(colors.rule))
                .bg(Hsla::from(colors.travertine_hi))
                .children(children)
        };
        let tab_name = match tab {
            ShareTab::Screen => text::SHARE_TAB_SCREEN,
            ShareTab::Window => text::SHARE_TAB_WINDOW,
            ShareTab::Application => text::SHARE_TAB_APPLICATION,
            ShareTab::Browser => text::SHARE_TAB_BROWSER,
        };
        dialog
            .child(label(text::WHAT_TO_SHARE))
            .child(tab_row)
            .child(
                div()
                    .id("share-tab-panel")
                    .role(Role::TabPanel)
                    .aria_label(tab_name)
                    .debug_selector(|| "share-tab-panel".to_owned())
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h(list_height)
                    .overflow_hidden()
                    .rounded(u(theme.metrics.radius))
                    .border_1()
                    .border_color(Hsla::from(colors.rule))
                    .bg(Hsla::from(colors.travertine_hi))
                    .child(
                        ScrollArea::new("share-sources", &scroll, text::WHAT_TO_SHARE)
                            .selector("share-sources")
                            .children(rows)
                            .child(div().flex_none().h(u(4.0))),
                    ),
            )
            .child(div().mt(u(14.0)).child(label(text::SHARE_SOUND)))
            .child(
                div().flex().child(
                    Segmented::new("share-sound", text::SHARE_SOUND, kinds)
                        .selected(sound_kinds.iter().position(|kind| *kind == sound))
                        .selector("share-sound")
                        .on_select({
                            let select = cx.listener(|this, index: &usize, _, cx| {
                                if let Some(picker) = this.picker()
                                    && let Some(kind) = picker.sound_kinds().get(*index).copied()
                                {
                                    picker.pick_sound(kind);
                                    cx.notify();
                                }
                            });
                            move |index, window, cx| select(&index, window, cx)
                        }),
                ),
            )
            .child(
                div()
                    .id("share-sound-help")
                    .debug_selector(|| "share-sound-help".to_owned())
                    .mt(u(5.0))
                    .child(note(sound_help)),
            )
            .when(!sources.system_sound, |dialog| {
                dialog.child(
                    div()
                        .id("share-system-sound-missing")
                        .debug_selector(|| "share-system-sound-missing".to_owned())
                        .mt(u(5.0))
                        .child(note(text::SOUND_SYSTEM_MISSING.into())),
                )
            })
            .when(!applications.is_empty(), |dialog| {
                dialog.child(div().mt(u(8.0)).child(list_frame(applications)))
            })
            // The quality of this share, which is the stored setting of the next share
            // (Settings, "Your screen share").
            .child(div().mt(u(14.0)).child(label(text::SHARE_QUALITY)))
            .child(
                div()
                    .id("share-quality")
                    .debug_selector(|| "share-quality".to_owned())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.0))
                    .child(quality.0)
                    .child(quality.1),
            )
            .child(dialog_footer([
                cancel(cx),
                Button::new("start-share")
                    .kind(ButtonKind::Primary)
                    .icon(Icon::Screen)
                    .label(text::SHARE)
                    .disabled(!ready)
                    .selector("start-share")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_chosen_share(window, cx);
                    }))
                    .into_any_element(),
            ]))
            .into_any_element()
    }

    /// The volume control of the sound of the watched share.
    fn share_volume_control(
        &mut self,
        percent: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<SliderState>, FocusHandle) {
        let control = self.share_volume.get_or_insert_with(|| {
            let state = cx.new(|_| VolumeSlider::state(percent));
            let changes = cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
                let (value, release) = match event {
                    SliderEvent::Change(value) => (value.end(), false),
                    SliderEvent::Release(value) => (value.end(), true),
                };
                let percent = value.round().clamp(0.0, 200.0) as u16;
                this.state.update(cx, |state, cx| {
                    state.set_share_volume(percent, cx);
                    if release {
                        state.store_share_volume(cx);
                    }
                });
            });
            super::call::VolumeControl {
                state,
                focus: cx.focus_handle(),
                _changes: changes,
            }
        });
        let shown = control.state.read(cx).value().end().round() as u16;
        if shown != percent {
            control.state.update(cx, |state, cx| {
                state.set_value(f32::from(percent), window, cx)
            });
        }
        (control.state.clone(), control.focus.clone())
    }

    /// The speaker control of the sound of the watched share of another person. A press
    /// opens a menu under it with the mute of the share and its volume.
    fn share_sound_control(
        &mut self,
        share: &ShareCard,
        volume: Option<(Entity<SliderState>, FocusHandle)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = share.id;
        let (muted, percent) = (share.sound_setting.muted, share.sound_setting.volume);
        let title = if muted {
            text::SHARE_SOUND_OFF_FOR_YOU
        } else {
            text::SHARE_SOUND_TITLE
        };
        let button = Button::new("share-sound-control")
            .icon(if muted {
                Icon::PhonesOff
            } else {
                Icon::Speaker
            })
            .accessible_label(format!("{title} · {percent}%"))
            .tooltip(format!("{title} · {percent}%"))
            .selector("share-sound-control")
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.open_own_controls_menu(Layer::ShareSound, window, cx);
            }));
        let menu = matches!(self.layer, Layer::ShareSound).then(|| {
            let mut items = vec![
                crate::ui::MenuItem::new(
                    "share-sound-mute",
                    if muted {
                        text::UNMUTE_SHARE
                    } else {
                        text::MUTE_SHARE
                    },
                )
                .icon(if muted {
                    Icon::Speaker
                } else {
                    Icon::PhonesOff
                })
                .selector("share-sound-mute")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_layer(window, cx);
                    this.state
                        .update(cx, |state, cx| state.toggle_share_sound(id, cx));
                }))
                .into_any_element(),
            ];
            if let Some((state, focus)) = &volume {
                items.push(
                    div()
                        .flex()
                        .flex_none()
                        .px(u(12.0))
                        .py(u(6.0))
                        .child(
                            VolumeSlider::new("share-volume", state, focus, text::SHARE_VOLUME)
                                .in_menu()
                                .selector("share-volume"),
                        )
                        .into_any_element(),
                );
            }
            div()
                .absolute()
                .right_0()
                .top(u(34.0))
                // The line lies in the frame of the share, which opens the menu of the share
                // at Enter and Space: a key on an item of this menu stays in it.
                .on_key_down(|event: &gpui::KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                    }
                })
                .child(gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(gpui::px(8.0))
                        .child(
                            crate::ui::Menu::new(
                                "share-sound-menu",
                                text::SHARE_SOUND_TITLE,
                                self.layer_focus(),
                            )
                            .width(240.0)
                            .selector("share-sound-menu")
                            .on_close(Self::handler(cx, |this, window, cx| {
                                this.own_menu_closed_by_press = !window.last_input_was_keyboard();
                                this.close_layer(window, cx);
                            }))
                            .children(items)
                            .child(div().h(u(4.0))),
                        ),
                ))
        });
        div()
            .relative()
            .flex_none()
            .child(share_action_button(button))
            .children(menu)
            .into_any_element()
    }

    pub(super) fn render_share_bar(
        &mut self,
        stage: &ShareStage,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = theme.colors;
        let faces = self.shown_faces().in_workspace(
            self.view
                .as_ref()
                .and_then(|view| view.call.as_ref())
                .and_then(|call| call.workspace_id),
        );
        let title_of = |share: &ShareCard| text::share_title(share, share.id.person == Person::Own);
        (stage.shares.len() > 1 || stage.watched().is_none())
            .then(|| {
                let cards = stage.shares.iter().map(|share| {
                    let id = share.id;
                    let title: SharedString = title_of(share).into();
                    let small = self
                        .pictures
                        .small
                        .get(&share.id)
                        .map(|(_, picture)| picture.clone());
                    let ring = focus_ring(colors.ochre, theme.metrics.focus_ring);
                    let title_element = if id.person == Person::Own {
                        div()
                            .child(crate::ui::paint_text(title.clone(), None))
                            .into_any_element()
                    } else {
                        let name = share.name.as_deref().unwrap_or(text::UNKNOWN_PERSON);
                        let suffix = title.strip_prefix(name).unwrap_or_default().to_owned();
                        let background = if share.watched {
                            colors.basalt_rule
                        } else {
                            colors.basalt_3
                        };
                        div()
                            .flex()
                            .items_center()
                            .child(super::people::person_element(
                                &faces,
                                share.account_id,
                                name,
                                "share-person-name",
                                div()
                                    .when_some(faces.color(share.account_id), |name, color| {
                                        name.text_color(crate::theme::role_ink(color, background))
                                    })
                                    .child(crate::ui::paint_text(name.to_owned().into(), None)),
                            ))
                            .child(suffix)
                            .into_any_element()
                    };
                    div()
                        .id(SharedString::from(format!("share-card:{id:?}")))
                        .role(Role::RadioButton)
                        .aria_label(title.clone())
                        .aria_selected(share.watched)
                        .debug_selector(move || match id.person {
                            Person::Own => format!("share-card:own:{}", id.slot),
                            Person::Of(account_id) => {
                                format!("share-card:{account_id}:{}", id.slot)
                            }
                        })
                        .tooltip(tooltip(format!("{} {title}", text::WATCH)))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(10.0))
                        .h(u(62.0))
                        .rounded(u(theme.metrics.radius))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |style| style.shadow(ring))
                        .map(|card| {
                            if share.watched {
                                card.pl(u(5.0))
                                    .pr(u(9.0))
                                    .border_2()
                                    .border_color(Hsla::from(colors.ochre))
                                    .bg(Hsla::from(colors.basalt_rule))
                            } else {
                                card.pl(u(6.0))
                                    .pr(u(10.0))
                                    .border_1()
                                    .border_color(Hsla::from(colors.basalt_rule))
                                    .bg(Hsla::from(colors.basalt_3))
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state.update(cx, |state, _| state.watch_share(id));
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .debug_selector(move || match id.person {
                                    Person::Own => format!("share-thumbnail:own:{}", id.slot),
                                    Person::Of(account_id) => {
                                        format!("share-thumbnail:{account_id}:{}", id.slot)
                                    }
                                })
                                .w(u(88.0))
                                .h(u(55.0))
                                .overflow_hidden()
                                .border_1()
                                .border_color(Hsla::from(colors.basalt_deep))
                                .bg(Hsla::from(colors.stage))
                                // A share of Junto itself has no picture here (ADR 0738).
                                .when(share.shows_the_client, |frame| {
                                    frame.child(icon(Icon::AppWindow, 18.0, colors.bone_2))
                                })
                                .when_some(
                                    small.filter(|_| !share.shows_the_client),
                                    |frame, picture| frame.child(picture.element()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(u(6.0))
                                        .typeface(theme.types.name, theme)
                                        .text_size(u(14.0))
                                        .line_height(u(19.0))
                                        .ink(colors.bone)
                                        .child(
                                            super::people::avatar(&faces, share.account_id, 16.0)
                                                .radius(2.0),
                                        )
                                        .child(title_element),
                                )
                                .child(
                                    div()
                                        .typeface(theme.types.small, theme)
                                        .line_height(u(17.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .ink(colors.bone_2)
                                        .child(text::share_kind(share.kind)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(u(5.0))
                                .ml(u(8.0))
                                .h(u(24.0))
                                .px(u(8.0))
                                .rounded(u(theme.metrics.radius))
                                .border_1()
                                .typeface(theme.types.control_strong, theme)
                                .text_size(u(13.0))
                                .map(|tag| {
                                    if share.watched {
                                        tag.border_color(Hsla::from(colors.ochre))
                                            .bg(Hsla::from(colors.ochre))
                                            .ink(colors.stage)
                                            .child(icon(Icon::Check, 13.0, colors.stage))
                                            .child(text::WATCHING)
                                    } else {
                                        tag.border_color(Hsla::from(colors.basalt_tag_rule))
                                            .ink(colors.bone)
                                            .child(text::WATCH)
                                    }
                                }),
                        )
                        // The sound of a share that is not watched is set in its menu; the
                        // card shows only that it is muted (ADR 0738).
                        .when(
                            id.person != Person::Own && share.sound_setting.muted,
                            |card| {
                                card.child(
                                    div()
                                        .id("share-muted-mark")
                                        .debug_selector(|| "share-muted-mark".to_owned())
                                        .flex_none()
                                        .tooltip(tooltip(text::SHARE_MUTED))
                                        .child(icon(Icon::PhonesOff, 14.0, colors.bone_2)),
                                )
                            },
                        )
                        .map(|frame| self.call_share_frame(frame, share, false, cx))
                });
                div()
                    .id("shares-bar")
                    .role(Role::RadioGroup)
                    .aria_label(text::shares_count(stage.shares.len()))
                    .debug_selector(|| "shares-bar".to_owned())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(8.0))
                    .h(u(78.0))
                    .px(u(12.0))
                    .overflow_x_scroll()
                    .bg(Hsla::from(colors.basalt_2))
                    .border_b_1()
                    .border_color(Hsla::from(colors.basalt_rule))
                    .child(
                        div()
                            .flex_none()
                            .mr(u(4.0))
                            .typeface(theme.types.overline, theme)
                            .ink(colors.bone_label)
                            .child(text::shares_count(stage.shares.len())),
                    )
                    .children(cards)
            })
            .map(|bar| crate::ui::strip(bar).into_any_element())
    }

    /// The stage of a call with a share: the bar of the shares when there are several, the
    /// line about the watched one, its picture, and the strip of the people.
    pub(crate) fn render_share_stage(
        &mut self,
        panel: &CallPanel,
        stage: &ShareStage,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let faces = self.shown_faces().in_workspace(
            self.view
                .as_ref()
                .and_then(|view| view.call.as_ref())
                .and_then(|call| call.workspace_id),
        );
        let watched = stage.watched();
        let several = stage.shares.len() > 1;
        let title_of = |share: &ShareCard| text::share_title(share, share.id.person == Person::Own);

        let bar = self.render_share_bar(stage, theme, cx);
        // The volume of the watched share of another person with sound, on its line, as the
        // volume of each person is in Members (ADR 0738).
        let volume = watched
            .filter(|share| share.id.person != Person::Own && share.sound != Some(ShareAudio::None))
            .map(|_| self.share_volume_control(stage.volume, window, cx));

        let header =
            watched.map(|share| {
                let own = share.id.person == Person::Own;
                let name: SharedString = share
                    .name
                    .clone()
                    .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned())
                    .into();
                // The sentence about the share, with its strong part.
                let (line, strong) = if several {
                    let title = title_of(share);
                    let line = text::watching_share(&title);
                    let range = line.len() - title.len()..line.len();
                    (line, range)
                } else if own {
                    (text::YOU_ARE_SHARING.to_owned(), 0..3)
                } else {
                    (text::is_sharing(&name), 0..name.len())
                };
                let muted = !own && (share.sound_setting.muted || share.sound_setting.volume == 0);
                let sound: Option<(SharedString, bool)> = if share.sound_held {
                    Some((text::SHARE_SOUND_HELD.into(), false))
                } else if muted {
                    Some((text::SHARE_SOUND_OFF_FOR_YOU.into(), false))
                } else if several && !own {
                    text::watched_sound(share.sound)
                        .map(|heard| (heard.into(), share.sound != Some(ShareAudio::None)))
                } else {
                    text::share_sound(share.sound)
                        .map(|sound| (sound.into(), share.sound != Some(ShareAudio::None)))
                };
                let measure = text::share_measure(
                    if several { None } else { share.kind },
                    share.size,
                    share.frame_rate,
                );
                div()
                    .id("share-header")
                    .role(Role::Status)
                    .aria_label(line.clone())
                    .debug_selector(|| "share-header".to_owned())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(8.0))
                    .h(u(34.0))
                    .px(u(12.0))
                    .overflow_hidden()
                    .bg(Hsla::from(colors.basalt_2))
                    .border_b_1()
                    .border_color(Hsla::from(colors.basalt_rule))
                    .typeface(theme.types.control, theme)
                    .text_size(u(13.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .ink(colors.bone)
                    .whitespace_nowrap()
                    .child(super::people::avatar(&faces, share.account_id, 18.0).radius(2.0))
                    // The title of the share takes the room of its words before the sentence
                    // about its sound: with a basis of zero it got only what the sound left, and
                    // "You are watching Your screen" was cut to "You are watching You".
                    .child(div().min_w_0().flex_auto().truncate().child(
                        super::people::person_element(
                            &faces,
                            share.account_id,
                            &name,
                            "share-owner",
                            StyledText::new(line).with_highlights([(
                                strong,
                                gpui::HighlightStyle {
                                    font_weight: Some(gpui::FontWeight::BOLD),
                                    color: faces.color(share.account_id).map(|color| {
                                        crate::theme::role_ink(color, colors.basalt_2).into()
                                    }),
                                    ..gpui::HighlightStyle::default()
                                },
                            )]),
                        ),
                    ))
                    .when_some(sound, |header, (sentence, heard)| {
                        let ink = if heard {
                            colors.olive_bright
                        } else {
                            colors.bone_2
                        };
                        header.child(
                            div()
                                .id("share-sound")
                                .debug_selector(|| "share-sound".to_owned())
                                .flex()
                                .min_w_0()
                                .items_center()
                                .gap(u(5.0))
                                .ink(ink)
                                .child(icon(Icon::Speaker, 14.0, ink))
                                .child(div().min_w_0().truncate().child(sentence)),
                        )
                    })
                    // The people who watch the share of this device (ADR 0502).
                    .when(own && !share.viewers.is_empty(), |header| {
                        let names: Vec<String> = share
                            .viewers
                            .iter()
                            .map(|(_, name)| {
                                name.clone()
                                    .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned())
                            })
                            .collect();
                        let named: SharedString = text::share_viewer_names(&names).into();
                        header.child(
                            div()
                                .id("share-viewers")
                                .debug_selector(|| "share-viewers".to_owned())
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(u(5.0))
                                .aria_label(named.clone())
                                .tooltip(crate::ui::tooltip(named))
                                .ink(colors.bone_2)
                                .child(icon(Icon::People, 14.0, colors.bone_2))
                                .child(crate::ui::paint_text(
                                    text::share_viewers(names.len()).into(),
                                    None,
                                )),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .typeface(theme.types.small, theme)
                            .ink(colors.bone_2)
                            .child(measure),
                    )
                    // One control of the sound of the watched share: a speaker that opens its
                    // mute and its volume (ADR 0738).
                    .when(!own, |header| {
                        header.child(self.share_sound_control(share, volume.clone(), cx))
                    })
                    // The own share has "Stop sharing", which ends the share; watching another
                    // share ends with "Stop watching" (ADR 0738).
                    .child(share_action_button(if own {
                        let slot = share.id.slot;
                        Button::new("stop-sharing")
                            .kind(ButtonKind::CallLeave)
                            .icon(Icon::ScreenOff)
                            .label(text::STOP_SHARING)
                            .selector("stop-sharing")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state
                                    .update(cx, |state, _| state.stop_share(Some(slot)));
                            }))
                    } else {
                        Button::new("stop-watching")
                            .label(text::STOP_WATCHING)
                            .selector("stop-watching")
                            .on_click(cx.listener({
                                let id = share.id;
                                move |this, _, _, cx| {
                                    this.state
                                        .update(cx, |state, _| state.stop_watching_share(id));
                                }
                            }))
                    }))
                    .map(|header| self.call_share_frame(header, share, true, cx))
            });

        let shown = watched
            .filter(|share| !share.shows_the_client)
            .and_then(|share| {
                self.pictures
                    .main
                    .as_ref()
                    .filter(|(of, _)| *of == share.id)
                    .map(|(_, picture)| picture.clone())
            });
        let shows_the_client = watched.is_some_and(|share| share.shows_the_client);
        let calls = self.state.read(cx).calls().clone();
        let viewport = div()
            .id("share-viewport")
            .debug_selector(|| "share-viewport".to_owned())
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .justify_center()
            .px(u(12.0))
            .py(u(12.0))
            .child(
                // The size at which the picture is drawn, in pixels of the display: the
                // media server is asked for the layer of that size (ADR 0737).
                canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        let width = (f32::from(bounds.size.width) * scale).round() as u32;
                        let height = (f32::from(bounds.size.height) * scale).round() as u32;
                        if width > 0 && height > 0 {
                            calls.set_view_size(width, height);
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset(u(12.0)),
            )
            .map(|viewport| match shown {
                Some(picture) => viewport.child(
                    div()
                        .id("share-picture")
                        .role(Role::Image)
                        .aria_label(watched.map(title_of).unwrap_or_default())
                        .debug_selector(|| "share-picture".to_owned())
                        .relative()
                        .size_full()
                        .min_h_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .inset(u(0.0))
                                .size_full()
                                .child(picture.element()),
                        ),
                ),
                None if shows_the_client => viewport.child(
                    div()
                        .id("share-shows-junto")
                        .role(Role::Status)
                        .aria_label(text::SHARE_SHOWS_JUNTO)
                        .debug_selector(|| "share-shows-junto".to_owned())
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(u(10.0))
                        .max_w(u(420.0))
                        .text_center()
                        .typeface(theme.types.notice, theme)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .ink(colors.bone_2)
                        .child(icon(Icon::AppWindow, 28.0, colors.bone_2))
                        .child(text::SHARE_SHOWS_JUNTO),
                ),
                None => viewport.child(
                    div()
                        .id("share-waiting")
                        .role(Role::Status)
                        .aria_label(text::PICTURE_ARRIVES)
                        .debug_selector(|| "share-waiting".to_owned())
                        .typeface(theme.types.notice, theme)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .ink(colors.bone_2)
                        .child(text::PICTURE_ARRIVES),
                ),
            })
            .when_some(watched, |frame, share| {
                self.call_share_frame(frame, share, true, cx)
            });

        // The setting affects only the tiles; the member list stays complete.
        let people = panel.people.as_slice();
        let ids: Vec<_> = people.iter().map(|person| person.account_id).collect();
        let pinned = self.state.read(cx).pinned_call_person();
        let hidden_ids: Vec<_> = super::camera::hidden_people(
            &ids,
            &self.people_with_video(people, cx),
            panel.hide_without_video,
        )
        .into_iter()
        .filter(|person| Some(*person) != pinned)
        .collect();
        let hidden = !hidden_ids.is_empty();
        let tiles: Vec<AnyElement> = {
            people
                .iter()
                .filter(|occupant| !hidden_ids.contains(&occupant.account_id))
                .enumerate()
                .map(|(index, occupant)| {
                    let (marks, label) = tile_marks(occupant);
                    let name: SharedString = if occupant.is_self {
                        format!("{} ({})", occupant_name(occupant), text::YOU).into()
                    } else {
                        occupant_name(occupant)
                    };
                    PersonTile::new(
                        ("strip-tile", index),
                        name,
                        occupant.account_id.as_uuid().as_u128(),
                        label,
                    )
                    .picture(faces.image(occupant.account_id))
                    .presence(faces.presence(occupant.account_id))
                    .name_color(faces.color(occupant.account_id))
                    .when_some(faces.server_id(), |tile, server| {
                        tile.profile(crate::ui::OpenProfile {
                            server,
                            account: occupant.account_id,
                        })
                    })
                    .in_strip()
                    .sidebar(self.detached)
                    .camera_view(self.camera_request(occupant, cx))
                    .camera_picture(self.camera_image(occupant))
                    .speaking(matches!(
                        occupant.microphone,
                        Microphone::Open { speaking: true }
                    ))
                    .sound(super::call::tile_sound(occupant))
                    .marks(marks)
                    .when_some(self.call_menu_trigger(occupant, cx), |tile, open| {
                        tile.on_menu(open)
                    })
                    .selector(format!("call-tile:{}", occupant.account_id))
                    .into_any_element()
                })
                .collect()
        };
        let hidden_note = self
            .hidden_note(people, &hidden_ids, theme, cx)
            .map(|note| {
                note.ml_auto().mb(u(22.0)).when(self.detached, |note| {
                    note.flex_col().items_start().w_full().ml(u(0.0)).mb(u(0.0))
                })
            });
        let strip = div()
            .id("call-people")
            .role(Role::List)
            .aria_label(text::IN_THE_CALL)
            .debug_selector(|| "call-people".to_owned())
            .relative()
            .flex()
            .flex_none()
            .items_start()
            .gap(u(8.0))
            .h(u(106.0))
            .pt(u(8.0))
            .px(u(12.0))
            .overflow_x_scroll()
            .border_t_1()
            .border_color(Hsla::from(colors.basalt_rule))
            .bg(Hsla::from(colors.basalt_deep))
            .when(hidden, |strip| strip.items_center())
            .when(self.detached, |strip| {
                strip
                    .flex_col()
                    .w(u(112.0))
                    .h_full()
                    .px(u(8.0))
                    .items_start()
                    .overflow_y_scroll()
            })
            .children(tiles)
            .children(hidden_note)
            .child(self.stage_controls.mark());

        div()
            .id("call-stage")
            .relative()
            .overflow_hidden()
            .debug_selector(|| "call-stage".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(Hsla::from(colors.stage))
            .children(bar)
            .children(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(!self.detached, |area| area.flex_col())
                    .child(viewport)
                    .child(crate::ui::strip(strip)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use junto_client_core::protocol::call::CallPlace;
    use junto_client_core::protocol::ids::{ChannelId, ServerId, WorkspaceId};
    use junto_media::calls::{CallTarget, Phase};
    use junto_media::engine::{MicrophoneState, OutputState};
    use junto_media::permission::MicrophoneAccess;
    use junto_media::share::{ApplicationPicture, ApplicationSource, DisplaySource, WindowSource};

    use super::*;

    /// The pixels that the conversion of a picture writes are the pixels of the image of the
    /// window: neither the conversion nor the image copies them.
    #[test]
    fn an_image_holds_the_pixels_that_the_conversion_wrote() {
        let pixels =
            junto_media::share::synthetic::two_colours(64, 36, (200, 30, 30), (30, 30, 200));
        let frame = junto_media::share::picture::convert(&pixels, (64, 36)).unwrap();
        let written = frame.bgra.as_ptr();
        let image = render_image(frame).unwrap();
        assert_eq!(image.as_bytes(0).unwrap().as_ptr(), written);
        let picture = junto_media::share::picture::VideoPicture::new(&pixels, false, (32, 18))
            .unwrap()
            .bgra()
            .unwrap();
        let written = picture.bgra.as_ptr();
        let image = render_image(picture).unwrap();
        assert_eq!(image.as_bytes(0).unwrap().as_ptr(), written);
        assert_eq!(image.size(0), gpui::size(32.into(), 18.into()));
    }

    fn player() -> ApplicationId {
        ApplicationId {
            process_id: 7,
            bundle_id: "example.player".to_owned(),
        }
    }

    fn picker() -> SharePicker {
        let sources = ShareSources {
            portal: Vec::new(),
            system_sound: true,
            started_the_client: Vec::new(),
            creators_unknown: false,
            clients: Vec::new(),
            displays: vec![DisplaySource {
                id: 1,
                width: 1920,
                height: 1200,
            }],
            windows: vec![WindowSource {
                id: 11,
                title: "Editor".to_owned(),
                application: player(),
                application_name: "Player".to_owned(),
                width: 800,
                height: 600,
            }],
            application_capture: true,
            application_pictures: vec![ApplicationPicture {
                application: player(),
                name: "Player".to_owned(),
                display: 1,
                width: 1920,
                height: 1200,
                windows: 1,
            }],
            applications: vec![ApplicationSource {
                id: player(),
                name: "Player".to_owned(),
            }],
        };
        SharePicker::new(
            ScreenAccess::Allowed,
            Listed::Sources(sources),
            1,
            seat(),
            WantedStart::of(&VoiceSettings::default()),
        )
    }

    fn seat() -> Seat {
        Seat {
            target: CallTarget {
                server_id: ServerId::generate(),
                place: CallPlace::Channel {
                    workspace_id: WorkspaceId::generate(),
                    channel_id: ChannelId::generate(),
                },
            },
            identity: "seat".to_owned(),
        }
    }

    fn in_call(seat: &Seat) -> CallsView {
        CallsView {
            call: Some(ActiveCall {
                camera: junto_media::camera::CameraState::Off,
                cameras: Vec::new(),
                target: seat.target,
                identity: seat.identity.clone(),
                phase: Phase::Connected,
                interrupted_at: None,
                microphone: MicrophoneState::Running,
                access: MicrophoneAccess::Allowed,
                input_device: None,
                output: OutputState::Running,
                output_device: None,
                microphone_block: None,
                sound_block: None,
                share_limit: junto_client_core::protocol::call::MAX_SHARES,
                own_shares: std::collections::BTreeMap::new(),
                share_ended: None,
                shares: Vec::new(),
                share_sounds: Default::default(),
                watched: None,
                withheld: Default::default(),
            }),
            ..CallsView::default()
        }
    }

    #[test]
    fn a_share_dialog_belongs_to_the_call_and_the_seat_of_its_opening() {
        let picker = picker();
        let seat = picker.seat.clone();
        assert!(picker.belongs_to(&in_call(&seat)));
        // A token for the same seat keeps the dialog: the phase is another one.
        let mut reconnecting = in_call(&seat);
        reconnecting.call.as_mut().unwrap().phase = Phase::Reconnecting;
        assert!(picker.belongs_to(&reconnecting));
        // A moderator moved the person, or another window joined another call.
        let moved = Seat {
            target: self::seat().target,
            ..seat.clone()
        };
        assert!(!picker.belongs_to(&in_call(&moved)));
        // The same call at a new seat.
        let replaced = Seat {
            identity: "seat-2".to_owned(),
            ..seat
        };
        assert!(!picker.belongs_to(&in_call(&replaced)));
        assert!(!picker.belongs_to(&CallsView::default()));
    }

    /// One screen and no portal: the dialog chooses the screen when the list arrives, so
    /// "Share" is the second click. With two screens the person chooses.
    #[test]
    fn the_only_screen_is_chosen_when_the_list_arrives() {
        let mut picker = picker();
        let listed = std::mem::replace(&mut picker.listed, Listed::Reading);
        picker.take_listed(listed.clone());
        assert_eq!(picker.picture, Some(PictureSource::Display(1)));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Display(1), SoundChoice::None))
        );
        let mut two = self::picker();
        let Listed::Sources(mut sources) = listed else {
            unreachable!()
        };
        sources.displays.push(DisplaySource {
            id: 2,
            width: 1280,
            height: 720,
        });
        two.picture = None;
        two.take_listed(Listed::Sources(sources));
        assert_eq!((two.picture, two.chosen()), (None, None));
    }

    #[test]
    fn a_share_needs_a_picture_and_starts_without_sound() {
        let mut picker = picker();
        // "No sound" is chosen at the start, and the picture is chosen by the person.
        assert_eq!(
            (picker.sound, picker.sound_chosen),
            (SoundKind::None, false)
        );
        assert_eq!(picker.chosen(), None);
        picker.tab = ShareTab::of(PictureSource::Display(1));
        picker.picture = Some(PictureSource::Display(1));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Display(1), SoundChoice::None))
        );
        picker.pick_sound(SoundKind::System);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Display(1), SoundChoice::System))
        );
        // The sound of one application with a screen needs the application.
        picker.pick_sound(SoundKind::Application);
        assert_eq!(picker.chosen(), None);
        picker.application = Some(player());
        assert_eq!(
            picker.chosen(),
            Some((
                PictureSource::Display(1),
                SoundChoice::Application(player())
            ))
        );
        // An application that the system does not list is not shared.
        picker.application = Some(ApplicationId {
            process_id: 8,
            bundle_id: "example.other".to_owned(),
        });
        assert_eq!(picker.chosen(), None);
    }

    #[test]
    fn the_sound_of_one_application_with_a_window_is_the_application_of_that_window() {
        let mut picker = picker();
        picker.tab = ShareTab::of(PictureSource::Window(11));
        picker.picture = Some(PictureSource::Window(11));
        picker.pick_sound(SoundKind::Application);
        assert_eq!(
            picker.chosen(),
            Some((
                PictureSource::Window(11),
                SoundChoice::Application(player())
            ))
        );
        // A window that the list does not hold is not shared.
        picker.tab = ShareTab::of(PictureSource::Window(12));
        picker.picture = Some(PictureSource::Window(12));
        assert_eq!(picker.chosen(), None);
        // Without a list nothing is shared.
        picker.tab = ShareTab::of(PictureSource::Window(11));
        picker.picture = Some(PictureSource::Window(11));
        picker.listed = Listed::Reading;
        assert_eq!(picker.chosen(), None);
    }

    #[test]
    fn the_sound_of_a_window_whose_application_started_junto_is_not_shared() {
        let mut picker = picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.started_the_client.push(player());
        }
        picker.tab = ShareTab::of(PictureSource::Window(11));
        picker.picture = Some(PictureSource::Window(11));
        picker.pick_sound(SoundKind::Application);
        assert_eq!(picker.chosen(), None);
        // The other choices of sound stay.
        picker.pick_sound(SoundKind::System);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(11), SoundChoice::System))
        );
    }

    #[test]
    fn without_the_applications_that_started_junto_no_sound_of_one_application_is_shared() {
        let mut picker = picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.creators_unknown = true;
        }
        picker.tab = ShareTab::of(PictureSource::Window(11));
        picker.picture = Some(PictureSource::Window(11));
        picker.pick_sound(SoundKind::Application);
        assert_eq!(picker.chosen(), None);
        picker.pick_sound(SoundKind::System);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(11), SoundChoice::System))
        );
    }

    #[test]
    fn a_new_picture_ends_the_choice_of_one_application_and_keeps_the_other_choices() {
        let other = ApplicationId {
            process_id: 9,
            bundle_id: "example.other".to_owned(),
        };
        let mut picker = picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.applications.push(ApplicationSource {
                id: other.clone(),
                name: "Other".to_owned(),
            });
        }
        // The person chose the sound of "Other" with the screen, and then picks a window
        // of "Player". The sound of "Player" was not chosen: the sound is asked again.
        picker.pick_picture(PictureSource::Display(1));
        picker.pick_sound(SoundKind::Application);
        picker.application = Some(other);
        picker.pick_picture(PictureSource::Window(11));
        assert_eq!(
            (picker.sound, picker.application.clone()),
            (SoundKind::None, None)
        );
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(11), SoundChoice::None))
        );
        // The same holds from a window to a screen.
        picker.pick_sound(SoundKind::Application);
        assert!(picker.chosen().is_some());
        picker.pick_picture(PictureSource::Display(1));
        assert_eq!(picker.sound, SoundKind::None);
        // The choices that name no application hold for every picture, and so does the
        // same picture picked again.
        for kind in [SoundKind::None, SoundKind::System] {
            picker.pick_sound(kind);
            picker.pick_picture(PictureSource::Window(11));
            assert_eq!(picker.sound, kind);
        }
        picker.pick_sound(SoundKind::Application);
        picker.pick_picture(PictureSource::Window(11));
        assert_eq!(picker.sound, SoundKind::Application);
    }
    /// The dialog opens on the screens. A picture belongs to the tab that lists it: another
    /// tab ends the choice of the picture and of the sound of its application, and "Share"
    /// shares only a picture of the shown tab (ADR 0738).
    #[test]
    fn a_tab_shows_its_sources_and_another_tab_ends_the_choice_of_the_picture() {
        let mut picker = picker();
        assert_eq!(picker.tab, ShareTab::Screen);
        assert_eq!(
            picker.tabs(),
            [
                ShareTab::Screen,
                ShareTab::Window,
                ShareTab::Application,
                ShareTab::Browser
            ]
        );
        picker.pick_picture(PictureSource::Window(11));
        assert_eq!(picker.tab, ShareTab::Window);
        picker.pick_sound(SoundKind::Application);
        assert!(picker.chosen().is_some());
        picker.pick_tab(ShareTab::Window);
        assert!(picker.chosen().is_some());
        picker.pick_tab(ShareTab::Screen);
        assert_eq!((picker.picture, picker.sound), (None, SoundKind::None));
        assert_eq!(picker.chosen(), None);
        // A sound that names no application holds in every tab.
        picker.pick_picture(PictureSource::Display(1));
        picker.pick_sound(SoundKind::System);
        picker.pick_tab(ShareTab::Application);
        assert_eq!((picker.picture, picker.sound), (None, SoundKind::System));

        // A system without the capture of an application offers no Application tab.
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.application_capture = false;
        }
        assert_eq!(
            picker.tabs(),
            [ShareTab::Screen, ShareTab::Window, ShareTab::Browser]
        );
        picker.pick_picture(PictureSource::Application(7));
        picker.pick_sound(SoundKind::None);
        assert_eq!(picker.chosen(), None);
    }

    /// The Browser tab shares a tab of Chrome when the extension is ready, with the sound
    /// that the person chooses in Chrome; while the picker of Chrome is open the dialog
    /// shares nothing more and keeps its tab (ADR 0738).
    #[test]
    fn the_browser_tab_shares_a_tab_when_the_extension_is_ready() {
        let mut picker = picker();
        picker.pick_picture(PictureSource::Display(1));
        picker.pick_sound(SoundKind::System);
        picker.pick_tab(ShareTab::Browser);
        assert_eq!(picker.picture, Some(PictureSource::Tab));
        for state in [
            LinkState::NoHost,
            LinkState::Waiting,
            LinkState::OtherVersion(1),
        ] {
            picker.browser = state;
            assert_eq!(picker.chosen(), None, "{state:?}");
        }
        picker.browser = LinkState::Ready;
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Tab, SoundChoice::Tab))
        );
        // A tab has its own sound, so the choice of another picture is not kept (ADR 0502).
        assert_eq!(picker.sound_to_keep(), None);
        picker.waiting = Some(BrowserWait {
            slots: BTreeSet::new(),
            ended: None,
        });
        assert_eq!(picker.chosen(), None);
        picker.pick_tab(ShareTab::Screen);
        assert_eq!(picker.tab, ShareTab::Browser);
        picker.waiting = None;
        picker.browser_error = Some("refused".into());
        picker.pick_tab(ShareTab::Screen);
        assert_eq!((picker.tab, picker.picture), (ShareTab::Screen, None));
        assert_eq!(picker.browser_error, None);
        assert_eq!(picker.sound, SoundKind::System);
    }

    /// An application that is shared has the sound of that application when the person has
    /// chosen no sound yet; a sound that the person chose stays (ADR 0502).
    #[test]
    fn a_shared_application_has_its_own_sound_unless_the_person_chose_another() {
        let mut picker = picker();
        picker.pick_tab(ShareTab::Application);
        picker.pick_picture(PictureSource::Application(7));
        assert_eq!(picker.sound, SoundKind::Application);
        assert_eq!(
            picker.chosen(),
            Some((
                PictureSource::Application(7),
                SoundChoice::Application(player())
            ))
        );
        let sources = picker.sources().cloned().unwrap();
        assert_eq!(
            picker.sound_help(&sources),
            SharedString::from(text::sound_of_shared_application("Player"))
        );

        let mut picker = self::picker();
        picker.pick_sound(SoundKind::None);
        picker.pick_picture(PictureSource::Application(7));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Application(7), SoundChoice::None))
        );

        // An application that started Junto, or applications that cannot be read, give no
        // sound of one application (ADR 0706).
        let mut picker = self::picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.started_the_client.push(player());
        }
        picker.pick_picture(PictureSource::Application(7));
        assert_eq!(picker.sound, SoundKind::Application);
        assert_eq!(picker.chosen(), None);
        picker.pick_sound(SoundKind::System);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Application(7), SoundChoice::System))
        );
        // An application that is not listed any more is not shared.
        picker.pick_picture(PictureSource::Application(8));
        assert_eq!(picker.chosen(), None);
    }

    fn starting(start: ShareStartSound, last: Option<ChosenShareSound>) -> SharePicker {
        starting_on(start, last, |_| {})
    }

    fn starting_on(
        start: ShareStartSound,
        last: Option<ChosenShareSound>,
        change: impl FnOnce(&mut ShareSources),
    ) -> SharePicker {
        let mut picker = picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            change(sources);
        }
        picker.wanted = WantedStart::of(&VoiceSettings {
            share_start_sound: start,
            last_share_sound: last,
            ..VoiceSettings::default()
        });
        let listed = std::mem::replace(&mut picker.listed, Listed::Reading);
        picker.take_listed(listed);
        picker
    }

    fn stored(process_id: i32) -> ChosenShareSound {
        ChosenShareSound::Application(SharedApplication {
            process_id,
            identity: "example.player".to_owned(),
            name: "Player".to_owned(),
        })
    }

    /// A start of system sound and the setting "No sound" hold for a shared application; the
    /// other starts give it its own sound.
    #[test]
    fn the_start_sound_of_a_shared_application_follows_the_setting() {
        use ShareStartSound::{LastChoice, NoSound, SystemSound};
        let own = || SoundChoice::Application(player());
        for (start, last, expected) in [
            (LastChoice, None, own()),
            (LastChoice, Some(ChosenShareSound::None), own()),
            (
                LastChoice,
                Some(ChosenShareSound::System),
                SoundChoice::System,
            ),
            (LastChoice, Some(stored(7)), own()),
            (NoSound, Some(stored(7)), SoundChoice::None),
            (SystemSound, None, SoundChoice::System),
        ] {
            let mut picker = starting(start, last.clone());
            picker.pick_tab(ShareTab::Application);
            picker.pick_picture(PictureSource::Application(7));
            assert_eq!(
                picker.chosen(),
                Some((PictureSource::Application(7), expected)),
                "{start:?} {last:?}"
            );
            assert_eq!(picker.sound_to_keep(), None);
        }
    }

    /// A start of system sound that the system cannot capture is "No sound" for a shared
    /// application too: the person chose neither its sound nor a start with "No sound".
    #[test]
    fn a_missing_system_sound_gives_a_shared_application_no_sound() {
        for (start, last) in [
            (ShareStartSound::SystemSound, None),
            (ShareStartSound::SystemSound, Some(stored(7))),
            (ShareStartSound::LastChoice, Some(ChosenShareSound::System)),
        ] {
            let mut picker = starting_on(start, last.clone(), |sources| {
                sources.system_sound = false;
            });
            let silent = Some((PictureSource::Application(7), SoundChoice::None));
            picker.pick_tab(ShareTab::Application);
            picker.pick_picture(PictureSource::Application(7));
            assert_eq!(picker.chosen(), silent, "{start:?} {last:?}");
            assert_eq!(picker.sound_to_keep(), None);

            // The person chose the sound of an application for another picture.
            picker.pick_tab(ShareTab::Window);
            picker.pick_picture(PictureSource::Window(11));
            picker.pick_sound(SoundKind::Application);
            picker.pick_tab(ShareTab::Application);
            picker.pick_picture(PictureSource::Application(7));
            assert_eq!(picker.chosen(), silent, "{start:?} {last:?}");

            picker.pick_sound(SoundKind::Application);
            assert_eq!(
                picker.chosen(),
                Some((
                    PictureSource::Application(7),
                    SoundChoice::Application(player())
                ))
            );
        }
    }

    /// The start sound of one application holds for a screen and for a window of that
    /// application, and not for a window of another one (ADR 0738).
    #[test]
    fn the_start_sound_of_an_application_ends_with_a_picture_of_another_application() {
        let other = ApplicationId {
            process_id: 9,
            bundle_id: "example.other".to_owned(),
        };
        let mut picker = starting(ShareStartSound::LastChoice, Some(stored(7)));
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.windows.push(WindowSource {
                id: 12,
                title: "Notes".to_owned(),
                application: other,
                application_name: "Other".to_owned(),
                width: 800,
                height: 600,
            });
        }
        let own = || SoundChoice::Application(player());
        for (picture, expected) in [
            (PictureSource::Display(1), own()),
            (PictureSource::Window(11), own()),
            (PictureSource::Window(12), SoundChoice::None),
            (PictureSource::Display(1), own()),
        ] {
            picker.pick_picture(picture);
            assert_eq!(picker.chosen(), Some((picture, expected)));
        }
    }

    /// A person who chose one application does not get all system sound with another
    /// picture, also when the share started with it.
    #[test]
    fn a_choice_of_one_application_does_not_return_to_system_sound() {
        let mut picker = starting(ShareStartSound::SystemSound, None);
        picker.pick_picture(PictureSource::Window(11));
        picker.pick_sound(SoundKind::Application);
        assert_eq!(picker.sound_to_keep(), Some(stored(7)));
        picker.pick_picture(PictureSource::Display(1));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Display(1), SoundChoice::None))
        );
        picker.pick_tab(ShareTab::Window);
        picker.pick_picture(PictureSource::Window(11));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(11), SoundChoice::None))
        );
        // The start of system sound holds for a shared application after that choice too.
        picker.pick_sound(SoundKind::Application);
        picker.pick_picture(PictureSource::Application(7));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Application(7), SoundChoice::None))
        );
    }

    /// A stored application is the same process, or the only one with its identity and its
    /// name; never Junto, and not an application that started Junto (ADR 0502, ADR 0706).
    #[test]
    fn a_stored_application_is_found_among_the_offered_ones() {
        let found = |process_id: i32, change: fn(&mut ShareSources)| {
            let mut picker = picker();
            if let Listed::Sources(sources) = &mut picker.listed {
                change(sources);
            }
            let ChosenShareSound::Application(stored) = stored(process_id) else {
                unreachable!()
            };
            listed_application(&stored, picker.sources().unwrap()).map(|id| id.process_id)
        };
        let second = |sources: &mut ShareSources| {
            let mut second = sources.applications[0].clone();
            second.id.process_id = 8;
            sources.applications.push(second);
        };
        assert_eq!(found(7, |_| {}), Some(7));
        assert_eq!(found(3, |_| {}), Some(7));
        assert_eq!(found(8, second), Some(8));
        assert_eq!(found(3, second), None);
        assert_eq!(
            found(7, |sources| sources.applications[0].name = "Other".into()),
            None
        );
        assert_eq!(found(7, |sources| sources.applications.clear()), None);
        assert_eq!(found(7, |sources| sources.clients.push(player())), None);
        assert_eq!(
            found(7, |sources| sources.started_the_client.push(player())),
            None
        );
        assert_eq!(found(7, |sources| sources.creators_unknown = true), None);
    }

    /// A window and the application of Junto itself, this start or another one, are offered
    /// for their picture without their sound: "This application" is not offered, a shared
    /// application of Junto gets no sound by default, and the dialog states why (ADR 0502).
    #[test]
    fn junto_itself_is_shared_without_its_sound() {
        let junto = ApplicationId {
            process_id: 100,
            bundle_id: "chat.junto.client".to_owned(),
        };
        let mut picker = picker();
        if let Listed::Sources(sources) = &mut picker.listed {
            sources.windows.insert(
                0,
                WindowSource {
                    id: 12,
                    title: "Junto".to_owned(),
                    application: junto.clone(),
                    application_name: "Junto".to_owned(),
                    width: 1000,
                    height: 700,
                },
            );
            sources.application_pictures.insert(
                0,
                ApplicationPicture {
                    application: junto.clone(),
                    name: "Junto".to_owned(),
                    display: 1,
                    width: 1920,
                    height: 1200,
                    windows: 1,
                },
            );
            sources.clients.push(junto.clone());
        }
        let every_kind = [SoundKind::None, SoundKind::System, SoundKind::Application];
        assert_eq!(picker.sound_kinds(), every_kind);

        picker.pick_picture(PictureSource::Window(12));
        assert!(picker.shows_the_client());
        assert_eq!(picker.sound_kinds(), [SoundKind::None, SoundKind::System]);
        let sources = picker.sources().cloned().unwrap();
        assert_eq!(
            picker.sound_help(&sources),
            SharedString::from(text::SOUND_OF_JUNTO_NOT_SHARED)
        );
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(12), SoundChoice::None))
        );
        // A choice of "This application" from before is never shared.
        picker.pick_sound(SoundKind::Application);
        assert_eq!(picker.chosen(), None);
        picker.pick_sound(SoundKind::System);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(12), SoundChoice::System))
        );
        picker.pick_sound(SoundKind::None);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Window(12), SoundChoice::None))
        );

        // The application of Junto gets no sound by default; another application does.
        (picker.sound, picker.sound_chosen) = (SoundKind::None, false);
        picker.pick_picture(PictureSource::Application(100));
        assert_eq!(picker.sound, SoundKind::None);
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Application(100), SoundChoice::None))
        );
        (picker.sound, picker.sound_chosen) = (SoundKind::None, false);
        picker.pick_picture(PictureSource::Application(7));
        assert!(!picker.shows_the_client());
        assert_eq!(picker.sound, SoundKind::Application);
        assert_eq!(picker.sound_kinds(), every_kind);

        // The application of Junto is never among the applications whose sound goes with a
        // screen: the list of the system leaves it out, and a choice of it is not shared.
        picker.pick_picture(PictureSource::Display(1));
        picker.pick_sound(SoundKind::Application);
        picker.application = Some(junto);
        assert_eq!(picker.chosen(), None);
    }

    #[test]
    fn a_portal_window_requires_an_explicit_application_and_unavailable_sound_is_not_offered() {
        let first = ApplicationId {
            process_id: 0,
            bundle_id: "portal:player.one".into(),
        };
        let second = ApplicationId {
            process_id: 0,
            bundle_id: "portal:player.two".into(),
        };
        let sources = ShareSources {
            portal: vec![ShareKind::Window],
            applications: vec![
                ApplicationSource {
                    id: first,
                    name: "First player".into(),
                },
                ApplicationSource {
                    id: second.clone(),
                    name: "Second player".into(),
                },
            ],
            ..ShareSources::default()
        };
        let mut picker = SharePicker::new(
            ScreenAccess::AskOnStart,
            Listed::Sources(sources),
            1,
            seat(),
            WantedStart::of(&VoiceSettings::default()),
        );
        picker.pick_picture(PictureSource::Portal(ShareKind::Window));
        assert_eq!(
            picker.chosen(),
            Some((PictureSource::Portal(ShareKind::Window), SoundChoice::None))
        );
        assert_eq!(
            picker.sound_kinds(),
            [SoundKind::None, SoundKind::Application]
        );
        picker.pick_sound(SoundKind::System);
        assert!(picker.chosen().is_none());
        picker.pick_sound(SoundKind::Application);
        assert!(picker.chosen().is_none());
        picker.application = Some(second.clone());
        assert_eq!(
            picker.chosen(),
            Some((
                PictureSource::Portal(ShareKind::Window),
                SoundChoice::Application(second)
            ))
        );
        picker.pick_picture(PictureSource::Portal(ShareKind::Screen));
        assert!(picker.chosen().is_none());
    }
}
