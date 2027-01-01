//! The media connection of one call (ADR 0733): the room of the media server, the
//! microphone track of this device, the tracks of the other people, and the two sound
//! devices.
//!
//! One task owns all of it. A caller changes it through [`Engine`] and reads two values
//! that the task keeps current: the state and the levels. The engine knows no rule of a
//! server: who is in a call, who is blocked and when a call ends is told to it
//! (see [`crate::calls`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use junto_client_core::protocol::call::MAX_SHARES;
use junto_client_core::protocol::ids::AccountId;
use junto_client_core::protocol::secret::CallToken;
use livekit::DisconnectReason;
use livekit::options::TrackPublishOptions;
use livekit::prelude::{
    LocalAudioTrack, LocalTrack, LocalTrackPublication, Participant, RemoteTrack, Room, RoomEvent,
    RoomOptions, TrackSid, TrackSource,
};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::audio::capture::{CaptureChain, CaptureLink, Frame, FrameQueue};
use crate::audio::host::usable;
use crate::audio::level::{self, LevelCell, Speaking};
use crate::audio::playout::{MAX_GAIN, Mixer, PlayoutChain};
use crate::audio::processing::Processor;
use crate::audio::{
    AudioError, AudioHost, DeviceId, DeviceInfo, FRAME_SAMPLES, OpenStream, PLAYOUT_CHANNELS,
    Processing, SAMPLE_RATE,
};
use crate::permission::{MicrophoneAccess, MicrophonePermission};
use crate::share::picture::VideoPicture;
use crate::share::{CaptureError, CaptureNotice, CaptureRequest, ScreenCapture};

mod camera;
mod order;
mod permissions;
mod sent;
use camera::{OwnCamera, RemoteCamera};
mod share;
pub mod soundboard;
pub(crate) mod statistics;

pub use share::{
    DEFAULT_VIEW, MainPicture, Person, SMALL_PICTURE, SeenShare, ShareId, ShareInfo, ShareState,
    watched,
};
use share::{MAX_SLOTS, OwnShare, Pictures, RemotePicture, RemoteSound, ShareTrack, View};
#[cfg(feature = "test-support")]
pub use statistics::{CameraCheck, CameraPublication, HeldEngine, RemoteCameraCheck};

/// The frames of the microphone that wait for the media connection: half a second.
const WAITING_FRAMES: usize = 50;
/// How often the levels are told.
const LEVEL_INTERVAL: Duration = Duration::from_millis(50);
const DIAGNOSTIC_INTERVAL: Duration = Duration::from_secs(5);
static NEXT_ENGINE: AtomicU64 = AtomicU64::new(1);
/// A publication of the microphone that the media server refused is tried again after
/// this time, while the microphone may be sent.
const PUBLISH_RETRY: Duration = Duration::from_secs(1);
/// How long one publication may take.
const PUBLISH_LIMIT: Duration = Duration::from_secs(10);
/// After this many publications of the microphone in a row without an answer, the media
/// server counts as deaf to this participant, and the engine makes a new connection.
const UNANSWERED_LIMIT: u32 = 2;
/// The number of the microphone among the track sources in the protocol of the media
/// server (`TrackSource.MICROPHONE`). A permission lists the sources that a participant may
/// send by these numbers; an empty list allows every source.
const MICROPHONE_SOURCE: i32 = 2;
/// How long the media server has to confirm that this device leaves a room. The devices
/// are closed before, and the engine does not wait longer for a server that does not answer.
const ROOM_CLOSE_LIMIT: Duration = Duration::from_secs(3);
/// A leave that has not ended after this time is given up: a room that cannot be left
/// does not stay in memory.
const ROOM_LEAVE_END: Duration = Duration::from_secs(30);
/// How long the capture of a camera goes on without a media connection. After it the
/// camera ends, and the person starts it again.
const CAMERA_IDLE_LIMIT: Duration = Duration::from_secs(30);
/// A device that fails is opened again once. A stream that the engine opened in this way
/// and that fails again within this time stays closed until the person acts.
const RECOVERY_SPAN: Duration = Duration::from_secs(5);

/// What a device needs to enter the room of a call: the answer of the server to a join
/// (ADR 0508).
#[derive(Debug, Clone)]
pub struct MediaJoin {
    pub url: String,
    pub token: CallToken,
    /// How many shares one person can run in the call: the number of the answer, one for
    /// a server from before several shares (ADR 0502).
    pub shares: u8,
}

/// The sound settings of the person (ADR 0701, ADR 0507).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VoiceConfig {
    /// The chosen devices. Absent: the default of the system.
    pub input_device: Option<DeviceId>,
    pub output_device: Option<DeviceId>,
    pub processing: Processing,
    /// The microphone is sent only while the key is held. Without it the open microphone
    /// is sent all the time.
    pub push_to_talk: bool,
    /// Without push to talk, the open microphone is sent only while its level reaches this
    /// many dBFS, with a hold after it. Absent: all of it is sent.
    pub threshold: Option<i16>,
}

