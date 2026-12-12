//! The soundboard of the call of this device (ADR 0524): the sounds of the person, the sounds
//! of the server of the call, the play of this device and the reason of a refused play.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Context, Task};
use junto_client_core::flow::FlowError;
use junto_client_core::model::ServerModel;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::{ServerId, SoundId, SoundPlayId};
use junto_client_core::protocol::soundboard::ServerSound;
use junto_client_core::sound_cache::{CacheError, SoundCache};
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use junto_media::calls::{ActiveCall, Phase, PlayError, SoundToPlay};
use junto_media::engine::MicrophoneState;

use super::admin::view::holds_server;
use crate::text;

/// How long after the end of its sound a play is shown when the state of the call does not
/// tell its end, such as while the event stream is interrupted.
const END_GRACE: Duration = Duration::from_secs(3);
/// How often the progress of the play is drawn.
const TICK: Duration = Duration::from_millis(100);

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

/// What the window knows of the soundboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundboardKnown {
    /// The servers that state a soundboard (`capabilities.soundboard`).
    pub supported: HashSet<ServerId>,
    /// The sounds of the person, read when the panel opens. Absent before the first read.
    pub user: Option<Result<Vec<UserSound>, String>>,
    pub server: HashMap<ServerId, ServerSounds>,
    pub play: Option<OwnPlay>,
    /// Why the last play was refused.
    pub refused: Option<String>,
    /// The section "Soundboard" of the settings (ADR 0709).
    pub board: super::board::BoardSettings,
}

/// The fetch of the sounds of the server of a call into the cache, which belongs to that
/// call of this device.
struct Refresh {
    number: u64,
    server_id: ServerId,
    identity: String,
    work: tokio::task::AbortHandle,
}

/// The work of the soundboard: the number of the last request, the timers of the play, the
/// fetch of the server sounds, and the call that the last refusal belongs to.
#[derive(Default)]
pub(super) struct SoundboardWork {
    asks: u64,
    /// The plays of this device that the state of its call listed since the last request.
    listed: HashSet<SoundPlayId>,
    end: Option<Task<()>>,
    tick: Option<Task<()>>,
    refreshes: u64,
    refresh: Option<Refresh>,
    /// The identity of the call of this device when the state was last reconciled.
    call: Option<String>,
    #[cfg(feature = "test-support")]
    pub(super) unsupported: HashSet<ServerId>,
}

/// What an accepted play becomes: `None` when the state of the call listed it and ended it
/// before the answer arrived, so that no progress starts; otherwise whether the state lists
/// it now.
fn answered_play(
    play_id: SoundPlayId,
    listed_now: Option<SoundPlayId>,
    listed: &HashSet<SoundPlayId>,
) -> Option<bool> {
    if listed_now == Some(play_id) {
        Some(true)
    } else if listed.contains(&play_id) {
        None
    } else {
        Some(false)
    }
}

