//! The soundboard of the call of this device (ADR 0524): the sounds of the person, the sounds
//! of the server of the call, the play of this device and the reason of a refused play.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Context, WeakEntity};
use junto_client_core::api::ApiError;
use junto_client_core::flow::FlowError;
use junto_client_core::live::{Notice, StreamStatus};
use junto_client_core::model::ServerModel;
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::events::Event;
use junto_client_core::protocol::ids::{AccountId, CallId, ServerId, SoundId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlaySound, ServerSound, SoundKind};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};
use junto_client_core::sound_cache::{CacheError, SoundCache};
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use junto_media::audio::sound_samples::SoundToPlay;
use junto_media::calls::{ActiveCall, Phase};

use super::admin::view::holds_server;
use super::view::{Known, event_revision};
use crate::text;

/// How long after the end of its sound a play is shown when the state of the call does not
/// tell its end, such as while the event stream is interrupted.
const END_GRACE: Duration = Duration::from_secs(3);
/// How often the progress of the own play is drawn again.
const TICK: Duration = Duration::from_millis(100);
/// How many ends of own plays, accepted answers and Stops are kept.
const OWN_ENDED_KEPT: usize = 8;

/// Keeps the newest `OWN_ENDED_KEPT` entries of a list.
fn keep_newest<T>(kept: &mut Vec<T>, entry: T) {
    if kept.len() == OWN_ENDED_KEPT {
        kept.remove(0);
    }
    kept.push(entry);
}

/// What the window asks of the soundboard of the media engine (ADR 0709).
#[derive(Clone, PartialEq)]
pub enum BoardCommand {
    Prepare,
    Play(Arc<[i16]>),
    Stop,
    /// Stops the own play only, not a listen, in the media session of the device of this
    /// identity: a session of another seat takes nothing.
    StopPlay(String),
    Listen(Arc<[i16]>),
    Volume(f32),
    MutePerson(ServerId, AccountId, bool),
    Announce {
        server_id: ServerId,
        call_id: CallId,
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
    },
    Ended {
        server_id: ServerId,
        call_id: CallId,
        person: AccountId,
        play: SoundPlayId,
    },
}

impl std::fmt::Debug for BoardCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prepare => write!(f, "Prepare"),
            Self::Play(samples) => write!(f, "Play({} samples)", samples.len()),
            Self::Stop => write!(f, "Stop"),
            Self::StopPlay(identity) => write!(f, "StopPlay({identity})"),
            Self::Listen(samples) => write!(f, "Listen({} samples)", samples.len()),
            Self::Volume(volume) => write!(f, "Volume({volume})"),
            Self::MutePerson(server_id, person, muted) => {
                write!(f, "MutePerson({server_id}, {person}, {muted})")
            }
            Self::Announce {
                call_id,
                person,
                play,
                length,
                ..
            } => write!(f, "Announce({call_id}, {person}, {play}, {length:?})"),
            Self::Ended {
                call_id,
                person,
                play,
                ..
            } => write!(f, "Ended({call_id}, {person}, {play})"),
        }
    }
}

/// A play request of a press, as its answer finds it.
struct Asked {
    number: u64,
    /// The identity of the device in the call of the press.
    identity: String,
    server_id: ServerId,
    key: SoundKey,
    duration: Duration,
}

/// An accepted answer of a play request, also a stale one: the call of its press, its request
/// and its play.
struct Answered {
    identity: String,
    number: u64,
    play_id: SoundPlayId,
}

/// A Stop of a play, and whether a start event of an own play that no kept answer names came
/// after it: a newer play that replaced it on the server.
struct Stopped {
    play_id: SoundPlayId,
    replaced: bool,
}

/// Why a press played nothing.
enum Unplayed {
    Refused(ApiError),
    Unreadable,
}

/// Why the server refused a play: a removed sound has its own reason; every other refusal
/// states the reason of the server (ADR 0524).
fn refusal(error: &FlowError) -> String {
    match error {
        FlowError::Refused {
            code: ErrorCode::NotFound,
            ..
        } => text::soundboard::REMOVED.to_owned(),
        _ => text::flow_error(error),
    }
}

/// One sound of one of the two parts of the soundboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundKey {
    User(SoundId),
    Server(SoundId),
}

impl SoundKey {
    /// The part of the names of the controls of the sound.
    pub fn name(self) -> String {
        match self {
            Self::User(id) => format!("user:{id}"),
            Self::Server(id) => format!("server:{id}"),
        }
    }
}

/// The sounds of the soundboard of one server, as the cache fetched them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerSounds {
    Reading,
    Read {
        sounds: Vec<ServerSound>,
        /// The sounds whose files the cache could not fetch.
        failed: Vec<SoundId>,
    },
    Failed(String),
}

/// The play of this device, from the answer of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnPlay {
    pub key: SoundKey,
    pub play_id: SoundPlayId,
    /// The identity of the device in the call of the play.
    pub identity: String,
    pub started: Instant,
    pub duration: Duration,
    /// The state of the call listed the play.
    pub seen: bool,
}

/// Whether the person may play sounds in a call at `place` (ADR 0312): "play sounds" in the
/// channel of the call. A direct or group call has no channel, and a server before event
/// revision 30 knows no "play sounds": there the server states `use_soundboard`.
fn may_play(
    known: &SoundboardKnown,
    server_id: ServerId,
    place: &CallPlace,
    model: &ServerModel,
) -> bool {
    match place {
        CallPlace::Channel { channel_id, .. } if known.by_workspace.contains(&server_id) => {
            model.is_administrator()
                || model
                    .permissions_in(*channel_id)
                    .is_some_and(|held| held.contains(&WorkspacePermission::PlaySounds))
        }
        _ => holds_server(model, ServerPermission::UseSoundboard),
    }
}

/// Whether the person may play sounds in the call of this device, which is on the server.
fn may_play_in_call(known: &Known, server_id: ServerId, model: &ServerModel) -> bool {
    known
        .media
        .calls
        .call
        .as_ref()
        .filter(|call| call.target.server_id == server_id)
        .is_some_and(|call| may_play(&known.soundboard, server_id, &call.target.place, model))
}

/// What the window knows of the soundboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundboardKnown {
    /// The servers that state a soundboard (`capabilities.soundboard`).
    pub supported: HashSet<ServerId>,
    /// The servers whose workspaces give the permission to play sounds: event revision 30
    /// and later (ADR 0312). An older server gives `use_soundboard` for all its calls.
    pub by_workspace: HashSet<ServerId>,
    /// The sounds of the person, read when the panel opens. Absent before the first read.
    pub user: Option<Result<Vec<UserSound>, String>>,
    pub server: HashMap<ServerId, ServerSounds>,
    pub play: Option<OwnPlay>,
    /// Why the last play was refused.
    pub refused: Option<String>,
    /// The section "Soundboard" of the settings (ADR 0709).
    pub board: super::board::BoardSettings,
    /// The running plays of the people of the call of this device.
    pub plays: super::sound_plays::SoundPlays,
}

/// The fetch of the sounds of the server of a call into the cache, which belongs to that
/// call of this device.
struct Refresh {
    number: u64,
    server_id: ServerId,
    identity: String,
    /// The fetch reads the list once more after a fetch that ended `stopped`.
    again: bool,
    work: tokio::task::AbortHandle,
}

/// The fetches of the server sounds that the window started and whose ticket was not dropped,
/// by their number: the drop of a ticket, also in a task that was aborted, ends its fetch. The
/// cache orders the list turns as the runtime runs them, so a fetch takes its turn only after
/// every fetch that the window started before it ended: a fetch started earlier never takes a
/// turn after one started later (ADR 0524).
#[derive(Clone)]
struct FetchOrder {
    running: Arc<tokio::sync::watch::Sender<BTreeSet<u64>>>,
    #[cfg(test)]
    hook: Arc<std::sync::Mutex<Option<tests::Hook>>>,
}

impl Default for FetchOrder {
    fn default() -> Self {
        Self {
            running: Arc::new(tokio::sync::watch::channel(BTreeSet::new()).0),
            #[cfg(test)]
            hook: Arc::default(),
        }
    }
}

impl FetchOrder {
    fn ticket(&self, number: u64) -> FetchTicket {
        self.running.send_modify(|running| {
            running.insert(number);
        });
        FetchTicket {
            order: self.clone(),
            number,
        }
    }
}

struct FetchTicket {
    order: FetchOrder,
    number: u64,
}

impl FetchTicket {
    async fn turn(&self) {
        let earlier = |running: &BTreeSet<u64>| running.range(..self.number).next().is_some();
        let mut running = self.order.running.subscribe();
        #[cfg(test)]
        if earlier(&running.borrow()) {
            tests::reached(&self.order, tests::Stage::Waits, self.number);
        }
        let _ = running.wait_for(|running| !earlier(running)).await;
    }
}

impl Drop for FetchTicket {
    fn drop(&mut self) {
        self.order.running.send_modify(|running| {
            running.remove(&self.number);
        });
    }
}

async fn in_start_order<F: Future>(ticket: FetchTicket, work: impl FnOnce() -> F) -> F::Output {
    ticket.turn().await;
    #[cfg(test)]
    tests::reached(&ticket.order, tests::Stage::Turn, ticket.number);
    let output = work().await;
    drop(ticket);
    output
}