/// What the person and the server have set for this device in the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Controls {
    /// The person closed the microphone.
    pub muted: bool,
    /// The person turned the sound off.
    pub deafened: bool,
    /// The server closed every sound source of the person (ADR 0510).
    pub microphone_blocked: bool,
    /// A moderator blocked the sound. The client applies it (ADR 0503).
    pub sound_blocked: bool,
    /// The camera is not published: the server has not listed the seat of this device, or
    /// the events up to the answer that gave the seat were not read (ADR 0785).
    pub camera_held: bool,
    /// The permissions of the voice channel require push-to-talk, whatever the person
    /// chose (ADR 0790).
    pub push_to_talk: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// No connection was made, or it ended and the call library gave up.
    Failed,
    /// The media server removed this participant or closed the room.
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    /// The connection is interrupted and the call library restores it.
    Reconnecting,
    /// The connection has ended. It starts again only with a new token.
    Lost(Lost),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicrophoneState {
    /// The microphone is not open: there is no connection, or the server or the media
    /// server does not let this person send it.
    Closed,
    /// The system asks the person for the permission.
    Asking,
    /// The microphone is open. Its frames are sent, or silence while it is muted.
    Running,
    /// The system does not allow this application to use a microphone.
    NoPermission,
    Failed(AudioError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputState {
    Closed,
    Running,
    Failed(AudioError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineState {
    pub camera: crate::camera::CameraState,
    pub cameras: Vec<AccountId>,
    pub connection: Connection,
    /// The number of the media connection that `connection` describes. Each connection
    /// that the engine starts has the next number.
    pub attempt: u64,
    pub microphone: MicrophoneState,
    /// The microphone permission as the system held it when the engine last read it.
    pub access: MicrophoneAccess,
    /// The microphone track is published in the room.
    pub published: bool,
    pub input_device: Option<DeviceInfo>,
    /// After a failure of the input stream the engine opened the microphone on another
    /// device than before. It sends nothing from it until the person's own setting was
    /// closed once: the person did not choose that device for the call (ADR 0794).
    pub input_replaced: bool,
    /// Strong noise suppression is paused because this computer did not keep up with it, and
    /// the standard one is used (ADR 0733).
    pub strong_paused: bool,
    pub output: OutputState,
    pub output_device: Option<DeviceInfo>,
    /// The shares of this device by their slots.
    pub own_shares: BTreeMap<u8, ShareState>,
    /// How many shares this device can run at once in the call (ADR 0502).
    pub share_limit: u8,
    /// Why the last share of this device that ended by itself ended. It stays until the
    /// person starts a share, stops one, or puts the statement away.
    pub share_ended: Option<CaptureNotice>,
    /// The shares of the other people, in the order in which they were seen.
    pub shares: Vec<SeenShare>,
    /// The share whose picture and sound the person gets now.
    pub share_sounds: HashMap<ShareId, junto_client_core::voice::ShareSound>,
    pub watched: Option<ShareId>,
    /// The media server lets this device send the soundboard track now (ADR 0709).
    pub soundboard_allowed: bool,
}

/// The level of one person: the share of a meter from 0 to 1, and whether the person
/// speaks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PersonLevel {
    pub level: f32,
    pub speaking: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Levels {
    pub last_microphone_speech: Option<std::time::Instant>,
    /// The microphone after the processing, also while it is muted.
    pub input: f32,
    /// Local input with an independent echo filter, also while the sending gate is closed.
    pub speech_input: f32,
    /// What this device sends.
    pub own: PersonLevel,
    /// The other people whose sound arrives.
    pub people: HashMap<AccountId, PersonLevel>,
}

/// The devices, the permission and the screen capture that an engine uses.
#[derive(Clone)]
pub struct EngineOptions {
    pub camera: Arc<dyn crate::camera::CameraCapture>,
    pub host: Arc<dyn AudioHost>,
    pub permission: Arc<dyn MicrophonePermission>,
    pub capture: Arc<dyn ScreenCapture>,
}

/// What the person set for the shares of a call.
#[derive(Debug, Clone, PartialEq)]
pub struct Watching {
    /// The share that the person chose to watch. Absent: no choice was made.
    pub choice: Option<ShareId>,
    /// The volume of the sound of the watched share: 1.0 is 100 %, and 0.0 is its mute.
    pub volume: f32,
    /// Saved sound settings of this server, present before the connection starts.
    pub sounds: HashMap<AccountId, junto_client_core::voice::ShareSound>,
}

impl Default for Watching {
    fn default() -> Self {
        Self {
            choice: None,
            volume: 1.0,
            sounds: HashMap::new(),
        }
    }
}

enum Command {
    /// The number is the count of camera stops when the start was asked for.
    StartCamera(Option<String>, u64),
    StopCamera,
    /// The number is the count of closes of the microphone when the controls were sent.
    Controls(Controls, u64),
    /// The number is the count of closes of the microphone when the key state was sent.
    Talking(bool, u64),
    Volume(AccountId, f32),
    Config(VoiceConfig),
    Reconnect(MediaJoin),
    RetryMicrophone,
    /// The person chose strong noise suppression again.
    ResumeStrong,
    /// The numbers are the counts of the stops of each slot when the start was asked for.
    StartShare(CaptureRequest, [u64; MAX_SLOTS]),
    /// Ends the own share of a slot, or every own share, and puts away the statement that
    /// a share ended by itself.
    StopShare(Option<u8>),
    /// Puts away the statement that a share ended by itself.
    ForgetShareEnd(u64),
    Watch(Option<ShareId>),
    StopWatching,
    ShareVolume(f32),
    ShareSound(ShareId, junto_client_core::voice::ShareSound),
    ShareSoundDefault(AccountId, junto_client_core::voice::ShareSound),
    ViewSize(u32, u32),
    CameraViews(HashMap<Person, (u32, u32)>),
    Soundboard(soundboard::Message),
    /// Makes the call library connect anew and publish its tracks again, as it does by
    /// itself after some interruptions.
    #[cfg(feature = "test-support")]
    SimulateFullReconnect,
    /// The publications of the microphone get no answer, or get one again, for a test.
    #[cfg(feature = "test-support")]
    LoseRequests(bool),
    #[cfg(feature = "test-support")]
    SimulateConnectionLoss,
    #[cfg(feature = "test-support")]
    Statistics(statistics::Reply),
    #[cfg(feature = "test-support")]
    SoundCheck(statistics::SoundReply),
    #[cfg(feature = "test-support")]
    CameraCheck(statistics::CameraReply),
    /// Holds the task of the engine: it tells the first value, and waits until the second
    /// one ends.
    #[cfg(feature = "test-support")]
    Hold(oneshot::Sender<()>, oneshot::Receiver<()>),
    /// As `Hold`, at the end of the turn of the task in which the engine counts the next
    /// replacement of the input device. The first value tells that the engine took this.
    #[cfg(feature = "test-support")]
    HoldAtReplacement(oneshot::Sender<()>, EngineHold),
    Close(oneshot::Sender<()>),
}

/// What holds the task of the engine: it tells the first value, and waits until the second
/// one ends.
#[cfg(feature = "test-support")]
type EngineHold = (oneshot::Sender<()>, oneshot::Receiver<()>);

type Events = mpsc::UnboundedReceiver<RoomEvent>;

enum Internal {
    CameraStarted(u64),
    CameraEnded(u64, crate::camera::CameraError),
    CameraPublished(u64, u64, u64, Result<LocalTrackPublication, String>),
    CameraDue(u64, TrackSid),
    Connected(u64, Result<(Room, Events), String>),
    /// The call library took the track permissions of a number, in a connection.
    PermissionsApplied(u64, u64, Result<(), String>),
    /// The time of a share to wait for its track permissions has passed.
    SharePermissionsDue(u64),
    Permission(MicrophoneAccess),
    InputFailed(u64, AudioError),
    OutputFailed(u64, AudioError),
    Published(u64, Result<LocalTrackPublication, Unpublished>),
    PublishRetry(u64),
    /// The capture of a share has answered. The share holds the answer.
    ShareStarted(u64),
    ShareEnded(u64, CaptureError),
    /// The pictures of the capture of a share have a new size.
    ShareSized(u64),
    /// A refused set of the bitrate of the picture track of a share is tried once more.
    ShareBitrateAgain(u64),
    /// The media server answered the publication again of the picture track of a share in
    /// the codec of its new size: the generation of the share and the number of the
    /// publication.
    ShareReplacementPublished(u64, u64, Result<LocalTrackPublication, String>),
    ShareStopFailed(CaptureNotice),
    SharePicturePublished(u64, Result<LocalTrackPublication, String>),
    ShareSoundPublished((u64, u64), Result<LocalTrackPublication, String>),
    ShareSoundRetry(u64),
    ShareTrackDue(u64, u64, ShareTrack),
    /// The time for the microphone track to return has passed.
    MicrophoneDue(u64),
    /// The time that a camera capture may wait for a media connection has passed: the
    /// number of the wait.
    CameraIdle(u64),
    SharePictureSize(TrackSid, (u32, u32)),
}

/// What an engine was asked for, as a test of the calls reads it.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    Controls(Controls),
    /// The talk key, with the count of closes that the request carried.
    Talking(bool, u64),
    Camera,
    Microphone,
    Share,
}

/// True when the microphone that opened took the place of the microphone of the call
/// without a choice of the person: the call sent from `used` before, and the device that
/// opened is neither that one nor the one that the person chose in the sound settings. A
/// chosen device that was absent and is there again is the choice of the person.
fn replaces(used: Option<&DeviceId>, opened: &DeviceId, chosen: Option<&DeviceId>) -> bool {
    used.is_some_and(|used| used != opened) && chosen != Some(opened)
}

/// How often the camera and the share of an engine were stopped from its handle. A capture
/// holds the count of its start; its frames are dropped from the moment at which the count
/// is another one, before the engine task has taken the stop (ADR 0794).
#[derive(Debug, Default)]
pub(crate) struct Stops {
    pub(crate) camera: AtomicU64,
    /// The stops of the own share of each slot.
    pub(crate) shares: [AtomicU64; MAX_SLOTS],
}

impl Stops {
    pub(crate) fn share(&self, slot: u8) -> u64 {
        self.shares
            .get(usize::from(slot))
            .map_or(0, |stops| stops.load(Ordering::Relaxed))
    }

    fn stop_shares(&self, slot: Option<u8>) {
        for (index, stops) in self.shares.iter().enumerate() {
            if slot.is_none_or(|slot| usize::from(slot) == index) {
                stops.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The media connection of one call. Dropping it ends the connection.
pub struct Engine {
    link: Arc<CaptureLink>,
    stops: Arc<Stops>,
    #[cfg(test)]
    asked: Arc<Mutex<Vec<Asked>>>,
    #[cfg(test)]
    processor: Arc<Processor>,
    camera_pictures: watch::Receiver<HashMap<Person, Arc<VideoPicture>>>,
    commands: mpsc::UnboundedSender<Command>,
    state: watch::Receiver<EngineState>,
    levels: watch::Receiver<Levels>,
    main_picture: watch::Receiver<Option<MainPicture>>,
    small_pictures: watch::Receiver<HashMap<ShareId, Arc<VideoPicture>>>,
    /// Holds the track permissions of the room back while it holds `true` (a test sets it).
    #[cfg(feature = "test-support")]
    permissions_held: Arc<watch::Sender<bool>>,
    /// The rule of the encoders of the picture tracks of the shares (a test sets it).
    #[cfg(feature = "test-support")]
    encoder_rule: Arc<watch::Sender<sent::EncoderRule>>,
}

impl Engine {
    #[cfg(test)]
    fn asked_for(&self, asked: Asked) {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(asked);
    }

    /// Everything that this engine was asked for, in its order.
    #[cfg(test)]
    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn start_camera(&self, device: Option<String>) {
        #[cfg(test)]
        self.asked_for(Asked::Camera);
        let stops = self.stops.camera.load(Ordering::Relaxed);
        let _ = self.commands.send(Command::StartCamera(device, stops));
    }
    /// Stops the camera. Its frames are dropped from now on.
    pub fn stop_camera(&self) {
        self.stops.camera.fetch_add(1, Ordering::Relaxed);
        let _ = self.commands.send(Command::StopCamera);
    }
    /// The gate of the microphone of this engine. Who closes it stops the frames at once.
    pub(crate) fn gate(&self) -> Arc<CaptureLink> {
        self.link.clone()
    }
    pub fn camera_pictures(&self) -> watch::Receiver<HashMap<Person, Arc<VideoPicture>>> {
        self.camera_pictures.clone()
    }
    /// Starts the connection on `runtime`. The result is in [`Engine::state`].
    pub fn start(
        runtime: &tokio::runtime::Handle,
        options: EngineOptions,
        join: MediaJoin,
        config: VoiceConfig,
        controls: Controls,
        volumes: HashMap<AccountId, f32>,
        watching: Watching,
    ) -> Self {
        let access = options.permission.state();
        let (state, state_seen) = watch::channel(EngineState {
            camera: crate::camera::CameraState::Off,
            cameras: Vec::new(),
            connection: Connection::Connecting,
            attempt: 0,
            microphone: MicrophoneState::Closed,
            access,
            published: false,
            input_device: None,
            input_replaced: false,
            strong_paused: false,
            output: OutputState::Closed,
            output_device: None,
            own_shares: BTreeMap::new(),
            share_limit: join.shares.clamp(1, MAX_SHARES),
            share_ended: None,
            shares: Vec::new(),
            share_sounds: HashMap::new(),
            watched: None,
            soundboard_allowed: false,
        });
        let pictures = Pictures {
            receiving: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            main: Arc::new(watch::Sender::new(None)),
            small: Arc::new(watch::Sender::new(HashMap::new())),
        };
        let (main_picture, small_pictures) =
            (pictures.main.subscribe(), pictures.small.subscribe());
        let (levels, levels_seen) = watch::channel(Levels::default());
        let (commands, taken) = mpsc::unbounded_channel();
        let (internal, internal_taken) = mpsc::unbounded_channel();
        let (frames, frames_taken) = mpsc::channel(WAITING_FRAMES);
        let source: Arc<Mutex<Option<NativeAudioSource>>> = Arc::default();
        let link = Arc::new(CaptureLink::default());
        let stops = Arc::new(Stops::default());
        let pump = runtime.spawn(pump(
            FrameQueue::new(link.clone(), frames_taken),
            source.clone(),
        ));
        let camera_pictures = watch::Sender::new(HashMap::new());
        let camera_seen = camera_pictures.subscribe();
        let permissions_held = Arc::new(watch::Sender::new(false));
        let encoder_rule = Arc::new(watch::Sender::new(sent::EncoderRule::default()));
        let processor = Arc::new(Processor::new(config.processing));
        let actor = Actor {
            id: NEXT_ENGINE.fetch_add(1, Ordering::Relaxed),
            camera: None,
            camera_generation: 0,
            camera_views: None,
            remote_cameras: HashMap::new(),
            camera_pictures,
            runtime: runtime.clone(),
            options,
            config: config.clone(),
            controls,
            talking: false,
            volumes,
            state,
            levels,
            internal,
            processor: processor.clone(),
            mixer: Mixer::shared(),
            link: link.clone(),
            stops: stops.clone(),
            input_held: false,
            #[cfg(feature = "test-support")]
            replacement_hold: (None, None),
            input_used: None,
            camera_wait: (0, false),
            #[cfg(feature = "test-support")]
            camera_answers: 0,
            frames,
            source,
            pump,
            room: None,
            connected_at: None,
            attempt: 0,
            capture: None,
            capture_generation: 0,
            capture_recovered: None,
            capture_stopped: false,
            asking: false,
            playout: None,
            playout_generation: 0,
            playout_recovered: None,
            publication: Publication::None,
            publish_generation: 0,
            silence: Silence::default(),
            #[cfg(feature = "test-support")]
            requests_lost: false,
            microphone_returns: None,
            remotes: HashMap::new(),
            own_shares: BTreeMap::new(),
            share_limit: join.shares.clamp(1, MAX_SHARES),
            share_ended: None,
            share_generation: 0,
            replacements: 0,
            permissions: None,
            permissions_told: None,
            permissions_sent: 0,
            permissions_applied: 0,
            permissions_held: permissions_held.clone(),
            encoder_rule: encoder_rule.clone(),
            arriving: HashSet::new(),
            remote_pictures: HashMap::new(),
            remote_sounds: HashMap::new(),
            share_order: 0,
            watch_choice: watching.choice,
            watch_stopped: false,
            share_volume: watching.volume.clamp(0.0, MAX_GAIN),
            share_sounds: HashMap::new(),
            share_sound_defaults: watching.sounds,
            view_size: DEFAULT_VIEW,
            view: watch::Sender::new(View {
                watched: None,
                size: DEFAULT_VIEW,
            }),
            pictures,
            soundboard: soundboard::State::new(commands.downgrade()),
        };
        runtime.spawn(actor.run(join, taken, internal_taken));
        Self {
            link,
            stops,
            #[cfg(test)]
            asked: Arc::default(),
            #[cfg(test)]
            processor,
            camera_pictures: camera_seen,
            commands,
            state: state_seen,
            levels: levels_seen,
            main_picture,
            small_pictures,
            #[cfg(feature = "test-support")]
            permissions_held,
            #[cfg(feature = "test-support")]
            encoder_rule,
        }
    }

    /// Makes the shares of this engine choose a second VP8 encoder for pictures wider than
    /// `width`, or the encoder of the system again with `None`, for a test of the publication
    /// again in the codec of a new size on every system (ADR 0737).
    #[cfg(feature = "test-support")]
    pub fn set_second_encoder_above(&self, width: Option<u32>) {
        self.encoder_rule.send_replace(sent::EncoderRule {
            second_above: width,
        });
    }

    /// Holds back the track permissions of the room, or applies them again, for a test.
    #[cfg(feature = "test-support")]
    pub fn hold_permissions(&self, held: bool) {
        self.permissions_held.send_replace(held);
    }

    /// The picture of the share that the person watches, at the size of its drawing.
    pub fn main_picture(&self) -> watch::Receiver<Option<MainPicture>> {
        self.main_picture.clone()
    }

    /// A small picture of each share of the call, made again about once a second.
    pub fn small_pictures(&self) -> watch::Receiver<HashMap<ShareId, Arc<VideoPicture>>> {
        self.small_pictures.clone()
    }

    /// Starts a share of this device in its lowest free slot; the shares that run go on.
    /// The result is in [`EngineState::own_shares`], or in [`EngineState::share_ended`]
    /// when the person runs `MAX_SHARES` shares already.
    pub fn start_share(&self, request: CaptureRequest) {
        #[cfg(test)]
        self.asked_for(Asked::Share);
        let stops =
            std::array::from_fn(|slot| u8::try_from(slot).map_or(0, |slot| self.stops.share(slot)));
        let _ = self.commands.send(Command::StartShare(request, stops));
    }

    /// Ends the share of this device in `slot`, or every share without a slot, and puts
    /// away the statement that one ended. Its pictures and its sound are dropped from now
    /// on.
    pub fn stop_share(&self, slot: Option<u8>) {
        self.stops.stop_shares(slot);
        let _ = self.commands.send(Command::StopShare(slot));
    }

    /// Puts away the statement that a share ended by itself. The shares that run go on.
    pub fn forget_share_end(&self, generation: u64) {
        let _ = self.commands.send(Command::ForgetShareEnd(generation));
    }

    /// The share that the person chose to watch.
    pub fn watch(&self, choice: Option<ShareId>) {
        let _ = self.commands.send(Command::Watch(choice));
    }

    pub fn stop_watching(&self) {
        let _ = self.commands.send(Command::StopWatching);
    }

    /// The volume of the sound of the watched share: 1.0 is 100 %.
    pub fn set_share_volume(&self, gain: f32) {
        let _ = self.commands.send(Command::ShareVolume(gain));
    }

    pub fn set_share_sound(&self, share: ShareId, sound: junto_client_core::voice::ShareSound) {
        let _ = self.commands.send(Command::ShareSound(share, sound));
    }

    pub fn set_share_sound_default(
        &self,
        account: AccountId,
        sound: junto_client_core::voice::ShareSound,
    ) {
        let _ = self
            .commands
            .send(Command::ShareSoundDefault(account, sound));
    }

    /// The size in pixels inside which the interface draws the camera of each person.
    pub fn set_camera_views(&self, views: HashMap<Person, (u32, u32)>) {
        let _ = self.commands.send(Command::CameraViews(views));
    }

    pub fn set_view_size(&self, width: u32, height: u32) {
        let _ = self.commands.send(Command::ViewSize(width, height));
    }

    /// The publications of the microphone get no answer, as from a media server that has
    /// stopped to read the requests of this participant, or get one again, for a test.
    #[cfg(feature = "test-support")]
    pub fn lose_requests(&self, lost: bool) {
        let _ = self.commands.send(Command::LoseRequests(lost));
    }

    /// Makes the call library connect anew and publish its tracks again, for a test.
    #[cfg(feature = "test-support")]
    pub fn simulate_full_reconnect(&self) {
        let _ = self.commands.send(Command::SimulateFullReconnect);
    }
    #[cfg(feature = "test-support")]
    pub fn simulate_connection_loss(&self) {
        let _ = self.commands.send(Command::SimulateConnectionLoss);
    }

    pub fn state(&self) -> watch::Receiver<EngineState> {
        self.state.clone()
    }

    pub fn levels(&self) -> watch::Receiver<Levels> {
        self.levels.clone()
    }

    pub fn set_controls(&self, controls: Controls) {
        self.set_controls_at(controls, self.link.stops());
    }

    /// As [`Engine::set_controls`], for a sender that read what the controls tell when the
    /// count of closes of the microphone was `read` ([`Engine::stops`]). A close of the
    /// microphone does not wait for the engine task; an open does, and an open that was
    /// read before a later close does not open after it.
    pub fn set_controls_at(&self, controls: Controls, read: u64) {
        #[cfg(test)]
        self.asked_for(Asked::Controls(controls));
        let closes = controls.muted || controls.microphone_blocked;
        let stops = self.link.count_for(closes, read);
        let _ = self.commands.send(Command::Controls(controls, stops));
    }

    /// As [`Engine::set_controls_at`], for the controls of a call whose closes of the
    /// microphone the calls made on the gate already, also those of a block: the controls
    /// carry `stops`, the count with which the calls opened the microphone, and the gate
    /// opens only while no close came after it (ADR 0794).
    pub fn set_controls_counted(&self, controls: Controls, stops: u64) {
        #[cfg(test)]
        self.asked_for(Asked::Controls(controls));
        let _ = self.commands.send(Command::Controls(controls, stops));
    }

    /// The count of closes of the microphone from outside the engine task.
    pub fn stops(&self) -> u64 {
        self.link.stops()
    }

    /// The push-to-talk key is held or released. A release stops the frames at once.
    pub fn set_talking(&self, talking: bool) {
        self.set_talking_at(talking, self.link.count_for(!talking, self.link.stops()));
    }

    /// As [`Engine::set_talking`], for a sender that took the press or the release of the
    /// key when the count of closes of the microphone was `stops`, and that counted the
    /// release itself ([`CaptureLink::stop_now`]). A press that was taken before a later
    /// release does not open after it.
    pub fn set_talking_at(&self, talking: bool, stops: u64) {
        #[cfg(test)]
        self.asked_for(Asked::Talking(talking, stops));
        let _ = self.commands.send(Command::Talking(talking, stops));
    }

    /// The volume of one person: 1.0 is 100 %, and 2.0 is the most.
    pub fn set_volume(&self, account_id: AccountId, gain: f32) {
        let _ = self.commands.send(Command::Volume(account_id, gain));
    }

    pub fn set_config(&self, config: VoiceConfig) {
        let _ = self.commands.send(Command::Config(config));
    }

    /// Connects again with a new token, after the connection was lost.
    pub fn reconnect(&self, join: MediaJoin) {
        let _ = self.commands.send(Command::Reconnect(join));
    }

    /// Opens the microphone again after it failed or was refused: the person changed the
    /// permission or connected a device.
    pub fn retry_microphone(&self) {
        #[cfg(test)]
        self.asked_for(Asked::Microphone);
        let _ = self.commands.send(Command::RetryMicrophone);
    }

    #[cfg(test)]
    pub(crate) fn processor(&self) -> Arc<Processor> {
        self.processor.clone()
    }

    /// Ends a pause of strong noise suppression, because the person chose it again.
    pub fn resume_strong(&self) {
        let _ = self.commands.send(Command::ResumeStrong);
    }

    /// Leaves the room and closes the devices. Nothing of this device is sent from now on.
    pub fn close(self) -> impl Future<Output = ()> + Send + 'static {
        self.link.stop_now();
        self.stops.camera.fetch_add(1, Ordering::Relaxed);
        self.stops.stop_shares(None);
        let (done, closed) = oneshot::channel();
        let _ = self.commands.send(Command::Close(done));
        async move {
            let _ = closed.await;
        }
    }
}

/// Gives the frames of the microphone to the audio source of the published track.
async fn pump(mut frames: FrameQueue, source: Arc<Mutex<Option<NativeAudioSource>>>) {
    while let Some(samples) = frames.next().await {
        let current = source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(current) = current else {
            continue;
        };
        let frame = AudioFrame {
            data: samples.into(),
            sample_rate: SAMPLE_RATE,
            num_channels: 1,
            samples_per_channel: FRAME_SAMPLES as u32,
        };
        match current.capture_frame(&frame).await {
            Ok(()) => frames.taken(),
            Err(error) => {
                tracing::debug!(error = %error.message, "a frame of the microphone was not taken");
            }
        }
    }
}

/// The account of a participant: the first part of its identity (ADR 0508).
pub fn account_of(identity: &str) -> Option<AccountId> {
    identity.split(':').next()?.parse().ok()
}

enum Publication {
    None,
    Publishing,
    Published(LocalTrackPublication),
}

/// One remote audio track that is played.
struct Remote {
    account_id: Option<AccountId>,
    level: Arc<LevelCell>,
    speaking: Arc<std::sync::atomic::AtomicBool>,
    gain: watch::Sender<f32>,
    task: JoinHandle<()>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Actor {
    id: u64,
    camera: Option<OwnCamera>,
    camera_generation: u64,
    camera_views: Option<HashMap<Person, (u32, u32)>>,
    remote_cameras: HashMap<TrackSid, RemoteCamera>,
    camera_pictures: watch::Sender<HashMap<Person, Arc<VideoPicture>>>,
    runtime: tokio::runtime::Handle,
    options: EngineOptions,
    config: VoiceConfig,
    controls: Controls,
    talking: bool,
    volumes: HashMap<AccountId, f32>,
    state: watch::Sender<EngineState>,
    levels: watch::Sender<Levels>,
    internal: mpsc::UnboundedSender<Internal>,
    processor: Arc<Processor>,
    mixer: Arc<Mixer>,
    link: Arc<CaptureLink>,
    stops: Arc<Stops>,
    /// The microphone runs on another device than the call used before, and nothing is
    /// sent from it until the person's own setting was closed once.
    input_held: bool,
    /// The hold that waits for the next replacement of the input device, and the one that
    /// holds the task at the end of the turn that counted it, for a test.
    #[cfg(feature = "test-support")]
    replacement_hold: (Option<EngineHold>, Option<EngineHold>),
    /// The input device that the call opened last.
    input_used: Option<DeviceId>,
    /// The wait of a camera for a media connection: its number, and whether its time
    /// runs. A connection ends the wait.
    camera_wait: (u64, bool),
    /// The answers of the media server to publications of the camera that were taken. Only
    /// the camera check of the tests reads it.
    #[cfg(feature = "test-support")]
    camera_answers: u64,
    frames: mpsc::Sender<Frame>,
    source: Arc<Mutex<Option<NativeAudioSource>>>,
    pump: JoinHandle<()>,
    room: Option<Room>,
    /// When the current media connection was made.
    connected_at: Option<Instant>,
    /// Counts the connections that were started. The result of an earlier one is not used.
    attempt: u64,
    capture: Option<OpenStream>,
    capture_generation: u64,
    /// When the engine opened the microphone again after a failure of its stream.
    capture_recovered: Option<Instant>,
    /// The microphone failed and is opened again only when the person acts.
    capture_stopped: bool,
    asking: bool,
    playout: Option<OpenStream>,
    playout_generation: u64,
    playout_recovered: Option<Instant>,
    publication: Publication,
    publish_generation: u64,
    silence: Silence,
    #[cfg(feature = "test-support")]
    requests_lost: bool,
    /// The identifier of the microphone track that the call library withdrew and
    /// publishes again.
    microphone_returns: Option<TrackSid>,
    remotes: HashMap<TrackSid, Remote>,
    /// The shares of this device by their slots.
    own_shares: BTreeMap<u8, OwnShare>,
    /// How many shares this device can run at once in the call.
    share_limit: u8,
    /// The work that applies the track permissions of the room, and the permissions that
    /// it was sent last (ADR 0510).
    permissions: Option<mpsc::UnboundedSender<(u64, permissions::Permissions)>>,
    permissions_told: Option<permissions::Permissions>,
    /// The number of the permissions sent last, and of those that the call library took
    /// last, in this connection.
    permissions_sent: u64,
    permissions_applied: u64,
    permissions_held: Arc<watch::Sender<bool>>,
    /// The rule of the encoders of the picture tracks of the shares.
    encoder_rule: Arc<watch::Sender<sent::EncoderRule>>,
    /// The share tracks whose publication has not answered and that no share uses any more.
    arriving: HashSet<share::Arriving>,
    /// Why the last own share that ended by itself ended, until the person acts.
    share_ended: Option<CaptureNotice>,
    /// Counts the shares that were started. The result of an earlier one is not used.
    share_generation: u64,
    /// The number of the last publication again of the picture track of a share in another
    /// codec (ADR 0737).
    replacements: u64,
    remote_pictures: HashMap<TrackSid, RemotePicture>,
    remote_sounds: HashMap<TrackSid, RemoteSound>,
    share_order: u64,
    watch_choice: Option<ShareId>,
    watch_stopped: bool,
    share_volume: f32,
    share_sounds: HashMap<ShareId, junto_client_core::voice::ShareSound>,
    share_sound_defaults: HashMap<AccountId, junto_client_core::voice::ShareSound>,
    /// The size in pixels inside which the interface draws the watched share.
    view_size: (u32, u32),
    view: watch::Sender<View>,
    pictures: Pictures,
    soundboard: soundboard::State,
}

fn recent(at: Option<Instant>) -> bool {
    at.is_some_and(|at| at.elapsed() < RECOVERY_SPAN)
}

/// Leaves a room. The call library waits for the media server to confirm the leave.
async fn close_room(room: Room) {
    let leave = async move { tokio::time::timeout(ROOM_LEAVE_END, room.close()).await };
    match within(ROOM_CLOSE_LIMIT, leave).await {
        Some(Ok(Ok(()))) => {}
        Some(Ok(Err(error))) => tracing::debug!(%error, "the room was not left in order"),
        Some(Err(_)) | None => {
            tracing::warn!("the media server did not confirm that the room was left");
        }
    }
}

/// Why a publication of the microphone failed.
#[derive(Debug, PartialEq, Eq)]
enum Unpublished {
    NoAnswer,
    Refused(String),
}

impl Unpublished {
    /// The call library ends a request without an answer itself, with an error of this text.
    fn of(error: String) -> Self {
        if error.contains("no response received from the server") {
            Self::NoAnswer
        } else {
            Self::Refused(error)
        }
    }
}

/// The publications of the microphone in a row that got no answer. LiveKit can stop to read
/// the requests of a participant while the connection stays open; only a new connection
/// helps (ADR 0733).
#[derive(Debug, Default)]
struct Silence {
    unanswered: u32,
    /// A new connection was made for this silence. A publication without an answer can also
    /// come from a permission that the media server took away, so no second one follows
    /// before a publication succeeds.
    connected_anew: bool,
}

impl Silence {
    /// The connection was interrupted or ended: the requests before it tell nothing about the
    /// next one.
    fn interrupted(&mut self) {
        self.unanswered = 0;
    }

    /// Counts a failed publication, and states whether to make a new connection.
    fn after(&mut self, no_answer: bool) -> bool {
        self.unanswered = if no_answer { self.unanswered + 1 } else { 0 };
        if self.unanswered < UNANSWERED_LIMIT || self.connected_anew {
            return false;
        }
        self.unanswered = 0;
        self.connected_anew = true;
        true
    }
}

/// Awaits the making of a media connection. On macOS it writes a warning when the system
/// refused condition waits meanwhile (ADR 0786). The count is of the whole program:
/// another connection that was made at the same time is counted too.
pub(crate) async fn connecting<T>(connection: impl Future<Output = T>) -> T {
    #[cfg(target_os = "macos")]
    let refused = crate::condition_wait::refused();
    let result = connection.await;
    #[cfg(target_os = "macos")]
    {
        let refused = crate::condition_wait::refused() - refused;
        if refused > 0 {
            tracing::warn!(
                refused,
                "the system refused condition waits while the media connection was made"
            );
        }
    }
    result
}

/// Waits for `work` for at most `limit`. The work goes on when the wait has ended: the
/// leave of a room that is cut off between two of its steps leaves the media connection
/// half closed. Absent when the limit passed or the work failed.
async fn within<T: Send + 'static>(
    limit: Duration,
    work: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    tokio::time::timeout(limit, tokio::spawn(work))
        .await
        .ok()?
        .ok()
}

/// Ends a queue and returns what was sent and not taken. A sender finds the queue closed
/// from now on and keeps what it wanted to send.
fn ended<T>(queue: &mut mpsc::UnboundedReceiver<T>) -> Vec<T> {
    queue.close();
    let mut left = Vec::new();
    while let Ok(item) = queue.try_recv() {
        left.push(item);
    }
    left
}

async fn next_event(events: &mut Option<Events>) -> Option<RoomEvent> {
    match events {
        Some(events) => events.recv().await,
        None => std::future::pending().await,
    }
}

impl Actor {
    #[tracing::instrument(name = "media_engine", skip_all, fields(engine = self.id))]
    async fn run(
        mut self,
        join: MediaJoin,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut internal: mpsc::UnboundedReceiver<Internal>,
    ) {
        let mut events: Option<Events> = None;
        let mut tick = tokio::time::interval(LEVEL_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut camera_tick = tokio::time::interval(Duration::from_millis(33));
        camera_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut diagnostic_tick = tokio::time::interval(DIAGNOSTIC_INTERVAL);
        diagnostic_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        self.connect(join);
        let done = loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Close(done)) => break Some(done),
                    Some(command) => self.command(command, &mut events).await,
                    // The engine was dropped.
                    None => break None,
                },
                Some(message) = internal.recv() => self.internal(message, &mut events).await,
                event = next_event(&mut events) => match event {
                    Some(event) => self.event(event, &mut events).await,
                    None => self.lost(Lost::Failed, &mut events).await,
                },
                _ = tick.tick() => {
                    self.tell_levels();
                    self.tell_strong_paused();
                }
                _ = camera_tick.tick() => self.draw_cameras(),
                _ = diagnostic_tick.tick() => {
                    if self.room.is_some() && tracing::enabled!(tracing::Level::INFO) {
                        tracing::info!(attempt = self.attempt, sound = %self.sound_snapshot(), "call sound progress");
                    }
                },
            }
            #[cfg(feature = "test-support")]
            if let Some((held, released)) = self.replacement_hold.1.take() {
                let _ = held.send(());
                let _ = released.await;
            }
        };
        self.leave(&mut events).await;
        tracing::info!("the media engine finished leaving its room");
        self.pump.abort();
        // A media connection that was made while the engine ended is left as every
        // other one: a connection that is only dropped stays in the room. A connection
        // that is made later is left by the work that makes it.
        for message in ended(&mut internal) {
            if let Internal::Connected(_, Ok((room, _))) = message {
                close_room(room).await;
            }
        }
        if let Some(done) = done {
            let _ = done.send(());
        }
    }

    fn change(&self, change: impl FnOnce(&mut EngineState)) {
        self.state.send_if_modified(|state| {
            let before = state.clone();
            change(state);
            if before.connection != state.connection
                || before.microphone != state.microphone
                || before.output != state.output
                || before.published != state.published
            {
                tracing::info!(attempt = self.attempt, connection = ?state.connection,
                    microphone = ?state.microphone, output = ?state.output,
                    published = state.published, "call sound state changed");
            }
            *state != before
        });
    }

    fn connection(&self) -> Connection {
        self.state.borrow().connection
    }

    fn connect(&mut self, join: MediaJoin) {
        self.attempt += 1;
        let attempt = self.attempt;
        self.share_limit = join.shares.clamp(1, MAX_SHARES);
        let limit = self.share_limit;
        self.change(|state| {
            state.connection = Connection::Connecting;
            state.attempt = attempt;
            state.share_limit = limit;
        });
        let internal = self.internal.clone();
        self.runtime.spawn(async move {
            let mut options = RoomOptions::default();
            options.auto_subscribe = false;
            let connection = Room::connect(&join.url, join.token.expose(), options);
            let result = connecting(connection)
                .await
                .map_err(|error| error.to_string());
            if let Err(Internal::Connected(_, Ok((room, _)))) = internal
                .send(Internal::Connected(attempt, result))
                .map_err(|unsent| unsent.0)
            {
                // The engine ended while the connection was made.
                close_room(room).await;
            }
        });
    }

    async fn command(&mut self, command: Command, events: &mut Option<Events>) {
        match command {
            Command::StartCamera(device, stops) => self.start_camera(device, stops),
            Command::StopCamera => self.end_camera(None),
            Command::Controls(controls, stops) => {
                let before = std::mem::replace(&mut self.controls, controls);
                if controls.muted && self.input_held {
                    // The person's own setting is closed: it holds the microphone now. The
                    // replacement was counted when it opened (ADR 0739).
                    self.input_held = false;
                    self.change(|state| state.input_replaced = false);
                }
                if before.microphone_blocked != controls.microphone_blocked {
                    self.sync_microphone();
                    self.sync_share_sound();
                }
                self.sync_gate();
                self.link.take_stops(stops);
                self.sync_sound();
                if before.camera_held && !controls.camera_held {
                    self.publish_camera();
                } else if controls.camera_held && !before.camera_held {
                    self.hold_camera();
                }
            }
            Command::Talking(talking, stops) => {
                self.talking = talking;
                self.sync_gate();
                self.link.take_stops(stops);
            }
            Command::Volume(account_id, gain) => {
                let gain = gain.clamp(0.0, MAX_GAIN);
                self.volumes.insert(account_id, gain);
                for remote in self.remotes.values() {
                    if remote.account_id == Some(account_id) {
                        remote.gain.send_replace(gain);
                    }
                }
            }
            Command::Config(config) => {
                let before = std::mem::replace(&mut self.config, config);
                self.processor.set(self.config.processing);
                // A changed choice opens the device again, also after a failure: the
                // person may have chosen a device that works.
                if before.input_device != self.config.input_device {
                    self.close_capture();
                    self.retry_capture();
                }
                // An output that failed is also opened again by a choice that did not
                // change: the person asks for the device again.
                let failed = matches!(self.state.borrow().output, OutputState::Failed(_));
                if (before.output_device != self.config.output_device || failed) && self.joined() {
                    self.playout_recovered = None;
                    self.open_playout();
                }
                self.sync_gate();
            }
            Command::Reconnect(join) => {
                self.pause_camera();
                self.reset_connection(events).await;
                self.connect(join);
            }
            Command::RetryMicrophone => {
                if self.capture.is_none() {
                    self.change(|state| state.microphone = MicrophoneState::Closed);
                    self.retry_capture();
                }
            }
            Command::ResumeStrong => self.processor.resume_strong_noise_suppression(),
            Command::StartShare(request, stops) => self.start_share(request, stops),
            Command::StopShare(slot) => self.end_share(slot, None),
            Command::ForgetShareEnd(generation) => self.forget_share_end(generation),
            Command::Watch(choice) => self.set_watch(choice),
            Command::StopWatching => self.stop_watching(),
            Command::ShareVolume(gain) => self.set_share_volume(gain),
            Command::ShareSound(share, sound) => self.set_share_sound(share, sound),
            Command::ShareSoundDefault(account, sound) => {
                self.share_sound_defaults.insert(account, sound);
            }
            Command::ViewSize(width, height) => self.set_view_size(width, height),
            Command::CameraViews(views) => self.set_camera_views(views),
            Command::Soundboard(message) => self.soundboard(message),
            #[cfg(feature = "test-support")]
            Command::SimulateConnectionLoss => self.lost(Lost::Failed, events).await,
            #[cfg(feature = "test-support")]
            Command::Statistics(reply) => self.statistics(reply).await,
            #[cfg(feature = "test-support")]
            Command::SoundCheck(reply) => self.sound_check(reply),
            #[cfg(feature = "test-support")]
            Command::CameraCheck(reply) => self.camera_check(reply),
            #[cfg(feature = "test-support")]
            Command::Hold(held, released) => {
                let _ = held.send(());
                let _ = released.await;
            }
            #[cfg(feature = "test-support")]
            Command::HoldAtReplacement(armed, hold) => {
                self.replacement_hold.0 = Some(hold);
                let _ = armed.send(());
            }
            #[cfg(feature = "test-support")]
            Command::SimulateFullReconnect => {
                if let Some(room) = &self.room {
                    let scenario = livekit::SimulateScenario::FullReconnect;
                    if let Err(error) = room.simulate_scenario(scenario).await {
                        tracing::warn!(%error, "the full reconnect was not started");
                    }
                }
            }
            #[cfg(feature = "test-support")]
            Command::LoseRequests(lost) => self.requests_lost = lost,
            // The loop takes this command itself.
            Command::Close(_) => {}
        }
    }

    async fn internal(&mut self, message: Internal, events: &mut Option<Events>) {
        // While the call library still restores the connection, a withdrawn track can return:
        // the time for it begins again.
        if self.connection() == Connection::Reconnecting
            && matches!(
                message,
                Internal::MicrophoneDue(_) | Internal::CameraDue(..) | Internal::ShareTrackDue(..)
            )
        {
            let internal = self.internal.clone();
            self.runtime.spawn(async move {
                tokio::time::sleep(PUBLISH_LIMIT).await;
                let _ = internal.send(message);
            });
            return;
        }
        match message {
            Internal::CameraStarted(generation) => self.camera_started(generation),
            Internal::CameraEnded(generation, error) => self.camera_ended(generation, error),
            Internal::CameraPublished(generation, attempt, round, result) => {
                self.camera_published(generation, attempt, round, result)
            }
            Internal::CameraDue(generation, sid) => self.camera_due(generation, sid),
            Internal::Connected(attempt, result) => {
                if attempt != self.attempt {
                    if let Ok((room, _)) = result {
                        close_room(room).await;
                    }
                    return;
                }
                match result {
                    Ok((room, taken)) => {
                        tracing::info!(room = %room.name(), attempt, "the media connection was made");
                        self.room = Some(room);
                        *events = Some(taken);
                        self.connected_at = Some(Instant::now());
                        self.camera_wait = (self.camera_wait.0 + 1, false);
                        self.change(|state| {
                            state.connection = Connection::Connected;
                            self.tell_soundboard_allowed(state);
                        });
                        self.open_playout();
                        self.sync_microphone();
                        self.publish_camera();
                        self.start_permissions();
                        self.subscribe_remote_tracks();
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the media connection of the call was not made");
                        self.change(|state| state.connection = Connection::Lost(Lost::Failed));
                        self.camera_waits();
                    }
                }
            }
            Internal::PermissionsApplied(attempt, number, result) => {
                self.permissions_applied(attempt, number, result);
            }
            Internal::Permission(access) => {
                self.asking = false;
                self.change(|state| state.access = access);
                self.sync_microphone();
            }
            Internal::InputFailed(generation, error) => {
                if generation == self.capture_generation && self.capture.is_some() {
                    tracing::warn!(%error, "the microphone stopped");
                    self.close_capture();
                    if recent(self.capture_recovered) {
                        self.capture_stopped = true;
                        self.change(|state| state.microphone = MicrophoneState::Failed(error));
                        self.sync_publication();
                    } else {
                        // The list of devices has changed: the open goes to the default
                        // when the chosen device is gone.
                        self.capture_recovered = Some(Instant::now());
                        self.sync_microphone();
                    }
                }
            }
            Internal::OutputFailed(generation, error) => {
                if generation == self.playout_generation && self.playout.is_some() {
                    tracing::warn!(%error, "the sound output stopped");
                    if recent(self.playout_recovered) {
                        self.close_playout();
                        self.change(|state| state.output = OutputState::Failed(error));
                    } else {
                        self.playout_recovered = Some(Instant::now());
                        self.open_playout();
                    }
                }
            }
            Internal::Published(generation, result) => {
                if self.published(generation, result) {
                    tracing::warn!("the media server answers no request of this participant");
                    self.lost(Lost::Failed, events).await;
                }
            }
            Internal::PublishRetry(generation) => {
                if generation == self.publish_generation {
                    self.sync_publication();
                }
            }
            Internal::ShareStarted(generation) => self.share_started(generation),
            Internal::SharePermissionsDue(generation) => self.share_permissions_due(generation),
            Internal::ShareEnded(generation, error) => self.share_ended(generation, error),
            Internal::ShareSized(generation) => self.share_sized(generation),
            Internal::ShareBitrateAgain(generation) => self.share_bitrate_again(generation),
            Internal::ShareReplacementPublished(generation, number, result) => {
                self.share_replacement_published(generation, number, result);
            }
            Internal::ShareStopFailed(error) => {
                self.share_ended = Some(error);
                self.tell_shares();
            }
            Internal::SharePicturePublished(generation, result) => {
                self.share_picture_published(generation, result);
            }
            Internal::ShareSoundPublished(key, result) => self.share_sound_published(key, result),
            Internal::ShareSoundRetry(generation) => self.share_sound_retry(generation),
            Internal::ShareTrackDue(generation, wait, track) => {
                self.share_track_due(generation, wait, track);
            }
            Internal::MicrophoneDue(generation) => {
                if generation == self.publish_generation && self.microphone_returns.is_some() {
                    // The track did not return: it is published anew while the
                    // microphone may be sent.
                    self.forget_publication();
                    self.sync_publication();
                }
            }
            Internal::SharePictureSize(sid, size) => self.picture_size(&sid, size),
            Internal::CameraIdle(wait) => {
                if self.camera_wait == (wait, true) {
                    self.camera_wait.1 = false;
                    if self.camera.is_some() {
                        self.end_camera(Some(crate::camera::CameraError::Interrupted));
                    }
                }
            }
        }
    }

    async fn event(&mut self, event: RoomEvent, events: &mut Option<Events>) {
        // The participants of the room or the tracks of this device change: so can what
        // each participant may receive (ADR 0510). After a new connection of the session
        // the media server is told the permissions again.
        let permissions = matches!(
            &event,
            RoomEvent::ParticipantConnected(_)
                | RoomEvent::ParticipantDisconnected(_)
                | RoomEvent::ParticipantAttributesChanged { .. }
                | RoomEvent::LocalTrackPublished { .. }
                | RoomEvent::LocalTrackUnpublished { .. }
                | RoomEvent::LocalTrackRepublished { .. }
                | RoomEvent::Reconnected
        );
        if matches!(&event, RoomEvent::Reconnected) {
            self.permissions_told = None;
        }
        self.room_event(event, events).await;
        if permissions {
            self.sync_permissions();
        }
    }

    async fn room_event(&mut self, event: RoomEvent, events: &mut Option<Events>) {
        match &event {
            RoomEvent::TrackPublished { publication, .. }
            | RoomEvent::TrackSubscribed { publication, .. }
            | RoomEvent::TrackUnsubscribed { publication, .. }
            | RoomEvent::TrackUnpublished { publication, .. } => {
                tracing::info!(track = %publication.sid(), source = ?publication.source(),
                    subscribed = publication.is_subscribed(), muted = publication.is_muted(),
                    "a remote track changed");
            }
            RoomEvent::TrackSubscriptionFailed {
                track_sid, error, ..
            } => {
                tracing::warn!(track = %track_sid, %error, "a remote track subscription failed");
            }
            _ => {}
        }
        #[cfg(feature = "test-support")]
        {
            self.soundboard.mute_event = match &event {
                RoomEvent::TrackMuted { .. } => Some(true),
                RoomEvent::TrackUnmuted { .. } => Some(false),
                _ => None,
            };
        }
        match event {
            RoomEvent::Reconnecting => {
                self.silence.interrupted();
                self.change(|state| state.connection = Connection::Reconnecting);
            }
            RoomEvent::Reconnected => {
                self.change(|state| state.connection = Connection::Connected);
                self.sync_publication();
                self.subscribe_remote_tracks();
                self.soundboard_room_changed();
            }
            RoomEvent::Disconnected { reason } => {
                let lost = match reason {
                    DisconnectReason::ParticipantRemoved
                    | DisconnectReason::RoomDeleted
                    | DisconnectReason::RoomClosed
                    | DisconnectReason::DuplicateIdentity => Lost::Removed,
                    _ => Lost::Failed,
                };
                tracing::info!(?reason, "the media connection of the call ended");
                self.lost(lost, events).await;
            }
            RoomEvent::ParticipantDisconnected(participant) => {
                self.remote_sharer_left(participant.identity().as_str());
            }
            RoomEvent::TrackPublished {
                publication,
                participant,
            } => {
                self.remote_track_published(publication, participant.identity().as_str());
            }
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Video(track),
                publication,
                participant,
            } => {
                if publication.source() == TrackSource::Camera {
                    self.remote_camera(&track, publication, participant.identity().as_str());
                    return;
                }
                if publication.source() == TrackSource::Screenshare {
                    self.remote_picture(&track, publication, participant.identity().as_str());
                }
            }
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(track),
                publication,
                participant,
            } if publication.source() == TrackSource::ScreenshareAudio => {
                self.remote_sound(&track, publication, participant.identity().as_str());
            }
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(track),
                publication,
                participant,
            } if soundboard::takes(publication.source()) => {
                self.soundboard_received(&track, publication, participant.identity().as_str());
            }
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(track),
                publication,
                participant,
            } => {
                let sid = publication.sid();
                let account_id = account_of(participant.identity().as_str());
                let gain = account_id
                    .and_then(|account_id| self.volumes.get(&account_id).copied())
                    .unwrap_or(1.0);
                let (level, speaking) = (LevelCell::shared(), Arc::default());
                let (gain, gains) = watch::channel(gain);
                let stream = NativeAudioStream::new(
                    track.rtc_track(),
                    SAMPLE_RATE as i32,
                    PLAYOUT_CHANNELS as i32,
                );
                let task = self.runtime.spawn(play(
                    stream,
                    self.mixer.clone(),
                    gains,
                    level.clone(),
                    Arc::clone(&speaking),
                ));
                self.remotes.insert(
                    sid,
                    Remote {
                        account_id,
                        level,
                        speaking,
                        gain,
                        task,
                    },
                );
            }
            RoomEvent::TrackUnsubscribed { publication, .. }
                if publication.source() == TrackSource::Screenshare =>
            {
                self.remote_picture_unsubscribed(&publication.sid());
            }
            RoomEvent::TrackUnsubscribed { publication, .. }
            | RoomEvent::TrackUnpublished { publication, .. } => {
                let sid = publication.sid();
                self.soundboard.drop_received(&sid);
                self.camera_track_ended(&sid);
                if !self.remote_track_ended(&sid) {
                    self.remotes.remove(&sid);
                }
            }
            RoomEvent::LocalTrackUnpublished { publication, .. } => {
                // The track was withdrawn, and this device did not ask for it. The call
                // library does that when it connects anew, and publishes the same track
                // again; the media server does it when the permission to send the track
                // is gone. The microphone waits for its track for a bounded time, with
                // the audio source that the track is bound to.
                let sid = publication.sid();
                if let Publication::Published(held) = &self.publication
                    && held.sid() == sid
                {
                    self.publish_generation += 1;
                    self.publication = Publication::Publishing;
                    self.microphone_returns = Some(sid);
                    self.change(|state| state.published = false);
                    let (generation, internal) = (self.publish_generation, self.internal.clone());
                    self.runtime.spawn(async move {
                        tokio::time::sleep(PUBLISH_LIMIT).await;
                        let _ = internal.send(Internal::MicrophoneDue(generation));
                    });
                } else {
                    self.camera_track_taken(&sid);
                    self.share_track_taken(&sid);
                }
            }
            RoomEvent::LocalTrackRepublished {
                previous_sid,
                publication,
                track,
                ..
            } => {
                // After a new connection the call library published the track again under
                // another identifier.
                if matches!(track, LocalTrack::Audio(_))
                    && publication.source() == TrackSource::Microphone
                {
                    let holds = match &self.publication {
                        Publication::Published(held) => Some(held.sid()),
                        Publication::None | Publication::Publishing => None,
                    };
                    let waits_for = self.microphone_returns.as_ref();
                    if share::is_return(waits_for, holds.as_ref(), &previous_sid) {
                        self.microphone_returns = None;
                        self.publication = Publication::Published(publication);
                        self.change(|state| state.published = true);
                        self.sync_gate();
                        // The microphone can have been closed while the track was away.
                        self.sync_publication();
                    } else {
                        // The microphone was closed, or has a new track.
                        self.withdraw(publication);
                    }
                } else {
                    if publication.source() == TrackSource::Camera {
                        self.camera_republished(previous_sid, publication);
                    } else {
                        self.share_track_republished(&previous_sid, publication);
                    }
                }
                self.soundboard_room_changed();
            }
            RoomEvent::LocalTrackPublished { .. } => self.soundboard_room_changed(),
            RoomEvent::ParticipantPermissionChanged {
                participant: Participant::Local(_),
                permission,
            } => {
                let sends = permission.as_ref().map(|permission| {
                    (
                        permission.can_publish,
                        permission.can_publish_sources.as_slice(),
                    )
                });
                self.sync_microphone();
                self.soundboard_permission(soundboard::permits(sends, soundboard::UNKNOWN_SOURCE));
                self.sync_share_sound();
                if self.camera.is_some() && !self.may_send(1) {
                    self.end_camera(Some(crate::camera::CameraError::Blocked));
                }
            }
            RoomEvent::TrackMuted {
                participant: Participant::Remote(participant),
                publication,
            }
            | RoomEvent::TrackUnmuted {
                participant: Participant::Remote(participant),
                publication,
            } => self.soundboard_mute_changed(&participant, &publication),
            #[cfg(feature = "test-support")]
            RoomEvent::TokenRefreshed { token } => self.soundboard.refreshed_tokens.push(token),
            _ => {}
        }
    }

    /// The connection ended. The devices close, and the engine waits for a new token.
    async fn lost(&mut self, lost: Lost, events: &mut Option<Events>) {
        self.pause_camera();
        self.reset_connection(events).await;
        self.change(|state| state.connection = Connection::Lost(lost));
        self.camera_waits();
    }

    /// The capture of a camera goes on without a media connection for a bounded time,
    /// from the first loss until a connection is made, however many tokens are tried.
    fn camera_waits(&mut self) {
        if self.camera.is_some() && !self.camera_wait.1 {
            self.camera_wait.1 = true;
            let (wait, internal) = (self.camera_wait.0, self.internal.clone());
            self.runtime.spawn(async move {
                tokio::time::sleep(CAMERA_IDLE_LIMIT).await;
                let _ = internal.send(Internal::CameraIdle(wait));
            });
        }
    }

    /// Leaves the room, if there is one, and closes the devices.
    async fn leave(&mut self, events: &mut Option<Events>) {
        let room = self.room.take();
        self.end_camera(None);
        self.close_connection(room, events).await;
    }

    async fn reset_connection(&mut self, events: &mut Option<Events>) {
        let room = self.room.take();
        self.close_connection(room, events).await;
    }

    /// Ends what the connection of `room` carried and closes the room. The caller takes the
    /// room from the engine first: the close of the room unpublishes the own tracks after it
    /// has stopped the negotiations of its session, and a withdrawal of the camera, the share
    /// or the microphone before it would start one each (ADR 0733). Without the room they
    /// withdraw nothing.
    async fn close_connection(&mut self, room: Option<Room>, events: &mut Option<Events>) {
        tracing::info!(attempt = self.attempt, "the media connection is closing");
        self.connected_at = None;
        self.attempt += 1;
        self.silence.interrupted();
        self.permissions = None;
        self.permissions_told = None;
        self.arriving.clear();
        // A share does not outlive the connection that carried it (ADR 0737).
        if !self.own_shares.is_empty() {
            self.end_share(None, Some(CaptureError::Interrupted));
        }
        self.remote_cameras.clear();
        self.camera_pictures.send_replace(HashMap::new());
        self.change(|s| s.cameras.clear());
        self.forget_remote_shares();
        self.tell_shares();
        self.remotes.clear();
        self.soundboard.end_connection();
        self.forget_publication();
        self.close_capture();
        self.close_playout();
        (self.capture_recovered, self.playout_recovered) = (None, None);
        self.capture_stopped = false;
        *events = None;
        if let Some(room) = room {
            close_room(room).await;
        }
        self.change(|state| {
            state.microphone = MicrophoneState::Closed;
            state.soundboard_allowed = false;
        });
    }

    fn joined(&self) -> bool {
        self.room.is_some()
            && matches!(
                self.connection(),
                Connection::Connected | Connection::Reconnecting
            )
    }

    /// The media server lets this participant send a track of a source. A server closes the
    /// microphone of a person, and the sound of a share with it, with this permission, in
    /// the token of the join and in the room (ADR 0510), so it holds from the first moment
    /// of a connection, before the state of the server has told the block.
    fn may_send(&self, source: i32) -> bool {
        let Some(room) = &self.room else {
            return false;
        };
        let permission = room.local_participant().permission();
        let sends = permission.as_ref().map(|permission| {
            (
                permission.can_publish,
                permission.can_publish_sources.as_slice(),
            )
        });
        soundboard::permits(sends, source)
    }

    fn microphone_wanted(&self) -> bool {
        self.joined() && !self.controls.microphone_blocked && self.may_send(MICROPHONE_SOURCE)
    }

    /// The person asks for the microphone again: after a failure, or with another device.
    fn retry_capture(&mut self) {
        // The person asks for a microphone: the device that opens is the one of the call.
        self.input_used = None;
        self.input_held = false;
        self.change(|state| state.input_replaced = false);
        self.capture_stopped = false;
        self.capture_recovered = None;
        self.sync_microphone();
    }

    /// Opens or closes the microphone by what holds now: it is open while the device is in
    /// the room and neither the server nor the media server blocks it.
    fn sync_microphone(&mut self) {
        if !self.microphone_wanted() {
            self.close_capture();
            self.capture_stopped = false;
            self.change(|state| state.microphone = MicrophoneState::Closed);
            self.sync_publication();
            return;
        }
        if self.capture.is_some() || self.asking || self.capture_stopped {
            self.sync_publication();
            return;
        }
        match self.options.permission.state() {
            MicrophoneAccess::Allowed => {
                self.change(|state| state.access = MicrophoneAccess::Allowed);
                self.open_capture();
            }
            MicrophoneAccess::NotAsked => {
                self.asking = true;
                self.change(|state| {
                    state.access = MicrophoneAccess::NotAsked;
                    state.microphone = MicrophoneState::Asking;
                });
                let (asked, internal) = (self.options.permission.request(), self.internal.clone());
                self.runtime.spawn(async move {
                    let _ = internal.send(Internal::Permission(asked.await));
                });
            }
            MicrophoneAccess::Refused => {
                self.capture_stopped = true;
                self.change(|state| {
                    state.access = MicrophoneAccess::Refused;
                    state.microphone = MicrophoneState::NoPermission;
                });
            }
        }
        self.sync_publication();
    }

    fn open_capture(&mut self) {
        self.capture_generation += 1;
        let generation = self.capture_generation;
        let connected = self.options.host.devices().unwrap_or_default();
        let chosen = usable(self.config.input_device.as_ref(), &connected.inputs);
        let chain = CaptureChain::new(
            self.link.clone(),
            self.processor.clone(),
            self.frames.clone(),
        );
        let internal = self.internal.clone();
        let opened = chain.open(
            self.options.host.as_ref(),
            chosen,
            Box::new(move |error| {
                let _ = internal.send(Internal::InputFailed(generation, error));
            }),
        );
        match opened {
            Ok(stream) => {
                let device = stream.device.clone();
                // The call sent from another device before: after a failure, a lost
                // connection or a block, the chosen device is gone and this one took its
                // place. The person did not choose it for the call, so nothing is sent
                // from it until the person's own setting was closed once.
                let used = self.input_used.replace(device.id.clone());
                let replaced =
                    replaces(used.as_ref(), &device.id, self.config.input_device.as_ref());
                self.input_held |= replaced && !self.controls.muted;
                let held = self.input_held;
                if replaced {
                    // Counted once, here: a close that the calls make for it, and an open of
                    // the person after that close, come after this count.
                    self.link.replace_input();
                    #[cfg(feature = "test-support")]
                    {
                        self.replacement_hold.1 = self.replacement_hold.0.take();
                    }
                }
                self.capture = Some(stream);
                self.change(|state| {
                    state.microphone = MicrophoneState::Running;
                    state.input_device = Some(device);
                    state.input_replaced = held;
                });
                self.sync_gate();
            }
            Err(error) => {
                tracing::warn!(%error, "the microphone was not opened");
                self.capture_stopped = true;
                self.change(|state| {
                    state.microphone = if error == AudioError::Refused {
                        MicrophoneState::NoPermission
                    } else {
                        MicrophoneState::Failed(error)
                    };
                    state.input_device = None;
                });
            }
        }
    }

    fn close_capture(&mut self) {
        self.capture_generation += 1;
        if self.capture.take().is_some() {
            self.link.set_open(false);
            self.link.closed();
            self.change(|state| state.input_device = None);
        }
    }

    fn open_playout(&mut self) {
        self.playout = None;
        self.playout_generation += 1;
        let generation = self.playout_generation;
        let connected = self.options.host.devices().unwrap_or_default();
        let chosen = usable(self.config.output_device.as_ref(), &connected.outputs);
        let mut chain = PlayoutChain::new(self.mixer.clone(), self.processor.clone());
        let internal = self.internal.clone();
        let opened = self.options.host.open_output(
            chosen,
            Box::new(move |samples, format| chain.fill(samples, format)),
            Box::new(move |error| {
                let _ = internal.send(Internal::OutputFailed(generation, error));
            }),
        );
        self.sync_sound();
        match opened {
            Ok(stream) => {
                let device = stream.device.clone();
                self.playout = Some(stream);
                self.change(|state| {
                    state.output = OutputState::Running;
                    state.output_device = Some(device);
                });
            }
            Err(error) => {
                tracing::warn!(%error, "the sound output was not opened");
                self.change(|state| {
                    state.output = OutputState::Failed(error);
                    state.output_device = None;
                });
            }
        }
    }

    fn close_playout(&mut self) {
        self.playout_generation += 1;
        if self.playout.take().is_some() {
            self.change(|state| {
                state.output = OutputState::Closed;
                state.output_device = None;
            });
        }
    }

    fn sync_sound(&self) {
        self.mixer
            .set_sound_off(self.controls.deafened || self.controls.sound_blocked);
    }

    /// Sets what is sent: the frames of the microphone, or silence while the person muted
    /// it or push-to-talk waits for its key. A mute is also told to the room, so that the
    /// media server forwards nothing.
    fn sync_gate(&self) {
        let push_to_talk = self.config.push_to_talk || self.controls.push_to_talk;
        self.link.set_threshold(if push_to_talk {
            None
        } else {
            self.config.threshold
        });
        let open = !self.controls.muted && !self.input_held && (!push_to_talk || self.talking);
        self.link.set_open(open && self.capture.is_some());
        if let Publication::Published(publication) = &self.publication
            && publication.is_muted() != self.controls.muted
        {
            if self.controls.muted {
                publication.mute();
            } else {
                publication.unmute();
            }
        }
    }

    /// Publishes or withdraws the microphone track by what holds now: it is published
    /// while the device is in the room, the server does not block it, and it is open.
    fn sync_publication(&mut self) {
        let wanted = self.microphone_wanted() && self.capture.is_some();
        match (&self.publication, wanted) {
            (Publication::None, true) => self.publish(),
            (Publication::Published(_) | Publication::Publishing, false) => {
                self.forget_publication();
            }
            _ => {}
        }
    }

    fn publish(&mut self) {
        let Some(room) = &self.room else {
            return;
        };
        self.publish_generation += 1;
        let generation = self.publish_generation;
        self.publication = Publication::Publishing;
        // The processing is done before the source (ADR 0733), so the source applies none.
        let source = NativeAudioSource::new(
            AudioSourceOptions {
                echo_cancellation: false,
                noise_suppression: false,
                auto_gain_control: false,
            },
            SAMPLE_RATE,
            1,
            0,
        );
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = Some(source.clone());
        let track =
            LocalAudioTrack::create_audio_track("microphone", RtcAudioSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Microphone,
            ..TrackPublishOptions::default()
        };
        let (participant, internal) = (room.local_participant(), self.internal.clone());
        #[cfg(feature = "test-support")]
        let requests_lost = self.requests_lost;
        self.runtime.spawn(async move {
            let publishing = async {
                #[cfg(feature = "test-support")]
                if requests_lost {
                    std::future::pending::<()>().await;
                }
                participant
                    .publish_track(LocalTrack::Audio(track), options)
                    .await
            };
            let result = match tokio::time::timeout(PUBLISH_LIMIT, publishing).await {
                Ok(Ok(publication)) => Ok(publication),
                Ok(Err(error)) => Err(Unpublished::of(error.to_string())),
                Err(_) => Err(Unpublished::NoAnswer),
            };
            let _ = internal.send(Internal::Published(generation, result));
        });
    }

    /// Takes the end of a publication, and states whether the connection has to be made anew.
    fn published(
        &mut self,
        generation: u64,
        result: Result<LocalTrackPublication, Unpublished>,
    ) -> bool {
        let current = generation == self.publish_generation
            && matches!(self.publication, Publication::Publishing);
        match result {
            Ok(publication) if current => {
                tracing::info!(track = %publication.sid(), generation,
                    "the microphone track was published");
                self.publication = Publication::Published(publication);
                self.silence = Silence::default();
                self.change(|state| state.published = true);
                self.sync_gate();
            }
            // The microphone was closed or blocked while the track was published.
            Ok(publication) => self.withdraw(publication),
            Err(error) if current => {
                tracing::info!(?error, "the microphone track was not published");
                self.forget_publication();
                if self.connection() == Connection::Connected
                    && self.silence.after(error == Unpublished::NoAnswer)
                {
                    return true;
                }
                self.retry_publication_later();
            }
            Err(_) => {}
        }
        false
    }

    fn retry_publication_later(&self) {
        let (generation, internal) = (self.publish_generation, self.internal.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(PUBLISH_RETRY).await;
            let _ = internal.send(Internal::PublishRetry(generation));
        });
    }

    /// Ends the publication of the microphone, whatever state it is in.
    fn forget_publication(&mut self) {
        self.publish_generation += 1;
        self.microphone_returns = None;
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Publication::Published(publication) =
            std::mem::replace(&mut self.publication, Publication::None)
        {
            self.withdraw(publication);
        }
        self.change(|state| state.published = false);
    }

    fn withdraw(&self, publication: LocalTrackPublication) {
        let Some(room) = &self.room else {
            return;
        };
        let participant = room.local_participant();
        self.runtime.spawn(async move {
            if let Err(error) = participant.unpublish_track(&publication.sid()).await {
                tracing::debug!(%error, "the microphone track was not withdrawn");
            }
        });
    }

    fn tell_strong_paused(&self) {
        let paused = self.processor.strong_noise_suppression_paused();
        if self.state.borrow().strong_paused != paused {
            self.change(|state| state.strong_paused = paused);
        }
    }

    fn tell_levels(&self) {
        let mut people: HashMap<AccountId, PersonLevel> = HashMap::new();
        for remote in self.remotes.values() {
            let Some(account_id) = remote.account_id else {
                continue;
            };
            let entry = people.entry(account_id).or_default();
            entry.level = entry.level.max(level::meter(remote.level.read()));
            entry.speaking |= remote.speaking.load(std::sync::atomic::Ordering::Relaxed);
        }
        let levels = Levels {
            last_microphone_speech: self.link.last_speech(),
            input: level::meter(self.link.input.read()),
            speech_input: level::meter(self.link.speech_input.read()),
            own: PersonLevel {
                level: level::meter(self.link.sent.read()),
                speaking: self.link.speaking(),
            },
            people,
        };
        self.levels.send_if_modified(|held| {
            if *held == levels {
                false
            } else {
                *held = levels;
                true
            }
        });
    }
}