/// Why the server refused a play: a removed sound, a microphone that may not be sent and a
/// muted microphone have their own reasons (ADR 0524).
fn refusal(error: &FlowError) -> String {
    let code = match error {
        FlowError::Refused { code, .. } => Some(*code),
        _ => None,
    };
    match code {
        Some(ErrorCode::NotFound) => text::soundboard::REMOVED.to_owned(),
        Some(ErrorCode::Forbidden) => text::soundboard::BLOCKED.to_owned(),
        Some(ErrorCode::Conflict) => text::soundboard::MUTED.to_owned(),
        _ => text::flow_error(error),
    }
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
    /// The media server has not connected the call yet, the server has not admitted this
    /// device yet, or the microphone is not open yet.
    Joining,
    /// The media connection of the call is interrupted, and the client restores it.
    Reconnecting,
    Muted,
    /// A moderator or meeting mode blocks the microphone, or the voice channel does not let
    /// the person speak.
    Blocked,
    /// The system asks the person for the permission to use the microphone.
    Asking,
    /// The system gives no microphone, or does not let the application use it.
    NoMicrophone,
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

/// The soundboard of the call of this device. Absent on a server with a soundboard while
/// the person does not hold "use soundboard" there: the control is then absent (ADR 0790).
pub(super) fn derive(
    known: &SoundboardKnown,
    muted: bool,
    active: &ActiveCall,
    model: Option<&ServerModel>,
) -> Option<SoundboardView> {
    let server_id = active.target.server_id;
    let supported = known.supported.contains(&server_id);
    if supported && !model.is_some_and(|model| holds_server(model, ServerPermission::UseSoundboard))
    {
        return None;
    }
    let listed_block = model
        .and_then(|model| {
            model
                .call_at(&active.target.place)
                .and_then(|call| call.participant(model.account.id))
        })
        .is_some_and(|own| own.microphone_block.is_some());
    let unusable = if !supported {
        Some(Unusable::Unsupported)
    } else if matches!(active.phase, Phase::Connecting | Phase::Entering) {
        Some(Unusable::Joining)
    } else if active.phase == Phase::Reconnecting {
        Some(Unusable::Reconnecting)
    } else if active.microphone_block.is_some() || listed_block || active.withheld.microphone {
        Some(Unusable::Blocked)
    } else if muted {
        Some(Unusable::Muted)
    } else {
        match active.microphone {
            MicrophoneState::Running => None,
            MicrophoneState::Asking => Some(Unusable::Asking),
            MicrophoneState::NoPermission | MicrophoneState::Failed(_) => {
                Some(Unusable::NoMicrophone)
            }
            MicrophoneState::Closed => Some(Unusable::Joining),
        }
    };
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
    let server = if supported {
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
        let known = &mut self.known.soundboard;
        known.server.retain(|id, _| supported.contains(id));
        if known.supported != supported {
            known.supported = supported;
        }
        // The last refusal belongs to the call in which it was made.
        let identity = self.call_identity();
        if self.soundboard.call != identity {
            self.soundboard.call.clone_from(&identity);
            self.known.soundboard.refused = None;
        }
        let current = self.soundboard.refresh.as_ref().is_some_and(|refresh| {
            identity.as_deref() == Some(refresh.identity.as_str())
                && self.holds_use_soundboard(refresh.server_id)
        });
        if !current {
            self.stop_server_refresh();
        }
        self.end_own_play();
    }

    /// Whether the state of the server, as this device holds it now, lets the person use its
    /// soundboard.
    fn holds_use_soundboard(&self, server_id: ServerId) -> bool {
        self.client
            .server(server_id)
            .and_then(|server| server.live().view().model)
            .is_some_and(|model| holds_server(&model, ServerPermission::UseSoundboard))
    }

    /// Ends the fetch of the server sounds: it asks for no further file. A list that it had
    /// not read yet is read again when the panel opens.
    fn stop_server_refresh(&mut self) {
        let Some(refresh) = self.soundboard.refresh.take() else {
            return;
        };
        refresh.work.abort();
        if matches!(
            self.known.soundboard.server.get(&refresh.server_id),
            Some(ServerSounds::Reading)
        ) {
            self.known.soundboard.server.remove(&refresh.server_id);
        }
    }

    /// Puts away the play of this device when the state of its call tells that it ended,
    /// when the device left the call, or when its time and a margin have passed.
    /// The play that the state of the call of this device lists for the person.
    fn own_listed_play(&self) -> Option<SoundPlayId> {
        let call = self.known.media.calls.call.as_ref()?;
        let model = self
            .client
            .server(call.target.server_id)?
            .live()
            .view()
            .model?;
        model
            .call_at(&call.target.place)
            .and_then(|state| state.participant(model.account.id))
            .and_then(|own| own.sound.as_ref())
            .map(|sound| sound.play_id)
    }

    fn end_own_play(&mut self) {
        if let Some(listed) = self.own_listed_play() {
            self.soundboard.listed.insert(listed);
        }
        let Some(play) = self.known.soundboard.play.clone() else {
            return;
        };
        let ended = match self.known.media.calls.call.as_ref() {
            Some(call) if call.identity == play.identity => {
                let listed_now = self.own_listed_play() == Some(play.play_id);
                if listed_now
                    && !play.seen
                    && let Some(held) = self.known.soundboard.play.as_mut()
                {
                    held.seen = true;
                }
                (play.seen && !listed_now) || play.started.elapsed() > play.duration + END_GRACE
            }
            _ => true,
        };
        if ended {
            self.known.soundboard.play = None;
            self.soundboard.end = None;
            self.soundboard.tick = None;
        }
    }

    /// The panel opens: the sounds of the person are read again, and the cache fetches the
    /// files of the sounds of the server of the call that it does not hold, so that a click
    /// plays without a download. Nothing is asked of a server on which the person does not
    /// hold "use soundboard".
    pub fn open_soundboard(&mut self, cx: &mut Context<Self>) {
        self.known.soundboard.refused = None;
        #[cfg(feature = "test-support")]
        if self.fixture.is_some() {
            cx.notify();
            return;
        }
        self.read_user_sounds(cx);
        self.fetch_server_sounds(cx);
        cx.notify();
    }

    /// The sounds of a server may have changed: the panel of a call on it, which read them
    /// once, reads them again (ADR 0709).
    pub(super) fn server_sounds_changed(&mut self, server_id: ServerId, cx: &mut Context<Self>) {
        let in_call = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .is_some_and(|call| call.target.server_id == server_id);
        if in_call && self.known.soundboard.server.contains_key(&server_id) {
            self.fetch_server_sounds(cx);
        }
    }

    fn fetch_server_sounds(&mut self, cx: &mut Context<Self>) {
        let Some((server_id, identity)) = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .map(|call| (call.target.server_id, call.identity.clone()))
        else {
            return;
        };
        if !self.known.soundboard.supported.contains(&server_id) {
            return;
        }
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        let holds = server
            .live()
            .view()
            .model
            .is_some_and(|model| holds_server(&model, ServerPermission::UseSoundboard));
        if !holds {
            return;
        }
        let cache = SoundCache::new(self.client.data_dir().clone());
        let api = server.api();
        // Each request of the fetch is made only while the state of the server that this
        // device holds lets the person use the soundboard.
        let live = server.live();
        let allowed = move || {
            live.view()
                .model
                .is_some_and(|model| holds_server(&model, ServerPermission::UseSoundboard))
        };
        let work = self
            .client
            .runtime()
            .handle()
            .spawn(async move { cache.refresh_while(&api, server_id, &allowed).await });
        self.stop_server_refresh();
        self.soundboard.refreshes += 1;
        let number = self.soundboard.refreshes;
        self.soundboard.refresh = Some(Refresh {
            number,
            server_id,
            identity,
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
        cx.spawn(async move |this, cx| {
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
                this.soundboard.refresh = None;
                let failure = match result {
                    Ok(Ok((_, fetched))) if fetched.stopped => {
                        this.stop_server_refresh_list(server_id);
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

    /// A fetch that a newer one or the end of the permission stopped leaves no list that it
    /// had not read.
    fn stop_server_refresh_list(&mut self, server_id: ServerId) {
        if matches!(
            self.known.soundboard.server.get(&server_id),
            Some(ServerSounds::Reading)
        ) && self.soundboard.refresh.is_none()
        {
            self.known.soundboard.server.remove(&server_id);
        }
    }

    /// Plays a sound in the call of this device. The server is asked first, and the audio
    /// starts only after its acceptance (`Calls::play_sound`); a new play replaces the one
    /// that runs. A refusal is stated in the panel.
    pub fn play_board_sound(&mut self, key: SoundKey, cx: &mut Context<Self>) {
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
        let identity = call.identity.clone();
        let server_id = call.target.server_id;
        let data_dir = self.client.data_dir().clone();
        let found = match key {
            SoundKey::User(id) => match &self.known.soundboard.user {
                Some(Ok(sounds)) => sounds.iter().find(|sound| sound.id == id).map(|sound| {
                    (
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
        let Some((duration_ms, sound)) = found else {
            return;
        };
        self.soundboard.asks += 1;
        self.soundboard.listed.clear();
        let number = self.soundboard.asks;
        self.known.soundboard.refused = None;
        let playing = self.calls.play_sound(sound);
        let duration = Duration::from_millis(u64::from(duration_ms));
        cx.spawn(async move |this, cx| {
            let answer = playing.await;
            let _ = this.update(cx, |this, cx| {
                this.sound_answered(number, identity, key, duration, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn sound_answered(
        &mut self,
        number: u64,
        identity: String,
        key: SoundKey,
        duration: Duration,
        answer: Result<SoundPlayId, PlayError>,
        cx: &mut Context<Self>,
    ) {
        if self.soundboard.asks != number || self.call_identity().as_deref() != Some(&identity) {
            return;
        }
        match answer {
            Ok(play_id) => {
                let Some(seen) =
                    answered_play(play_id, self.own_listed_play(), &self.soundboard.listed)
                else {
                    cx.notify();
                    return;
                };
                self.known.soundboard.play = Some(OwnPlay {
                    key,
                    play_id,
                    identity,
                    started: Instant::now(),
                    duration,
                    seen,
                });
                let end = cx.background_executor().timer(duration + END_GRACE);
                self.soundboard.end = Some(cx.spawn(async move |this, cx| {
                    end.await;
                    let _ = this.update(cx, |this, cx| {
                        this.end_own_play();
                        cx.notify();
                    });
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
            Err(PlayError::Refused(error)) => {
                self.known.soundboard.refused = Some(refusal(&FlowError::from(&error)));
            }
            Err(PlayError::Unreadable) => {
                self.known.soundboard.refused = Some(text::soundboard::UNREADABLE.to_owned());
            }
            Err(PlayError::StateNotTold(_)) => {
                self.known.soundboard.refused = Some(text::soundboard::STATE_NOT_TOLD.to_owned());
            }
            Err(PlayError::NotInCall | PlayError::Cancelled | PlayError::Ended) => {}
        }
        cx.notify();
    }

    /// Stops the sound that this device plays.
    pub fn stop_board_sound(&mut self, cx: &mut Context<Self>) {
        self.soundboard.asks += 1;
        self.soundboard.end = None;
        self.soundboard.tick = None;
        self.known.soundboard.play = None;
        self.calls.stop_sound();
        cx.notify();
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

    #[test]
    fn an_answer_whose_play_the_call_state_listed_and_ended_already_starts_no_progress() {
        let play: SoundPlayId = SoundPlayId::generate();
        let other: SoundPlayId = SoundPlayId::generate();
        let mut listed = HashSet::new();
        assert_eq!(answered_play(play, None, &listed), Some(false));
        assert_eq!(answered_play(play, Some(play), &listed), Some(true));
        listed.insert(play);
        assert_eq!(answered_play(play, Some(play), &listed), Some(true));
        assert_eq!(answered_play(play, None, &listed), None);
        assert_eq!(answered_play(play, Some(other), &listed), None);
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