/// The work of the soundboard: the fetch of the server sounds, and the call that the last
/// refusal belongs to.
#[derive(Default)]
pub(super) struct SoundboardWork {
    refreshes: u64,
    refresh: Option<Refresh>,
    order: FetchOrder,
    /// The identity of the call of this device when the state was last reconciled.
    call: Option<String>,
    /// The server of the call on which the panel was opened in this call.
    opened: Option<ServerId>,
    reads: ListReads,
    /// The window and its context, for a read of the list that a change of the state
    /// starts, which comes without a context.
    app: Option<(WeakEntity<super::AppState>, AsyncApp)>,
    /// The number of the newest press or stop: an answer to an older one plays nothing.
    asks: u64,
    /// The number of the play request that waits for its answer: one is sent at a time in a
    /// call of this device, also across a stop. A change of the call forgets it, and its task
    /// still ends the play that its answer names.
    out: Option<u64>,
    /// The newest press made while a request waited, sent after its answer.
    pending: Option<SoundKey>,
    /// The newest end events of own plays that the window did not hold as its play: a play
    /// whose answer, or whose failed stop, comes later.
    own_ended: Vec<SoundPlayId>,
    /// The newest accepted answers, stale or not.
    answered: Vec<Answered>,
    /// The newest Stops.
    stops: Vec<Stopped>,
    /// The call of this device whose soundboard track was prepared.
    prepared: Option<String>,
    /// The call of this device whose engine took the Soundboard volume and the muted people.
    configured: Option<String>,
    end: Option<gpui::Task<()>>,
    tick: Option<gpui::Task<()>>,
    #[cfg(feature = "test-support")]
    pub(super) sent: Vec<BoardCommand>,
    #[cfg(feature = "test-support")]
    sent_at: Vec<Instant>,
    #[cfg(feature = "test-support")]
    pub(super) unsupported: HashSet<ServerId>,
    #[cfg(feature = "test-support")]
    handled: HashMap<ServerId, HandledNotices>,
    #[cfg(feature = "test-support")]
    ended: HashMap<ServerId, FetchEnds>,
    #[cfg(feature = "test-support")]
    stopped: Vec<StoppedFetch>,
    /// A window test: the time that the own play reads in place of real time.
    #[cfg(feature = "test-support")]
    own_clock: Option<Instant>,
    /// A window test: the newest own plays whose failed Stop the window handled.
    #[cfg(feature = "test-support")]
    stop_failures: Vec<SoundPlayId>,
    /// A window test: the newest own plays whose Stop the window restored at a failed Stop.
    #[cfg(feature = "test-support")]
    stop_restores: Vec<SoundPlayId>,
}

/// A window test: the ends of the running fetch of the sounds of a server that the window has
/// handled, by their result.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchEnds {
    pub read: usize,
    pub stopped: usize,
    pub failed: usize,
}

/// A window test: a running fetch of the sounds of a server that a notice of changed
/// permissions or a replaced state stopped, as it was then.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedFetch {
    pub server_id: ServerId,
    /// Its work had ended, and the window had not handled its result.
    pub ended: bool,
    /// The numbers of the requests of the client that were on their way.
    pub open: Vec<u64>,
}

/// A window test: the notices of a server that can change its list of sounds or the
/// permission to use them, and that the window has handled.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandledNotices {
    pub permissions: usize,
    pub replaced: usize,
    pub sounds: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListNotice {
    /// The permissions of the account on the server changed: until the state that the
    /// client loads for it arrives, the state holds the permissions of before.
    Permissions,
    /// A snapshot replaced the state, or the reader missed steps.
    Replaced,
    Sounds,
    Other,
}

impl ListNotice {
    pub(super) fn of(notice: Option<&Notice>) -> Self {
        match notice {
            None | Some(Notice::Reloaded { .. }) => Self::Replaced,
            Some(Notice::Event { event, .. }) => match event.as_ref() {
                Event::PermissionsChanged { .. } => Self::Permissions,
                Event::ServerSoundAdded { .. }
                | Event::ServerSoundChanged { .. }
                | Event::ServerSoundRemoved { .. } => Self::Sounds,
                _ => Self::Other,
            },
            Some(_) => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ListView {
    pub live: bool,
    /// `None` without a state.
    pub allowed: Option<bool>,
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListStep {
    Nothing,
    Stop,
    Read,
}

/// The servers whose list waits for the state after a notice of changed permissions:
/// `pending` until the snapshot is installed, `installed` from then until the stream of
/// the server is live, when the list is read once.
#[derive(Debug, Default)]
pub(super) struct ListReads {
    pending: HashSet<ServerId>,
    installed: HashSet<ServerId>,
}

impl ListReads {
    pub(super) fn noticed(
        &mut self,
        server_id: ServerId,
        notice: ListNotice,
        view: ListView,
    ) -> ListStep {
        match notice {
            ListNotice::Permissions => {
                self.installed.remove(&server_id);
                self.pending.insert(server_id);
                ListStep::Stop
            }
            ListNotice::Replaced => {
                let installs = self.pending.remove(&server_id) || view.open;
                if installs {
                    self.installed.insert(server_id);
                }
                match self.check(server_id, view) {
                    ListStep::Nothing if installs => ListStep::Stop,
                    step => step,
                }
            }
            ListNotice::Sounds if !self.waits(server_id) && view.open => ListStep::Read,
            ListNotice::Sounds | ListNotice::Other => ListStep::Nothing,
        }
    }

    pub(super) fn reconciled(&mut self, view: impl Fn(ServerId) -> ListView) -> Vec<ServerId> {
        let installed: Vec<ServerId> = self.installed.iter().copied().collect();
        installed
            .into_iter()
            .filter(|server_id| self.check(*server_id, view(*server_id)) == ListStep::Read)
            .collect()
    }

    fn check(&mut self, server_id: ServerId, view: ListView) -> ListStep {
        if !view.live || !self.installed.contains(&server_id) {
            return ListStep::Nothing;
        }
        let Some(allowed) = view.allowed else {
            return ListStep::Nothing;
        };
        self.installed.remove(&server_id);
        if view.open && allowed {
            ListStep::Read
        } else {
            ListStep::Nothing
        }
    }

    /// Nothing is asked of the server until its list is read after the state.
    pub(super) fn waits(&self, server_id: ServerId) -> bool {
        self.pending.contains(&server_id) || self.installed.contains(&server_id)
    }

    fn installed(&self, server_id: ServerId) -> bool {
        self.installed.contains(&server_id)
    }

    pub(super) fn has_installed(&self) -> bool {
        !self.installed.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.installed.clear();
    }
}

fn list_view(
    client: &junto_client_core::Client,
    known: &super::view::Known,
    opened: Option<ServerId>,
    server_id: ServerId,
) -> ListView {
    let view = client.server(server_id).map(|server| server.live().view());
    let live = view
        .as_ref()
        .is_some_and(|view| view.status == StreamStatus::Live);
    let allowed = view
        .and_then(|view| view.model)
        .map(|model| may_play_in_call(known, server_id, &model));
    ListView {
        live,
        allowed,
        open: panel_open(known, opened, server_id),
    }
}

/// The panel is open on a call of the server.
fn panel_open(known: &super::view::Known, opened: Option<ServerId>, server_id: ServerId) -> bool {
    let in_call = known
        .media
        .calls
        .call
        .as_ref()
        .is_some_and(|call| call.target.server_id == server_id);
    in_call && opened == Some(server_id)
}

/// The state of the window tells the window to draw the progress of the play again. The
/// view is not derived again for it.
pub struct SoundboardTick;

impl gpui::EventEmitter<SoundboardTick> for super::AppState {}

/// Why no sound can be played now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unusable {
    /// The server has no soundboard. This is a state of the place, the same for every person.
    Unsupported,
    /// The person may not play sounds in the call (ADR 0312, ADR 0790).
    NotAllowed,
    /// The media server has not connected the call yet, or the server has not admitted this
    /// device yet.
    Joining,
    /// The media connection of the call is interrupted, and the client restores it.
    Reconnecting,
    /// A moderator or meeting mode blocks the microphone, or the voice channel does not let
    /// the person speak.
    Blocked,
    /// The media server does not allow the soundboard track yet: the room check of the server
    /// grants it after the join, or a later one takes it back (ADR 0524).
    NotGranted,
}

/// One sound as its button shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundButton {
    pub key: SoundKey,
    pub name: String,
    pub emoji: Option<String>,
    /// The file can be played: a sound of the server is in the cache.
    pub ready: bool,
}

/// One part of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundList {
    Reading,
    Sounds(Vec<SoundButton>),
    Failed(String),
}

/// The sound of this device that plays now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Running {
    pub key: SoundKey,
    pub started: Instant,
    pub duration: Duration,
}

impl Running {
    /// The part of the sound that has played, from 0 to 1.
    pub fn progress(&self) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// The soundboard of the call of this device, as its panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundboardView {
    pub unusable: Option<Unusable>,
    pub user: SoundList,
    /// Empty on a server without a soundboard.
    pub server: SoundList,
    pub running: Option<Running>,
    pub refused: Option<String>,
}

impl super::view::ShellView {
    /// Whether the menu of a person in the call of this device offers to mute the sounds that
    /// the person plays: another person than `own`, in a call on this server, which has a
    /// soundboard. Every place of a call has the item: a channel, a direct message and a group.
    pub fn person_sounds_offered(
        &self,
        server_id: ServerId,
        account_id: AccountId,
        own: AccountId,
    ) -> bool {
        let Some(call) = self.call.as_ref() else {
            return false;
        };
        let available = call
            .soundboard
            .as_ref()
            .is_some_and(|board| board.unusable != Some(Unusable::Unsupported));
        call.server_id == server_id && available && account_id != own
    }
}

/// Why the soundboard of the call of this device cannot be used now, or nothing.
fn unusable(
    known: &SoundboardKnown,
    active: &ActiveCall,
    model: Option<&ServerModel>,
) -> Option<Unusable> {
    let supported = known.supported.contains(&active.target.server_id);
    let allowed =
        model.map(|model| may_play(known, active.target.server_id, &active.target.place, model));
    let listed_block = model
        .and_then(|model| {
            model
                .call_at(&active.target.place)
                .and_then(|call| call.participant(model.account.id))
        })
        .is_some_and(|own| own.microphone_block.is_some());
    if !supported {
        Some(Unusable::Unsupported)
    } else if allowed == Some(false) {
        Some(Unusable::NotAllowed)
    } else if allowed.is_none() || matches!(active.phase, Phase::Connecting | Phase::Entering) {
        Some(Unusable::Joining)
    } else if active.phase == Phase::Reconnecting {
        Some(Unusable::Reconnecting)
    } else if active.microphone_block.is_some() || listed_block || active.withheld.microphone {
        Some(Unusable::Blocked)
    } else if active.withheld.soundboard {
        Some(Unusable::NotGranted)
    } else {
        None
    }
}