/// Carries one remote track into the mix until the track ends.
async fn play(
    mut stream: NativeAudioStream,
    mixer: Arc<Mixer>,
    gains: watch::Receiver<f32>,
    level: Arc<LevelCell>,
    speaking: Arc<std::sync::atomic::AtomicBool>,
) {
    let source = mixer.add(*gains.borrow());
    let mut decision = Speaking::default();
    let mut gain = *gains.borrow();
    while let Some(frame) = stream.next().await {
        let now = *gains.borrow();
        if now != gain {
            gain = now;
            source.set_gain(gain);
        }
        let heard = level.frame(&frame.data);
        speaking.store(decision.frame(heard), std::sync::atomic::Ordering::Relaxed);
        source.push(&frame.data);
    }
    level.silence();
    speaking.store(false, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_last_peer_connection_closes_it_before_releasing_its_observer() {
        use livekit::webrtc::peer_connection::SignalingState;
        use livekit::webrtc::peer_connection_factory::PeerConnectionFactory;

        let factory = PeerConnectionFactory::default();
        let connection = factory
            .create_peer_connection(Default::default())
            .unwrap_or_else(|error| panic!("{error:?}"));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = closed.clone();
        connection.on_signaling_state_change(Some(Box::new(move |state| {
            if state == SignalingState::Closed {
                observed.store(true, Ordering::SeqCst);
            }
        })));
        let last = connection.clone();
        drop(connection);
        assert!(!closed.load(Ordering::SeqCst));
        drop(last);
        assert!(
            closed.load(Ordering::SeqCst),
            "the native observer was released before Close"
        );
        assert_eq!(Arc::strong_count(&closed), 1, "the observer was retained");
    }

    #[test]
    fn a_native_peer_closes_when_its_task_is_cancelled_by_runtime_shutdown() {
        use livekit::webrtc::peer_connection::SignalingState;
        use livekit::webrtc::peer_connection_factory::PeerConnectionFactory;

        let factory = PeerConnectionFactory::default();
        for _ in 0..16 {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap_or_else(|error| panic!("{error}"));
            let connection = factory
                .create_peer_connection(Default::default())
                .unwrap_or_else(|error| panic!("{error:?}"));
            let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let observed = closed.clone();
            connection.on_signaling_state_change(Some(Box::new(move |state| {
                if state == SignalingState::Closed {
                    observed.store(true, Ordering::SeqCst);
                }
            })));
            let task = runtime.spawn(async move {
                let _connection = connection;
                std::future::pending::<()>().await;
            });
            runtime.block_on(tokio::task::yield_now());
            drop(runtime);
            assert!(task.is_finished());
            assert!(closed.load(Ordering::SeqCst));
            assert_eq!(Arc::strong_count(&closed), 1, "the observer was retained");
        }
    }

    /// The call library reads the remote description of a peer connection from a task of
    /// its runtime, at each candidate of the signal connection, while the signaling thread of
    /// WebRTC replaces the description at each negotiation. The wrapper copies a description
    /// on the signaling thread (vendor/README.md): a copy on the reading thread read a
    /// description that the signaling thread had freed, and the process ended with SIGSEGV.
    /// Each local description starts the gathering of candidates, which opens sockets on the
    /// network interfaces; the call library has no setting that gathers none. On Windows the
    /// first such socket of a new program opens a prompt of the firewall on the desktop, which
    /// stays until a person closes it (ADR 0915), so the test does not run there.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "opens sockets on the network interfaces: Windows asks at the desktop whether \
                  the test program may receive from the network (ADR 0915)"
    )]
    fn the_descriptions_can_be_read_while_negotiations_replace_them() {
        use livekit::webrtc::MediaType;
        use livekit::webrtc::peer_connection::{AnswerOptions, OfferOptions};
        use livekit::webrtc::peer_connection_factory::PeerConnectionFactory;
        use livekit::webrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        const NEGOTIATIONS: usize = 300;
        let factory = PeerConnectionFactory::default();
        let peer = || {
            factory
                .create_peer_connection(Default::default())
                .unwrap_or_else(|error| panic!("{error:?}"))
        };
        let (offerer, answerer) = (peer(), peer());
        for media in [MediaType::Audio, MediaType::Video] {
            offerer
                .add_transceiver_for_media(
                    media,
                    RtpTransceiverInit {
                        direction: RtpTransceiverDirection::SendRecv,
                        stream_ids: Vec::new(),
                        send_encodings: Vec::new(),
                    },
                )
                .unwrap_or_else(|error| panic!("{error:?}"));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let (offerer, answerer) = (offerer.clone(), answerer.clone());
                let (stop, reads) = (stop.clone(), reads.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        for connection in [&offerer, &answerer] {
                            let _ = connection.current_local_description();
                            let _ = connection.current_remote_description();
                        }
                        reads.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|error| panic!("{error}"));
        let copy = |description: &livekit::webrtc::session_description::SessionDescription| {
            livekit::webrtc::session_description::SessionDescription::parse(
                &description.to_string(),
                description.sdp_type(),
            )
            .unwrap_or_else(|error| panic!("{error:?}"))
        };
        runtime.block_on(async {
            for round in 0..NEGOTIATIONS {
                let options = OfferOptions {
                    ice_restart: round > 0,
                    ..OfferOptions::default()
                };
                let offer = offerer
                    .create_offer(options)
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
                let sent = copy(&offer);
                offerer
                    .set_local_description(offer)
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
                answerer
                    .set_remote_description(sent)
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
                let answer = answerer
                    .create_answer(AnswerOptions::default())
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
                let sent = copy(&answer);
                answerer
                    .set_local_description(answer)
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
                offerer
                    .set_remote_description(sent)
                    .await
                    .unwrap_or_else(|error| panic!("{error:?}"));
            }
        });
        stop.store(true, Ordering::Relaxed);
        for reader in readers {
            reader.join().unwrap_or_else(|_| panic!("a reader failed"));
        }
        assert!(
            reads.load(Ordering::Relaxed) > NEGOTIATIONS,
            "the readers ran {} times",
            reads.load(Ordering::Relaxed)
        );
        for connection in [&offerer, &answerer] {
            assert!(connection.current_local_description().is_some());
            assert!(connection.current_remote_description().is_some());
        }
    }

    #[test]
    fn a_transceiver_outliving_its_native_peer_is_stopped_before_the_observer_is_released() {
        use livekit::webrtc::MediaType;
        use livekit::webrtc::peer_connection_factory::PeerConnectionFactory;
        use livekit::webrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};

        let factory = PeerConnectionFactory::default();
        for close_first in [false, true] {
            let connection = factory
                .create_peer_connection(Default::default())
                .unwrap_or_else(|error| panic!("{error:?}"));
            let transceiver = connection
                .add_transceiver_for_media(
                    MediaType::Audio,
                    RtpTransceiverInit {
                        direction: RtpTransceiverDirection::RecvOnly,
                        stream_ids: Vec::new(),
                        send_encodings: Vec::new(),
                    },
                )
                .unwrap_or_else(|error| panic!("{error:?}"));
            if close_first {
                connection.close();
            }
            drop(connection);
            assert_eq!(transceiver.direction(), RtpTransceiverDirection::Stopped);
        }
    }

    #[test]
    fn a_native_peer_that_fails_initialization_can_release_its_wrapper() {
        use livekit::webrtc::peer_connection_factory::{
            IceServer, PeerConnectionFactory, RtcConfiguration,
        };

        let factory = PeerConnectionFactory::default();
        let mut config = RtcConfiguration::default();
        config.ice_servers.push(IceServer {
            urls: vec!["invalid-scheme:example.invalid".to_owned()],
            username: String::new(),
            password: String::new(),
        });
        let error = factory
            .create_peer_connection(config)
            .err()
            .unwrap_or_else(|| panic!("a peer with an invalid ICE URL was created"));
        assert_eq!(error.message, "failed to initialize pc");
    }

    /// A person leaves a call while a track is being published: the native connection is closed
    /// on one thread, and the track is added on another one. The published wrapper used the
    /// closed call of the connection, which WebRTC had freed, and the process ended with SIGSEGV
    /// (vendor/README.md).
    #[test]
    fn a_track_is_refused_by_a_native_peer_that_closed() {
        use livekit::webrtc::MediaType;
        use livekit::webrtc::media_stream_track::MediaStreamTrack;
        use livekit::webrtc::peer_connection_factory::PeerConnectionFactory;
        use livekit::webrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
        use livekit::webrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};

        let init = || RtpTransceiverInit {
            direction: RtpTransceiverDirection::SendOnly,
            stream_ids: Vec::new(),
            send_encodings: Vec::new(),
        };
        let factory = PeerConnectionFactory::default();
        let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 100);
        let track = MediaStreamTrack::from(factory.create_audio_track("sound", source));
        let peer = || {
            factory
                .create_peer_connection(Default::default())
                .unwrap_or_else(|error| panic!("{error:?}"))
        };
        for _ in 0..20 {
            let connection = peer();
            connection.close();
            assert!(connection.add_transceiver(track.clone(), init()).is_err());
            for media in [MediaType::Audio, MediaType::Video] {
                assert!(connection.add_transceiver_for_media(media, init()).is_err());
            }
        }
        for _ in 0..200 {
            let connection = peer();
            let closed = connection.clone();
            let closing = std::thread::spawn(move || closed.close());
            while connection.add_transceiver(track.clone(), init()).is_ok() {}
            assert!(closing.join().is_ok());
        }
    }

    #[test]
    fn the_error_of_a_native_call_keeps_its_message_after_the_call_has_ended() {
        use livekit::webrtc::session_description::{SdpType, SessionDescription};

        // The heap of Windows gives a block of several MiB its own pages and returns them to
        // the system when the block is freed, so a message read after its free is a fault.
        let line = "x".repeat(8 << 20);
        let error = SessionDescription::parse(&format!("{line}\n"), SdpType::Offer)
            .err()
            .unwrap_or_else(|| panic!("a description without a version line was parsed"));
        assert!(
            error.line == line,
            "the line of the error differs from the line given"
        );
        assert!(error.description.contains("v="), "{}", error.description);
    }

    /// The variable that makes a run of the test program call one function of the exception
    /// bridge of the wrapper and nothing else.
    const NATIVE_THROW: &str = "JUNTO_TEST_NATIVE_THROW";

    /// The longest time that a run of the test program for one call takes: it starts and ends
    /// at once, and only a fault such as a message box of Windows keeps it.
    const NATIVE_THROW_LIMIT: Duration = Duration::from_secs(60);

    /// The address space of a run that exhausts its memory first, in KiB for `ulimit -v`: more
    /// than the test program takes at its start.
    #[cfg(target_os = "linux")]
    const EXHAUSTED_ADDRESS_SPACE_KIB: u64 = 4 << 20;

    /// Takes every block that the allocator still gives, from 1 GiB down to one byte, and
    /// keeps it, so that the next allocation fails.
    #[cfg(target_os = "linux")]
    fn exhaust_memory() {
        let mut size = 1_usize << 30;
        while size > 0 {
            let mut block: Vec<u8> = Vec::new();
            if block.try_reserve_exact(size).is_ok() {
                std::mem::forget(block);
            } else {
                size /= 2;
            }
        }
    }

    /// Runs `command` to its end within `limit`, with its standard error read. Past the limit
    /// the process is killed and the test fails.
    fn run_within(
        mut command: std::process::Command,
        limit: Duration,
    ) -> (std::process::ExitStatus, String) {
        use std::io::Read;
        use std::process::Stdio;

        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("{error}"));
        let mut stderr = child
            .stderr
            .take()
            .unwrap_or_else(|| panic!("no standard error"));
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text);
            String::from_utf8_lossy(&text).into_owned()
        });
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap_or_else(|error| panic!("{error}")) {
                break status;
            }
            if started.elapsed() > limit {
                let _ = child.kill();
                let _ = child.wait();
                let text = reader.join().unwrap_or_default();
                panic!("the process did not end within {limit:?}\n{text}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = reader
            .join()
            .unwrap_or_else(|_| panic!("the reader of standard error failed"));
        (status, text)
    }

    #[test]
    fn a_cpp_exception_that_the_wrapper_did_not_throw_ends_the_process_with_a_line_that_names_it() {
        use std::process::Command;
        use webrtc_sys::exception::ffi;

        const NAME: &str = "engine::tests::a_cpp_exception_that_the_wrapper_did_not_throw_ends_the_process_with_a_line_that_names_it";
        if let Ok(call) = std::env::var(NATIVE_THROW) {
            let returned = match call.as_str() {
                "runtime" => ffi::throw_runtime_exception(0).is_err(),
                "known" => ffi::throw_test_error().is_err(),
                "locked" => {
                    // Another thread holds the stream stderr of the C library for ever.
                    let (held, holding) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        ffi::hold_standard_error();
                        let _ = held.send(());
                        loop {
                            std::thread::park();
                        }
                    });
                    let _ = holding.recv();
                    ffi::throw_value().is_err()
                }
                #[cfg(target_os = "linux")]
                "exhausted" => {
                    exhaust_memory();
                    ffi::throw_value().is_err()
                }
                _ => ffi::throw_value().is_err(),
            };
            panic!("the native call returned (with an error: {returned})");
        }
        // On Linux the C++ library is the one inside the WebRTC library, built without
        // exceptions: it ends the process where another C++ library throws. "exhausted" throws
        // when no allocation succeeds any longer: the first line must not need one, and the
        // line of the readable names, which needs memory, may be missing. "locked" throws while
        // another thread holds the stream stderr of the C library: the lines must not use it.
        // "known" throws a subclass of std::exception: its type and its message are in the
        // first line. Each case: the call, the bridge function, a text of the type in the first
        // line, and the readable type of the second line when there is one.
        let cases: &[(&str, &str, &str, Option<&str>)] = &[
            #[cfg(target_os = "macos")]
            (
                "runtime",
                "throw_runtime_exception",
                "out_of_range",
                Some("std::out_of_range"),
            ),
            #[cfg(windows)]
            (
                "runtime",
                "throw_runtime_exception",
                "of type not known;",
                Some("not known"),
            ),
            #[cfg(unix)]
            ("value", "throw_value", "of type i;", Some("int")),
            #[cfg(unix)]
            ("locked", "throw_value", "of type i;", Some("int")),
            #[cfg(unix)]
            (
                "known",
                "throw_test_error",
                "9TestErrorE: a test error;",
                Some("livekit_ffi::TestError"),
            ),
            #[cfg(target_os = "linux")]
            ("exhausted", "throw_value", "of type i;", None),
            #[cfg(windows)]
            (
                "value",
                "throw_value",
                "of type not known;",
                Some("not known"),
            ),
            #[cfg(windows)]
            (
                "locked",
                "throw_value",
                "of type not known;",
                Some("not known"),
            ),
            #[cfg(windows)]
            (
                "known",
                "throw_test_error",
                "of type .?AVTestError@livekit_ffi@@: a test error;",
                Some("class livekit_ffi::TestError"),
            ),
        ];
        for (call, function, type_text, readable_type) in cases {
            let program = std::env::current_exe().unwrap_or_else(|error| panic!("{error}"));
            let mut command = Command::new(&program);
            #[cfg(target_os = "linux")]
            if *call == "exhausted" {
                command = Command::new("sh");
                command.args([
                    "-c",
                    &format!("ulimit -v {EXHAUSTED_ADDRESS_SPACE_KIB} && exec \"$0\" \"$@\""),
                ]);
                command.arg(&program);
            }
            command
                .args(["--exact", NAME, "--nocapture"])
                .env(NATIVE_THROW, call);
            let (status, stderr) = run_within(command, NATIVE_THROW_LIMIT);
            assert!(
                !status.success(),
                "{call}: the process did not end\n{stderr}"
            );
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                assert_eq!(status.signal(), Some(6), "{call}: {stderr}");
            }
            let line = stderr
                .lines()
                .find(|line| line.starts_with("livekit_ffi: the bridge function "))
                .unwrap_or_else(|| panic!("{call}: no line of the wrapper\n{stderr}"));
            assert!(line.contains(function), "{call}: {line}");
            assert!(line.contains(type_text), "{call}: {line}");
            // On Windows the first line has the decorated name of raw_name(), which needs no
            // allocation; name() undecorates the name into memory that it allocates.
            #[cfg(windows)]
            assert!(line.contains(" .?A"), "{call}: {line}");
            if let Some(readable_type) = readable_type {
                let names = stderr
                    .lines()
                    .find(|line| line.starts_with("livekit_ffi: readable names: "))
                    .unwrap_or_else(|| panic!("{call}: no line of readable names\n{stderr}"));
                assert!(names.contains(function), "{call}: {names}");
                assert!(
                    names.ends_with(&format!("the type {readable_type}")),
                    "{call}: {names}"
                );
            }
        }
    }

    #[test]
    fn the_account_of_a_participant_is_the_first_part_of_its_identity() {
        let account_id = AccountId::generate();
        let identity = format!("{account_id}:0123456789abcdef0123456789abcdef");
        assert_eq!(account_of(&identity), Some(account_id));
        assert_eq!(account_of(&account_id.to_string()), Some(account_id));
        assert_eq!(account_of("recorder"), None);
        assert_eq!(account_of(""), None);
    }

    #[tokio::test(start_paused = true)]
    async fn work_that_is_not_waited_for_any_longer_still_runs_to_its_end() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let finished = Arc::new(AtomicBool::new(false));
        let work = {
            let finished = finished.clone();
            async move {
                tokio::time::sleep(ROOM_CLOSE_LIMIT * 4).await;
                finished.store(true, Ordering::SeqCst);
            }
        };
        let started = Instant::now();
        assert_eq!(within(ROOM_CLOSE_LIMIT, work).await, None);
        assert!(started.elapsed() < ROOM_CLOSE_LIMIT * 2);
        assert!(!finished.load(Ordering::SeqCst));
        tokio::time::sleep(ROOM_CLOSE_LIMIT * 4).await;
        assert!(
            finished.load(Ordering::SeqCst),
            "the work was cut off at the limit"
        );

        assert_eq!(within(ROOM_CLOSE_LIMIT, async { 7 }).await, Some(7));
    }

    #[test]
    fn a_chosen_microphone_that_is_there_again_is_not_a_replacement() {
        let (desk, built_in) = (DeviceId("desk".to_owned()), DeviceId("built-in".to_owned()));
        // The first microphone of a call replaces nothing.
        assert!(!replaces(None, &built_in, Some(&desk)));
        assert!(!replaces(Some(&desk), &desk, Some(&desk)));
        // The chosen one is gone, and another one opens in its place.
        assert!(replaces(Some(&desk), &built_in, Some(&desk)));
        // No device is chosen, and the default of the system is another one now.
        assert!(replaces(Some(&desk), &built_in, None));
        // The chosen one was absent when the call began and is there again: the person
        // chose it.
        assert!(
            !replaces(Some(&built_in), &desk, Some(&desk)),
            "the device that the person chose is held as a replacement"
        );
    }

    #[test]
    fn the_end_of_a_queue_gives_what_was_not_taken_and_refuses_what_comes_later() {
        let (sender, mut queue) = mpsc::unbounded_channel();
        sender.send(1).ok();
        sender.send(2).ok();
        assert_eq!(ended(&mut queue), [1, 2]);
        // The sender keeps what it wanted to send, and can end it itself.
        assert_eq!(sender.send(3).map_err(|unsent| unsent.0), Err(3));
        assert_eq!(ended(&mut queue), [0; 0]);
    }

    #[test]
    fn two_requests_without_an_answer_make_one_new_connection() {
        let mut silence = Silence::default();
        assert!(!silence.after(true));
        // An answer, also a refusal, begins the count again.
        assert!(!silence.after(false));
        assert!(!silence.after(true));
        // So does an interrupted connection.
        silence.interrupted();
        assert!(!silence.after(true));
        assert!(silence.after(true));
        silence.interrupted();
        for _ in 0..5 {
            assert!(!silence.after(true), "no second new connection");
        }
        assert_eq!(
            Unpublished::of(
                "engine: internal error: track publication timed out, no response received from the server".to_owned()
            ),
            Unpublished::NoAnswer
        );
        assert_eq!(
            Unpublished::of("refused".to_owned()),
            Unpublished::Refused("refused".to_owned())
        );
    }
}