/// The soundboard of the call of this device. A person who may not play sounds in the call
/// on a server with a soundboard sees it disabled with that reason (ADR 0790).
pub(super) fn derive(
    known: &SoundboardKnown,
    active: &ActiveCall,
    model: Option<&ServerModel>,
) -> Option<SoundboardView> {
    let server_id = active.target.server_id;
    let supported = known.supported.contains(&server_id);
    let allowed =
        model.map(|model| may_play(known, active.target.server_id, &active.target.place, model));
    let unusable = unusable(known, active, model);
    let user = match &known.user {
        None => SoundList::Reading,
        Some(Ok(sounds)) => SoundList::Sounds(
            sounds
                .iter()
                .map(|sound| SoundButton {
                    key: SoundKey::User(sound.id),
                    name: sound.name.clone(),
                    emoji: sound.emoji.clone(),
                    ready: true,
                })
                .collect(),
        ),
        Some(Err(reason)) => SoundList::Failed(reason.clone()),
    };
    let server = if supported && allowed != Some(false) {
        match known.server.get(&server_id) {
            None | Some(ServerSounds::Reading) => SoundList::Reading,
            Some(ServerSounds::Read { sounds, failed }) => SoundList::Sounds(
                sounds
                    .iter()
                    .map(|sound| SoundButton {
                        key: SoundKey::Server(sound.id),
                        name: crate::text::label(&sound.name),
                        emoji: sound.emoji.clone(),
                        ready: !failed.contains(&sound.id),
                    })
                    .collect(),
            ),
            Some(ServerSounds::Failed(reason)) => SoundList::Failed(reason.clone()),
        }
    } else {
        SoundList::Sounds(Vec::new())
    };
    let running = known
        .play
        .as_ref()
        .filter(|play| play.identity == active.identity)
        .map(|play| Running {
            key: play.key,
            started: play.started,
            duration: play.duration,
        });
    Some(SoundboardView {
        unusable,
        user,
        server,
        running,
        refused: known.refused.clone(),
    })
}

impl super::AppState {
    /// Follows a change of the state: the servers that state a soundboard, and the end of
    /// the play of this device.
    pub(super) fn reconcile_soundboard(&mut self) {
        #[cfg(feature = "test-support")]
        if self.fixture.is_some() {
            return;
        }
        let supported: HashSet<ServerId> = self
            .client
            .servers()
            .iter()
            .filter(|server| server.entry().capabilities.soundboard)
            .map(|server| server.id())
            .collect();
        #[cfg(feature = "test-support")]
        let supported: HashSet<ServerId> = supported
            .into_iter()
            .filter(|id| !self.soundboard.unsupported.contains(id))
            .collect();
        let by_workspace: HashSet<ServerId> = self
            .client
            .servers()
            .iter()
            .filter(|server| {
                event_revision(
                    server.live().view().server_events,
                    server.entry().capabilities.message_format.event_revision,
                ) >= WorkspacePermission::PlaySounds.revision()
            })
            .map(|server| server.id())
            .collect();
        let known = &mut self.known.soundboard;
        if known.by_workspace != by_workspace {
            known.by_workspace = by_workspace;
        }
        known.server.retain(|id, _| supported.contains(id));
        if known.supported != supported {
            known.supported = supported;
        }
        let identity = self.call_identity();
        if self.soundboard.call != identity {
            self.soundboard.call.clone_from(&identity);
            self.soundboard.opened = None;
            self.soundboard.reads.clear();
            self.known.soundboard.refused = None;
            self.known.soundboard.server.clear();
            self.soundboard.prepared = None;
            self.soundboard.configured = None;
            self.soundboard.pending = None;
            self.soundboard.out = None;
            self.soundboard.own_ended.clear();
            self.soundboard.asks += 1;
            self.known.soundboard.plays.clear();
        }
        self.reconcile_sound_plays();
        if self.soundboard.opened.is_some_and(|opened| {
            self.known
                .media
                .calls
                .call
                .as_ref()
                .is_some_and(|call| call.target.server_id == opened)
        }) {
            self.prepare_soundboard();
        }
        let current = self.soundboard.refresh.as_ref().is_some_and(|refresh| {
            identity.as_deref() == Some(refresh.identity.as_str())
                && self.may_play_on(refresh.server_id)
        });
        if !current {
            self.stop_server_refresh();
        }
        self.end_own_play();
        if self.soundboard.reads.has_installed() {
            let (client, known, opened) = (&self.client, &self.known, self.soundboard.opened);
            let reads = self
                .soundboard
                .reads
                .reconciled(|server_id| list_view(client, known, opened, server_id));
            if !reads.is_empty()
                && let Some((this, app)) = self.soundboard.app.clone()
            {
                self.fetch_server_sounds_in(this, &app);
            }
        }
    }

    /// Whether the state of the server, as this device holds it now, lets the person play
    /// sounds in the call of this device.
    fn may_play_on(&self, server_id: ServerId) -> bool {
        self.client
            .server(server_id)
            .and_then(|server| server.live().view().model)
            .is_some_and(|model| may_play_in_call(&self.known, server_id, &model))
    }

    /// Ends the fetch of the server sounds: it asks for no further file.
    fn stop_server_refresh(&mut self) {
        let Some(refresh) = self.soundboard.refresh.take() else {
            return;
        };
        refresh.work.abort();
        self.stopped_list(refresh.server_id);
    }

    /// A fetch of the sounds of this server ended before it completed. It may have deleted
    /// files that the list that was read names, so the panel waits for the next read and
    /// shows no sound of that list as ready. A list that it had not read yet is read again
    /// when the panel opens.
    fn stopped_list(&mut self, server_id: ServerId) {
        match self.known.soundboard.server.get_mut(&server_id) {
            Some(sounds @ ServerSounds::Read { .. }) => *sounds = ServerSounds::Reading,
            Some(ServerSounds::Reading) => {
                self.known.soundboard.server.remove(&server_id);
            }
            Some(ServerSounds::Failed(_)) | None => {}
        }
    }

    /// The play of the person of this device that the events of the call announced and did
    /// not end.
    fn own_listed_play(&self) -> Option<SoundPlayId> {
        let call = self.known.media.calls.call.as_ref()?;
        let own = self.client.server(call.target.server_id)?.account()?;
        self.known.soundboard.plays.of(own).map(|play| play.play_id)
    }

    /// Puts away the play of this device when the state of its call tells that it ended,
    /// when the device left the call, or when its time and a margin have passed. In the call
    /// of the play the own track stops its sound then; a listen goes on.
    fn end_own_play(&mut self) {
        let Some(play) = self.known.soundboard.play.clone() else {
            return;
        };
        let (ended, stops) = match self.known.media.calls.call.as_ref() {
            Some(call) if call.identity == play.identity => {
                let listed_now = self.own_listed_play() == Some(play.play_id);
                if listed_now
                    && !play.seen
                    && let Some(held) = self.known.soundboard.play.as_mut()
                {
                    held.seen = true;
                }
                let ended = (play.seen && !listed_now)
                    || self.own_play_elapsed(&play) >= play.duration + END_GRACE;
                (ended, ended)
            }
            _ => (true, false),
        };
        if ended {
            self.known.soundboard.play = None;
        }
        if stops {
            self.board_engine(BoardCommand::StopPlay(play.identity));
        }
    }

    /// The start or the end event of a play of the person of this device in its call: the
    /// own play is seen, or ends, with it, in whatever order its answer comes. The end of the
    /// play that the own track still plays stops the track.
    pub(super) fn own_play_noticed(&mut self, play_id: SoundPlayId, ended: bool) {
        let own = self
            .known
            .soundboard
            .play
            .as_mut()
            .filter(|play| play.play_id == play_id);
        match (own, ended) {
            (Some(play), false) => play.seen = true,
            (Some(play), true) => {
                let identity = play.identity.clone();
                self.known.soundboard.play = None;
                self.soundboard.end = None;
                self.soundboard.tick = None;
                self.board_engine(BoardCommand::StopPlay(identity));
            }
            (None, false) => {
                let known = self
                    .soundboard
                    .answered
                    .iter()
                    .any(|answered| answered.play_id == play_id);
                if !known {
                    for stop in &mut self.soundboard.stops {
                        stop.replaced = true;
                    }
                }
            }
            (None, true) => keep_newest(&mut self.soundboard.own_ended, play_id),
        }
    }

    /// The panel opens: the sounds of the person are read again, and the cache fetches the
    /// files of the sounds of the server of the call that it does not hold, so that a click
    /// plays without a download. Nothing is asked of a server on which the person does not
    /// hold "play sounds".
    pub fn open_soundboard(&mut self, cx: &mut Context<Self>) {
        self.known.soundboard.refused = None;
        self.soundboard.opened = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .map(|call| call.target.server_id);
        #[cfg(feature = "test-support")]
        if self.fixture.is_some() {
            cx.notify();
            return;
        }
        self.read_user_sounds(cx);
        self.fetch_server_sounds(cx);
        self.prepare_soundboard();
        cx.notify();
    }

    /// The panel is put away: a later change of the sounds of the server reads nothing until
    /// the panel opens again, and the read that runs for the panel asks for nothing more.
    pub fn close_soundboard(&mut self) {
        self.soundboard.opened = None;
        self.stop_server_refresh();
    }

    /// The sounds of a server, or the permission to use them, may have changed: the open
    /// panel of a call on it reads them again (ADR 0709). A
    /// notice of changed permissions or a replaced state stops the running fetch, and nothing
    /// is asked until the snapshot is installed and the stream is live (ADR 0524).
    pub(super) fn server_sounds_changed(
        &mut self,
        server_id: ServerId,
        notice: Option<&Notice>,
        cx: &mut Context<Self>,
    ) {
        let notice = ListNotice::of(notice);
        #[cfg(feature = "test-support")]
        self.count_handled_notice(server_id, notice);
        match notice {
            ListNotice::Other => return,
            ListNotice::Sounds => {
                if panel_open(&self.known, self.soundboard.opened, server_id)
                    && !self.soundboard.reads.waits(server_id)
                {
                    self.fetch_server_sounds(cx);
                }
                return;
            }
            ListNotice::Permissions | ListNotice::Replaced => {}
        }
        let view = list_view(&self.client, &self.known, self.soundboard.opened, server_id);
        let step = self.soundboard.reads.noticed(server_id, notice, view);
        if self.soundboard.reads.installed(server_id) {
            self.soundboard.app = Some((cx.weak_entity(), cx.to_async()));
        }
        match step {
            ListStep::Stop => {
                if self.stop_replaced_refresh(server_id) {
                    cx.notify();
                }
            }
            ListStep::Read => {
                self.stop_replaced_refresh(server_id);
                self.fetch_server_sounds(cx);
            }
            ListStep::Nothing => {}
        }
    }

    /// A notice of changed permissions, and a snapshot or missed notices that replace the
    /// state, end the running fetch of the server before anything more is asked. The fetch may
    /// have deleted files that the list of the panel names, so the panel waits for the next
    /// read and shows no sound as ready. Returns whether a fetch ran.
    fn stop_replaced_refresh(&mut self, server_id: ServerId) -> bool {
        let Some(refresh) = self
            .soundboard
            .refresh
            .take_if(|refresh| refresh.server_id == server_id)
        else {
            return false;
        };
        #[cfg(feature = "test-support")]
        self.soundboard.stopped.push(StoppedFetch {
            server_id,
            ended: refresh.work.is_finished(),
            open: self.client.requests().open_since(0),
        });
        refresh.work.abort();
        if let Some(sounds) = self.known.soundboard.server.get_mut(&server_id) {
            *sounds = ServerSounds::Reading;
        }
        true
    }

    /// Starts a fetch, which can stop the running one and put away the list that the panel
    /// read: the window draws again.
    fn fetch_server_sounds(&mut self, cx: &mut Context<Self>) {
        self.fetch_server_sounds_in(cx.weak_entity(), &cx.to_async());
        cx.notify();
    }

    fn fetch_server_sounds_in(&mut self, this: WeakEntity<Self>, app: &AsyncApp) {
        let Some((server_id, identity, place)) = self.known.media.calls.call.as_ref().map(|call| {
            (
                call.target.server_id,
                call.identity.clone(),
                call.target.place,
            )
        }) else {
            return;
        };
        if !self.known.soundboard.supported.contains(&server_id)
            || self.soundboard.reads.waits(server_id)
        {
            return;
        }
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        if !self.may_play_on(server_id) {
            return;
        }
        let cache = SoundCache::new(self.client.data_dir().clone());
        let api = server.api();
        // Each request of the fetch is made only while the state of the server that this
        // device holds lets the person play sounds in the call.
        let live = server.live();
        let rules = SoundboardKnown {
            by_workspace: self.known.soundboard.by_workspace.clone(),
            ..SoundboardKnown::default()
        };
        let allowed = move || {
            live.view()
                .model
                .is_some_and(|model| may_play(&rules, server_id, &place, &model))
        };
        self.soundboard.refreshes += 1;
        let number = self.soundboard.refreshes;
        let ticket = self.soundboard.order.ticket(number);
        let work = self
            .client
            .runtime()
            .handle()
            .spawn(in_start_order(ticket, move || async move {
                cache.refresh_while(&api, server_id, &allowed).await
            }));
        self.stop_server_refresh();
        self.soundboard.refresh = Some(Refresh {
            number,
            server_id,
            identity,
            again: false,
            work: work.abort_handle(),
        });
        if !matches!(
            self.known.soundboard.server.get(&server_id),
            Some(ServerSounds::Read { .. })
        ) {
            self.known
                .soundboard
                .server
                .insert(server_id, ServerSounds::Reading);
        }
        app.spawn(async move |cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .soundboard
                    .refresh
                    .as_ref()
                    .is_none_or(|refresh| refresh.number != number)
                {
                    return;
                }
                let again = this
                    .soundboard
                    .refresh
                    .take()
                    .is_some_and(|refresh| refresh.again);
                #[cfg(feature = "test-support")]
                this.count_fetch_end(server_id, &result);
                let failure = match result {
                    Ok(Ok((_, fetched))) if fetched.stopped => {
                        this.stopped_list(server_id);
                        if !again {
                            this.read_again_after_stop(server_id, cx);
                        }
                        cx.notify();
                        return;
                    }
                    Ok(Ok((sounds, fetched))) => {
                        this.known.soundboard.server.insert(
                            server_id,
                            ServerSounds::Read {
                                sounds,
                                failed: fetched.failed,
                            },
                        );
                        cx.notify();
                        return;
                    }
                    // Only the request of the list ends a fetch with the error of the server,
                    // before the cache changed a file: a list that was read stays.
                    Ok(Err(CacheError::Api(error))) => {
                        let failure = text::flow_error(&FlowError::from(&error));
                        let held = this.known.soundboard.server.get(&server_id);
                        if !matches!(held, Some(ServerSounds::Read { .. })) {
                            this.known
                                .soundboard
                                .server
                                .insert(server_id, ServerSounds::Failed(failure));
                        }
                        cx.notify();
                        return;
                    }
                    // The cache may have deleted files that a list that was read names.
                    Ok(Err(CacheError::Storage(_))) | Err(_) => {
                        text::soundboard::NOT_STORED.to_owned()
                    }
                };
                this.known
                    .soundboard
                    .server
                    .insert(server_id, ServerSounds::Failed(failure));
                cx.notify();
            });
        })
        .detach();
    }

    /// The running fetch of the server ended `stopped` while the window still ran it, as when
    /// a newer list of the server started outside this fetch. While the state lets the person
    /// use the soundboard and the panel shows the list of the server, the list is read once
    /// more; a read that ends `stopped` again reads nothing further (ADR 0524).
    fn read_again_after_stop(&mut self, server_id: ServerId, cx: &mut Context<Self>) {
        if !self.may_play_on(server_id)
            || !panel_open(&self.known, self.soundboard.opened, server_id)
            || self.soundboard.reads.waits(server_id)
        {
            return;
        }
        self.fetch_server_sounds(cx);
        if let Some(refresh) = self.soundboard.refresh.as_mut() {
            refresh.again = true;
        }
    }

    /// Sends a command to the soundboard of the media engine of the call of this device. The
    /// first command of a call is preceded by the Soundboard volume and the people whose
    /// sounds the person muted on its server (ADR 0709).
    pub(super) fn board_engine(&mut self, command: BoardCommand) {
        self.configure_board();
        self.send_board(command);
    }

    fn send_board(&mut self, command: BoardCommand) {
        #[cfg(feature = "test-support")]
        self.soundboard.sent.push(command.clone());
        #[cfg(feature = "test-support")]
        self.soundboard.sent_at.push(Instant::now());
        let calls = &self.calls;
        match command {
            BoardCommand::Prepare => calls.soundboard_prepare(),
            BoardCommand::Play(samples) => calls.soundboard_play(samples),
            BoardCommand::Stop => calls.soundboard_stop(),
            BoardCommand::StopPlay(identity) => calls.soundboard_stop_play(&identity),
            BoardCommand::Listen(samples) => calls.soundboard_listen(samples),
            BoardCommand::Volume(volume) => calls.soundboard_volume(volume),
            BoardCommand::MutePerson(server_id, person, muted) => {
                calls.soundboard_mute_person(server_id, person, muted);
            }
            BoardCommand::Announce {
                server_id,
                call_id,
                person,
                play,
                length,
            } => calls.soundboard_announce(server_id, call_id, person, play, length),
            BoardCommand::Ended {
                server_id,
                call_id,
                person,
                play,
            } => calls.soundboard_ended(server_id, call_id, person, play),
        }
    }

    /// The server of the call of this device, once its engine took the settings of the
    /// soundboard.
    fn configured_board(&self) -> Option<ServerId> {
        let call = self.known.media.calls.call.as_ref()?;
        (self.soundboard.configured.as_deref() == Some(call.identity.as_str()))
            .then_some(call.target.server_id)
    }

    /// Gives the engine of the call of this device, once, the Soundboard volume, which Listen
    /// also plays at on a server without a soundboard, and the people whose sounds the person
    /// muted on the server of the call.
    fn configure_board(&mut self) {
        let Some(call) = self.known.media.calls.call.as_ref() else {
            return;
        };
        if self.soundboard.configured.as_deref() == Some(call.identity.as_str()) {
            return;
        }
        let server_id = call.target.server_id;
        self.soundboard.configured = Some(call.identity.clone());
        let settings = self.soundboard_listening();
        let volume = f32::from(settings.volume_percent) / 100.0;
        let muted: Vec<AccountId> = if self.known.soundboard.supported.contains(&server_id) {
            settings
                .muted
                .get(&server_id)
                .map(|accounts| accounts.iter().copied().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.send_board(BoardCommand::Volume(volume));
        for person in muted {
            self.send_board(BoardCommand::MutePerson(server_id, person, true));
        }
    }

    /// The Soundboard volume changed: the call of this device plays the sounds of the others
    /// at it, once its engine took the settings.
    pub(super) fn soundboard_volume_changed(&mut self) {
        if self.configured_board().is_some() {
            let volume = f32::from(self.soundboard_listening().volume_percent) / 100.0;
            self.send_board(BoardCommand::Volume(volume));
        }
    }

    /// The person muted or unmuted the sounds of a person of a server: the call of this device
    /// on that server follows, once its engine took the settings.
    pub(super) fn soundboard_mute_changed(
        &mut self,
        server_id: ServerId,
        person: AccountId,
        muted: bool,
    ) {
        if self.configured_board() == Some(server_id) {
            self.send_board(BoardCommand::MutePerson(server_id, person, muted));
        }
    }

    /// The panel is open in a call in which the person may play: the own track is published
    /// once for the call, so that the first play does not wait for it (ADR 0709). A panel
    /// that opened while the soundboard could not be used prepares when it can.
    fn prepare_soundboard(&mut self) {
        let Some(call) = self.known.media.calls.call.as_ref() else {
            return;
        };
        if self.soundboard.prepared.as_deref() == Some(call.identity.as_str()) {
            return;
        }
        if !self.board_usable() {
            return;
        }
        let identity = call.identity.clone();
        self.soundboard.prepared = Some(identity);
        self.board_engine(BoardCommand::Prepare);
    }

    /// The soundboard of the call of this device can be used now.
    fn board_usable(&self) -> bool {
        let Some(call) = self.known.media.calls.call.as_ref() else {
            return false;
        };
        let model = self
            .client
            .server(call.target.server_id)
            .and_then(|server| server.live().view().model);
        unusable(&self.known.soundboard, call, model.as_deref()).is_none()
    }

    /// A press on a sound in the call of this device. The play request goes to the server,
    /// one at a time: a press while a request waits replaces any earlier waiting press and is
    /// sent after the answer. After the answer the samples play on the own track; a refusal
    /// states the reason of the server in the panel and plays nothing (ADR 0524).
    pub fn play_board_sound(&mut self, key: SoundKey, cx: &mut Context<Self>) {
        let connected = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .is_some_and(|call| call.phase == Phase::Connected);
        if !connected || !self.board_usable() {
            return;
        }
        self.known.soundboard.refused = None;
        if self.soundboard.out.is_some() {
            self.soundboard.pending = Some(key);
            cx.notify();
            return;
        }
        self.send_play(key, cx);
        cx.notify();
    }

    fn send_play(&mut self, key: SoundKey, cx: &mut Context<Self>) {
        if !self.board_usable() {
            return;
        }
        let Some(call) = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .filter(|call| call.phase == Phase::Connected)
        else {
            return;
        };
        let (identity, server_id) = (call.identity.clone(), call.target.server_id);
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        let Some(call_id) = server
            .live()
            .view()
            .model
            .and_then(|model| model.call_at(&call.target.place).map(|held| held.id))
        else {
            return;
        };
        let data_dir = self.client.data_dir().clone();
        let found = match key {
            SoundKey::User(id) => match &self.known.soundboard.user {
                Some(Ok(sounds)) => sounds.iter().find(|sound| sound.id == id).map(|sound| {
                    (
                        PlaySound {
                            call_id,
                            kind: SoundKind::User,
                            sound_id: None,
                            emoji: sound.emoji.clone(),
                            duration_ms: Some(sound.duration_ms),
                        },
                        sound.duration_ms,
                        SoundToPlay::User {
                            board: UserSoundboard::new(data_dir),
                            sound: sound.clone(),
                        },
                    )
                }),
                _ => None,
            },
            SoundKey::Server(id) => match self.known.soundboard.server.get(&server_id) {
                Some(ServerSounds::Read { sounds, .. }) => {
                    sounds.iter().find(|sound| sound.id == id).map(|sound| {
                        (
                            PlaySound {
                                call_id,
                                kind: SoundKind::Server,
                                sound_id: Some(id),
                                emoji: None,
                                duration_ms: None,
                            },
                            sound.duration_ms,
                            SoundToPlay::Server {
                                cache: SoundCache::new(data_dir),
                                sound: sound.clone(),
                            },
                        )
                    })
                }
                _ => None,
            },
        };
        let Some((request, duration_ms, sound)) = found else {
            return;
        };
        self.soundboard.asks += 1;
        let number = self.soundboard.asks;
        self.soundboard.out = Some(number);
        let api = server.api();
        let work = self.client.runtime().handle().spawn(async move {
            let samples = tokio::task::spawn_blocking(move || sound.samples(server_id))
                .await
                .ok()
                .flatten();
            let Some(samples) = samples else {
                return Err(Unplayed::Unreadable);
            };
            match api.play_sound(&request).await {
                Ok(played) => Ok((played.play_id, samples)),
                Err(error) => Err(Unplayed::Refused(error)),
            }
        });
        let asked = Asked {
            number,
            identity,
            server_id,
            key,
            duration: Duration::from_millis(u64::from(duration_ms)),
        };
        cx.spawn(async move |this, cx| {
            let answer = work.await.unwrap_or(Err(Unplayed::Unreadable));
            let _ = this.update(cx, |this, cx| this.play_answered(asked, answer, cx));
        })
        .detach();
    }

    fn play_answered(
        &mut self,
        asked: Asked,
        answer: Result<(SoundPlayId, Arc<[i16]>), Unplayed>,
        cx: &mut Context<Self>,
    ) {
        let Asked {
            number,
            identity,
            server_id,
            key,
            duration,
        } = asked;
        let answered = self.soundboard.out == Some(number);
        if answered {
            self.soundboard.out = None;
        }
        let next = answered.then(|| self.soundboard.pending.take()).flatten();
        if let Ok((play_id, _)) = &answer {
            let answered = Answered {
                identity: identity.clone(),
                number,
                play_id: *play_id,
            };
            keep_newest(&mut self.soundboard.answered, answered);
        }
        // A stop, a newer press, a change of the call or a call that is not connected came
        // first: the play that the server took meanwhile plays nothing and is ended, also when
        // a newer request fails.
        let connected = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .is_some_and(|call| call.identity == identity && call.phase == Phase::Connected);
        let stale = number != self.soundboard.asks || next.is_some() || !connected;
        if stale {
            if let Ok((play_id, ..)) = answer {
                self.stop_stale_play(server_id, play_id);
            }
            if let Some(next) = next {
                self.send_play(next, cx);
            }
            cx.notify();
            return;
        }
        match answer {
            // The server announced the end of the play before its answer came.
            Ok((play_id, _)) if self.soundboard.own_ended.contains(&play_id) => {}
            Ok((play_id, samples)) => {
                let seen = self.own_listed_play() == Some(play_id);
                self.known.soundboard.play = Some(OwnPlay {
                    key,
                    play_id,
                    identity,
                    started: self.own_play_now(),
                    duration,
                    seen,
                });
                self.board_engine(BoardCommand::Play(samples));
                self.follow_own_play(duration, cx);
            }
            Err(Unplayed::Refused(error)) => {
                self.known.soundboard.refused = Some(refusal(&FlowError::from(&error)));
            }
            Err(Unplayed::Unreadable) => {
                self.known.soundboard.refused = Some(text::soundboard::UNREADABLE.to_owned());
            }
        }
        cx.notify();
    }

    /// Draws the progress of the own play again while it runs, and puts it away after its
    /// time and a margin when the state of the call does not tell its end. The timer of the
    /// executor and the clock of the play are not the same clock: a timer that runs out before
    /// the clock has passed that time waits again for the rest of it.
    fn follow_own_play(&mut self, duration: Duration, cx: &mut Context<Self>) {
        let mut end = cx.background_executor().timer(duration + END_GRACE);
        self.soundboard.end = Some(cx.spawn(async move |this, cx| {
            loop {
                end.await;
                let left = this.update(cx, |this, cx| {
                    this.end_own_play();
                    cx.notify();
                    this.own_play_left()
                });
                match left {
                    Ok(Some(left)) => end = cx.background_executor().timer(left),
                    Ok(None) | Err(_) => break,
                }
            }
        }));
        self.soundboard.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let running = this.update(cx, |this, cx| {
                    cx.emit(SoundboardTick);
                    this.known.soundboard.play.is_some()
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Stops the sound that this device plays: the server ends the play, and the own track
    /// stops. A play request that is still out stays the one request out: its play is ended
    /// when its answer comes, and a later press is sent after that answer.
    pub fn stop_board_sound(&mut self, cx: &mut Context<Self>) {
        self.known.soundboard.refused = None;
        self.soundboard.asks += 1;
        self.soundboard.pending = None;
        self.soundboard.end = None;
        self.soundboard.tick = None;
        let play = self.known.soundboard.play.take();
        let server = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .and_then(|call| self.client.server(call.target.server_id));
        if let (Some(play), Some(server)) = (play, server) {
            let api = server.api();
            let play_id = play.play_id;
            let number = self
                .soundboard
                .answered
                .iter()
                .rev()
                .find(|answered| answered.play_id == play_id && answered.identity == play.identity)
                .map(|answered| answered.number);
            self.soundboard.stops.retain(|stop| stop.play_id != play_id);
            let stop = Stopped {
                play_id,
                replaced: false,
            };
            keep_newest(&mut self.soundboard.stops, stop);
            let work = self
                .client
                .runtime()
                .handle()
                .spawn(async move { api.stop_sound(play_id).await });
            cx.spawn(async move |this, cx| {
                if let Ok(Err(error)) = work.await {
                    let _ = this.update(cx, |this, cx| this.stop_failed(play, number, &error, cx));
                }
            })
            .detach();
        }
        self.board_engine(BoardCommand::Stop);
        cx.notify();
    }

    /// The server did not end a play that this device stopped: the others still hear its mark
    /// and gate, so Stop stays for that play until it ends, with the reason. Nothing is
    /// restored when a newer own play replaced it on the server: an answer of the same call
    /// to a request with a higher number, or a start event after the Stop of an own play that
    /// no kept answer names.
    fn stop_failed(
        &mut self,
        play: OwnPlay,
        number: Option<u64>,
        error: &ApiError,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "test-support")]
        keep_newest(&mut self.soundboard.stop_failures, play.play_id);
        let remaining = play.duration.saturating_sub(self.own_play_elapsed(&play));
        let same_call = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .is_some_and(|call| call.identity == play.identity);
        let ended = self.soundboard.own_ended.contains(&play.play_id)
            || (play.seen && self.own_listed_play() != Some(play.play_id));
        let newer = |number: u64| {
            self.soundboard
                .answered
                .iter()
                .any(|answered| answered.identity == play.identity && answered.number > number)
        };
        let started = self
            .soundboard
            .stops
            .iter()
            .any(|stop| stop.play_id == play.play_id && stop.replaced);
        let replaced = number.is_none_or(newer) || started;
        if !same_call
            || ended
            || replaced
            || remaining.is_zero()
            || self.known.soundboard.play.is_some()
        {
            return;
        }
        #[cfg(feature = "test-support")]
        keep_newest(&mut self.soundboard.stop_restores, play.play_id);
        self.known.soundboard.refused = Some(text::flow_error(&FlowError::from(error)));
        self.known.soundboard.play = Some(play);
        self.follow_own_play(remaining, cx);
        cx.notify();
    }

    /// The time of the own play.
    #[cfg(not(feature = "test-support"))]
    fn own_play_now(&self) -> Instant {
        Instant::now()
    }

    /// The time of the own play: real time, or the time that a window test holds.
    #[cfg(feature = "test-support")]
    fn own_play_now(&self) -> Instant {
        self.soundboard.own_clock.unwrap_or_else(Instant::now)
    }

    fn own_play_elapsed(&self, play: &OwnPlay) -> Duration {
        self.own_play_now().saturating_duration_since(play.started)
    }

    /// The time that the own play has left until its length and the margin have passed.
    fn own_play_left(&self) -> Option<Duration> {
        let play = self.known.soundboard.play.as_ref()?;
        Some((play.duration + END_GRACE).saturating_sub(self.own_play_elapsed(play)))
    }

    /// Ends on the server of the press a play that plays nothing on this device.
    fn stop_stale_play(&self, server_id: ServerId, play_id: SoundPlayId) {
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        let api = server.api();
        self.client.runtime().handle().spawn(async move {
            let _ = api.stop_sound(play_id).await;
        });
    }

    /// A window test: the commands that the window sent to the soundboard of the media
    /// engine, in their order.
    #[cfg(feature = "test-support")]
    pub fn soundboard_commands_for_test(&self) -> Vec<BoardCommand> {
        self.soundboard.sent.clone()
    }

    /// A window test: when the window sent each command that `soundboard_commands_for_test`
    /// gives, in the same order.
    #[cfg(feature = "test-support")]
    pub fn soundboard_command_times_for_test(&self) -> Vec<Instant> {
        self.soundboard.sent_at.clone()
    }

    /// A window test: the own play reads this time in place of real time, from its answer to
    /// its end by its time and a failed Stop; `None` gives it real time again.
    #[cfg(feature = "test-support")]
    pub fn hold_own_play_clock_for_test(&mut self, at: Option<Instant>) {
        self.soundboard.own_clock = at;
    }

    /// A window test: the newest own plays whose failed Stop the window handled, whether it
    /// showed Stop again or not, newest last.
    #[cfg(feature = "test-support")]
    pub fn soundboard_stop_failures_for_test(&self) -> Vec<SoundPlayId> {
        self.soundboard.stop_failures.clone()
    }

    /// A window test: the newest own plays whose Stop the window restored at a failed Stop,
    /// newest last.
    #[cfg(feature = "test-support")]
    pub fn soundboard_stop_restores_for_test(&self) -> Vec<SoundPlayId> {
        self.soundboard.stop_restores.clone()
    }

    /// A window test: the own plays whose end event the window handled after it put them
    /// away, newest last.
    #[cfg(feature = "test-support")]
    pub fn soundboard_own_ended_for_test(&self) -> Vec<SoundPlayId> {
        self.soundboard.own_ended.clone()
    }

    /// A window test: the window takes the server for one without a soundboard.
    #[cfg(feature = "test-support")]
    pub fn forget_soundboard_support_for_test(
        &mut self,
        server_id: ServerId,
        cx: &mut Context<Self>,
    ) {
        self.soundboard.unsupported.insert(server_id);
        self.reconcile_soundboard();
        cx.notify();
    }

    #[cfg(feature = "test-support")]
    fn count_handled_notice(&mut self, server_id: ServerId, notice: ListNotice) {
        let handled = self.soundboard.handled.entry(server_id).or_default();
        match notice {
            ListNotice::Permissions => handled.permissions += 1,
            ListNotice::Replaced => handled.replaced += 1,
            ListNotice::Sounds => handled.sounds += 1,
            ListNotice::Other => {}
        }
    }

    #[cfg(feature = "test-support")]
    fn count_fetch_end(
        &mut self,
        server_id: ServerId,
        result: &Result<
            Result<(Vec<ServerSound>, junto_client_core::sound_cache::Fetched), CacheError>,
            tokio::task::JoinError,
        >,
    ) {
        let ended = self.soundboard.ended.entry(server_id).or_default();
        match result {
            Ok(Ok((_, fetched))) if fetched.stopped => ended.stopped += 1,
            Ok(Ok(_)) => ended.read += 1,
            Ok(Err(_)) | Err(_) => ended.failed += 1,
        }
    }

    /// A window test: the ends of the running fetches of this server that the window handled.
    #[cfg(feature = "test-support")]
    pub fn soundboard_fetch_ends_for_test(&self, server_id: ServerId) -> FetchEnds {
        self.soundboard
            .ended
            .get(&server_id)
            .copied()
            .unwrap_or_default()
    }

    /// A window test: the running fetches that a notice of changed permissions or a replaced
    /// state stopped, oldest first.
    #[cfg(feature = "test-support")]
    pub fn soundboard_stopped_fetches_for_test(&self) -> Vec<StoppedFetch> {
        self.soundboard.stopped.clone()
    }

    /// A window test: the fetches of the server sounds that the window started.
    #[cfg(feature = "test-support")]
    pub fn soundboard_fetches_started_for_test(&self) -> u64 {
        self.soundboard.refreshes
    }

    /// A window test: the window handles a notice of this event of the server, as a notice that
    /// the event stream told.
    #[cfg(feature = "test-support")]
    pub fn soundboard_notice_for_test(
        &mut self,
        server_id: ServerId,
        event: Event,
        cx: &mut Context<Self>,
    ) {
        let notice = Notice::Event {
            epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
            id: 0,
            at: time::OffsetDateTime::now_utc(),
            event: Arc::new(event),
        };
        self.soundboard_noticed(server_id, Some(&notice), cx);
    }

    /// A window test: the notices of this server that the soundboard has handled.
    #[cfg(feature = "test-support")]
    pub fn soundboard_notices_for_test(&self, server_id: ServerId) -> HandledNotices {
        self.soundboard
            .handled
            .get(&server_id)
            .copied()
            .unwrap_or_default()
    }

    /// Draws this soundboard in place of the one of the client, for the screen tool.
    #[cfg(feature = "test-support")]
    pub fn show_soundboard_fixture(&mut self, known: SoundboardKnown, cx: &mut Context<Self>) {
        self.known.soundboard = known;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use junto_client_core::protocol::ids::{ChannelId, WorkspaceId};
    use junto_client_core::protocol::snapshot::WorkspaceState;
    use junto_client_core::protocol::structure::{
        Channel, ChannelKind, ChannelPermissions, Workspace,
    };
    use junto_media::calls::CallTarget;
    use junto_media::engine::{MicrophoneState, OutputState};
    use junto_media::permission::MicrophoneAccess;

    fn active(phase: Phase) -> ActiveCall {
        ActiveCall {
            camera: junto_media::camera::CameraState::Off,
            cameras: Vec::new(),
            target: CallTarget {
                server_id: ServerId::generate(),
                place: CallPlace::Channel {
                    workspace_id: WorkspaceId::generate(),
                    channel_id: ChannelId::generate(),
                },
            },
            identity: "seat".to_owned(),
            phase,
            interrupted_at: None,
            microphone: MicrophoneState::Running,
            access: MicrophoneAccess::Allowed,
            input_device: None,
            output: OutputState::Running,
            output_device: None,
            microphone_block: None,
            sound_block: None,
            share_limit: junto_client_core::protocol::call::MAX_SHARES,
            own_shares: Default::default(),
            share_ended: None,
            shares: Vec::new(),
            share_sounds: Default::default(),
            watched: None,
            withheld: Default::default(),
        }
    }

    fn model(permissions: &[ServerPermission]) -> ServerModel {
        let mut model = crate::state::fixtures::model_at(1);
        model.account.server_permissions = permissions.to_vec();
        model
    }

    /// A workspace with one voice channel in which the person holds `held`.
    fn place(
        workspace_id: WorkspaceId,
        channel_id: ChannelId,
        held: &[WorkspacePermission],
    ) -> WorkspaceState {
        WorkspaceState {
            workspace: Workspace {
                id: workspace_id,
                name: "Studio".to_owned(),
                is_default: false,
                logo: None,
            },
            own_role_ids: Vec::new(),
            roles: Vec::new(),
            categories: Vec::new(),
            channels: vec![Channel {
                voice_status: String::new(),
                topic: String::new(),
                id: channel_id,
                workspace_id,
                category_id: None,
                kind: ChannelKind::Voice,
                name: "Daily".to_owned(),
                position: 0,
                permanent_messages: false,
                user_limit: None,
                hides_occupants: false,
            }],
            calls: Vec::new(),
            permissions: Vec::new(),
            channel_permissions: vec![ChannelPermissions {
                channel_id,
                permissions: held.to_vec(),
            }],
            notification_default: None,
        }
    }

    fn server_read(active: &ActiveCall) -> SoundboardKnown {
        let sound = ServerSound {
            id: SoundId::generate(),
            name: "Fanfare".to_owned(),
            emoji: None,
            duration_ms: 600,
            size: 1,
            sha256: "0".repeat(64),
        };
        SoundboardKnown {
            supported: HashSet::from([active.target.server_id]),
            user: Some(Ok(Vec::new())),
            server: HashMap::from([(
                active.target.server_id,
                ServerSounds::Read {
                    sounds: vec![sound],
                    failed: Vec::new(),
                },
            )]),
            ..SoundboardKnown::default()
        }
    }

    /// The server without a soundboard comes first, then the permission of the person, then
    /// the state of the call. Without the permission the button is there, disabled, and the
    /// panel shows no server sound.
    #[test]
    fn the_reasons_follow_the_server_then_the_permission_then_the_call() {
        let unusable =
            |known: &SoundboardKnown, active: &ActiveCall, model: Option<&ServerModel>| {
                derive(known, active, model).map(|view| view.unusable)
            };
        let allowed = model(&[ServerPermission::UseSoundboard]);
        let refused = model(&[]);
        let connecting = active(Phase::Connecting);
        let connected = active(Phase::Connected);
        let mut blocked = active(Phase::Reconnecting);
        blocked.withheld.microphone = true;

        let unsupported = SoundboardKnown::default();
        for call in [&connecting, &connected, &blocked] {
            for held in [None, Some(&allowed), Some(&refused)] {
                assert_eq!(
                    unusable(&unsupported, call, held),
                    Some(Some(Unusable::Unsupported))
                );
            }
        }

        for call in [&connecting, &connected, &blocked] {
            let known = server_read(call);
            assert_eq!(
                unusable(&known, call, Some(&refused)),
                Some(Some(Unusable::NotAllowed))
            );
            let view = derive(&known, call, Some(&refused));
            assert_eq!(
                view.map(|view| view.server),
                Some(SoundList::Sounds(Vec::new()))
            );
            assert_eq!(unusable(&known, call, None), Some(Some(Unusable::Joining)));
        }

        let known = server_read(&connected);
        assert_eq!(unusable(&known, &connected, Some(&allowed)), Some(None));
        let view = derive(&known, &connected, Some(&allowed));
        assert!(matches!(
            view.map(|view| view.server),
            Some(SoundList::Sounds(sounds)) if sounds.len() == 1
        ));
        assert_eq!(
            unusable(&server_read(&connecting), &connecting, Some(&allowed)),
            Some(Some(Unusable::Joining))
        );
        assert_eq!(
            unusable(&server_read(&blocked), &blocked, Some(&allowed)),
            Some(Some(Unusable::Reconnecting))
        );
    }

    /// A server of event revision 30 states "play sounds" for each channel, and there the
    /// server permission counts only in a call without a channel. An older server states the
    /// server permission for every call.
    #[test]
    fn the_channel_decides_on_a_server_whose_workspaces_give_the_permission() {
        let in_channel = active(Phase::Connected);
        let mut direct = active(Phase::Connected);
        direct.target.server_id = in_channel.target.server_id;
        direct.target.place = CallPlace::direct(AccountId::generate(), AccountId::generate());
        let CallPlace::Channel {
            workspace_id,
            channel_id,
        } = in_channel.target.place
        else {
            panic!("the call is in a channel");
        };
        let of = |server: &[ServerPermission], channel: &[WorkspacePermission]| {
            let mut model = crate::state::fixtures::model_with(
                1,
                vec![place(workspace_id, channel_id, channel)],
            );
            model.account.server_permissions = server.to_vec();
            model
        };
        let old = server_read(&in_channel);
        let mut new = server_read(&in_channel);
        new.by_workspace = HashSet::from([in_channel.target.server_id]);
        let usable = |known: &SoundboardKnown, call: &ActiveCall, model: &ServerModel| {
            unusable(known, call, Some(model)).is_none()
        };

        let here = of(&[], &[WorkspacePermission::PlaySounds]);
        let elsewhere = of(&[ServerPermission::UseSoundboard], &[]);
        let administrator = of(&[ServerPermission::Administrator], &[]);
        assert!(usable(&new, &in_channel, &here));
        assert!(!usable(&new, &in_channel, &elsewhere));
        assert!(usable(&new, &in_channel, &administrator));
        assert!(usable(&new, &direct, &elsewhere));
        assert!(!usable(&new, &direct, &of(&[], &[])));

        assert!(!usable(&old, &in_channel, &here));
        assert!(usable(&old, &in_channel, &elsewhere));
        assert!(usable(&old, &direct, &elsewhere));
    }

    /// The permission of a workspace can be the one to play sounds, so its notice waits for
    /// the state as the one of the server does.
    #[test]
    fn a_notice_of_any_permissions_waits_for_the_state() {
        for workspace_id in [None, Some(WorkspaceId::generate())] {
            let notice = Notice::Event {
                epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
                id: 1,
                at: time::OffsetDateTime::UNIX_EPOCH,
                event: Arc::new(Event::PermissionsChanged { workspace_id }),
            };
            assert_eq!(ListNotice::of(Some(&notice)), ListNotice::Permissions);
        }
    }

    /// The grant of the soundboard track by the media server comes after every other reason:
    /// each of them still wins, and a call that would be usable without the grant gives
    /// `NotGranted`, with the server sounds listed. The default `Withheld` is usable.
    #[test]
    fn not_granted_comes_after_every_other_reason() {
        let unusable =
            |known: &SoundboardKnown, active: &ActiveCall, model: Option<&ServerModel>| {
                derive(known, active, model).and_then(|view| view.unusable)
            };
        let ungranted = |phase| {
            let mut call = active(phase);
            call.withheld.soundboard = true;
            call
        };
        let allowed = model(&[ServerPermission::UseSoundboard]);
        let refused = model(&[]);
        let connected = ungranted(Phase::Connected);
        let known = server_read(&connected);

        let view = derive(&known, &connected, Some(&allowed));
        assert_eq!(
            view.as_ref().map(|view| view.unusable),
            Some(Some(Unusable::NotGranted))
        );
        assert!(matches!(
            view.map(|view| view.server),
            Some(SoundList::Sounds(sounds)) if sounds.len() == 1
        ));
        let granted = ActiveCall {
            withheld: Default::default(),
            ..connected.clone()
        };
        assert_eq!(unusable(&known, &granted, Some(&allowed)), None);

        assert_eq!(
            unusable(&SoundboardKnown::default(), &connected, Some(&allowed)),
            Some(Unusable::Unsupported)
        );
        assert_eq!(
            unusable(&known, &connected, Some(&refused)),
            Some(Unusable::NotAllowed)
        );
        assert_eq!(unusable(&known, &connected, None), Some(Unusable::Joining));
        for phase in [Phase::Connecting, Phase::Entering] {
            let call = ungranted(phase);
            assert_eq!(
                unusable(&server_read(&call), &call, Some(&allowed)),
                Some(Unusable::Joining)
            );
        }
        let call = ungranted(Phase::Reconnecting);
        assert_eq!(
            unusable(&server_read(&call), &call, Some(&allowed)),
            Some(Unusable::Reconnecting)
        );
        let mut withheld = connected.clone();
        withheld.withheld.microphone = true;
        assert_eq!(
            unusable(&known, &withheld, Some(&allowed)),
            Some(Unusable::Blocked)
        );
        let mut blocked = connected.clone();
        blocked.microphone_block = Some(junto_client_core::protocol::call::MicrophoneBlock {
            by: AccountId::generate(),
            reason: junto_client_core::protocol::call::BlockReason::Moderator,
        });
        assert_eq!(
            unusable(&known, &blocked, Some(&allowed)),
            Some(Unusable::Blocked)
        );
    }

    /// The steps of the read of the list of one server, with the number of reads that they
    /// started.
    struct Steps {
        reads: ListReads,
        server_id: ServerId,
        view: ListView,
        started: usize,
    }

    impl Steps {
        fn open() -> Self {
            Self {
                reads: ListReads::default(),
                server_id: ServerId::generate(),
                view: ListView {
                    live: true,
                    allowed: Some(true),
                    open: true,
                },
                started: 0,
            }
        }

        fn notice(&mut self, notice: ListNotice) -> ListStep {
            let step = self.reads.noticed(self.server_id, notice, self.view);
            if step == ListStep::Read {
                self.started += 1;
            }
            step
        }

        fn changed(&mut self, live: bool, allowed: Option<bool>) {
            self.view.live = live;
            self.view.allowed = allowed;
            let view = self.view;
            self.started += self.reads.reconciled(|_| view).len();
        }
    }

    #[test]
    fn a_snapshot_installed_while_connecting_reads_the_list_once_the_stream_is_live() {
        let mut steps = Steps::open();
        assert_eq!(steps.notice(ListNotice::Permissions), ListStep::Stop);
        steps.changed(false, Some(false));
        steps.notice(ListNotice::Replaced);
        steps.changed(false, Some(true));
        assert_eq!(steps.started, 0);
        steps.changed(true, Some(true));
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
    }

    #[test]
    fn a_notice_while_the_stream_is_live_with_the_state_of_before_reads_nothing() {
        let mut steps = Steps::open();
        assert_eq!(steps.notice(ListNotice::Permissions), ListStep::Stop);
        steps.changed(true, Some(true));
        steps.changed(true, Some(true));
        assert_eq!(steps.notice(ListNotice::Sounds), ListStep::Nothing);
        assert_eq!(steps.started, 0);
        assert!(steps.reads.waits(steps.server_id));
    }

    #[test]
    fn a_snapshot_handled_while_the_stream_is_live_reads_the_list_once() {
        let mut steps = Steps::open();
        steps.notice(ListNotice::Permissions);
        assert_eq!(steps.notice(ListNotice::Replaced), ListStep::Read);
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
        assert!(!steps.reads.waits(steps.server_id));
    }

    #[test]
    fn an_event_between_the_snapshot_and_the_live_stream_reads_the_list_once() {
        let mut steps = Steps::open();
        steps.notice(ListNotice::Permissions);
        steps.changed(false, Some(true));
        steps.notice(ListNotice::Replaced);
        steps.changed(false, Some(true));
        assert_eq!(steps.notice(ListNotice::Sounds), ListStep::Nothing);
        steps.changed(false, Some(true));
        steps.changed(true, Some(true));
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
    }

    #[test]
    fn a_snapshot_at_the_position_of_the_last_read_reads_the_list_once() {
        let mut steps = Steps::open();
        assert_eq!(steps.notice(ListNotice::Sounds), ListStep::Read);
        steps.started = 0;
        assert_eq!(steps.notice(ListNotice::Replaced), ListStep::Read);
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
    }

    #[test]
    fn a_snapshot_while_the_stream_connects_stops_the_running_fetch_and_reads_once_it_is_live() {
        let mut steps = Steps::open();
        steps.view.live = false;
        assert_eq!(steps.notice(ListNotice::Replaced), ListStep::Stop);
        steps.changed(false, Some(true));
        assert_eq!(steps.started, 0);
        steps.changed(true, Some(true));
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
    }

    #[test]
    fn a_seat_change_before_the_live_stream_reads_nothing() {
        let mut steps = Steps::open();
        steps.notice(ListNotice::Permissions);
        steps.changed(false, Some(true));
        steps.notice(ListNotice::Replaced);
        steps.reads.clear();
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 0);
        assert!(!steps.reads.waits(steps.server_id));
    }

    #[test]
    fn a_state_that_refuses_the_soundboard_reads_nothing() {
        let mut steps = Steps::open();
        steps.notice(ListNotice::Permissions);
        steps.changed(false, Some(true));
        steps.notice(ListNotice::Replaced);
        steps.changed(true, Some(false));
        steps.changed(true, Some(false));
        assert_eq!(steps.started, 0);
        assert!(!steps.reads.waits(steps.server_id));
    }

    #[test]
    fn a_read_stopped_by_a_second_notice_is_read_once_after_its_snapshot() {
        let mut steps = Steps::open();
        steps.notice(ListNotice::Permissions);
        steps.notice(ListNotice::Replaced);
        assert_eq!(steps.started, 1);
        steps.started = 0;
        assert_eq!(steps.notice(ListNotice::Permissions), ListStep::Stop);
        steps.changed(false, Some(true));
        steps.notice(ListNotice::Replaced);
        steps.changed(true, Some(true));
        steps.changed(true, Some(true));
        assert_eq!(steps.started, 1);
    }

    /// Where a fetch is in [`in_start_order`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Stage {
        /// It waits for a fetch that the window started before it.
        Waits,
        /// It is about to take its list turn.
        Turn,
        /// It took its list turn.
        Taken,
    }

    /// A test: called at each stage of each fetch of an order, on the thread of the fetch.
    pub(super) type Hook = Arc<dyn Fn(Stage, u64) + Send + Sync>;

    pub(super) fn reached(order: &FetchOrder, stage: Stage, number: u64) {
        let hook = order
            .hook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(stage, number);
        }
    }

    /// The older of two fetches stalls inside
    /// its first poll, just before its list turn, and the window aborts it and starts a newer
    /// one. The older takes its turn when it goes on, before its task ends; the newer takes its
    /// turn after that, so that the cache lets it change the files of the server and its list
    /// is the one shown.
    #[test]
    fn a_fetch_started_later_takes_its_list_turn_after_an_older_one_that_stalled() {
        use junto_client_core::address::ServerAddress;
        use junto_client_core::book::{ConnectionMode, ServerBook, ServerEntry};
        use junto_client_core::paths::DataDir;
        use junto_client_core::protocol::server::ServerInfo;
        use std::sync::mpsc;

        const PATIENCE: Duration = Duration::from_secs(20);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let data_dir = DataDir::open(directory.path().join("junto")).unwrap();
        let info = ServerInfo {
            server_id: ServerId::generate(),
            name: "Sounds".to_owned(),
            logo_path: None,
            api_versions: vec![1],
            capabilities: Default::default(),
        };
        let server_id = ServerBook::new(data_dir.clone())
            .add(ServerEntry::new(
                ServerAddress::parse("sounds.example.test").unwrap(),
                &info,
                ConnectionMode::Always,
            ))
            .unwrap()
            .server_id;
        let cache = SoundCache::new(data_dir);
        let order = FetchOrder::default();
        let (tell, told) = mpsc::channel::<(Stage, u64)>();
        let (resume, resumed) = mpsc::channel::<()>();
        let resumed = std::sync::Mutex::new(resumed);
        let hook_tell = tell.clone();
        let hook: Hook = Arc::new(move |stage, number| {
            let _ = hook_tell.send((stage, number));
            if (stage, number) == (Stage::Turn, 1) {
                let _ = resumed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv_timeout(PATIENCE);
            }
        });
        *order.hook.lock().unwrap() = Some(hook);
        // The work of a fetch as the cache does it: it takes its list turn, waits for its list,
        // and then changes the files of the server only while its turn is the newest.
        let fetch = |list: tokio::sync::oneshot::Receiver<()>| {
            let cache = cache.clone();
            let tell = tell.clone();
            move |number: u64| async move {
                let turn = cache.list_turn(server_id).unwrap();
                let _ = tell.send((Stage::Taken, number));
                let _ = list.await;
                cache.keep_only(turn, &[]).unwrap()
            }
        };
        let mut seen = Vec::new();
        let mut next = |stages: &mpsc::Receiver<(Stage, u64)>| {
            let stage = stages.recv_timeout(PATIENCE).unwrap();
            seen.push(stage);
            stage
        };

        let (_older_list, older_listed) = tokio::sync::oneshot::channel();
        let older_work = fetch(older_listed);
        let older = runtime.spawn(in_start_order(order.ticket(1), move || older_work(1)));
        assert_eq!(next(&told), (Stage::Turn, 1));
        older.abort();
        let (newer_list, newer_listed) = tokio::sync::oneshot::channel();
        let newer_work = fetch(newer_listed);
        let newer = runtime.spawn(in_start_order(order.ticket(2), move || newer_work(2)));
        // The newer either waits for the older or has taken its turn.
        loop {
            match next(&told) {
                (Stage::Waits | Stage::Taken, 2) => break,
                (Stage::Turn, 2) => {}
                other => panic!("unexpected stage {other:?}"),
            }
        }
        resume.send(()).unwrap();
        let ended = runtime.block_on(async { tokio::time::timeout(PATIENCE, older).await });
        assert!(ended.unwrap().unwrap_err().is_cancelled());
        newer_list.send(()).unwrap();
        let may_change = runtime
            .block_on(async { tokio::time::timeout(PATIENCE, newer).await })
            .unwrap()
            .unwrap();
        seen.extend(told.try_iter());
        let taken: Vec<u64> = seen
            .iter()
            .filter(|(stage, _)| *stage == Stage::Taken)
            .map(|(_, number)| *number)
            .collect();
        assert!(
            may_change,
            "the fetch started later was superseded by the one started before it (the fetches \
             in the order of their list turns: {taken:?})"
        );
        assert_eq!(taken, [1, 2]);
    }

    /// The timer of the own play runs out while the clock of the play is 1 ms short of the
    /// length and the margin, as a timer of the system that fires early does: the play stays,
    /// and the timer waits again for the 1 ms, after which the play is put away and its sound
    /// is stopped once. No event and no other change of the state comes in between.
    #[gpui::test]
    fn a_timer_that_fires_early_still_puts_the_own_play_away(cx: &mut gpui::TestAppContext) {
        let (_directory, state, _) = super::super::soundboard_listening::tests::open(cx);
        let length = Duration::from_secs(1);
        let (started, short) = (Instant::now(), Duration::from_millis(1));
        let call = active(Phase::Connected);
        let stop = BoardCommand::StopPlay(call.identity.clone());
        state.update(cx, |state, cx| {
            state.known.soundboard.play = Some(OwnPlay {
                key: SoundKey::User(SoundId::generate()),
                play_id: SoundPlayId::generate(),
                identity: call.identity.clone(),
                started,
                duration: length,
                seen: false,
            });
            state.known.media.calls.call = Some(call);
            state.hold_own_play_clock_for_test(Some(started + length + END_GRACE - short));
            state.follow_own_play(length, cx);
        });
        let stops = |cx: &mut gpui::TestAppContext| {
            state.read_with(cx, |state, _| {
                let sent = state.soundboard.sent.iter();
                (
                    state.known.soundboard.play.is_some(),
                    sent.filter(|command| **command == stop).count(),
                )
            })
        };
        cx.executor().advance_clock(length + END_GRACE);
        cx.run_until_parked();
        assert_eq!(stops(cx), (true, 0), "the time of the play has not passed");
        state.update(cx, |state, _| {
            state.hold_own_play_clock_for_test(Some(started + length + END_GRACE));
        });
        cx.executor().advance_clock(short);
        cx.run_until_parked();
        assert_eq!(stops(cx), (false, 1), "the play stays after its time");
        cx.executor().advance_clock(length + END_GRACE);
        cx.run_until_parked();
        assert_eq!(stops(cx), (false, 1), "a second stop of the play");
    }

    #[test]
    fn the_progress_of_a_play_runs_from_zero_to_one() {
        let key = SoundKey::User(SoundId::generate());
        let running = Running {
            key,
            started: Instant::now(),
            duration: Duration::from_secs(10),
        };
        assert!(running.progress() < 0.1);
        if let Some(started) = Instant::now().checked_sub(Duration::from_secs(20)) {
            let ended = Running { started, ..running };
            assert_eq!(ended.progress(), 1.0);
        }
        let empty = Running {
            duration: Duration::ZERO,
            ..running
        };
        assert_eq!(empty.progress(), 1.0);
    }
}
