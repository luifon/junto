//! The soundboard in a call (ADR 0709): this device plays a sound into an audio track of its
//! own beside the microphone track, of source Unknown and named `soundboard`, and mixes the
//! soundboard track of another person only while a play of that person was announced.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Display;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::{FutureExt, Stream, StreamExt};
use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use livekit::options::{AudioEncoding, TrackPublishOptions};
use livekit::prelude::{
    ConnectionState, LocalAudioTrack, LocalTrack, LocalTrackPublication, RemoteAudioTrack,
    RemoteParticipant, RemoteTrack, RemoteTrackPublication, Room, TrackKind, TrackPublication,
    TrackSid, TrackSource,
};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
#[cfg(feature = "test-support")]
use tokio::sync::oneshot;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::share::Arriving;
use super::{
    Actor, Command, Connection, Engine, EngineState, PUBLISH_LIMIT, Publication, ShareState,
    account_of,
};
use crate::audio::playout::{BLOCK_SAMPLES, SourceHandle};
use crate::audio::{FRAME_SAMPLES, PLAYOUT_CHANNELS, SAMPLE_RATE};
use crate::camera::CameraState;

pub const TRACK_NAME: &str = "soundboard";
/// `TrackSource.UNKNOWN` in the protocol of the media server.
pub(super) const UNKNOWN_SOURCE: i32 = 0;
const BITRATE: u64 = 64_000;
/// The source holds at most twice this much sound before the encoder.
const QUEUE_MS: u32 = 50;
/// Silence after a sound: the queue of the source empties into the encoder, and the queue of
/// a receiver starts (three blocks) and plays out before the track is muted. Between two
/// plays in a row a listener receives fewer quiet frames than these (ADR 0709).
const TAIL_FRAMES: usize = 20;
/// Zeros that the source gets before the frames of a sound, so that a decoder that received
/// nothing before has decoded them when the sound comes: 120 ms (ADR 0709).
const LEAD_FRAMES: usize = 12;
/// The zeros that a publication asked for by a prepare carries first, unmuted: 150 ms.
const PRIMING_FRAMES: usize = 15;
const GATE_MARGIN: Duration = Duration::from_secs(1);
/// A received frame holds no sound when no sample is above this in absolute value.
const QUIET_SAMPLE: u16 = 16;
/// The most of a received sound that waits for its grant: 50 frames, and none received more
/// than 500 ms before.
const HOLD_FRAMES: usize = 50;
const HOLD_TIME: Duration = Duration::from_millis(500);
/// A run of this many quiet frames received on a track is a play boundary: no waiting frame is
/// granted across it (80 ms).
const BOUNDARY_FRAMES: usize = 8;
/// The longest sound of the protocol: no announce keeps a gate or its timer longer.
const LONGEST_SOUND: Duration =
    Duration::from_secs(junto_client_core::protocol::soundboard::LONGEST_SECONDS as u64);
/// How often a track that waits for a picture publication or for the connection checks again,
/// and how often the mute state is applied again while the publication is gone.
const WAIT: Duration = Duration::from_millis(100);
/// The longest wait for a publication: then the next prepare or play tries again.
const WAIT_LIMIT: Duration = Duration::from_secs(30);
/// The longest time for which the mute state is applied again: a publication that the call
/// library publishes again is back within it.
const MUTE_LIMIT: Duration = Duration::from_secs(10);
/// A request of the own track that has no answer this long after its end (`PUBLISH_LIMIT` at
/// most) ended without one, as its task does when it panics: the attempt fails.
const ANSWER_MARGIN: Duration = Duration::from_secs(1);
const CAPTURE_TRIES: usize = 5;
/// The longest wait for the source to take one frame; it takes one within about 20 ms.
const CAPTURE_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub enum Soundboard {
    /// The person opened the soundboard: the track is published, muted.
    Prepare,
    /// Plays mono samples at 48 kHz into the track; a running play ends. The time is when the
    /// media library took the command.
    Play(Arc<[i16]>, Instant),
    Stop,
    /// Stops the play of the own track only: a listen goes on.
    StopPlay,
    /// Plays mono samples at 48 kHz to this device only.
    Listen(Arc<[i16]>),
    /// The volume of every soundboard sound for this listener: 0.0 to 1.0.
    Volume(f32),
    MutePerson(AccountId, bool),
    /// A play of a person started, of this length.
    Announce {
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
    },
    Ended {
        person: AccountId,
        play: SoundPlayId,
    },
}

impl Soundboard {
    #[cfg(feature = "test-support")]
    fn name(&self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Play(..) => "play",
            Self::Stop => "stop",
            Self::StopPlay => "stop play",
            Self::Listen(_) => "listen",
            Self::Volume(_) => "volume",
            Self::MutePerson(..) => "mute person",
            Self::Announce { .. } => "announce",
            Self::Ended { .. } => "ended",
        }
    }
}

pub(super) enum Message {
    Asked(Soundboard),
    /// The answer to the publication attempt of a number.
    Published(u64, Result<LocalTrackPublication, String>),
    /// The play of the order of a number has ended.
    Played(u64),
    /// The own track checks a running play, a wait for a publication and a mute again.
    Tick(Instant),
    GateDue,
    /// The listen of a number has given its last frame.
    Listened(u64),
    #[cfg(feature = "test-support")]
    Check(oneshot::Sender<SoundboardCheck>),
    /// Withdraws the own publication.
    #[cfg(feature = "test-support")]
    Withdraw,
    /// Acts as when the read says lost, whatever the map holds.
    #[cfg(feature = "test-support")]
    Lose,
    /// A running play of this deadline whose end the player never tells: the weak handle of
    /// its ear is the answer.
    #[cfg(feature = "test-support")]
    Unended(Instant, oneshot::Sender<Weak<SourceHandle>>),
    /// Holds subscribed soundboard tracks before the engine takes them: every one, or the next
    /// one while none is held.
    #[cfg(feature = "test-support")]
    HoldSubscription {
        every: bool,
    },
    /// The ranking after a change of the mute state of a received soundboard track, as
    /// `DelayMuteChanges` delays it.
    #[cfg(feature = "test-support")]
    MuteChanged,
    /// The engine takes the held subscription of an identifier now, or every held one in its
    /// order and ends the hold.
    #[cfg(feature = "test-support")]
    ReleaseSubscription(Option<TrackSid>),
    /// The engine drops a received soundboard track of this identifier as at its unsubscribe
    /// or unpublish event, and leaves the room as it is.
    #[cfg(feature = "test-support")]
    DropReceived(TrackSid),
    /// A prepare whose wait ends after the first duration, and a publication step that holds
    /// the actor for the second one between its reads of the map and its read of the time.
    #[cfg(feature = "test-support")]
    PublishLate(Duration, Duration),
    /// The next publication of the own track gives a release when its request starts, and
    /// tells its answer only once the release is sent or dropped.
    #[cfg(feature = "test-support")]
    HoldAnswer(oneshot::Sender<oneshot::Sender<()>>),
    /// While set, the check of dead entries unpublishes nothing and finds each one staying.
    #[cfg(feature = "test-support")]
    HoldDead(bool),
    /// Publishes the track object that died last again, as a full new connection of the call
    /// library can.
    #[cfg(feature = "test-support")]
    PublishDead,
    /// The next publication of the own track whose answer is held ends without telling its
    /// answer once released, as a request task that panicked.
    #[cfg(feature = "test-support")]
    SilenceAnswer,
    /// The next reads of dead entries, this many, find each one in a room that is not settled.
    #[cfg(feature = "test-support")]
    UnsettledReads(u32),
    /// The ranking after a change of the mute state of a received soundboard track waits this
    /// long, as when the event reaches this device late.
    #[cfg(feature = "test-support")]
    DelayMuteChanges(Duration),
}

#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq)]
pub struct SoundboardCheck {
    /// Every own publication: its name, its source, and whether it is muted.
    pub own: Vec<(String, TrackSource, bool)>,
    /// The own publications named as the soundboard track: the identifier of each and the
    /// identifier of its track object.
    pub soundboard: Vec<(TrackSid, Option<String>)>,
    /// The identifier of the track object of the own track while it is published or being
    /// published.
    pub track: Option<String>,
    /// The number of the last order to the player, while the engine has one.
    pub player: Option<u64>,
    /// A play runs on the own track.
    pub playing: bool,
    /// The priming of the own track runs.
    pub priming: bool,
    /// The sources of the own publications when the soundboard track was published.
    pub beside: Option<Vec<TrackSource>>,
    /// For each received soundboard track, by its identifier: the person and the gain that
    /// its source was given last.
    pub received: Vec<(AccountId, f32)>,
    pub taken: Vec<&'static str>,
    /// Each answer of the guard before a publication: whether a picture publication was
    /// under way.
    pub guards: Vec<bool>,
    /// For each answer to a publication of the own track: whether the publication was muted,
    /// as the call library sent it to the media server.
    pub published_muted: Vec<bool>,
    /// The people whose gate has not been closed, by the end of the play or by its time.
    pub unclosed: Vec<AccountId>,
    pub listening: bool,
    /// Every own publication: its name and its identifier.
    pub publications: Vec<(String, TrackSid)>,
    /// The connection holds as the publication step reads it.
    pub connected: bool,
    /// The publication attempts of the own track.
    pub attempts: u64,
    /// For each received soundboard track, by its identifier: the person and the identifier.
    pub received_tracks: Vec<(AccountId, TrackSid)>,
    /// For each received soundboard track, by its identifier: its number of arrival, or none
    /// while the engine has handled no subscription event of it since it was received.
    pub arrivals: Vec<Option<u64>>,
    /// Every audio publication of source Unknown of the other people: its identifier, and
    /// whether this device subscribes to it.
    pub remote: Vec<(TrackSid, bool)>,
    /// The identifiers of the subscriptions that the engine holds before it takes them.
    pub held_subscriptions: Vec<TrackSid>,
    /// For each listen that ended, the time from its start to its end as the actor took them.
    pub listened: Vec<Duration>,
    /// For each received soundboard track, by its identifier: the length in frames of each
    /// run of quiet frames that its task received and that a frame that is not quiet ended.
    pub quiet_runs: Vec<Vec<usize>>,
    /// For each received soundboard track, by its identifier: the frames that are not quiet
    /// and wait for a grant in its hold now.
    pub held_loud: Vec<usize>,
    /// For each received soundboard track, by its identifier: when its task received each
    /// frame that is not quiet.
    pub loud_at: Vec<Vec<Instant>>,
    /// For each received voice: the person, and when its task received each of the last frames
    /// that hold sound (`LevelCell::loud_at`).
    pub voice_at: Vec<(AccountId, Vec<std::time::Instant>)>,
    /// For each answer to a publication of the own track: whether the microphone publication
    /// started after its request, while no microphone publication ran at the request.
    pub microphone_during: Vec<bool>,
    /// For each priming that the actor started: the identifier of its track object, and
    /// whether its end was told.
    pub primings: Vec<(String, bool)>,
    /// The identifiers of the entries of dead track objects that the engine unpublished.
    pub dead_unpublished: Vec<TrackSid>,
    /// Every audio publication of source Unknown of the other people: its identifier, and
    /// whether this device sees it muted.
    pub remote_muted: Vec<(TrackSid, bool)>,
    /// The reads of dead entries that `UnsettledReads` has still to make unsettled.
    pub unsettled_reads: u32,
    /// The mute events of a person with two or more received tracks that started a ranking.
    pub mute_events: u64,
    /// The rankings that such mute events started and that have run.
    pub mute_rankings: u64,
    /// For each of those mute events, in their order: the identifier of the publication and
    /// whether the event was a mute (true) or an unmute (false), as the actor handled it.
    pub mute_changes: Vec<(TrackSid, bool)>,
    /// For each announce that the actor handled: the person, the play and when.
    pub announced: Vec<(AccountId, SoundPlayId, Instant)>,
    /// For each play that the actor started on the own track, in their order: from when it
    /// unmuted the track for that play, and whether the track was unmuted already, as by a
    /// priming that the play cut.
    pub play_unmutes: Vec<(Instant, bool)>,
    /// Every mute event of an audio publication of source Unknown of another person: its
    /// identifier, whether it was a mute (true) or an unmute (false), and when the actor
    /// handled it.
    pub remote_mutes: Vec<(TrackSid, bool, Instant)>,
    /// The tokens that the media server sent in the place of the one of the join, in their
    /// order: the last one is the token of the next full new connection.
    pub refreshed_tokens: Vec<String>,
    /// When the actor read this check.
    pub at: Instant,
}

/// A remote audio track of this source is a soundboard track, whatever its name: none
/// reaches the voice path.
pub(super) fn takes(source: TrackSource) -> bool {
    source == TrackSource::Unknown
}

/// Whether a person has two or more of these received tracks.
fn two_of_one(people: impl Iterator<Item = AccountId> + Clone) -> bool {
    people
        .clone()
        .enumerate()
        .any(|(index, person)| people.clone().skip(index + 1).any(|other| other == person))
}

/// The person whose received soundboard tracks a change of a mute state ranks again. The
/// publication is read only while a person has two or more received tracks.
fn ranked_on_mute(
    people: impl Iterator<Item = AccountId> + Clone,
    read: impl FnOnce() -> Option<AccountId>,
) -> Option<AccountId> {
    if !two_of_one(people) {
        return None;
    }
    read()
}

fn volume_of(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The gain of a received soundboard track: never above 100 %.
fn gain(volume: f32, muted: bool, open: bool) -> f32 {
    if muted || !open {
        0.0
    } else {
        volume_of(volume)
    }
}

/// A picture publication is under way: the camera starts and is not held, a share starts or
/// publishes its picture, or the picture track of an ended share has not been answered
/// (ADR 0737).
fn picture_under_way(
    camera: Option<&CameraState>,
    camera_held: bool,
    shares: &[ShareState],
    pictures_publishing: bool,
    pictures_arriving: bool,
) -> bool {
    camera.is_some_and(|state| *state == CameraState::Starting && !camera_held)
        || shares
            .iter()
            .any(|share| matches!(share, ShareState::Starting))
        || pictures_publishing
        || pictures_arriving
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Publish,
    Wait,
    Nothing,
}

/// While the call library connects anew it holds a lock in which a publication waits until
/// it times out: the track waits.
fn next_step(connection: Connection, joined: bool, under_way: bool, may_send: bool) -> Step {
    match connection {
        Connection::Connecting | Connection::Reconnecting => Step::Wait,
        _ if !joined => Step::Nothing,
        _ if under_way => Step::Wait,
        _ if !may_send => Step::Nothing,
        _ => Step::Publish,
    }
}

/// The media server lets the device send the soundboard track: it has joined the room, and its
/// permission there lets it send the source Unknown (`permits`: no permission known, an empty
/// list of sources, or a list with Unknown).
fn allowed(room: bool, connection: Connection, may_send: bool) -> bool {
    room && matches!(connection, Connection::Connected | Connection::Reconnecting) && may_send
}

/// The connection holds only while the engine and the room both say so: the room starts a full
/// new connection, and takes the publications out to publish them again, before the engine
/// hears of it.
fn connection_now(cached: Connection, live: Option<ConnectionState>) -> Connection {
    match (cached, live) {
        (Connection::Connected, Some(ConnectionState::Connected)) => Connection::Connected,
        (Connection::Connected, _) => Connection::Reconnecting,
        (cached, _) => cached,
    }
}

/// The own publication is the one whose track is the own track object, by the identifier that
/// the object got at its creation, whatever the identifier and the name of the publication.
fn ours<T>(publications: impl IntoIterator<Item = (T, Option<String>)>, id: &str) -> Option<T> {
    publications
        .into_iter()
        .find(|(_, track)| track.as_deref() == Some(id))
        .map(|(publication, _)| publication)
}

/// What the publication step does with the own track while none is published: take the kept
/// track object when it is in the map, publish it again when it is not, or publish a first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Object {
    Take,
    Again,
    First,
}

fn object_step(kept: bool, in_map: bool) -> Object {
    match (kept, in_map) {
        (true, true) => Object::Take,
        (true, false) => Object::Again,
        (false, _) => Object::First,
    }
}

/// A read of the map holds between two reads of a connected room and two equal identifiers
/// of the track, taken with no wait between them, while the engine holds its connection. The
/// call library gives the track a new identifier when it publishes it again; it changes the
/// map and says the room is connected also during new connections that overlap.
fn settled(
    sid_before: &TrackSid,
    before: ConnectionState,
    after: ConnectionState,
    sid_after: &TrackSid,
    engine: Connection,
) -> bool {
    before == ConnectionState::Connected
        && after == ConnectionState::Connected
        && sid_before == sid_after
        && engine == Connection::Connected
}

/// An entry of a dead object is unpublished now only when it has the identifier of its track,
/// before and after the read; otherwise it waits and is read again. The connection does not
/// count: the call library publishes an entry again after a full new connection only when it
/// takes the entry itself, so an entry that is unpublished before that does not return.
fn unpublish_now(entry: &TrackSid, sid_before: &TrackSid, sid_after: &TrackSid) -> bool {
    entry == sid_before && sid_before == sid_after
}

/// The own publication is lost only when a settled read finds it absent.
fn lost(
    sid_before: &TrackSid,
    before: ConnectionState,
    present: bool,
    after: ConnectionState,
    sid_after: &TrackSid,
    engine: Connection,
) -> bool {
    !present && settled(sid_before, before, after, sid_after, engine)
}

/// A permission, as its flag to publish and its list of sources, lets a participant send a
/// source: none known allows every source, as does an empty list.
pub(super) fn permits(permission: Option<(bool, &[i32])>, source: i32) -> bool {
    permission.is_none_or(|(can_publish, sources)| {
        can_publish && (sources.is_empty() || sources.contains(&source))
    })
}

/// The entries of the map whose track is a dead object, by the identifier of the track object,
/// whatever the identifier of the publication (ADR 0709).
fn dead_entries<T>(
    dead: &HashSet<String>,
    entries: impl IntoIterator<Item = (T, Option<String>)>,
) -> Vec<T> {
    entries
        .into_iter()
        .filter(|(_, track)| track.as_ref().is_some_and(|id| dead.contains(id)))
        .map(|(entry, _)| entry)
        .collect()
}

/// A publication as the mute reads it: its track, with the mute state of the track. Without
/// a track a publication reads the mute state of its first metadata.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    track: Option<(TrackSid, bool)>,
}

impl Seen {
    fn of(publication: &LocalTrackPublication) -> Self {
        Self {
            track: publication
                .track()
                .map(|track| (track.sid(), track.is_muted())),
        }
    }
}

/// The mute is settled only on the publication that is in the map after it was given, with
/// the track that it was given to, and with that state on the track.
fn mute_settled(before: &Seen, after: Option<&Seen>, muted: bool) -> bool {
    match (&before.track, after.and_then(|after| after.track.as_ref())) {
        (Some((looked_up, _)), Some((sid, track_muted))) => {
            looked_up == sid && *track_muted == muted
        }
        _ => false,
    }
}

/// The wait for a publication goes on while a prepare or a play waits, until its end.
fn wait_goes_on(now: Instant, until: Option<Instant>, prepared: bool, pending: bool) -> bool {
    (prepared || pending) && until.is_none_or(|until| now < until)
}

fn later(now: Instant, by: Duration) -> Instant {
    now.checked_add(by).unwrap_or(now)
}

/// The end of a publication decided at `now`: a publication started in a wait ends with the
/// wait.
fn publish_until(now: Instant, until: Option<Instant>) -> Instant {
    let limit = later(now, PUBLISH_LIMIT);
    until.map_or(limit, |until| until.min(limit))
}

/// Makes the publication only before its end, and ends it there.
async fn publish_by<T, E: Display, F: Future<Output = Result<T, E>>>(
    until: Instant,
    make: impl FnOnce() -> F,
) -> Result<T, String> {
    if Instant::now() >= until {
        return Err("the time of the publication had passed".to_owned());
    }
    match tokio::time::timeout_at(until, make()).await {
        Ok(Ok(publication)) => Ok(publication),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("no answer of the media server".to_owned()),
    }
}

/// The mute state is applied again while it is not settled, until its end.
fn mute_again(published: bool, settled: bool, until: Instant, now: Instant) -> bool {
    published && !settled && now < until
}

fn sound_length(samples: usize) -> Duration {
    let samples = u64::try_from(samples).unwrap_or(u64::MAX);
    Duration::from_micros(samples.saturating_mul(1_000_000) / u64::from(SAMPLE_RATE))
}

fn own_source() -> NativeAudioSource {
    NativeAudioSource::new(
        AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        },
        SAMPLE_RATE,
        1,
        QUEUE_MS,
    )
}

/// The own track, muted from its start: the call library sends the mute state of a track
/// with its publication, and the listeners see that state first.
fn own_track(source: &NativeAudioSource) -> LocalAudioTrack {
    let track =
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(source.clone()));
    track.mute();
    track
}

/// A play asked for before the track was published. It starts at the latest after its length
/// and the margin of the gates from the time it was asked for: the listeners heard of it then.
struct Pending {
    samples: Arc<[i16]>,
    latest: Instant,
}

impl Pending {
    fn new(samples: Arc<[i16]>, asked: Instant) -> Self {
        let latest = asked
            .checked_add(sound_length(samples.len()).saturating_add(GATE_MARGIN))
            .unwrap_or(asked);
        Self { samples, latest }
    }
}

/// The time from an announce to the close of its gate: the lead-in of the sender, the sound
/// and the margin (ADR 0709).
fn gate_time(length: Duration) -> Duration {
    sound_length(LEAD_FRAMES * FRAME_SAMPLES)
        .saturating_add(length)
        .saturating_add(GATE_MARGIN)
}

/// The newest play that each person announced, and while its gate is open the time at which
/// it closes. The newest play stays after its end for the life of the engine, so that a late
/// or repeated announce of it or of an older play changes nothing.
#[derive(Debug, Default)]
struct Gates(HashMap<AccountId, Gate>);

/// An open gate: its play, whether its end event was taken, and its close.
type Open = (SoundPlayId, bool, Instant);

#[derive(Debug, Clone, Copy)]
struct Gate {
    play: SoundPlayId,
    until: Option<Instant>,
    /// The end event of the play was taken while the gate was open.
    ended: bool,
}

impl Gates {
    /// Returns whether the gate took the play.
    fn announce(
        &mut self,
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
        now: Instant,
    ) -> bool {
        if self.0.get(&person).is_some_and(|gate| gate.play >= play) {
            return false;
        }
        let Some(until) = now.checked_add(gate_time(length)) else {
            return false;
        };
        self.0.insert(
            person,
            Gate {
                play,
                until: Some(until),
                ended: false,
            },
        );
        true
    }

    /// The end of the open play closes its gate within the margin, so that the held end of
    /// the sound is heard. Returns whether the close time changed.
    fn ended(&mut self, person: AccountId, play: SoundPlayId, now: Instant) -> bool {
        if let Some(gate) = self.0.get_mut(&person)
            && gate.play == play
            && let Some(until) = gate.until
        {
            gate.ended = true;
            let close = until.min(later(now, GATE_MARGIN));
            gate.until = Some(close);
            return close != until;
        }
        false
    }

    fn open(&self, person: AccountId, now: Instant) -> bool {
        self.grant(person, now).is_some()
    }

    fn grant(&self, person: AccountId, now: Instant) -> Option<Open> {
        self.0.get(&person).and_then(|gate| {
            gate.until
                .filter(|until| now < *until)
                .map(|until| (gate.play, gate.ended, until))
        })
    }

    #[cfg(feature = "test-support")]
    fn unclosed(&self) -> Vec<AccountId> {
        let mut unclosed: Vec<AccountId> = self
            .0
            .iter()
            .filter(|(_, gate)| gate.until.is_some())
            .map(|(person, _)| *person)
            .collect();
        unclosed.sort();
        unclosed
    }

    fn expire(&mut self, now: Instant) {
        for gate in self.0.values_mut() {
            if gate.until.is_some_and(|until| now >= until) {
                gate.until = None;
            }
        }
    }
}

/// The rank of a received track among those of its person: the join time of its participant,
/// the identity of that participant, whether its publication is not muted, as the publication
/// shows it at the ranking, and its arrival at this device. The track of the greatest rank is
/// played.
type Rank = (i64, String, bool, Arrival);

/// A track is numbered when the engine handles its own subscription event. A track without a
/// number ranks below every numbered one: its event can be still to come, can be older than an
/// end event of the track, or can never come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Arrival {
    Seen,
    Told(u64),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    drop: Vec<TrackSid>,
    build: Vec<TrackSid>,
}

/// The received tracks of a person follow the room: those that it no longer holds go, those
/// that it holds come, and the track of an event that it holds is received anew.
fn receive_plan(current: &[TrackSid], held: &[TrackSid], event: Option<&TrackSid>) -> Plan {
    let renewed = event.filter(|sid| current.contains(sid));
    let mut drop: Vec<TrackSid> = held
        .iter()
        .filter(|sid| !current.contains(sid) || renewed == Some(*sid))
        .cloned()
        .collect();
    let mut build: Vec<TrackSid> = current
        .iter()
        .filter(|sid| !held.contains(sid) || renewed == Some(*sid))
        .cloned()
        .collect();
    drop.sort();
    build.sort();
    build.dedup();
    Plan { drop, build }
}

/// The arrival of each track that a plan builds, from the arrivals of the dropped receivers
/// and the counter, and the counter after them.
fn arrivals(
    plan: &Plan,
    event: Option<&TrackSid>,
    dropped: &HashMap<TrackSid, Arrival>,
    counter: u64,
) -> (HashMap<TrackSid, Arrival>, u64) {
    let mut counter = counter;
    let mut given = HashMap::new();
    for sid in &plan.build {
        let arrival = if event != Some(sid) {
            Arrival::Seen
        } else if let Some(Arrival::Told(number)) = dropped.get(sid) {
            Arrival::Told(*number)
        } else {
            counter += 1;
            Arrival::Told(counter)
        };
        given.insert(sid.clone(), arrival);
    }
    (given, counter)
}

/// The played track of a person: the one of the greatest rank.
fn played<'a, 'b>(
    ranks: impl IntoIterator<Item = (&'a TrackSid, &'b Rank)>,
) -> Option<&'a TrackSid> {
    ranks
        .into_iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| a.0.cmp(b.0)))
        .map(|(sid, _)| sid)
}

struct Received {
    person: AccountId,
    joined: i64,
    identity: String,
    arrival: Arrival,
    muted: MuteOf,
    /// The only strong handle of the source: the source leaves the mix when this is dropped.
    source: Arc<SourceHandle>,
    task: JoinHandle<()>,
    /// The gain that the source was given last.
    gain: f32,
    grant: Granting,
}

impl Received {
    fn rank(&self) -> Rank {
        (
            self.joined,
            self.identity.clone(),
            self.muted.unmuted(),
            self.arrival,
        )
    }
}

/// Where a ranking reads the mute state of a received track: its publication, at each ranking.
enum MuteOf {
    Publication(RemoteTrackPublication),
    #[cfg(test)]
    Fixed(bool),
}

impl MuteOf {
    fn unmuted(&self) -> bool {
        match self {
            Self::Publication(publication) => !publication.is_muted(),
            #[cfg(test)]
            Self::Fixed(unmuted) => *unmuted,
        }
    }
}

/// What a received track may pass, as its task reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Closed,
    /// The track is the played one of its person, the gate of that person is open, and the
    /// end event of its play was not taken.
    Running,
    /// The same after the end event of the play was taken.
    Ending,
}

/// The value that the engine sets and the task of a received track reads at each frame, in
/// one atomic: the number of the grant (raised at each change to passing and at each new play
/// of the person), the phase, and the close of the gate in milliseconds from `base`, from
/// which the task takes the phase as closed before the engine handles the close.
#[derive(Debug)]
struct Grant {
    base: Instant,
    value: AtomicU64,
    /// The quiet runs that the task received, each ended by a frame that is not quiet.
    #[cfg(feature = "test-support")]
    runs: std::sync::Mutex<Vec<usize>>,
    /// The frames that are not quiet and wait for a grant in the hold of the task.
    #[cfg(feature = "test-support")]
    waiting: std::sync::atomic::AtomicUsize,
    /// When the task received each frame that is not quiet.
    #[cfg(feature = "test-support")]
    loud_at: std::sync::Mutex<Vec<Instant>>,
}

/// The close in the value of a grant that the task does not read: none, or one past it.
const NO_CLOSE: u64 = (1 << 30) - 1;

impl Grant {
    fn new(base: Instant) -> Self {
        Self {
            base,
            value: AtomicU64::new(NO_CLOSE << 34),
            #[cfg(feature = "test-support")]
            runs: std::sync::Mutex::default(),
            #[cfg(feature = "test-support")]
            waiting: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "test-support")]
            loud_at: std::sync::Mutex::default(),
        }
    }

    fn set(&self, number: u32, phase: Phase, until: Option<Instant>) {
        let close = until.map_or(NO_CLOSE, |until| {
            let after = until.saturating_duration_since(self.base);
            let millis = after
                .as_millis()
                .saturating_add(u128::from(after.subsec_nanos() % 1_000_000 != 0));
            u64::try_from(millis).map_or(NO_CLOSE, |millis| millis.min(NO_CLOSE))
        });
        let phase = match phase {
            Phase::Closed => 0,
            Phase::Running => 1,
            Phase::Ending => 2,
        };
        self.value.store(
            close << 34 | phase << 32 | u64::from(number),
            Ordering::Relaxed,
        );
    }

    /// The number and the phase at `now`.
    fn get(&self, now: Instant) -> (u32, Phase) {
        let value = self.value.load(Ordering::Relaxed);
        let number = (value & u64::from(u32::MAX)) as u32;
        let close = value >> 34;
        let closed = close < NO_CLOSE
            && now.saturating_duration_since(self.base).as_millis() >= u128::from(close);
        let phase = match (value >> 32) & 3 {
            _ if closed => Phase::Closed,
            1 => Phase::Running,
            2 => Phase::Ending,
            _ => Phase::Closed,
        };
        (number, phase)
    }
}

/// The side of the engine of the grant of a received track: the shared value, its number, and
/// the play of the grant that it holds.
#[derive(Debug)]
struct Granting {
    shared: Arc<Grant>,
    number: u32,
    play: Option<SoundPlayId>,
}

impl Granting {
    fn new(base: Instant) -> Self {
        Self {
            shared: Arc::new(Grant::new(base)),
            number: 0,
            play: None,
        }
    }

    /// Sets the grant from the open gate of the person of a played track, or none.
    fn set(&mut self, open: Option<Open>) {
        let Some((play, ended, until)) = open else {
            self.play = None;
            self.shared.set(self.number, Phase::Closed, None);
            return;
        };
        if self.play != Some(play) {
            self.number = self.number.wrapping_add(1);
            self.play = Some(play);
        }
        let phase = if ended { Phase::Ending } else { Phase::Running };
        self.shared.set(self.number, phase, Some(until));
    }
}

impl Drop for Received {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Task(Option<JoinHandle<()>>);

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// A sound on its way to this device only. Its task holds the ear weakly, so the ear leaves
/// the mix when the listen is dropped.
struct Play {
    number: u64,
    ear: Arc<SourceHandle>,
}

struct Listening {
    play: Play,
    _task: Task,
}

/// What the player gives the frames of a sound to.
trait Sink: Clone + Send + Sync + 'static {
    /// Returns whether the source took the frame.
    fn give(&self, frame: [i16; FRAME_SAMPLES]) -> impl Future<Output = bool> + Send + 'static;
    fn clear(&self);
    /// The same source object, not a source made for another attempt.
    fn same(&self, other: &Self) -> bool;
}

async fn capture(source: &NativeAudioSource, frame: &[i16; FRAME_SAMPLES]) -> bool {
    let frame = AudioFrame {
        data: frame[..].into(),
        sample_rate: SAMPLE_RATE,
        num_channels: 1,
        samples_per_channel: FRAME_SAMPLES as u32,
    };
    source.capture_frame(&frame).await.is_ok()
}

impl Sink for Arc<NativeAudioSource> {
    fn give(&self, frame: [i16; FRAME_SAMPLES]) -> impl Future<Output = bool> + Send + 'static {
        let source = self.clone();
        async move { capture(&source, &frame).await }
    }

    fn clear(&self) {
        self.clear_buffer();
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(self, other)
    }
}

#[derive(Clone)]
enum Job<S> {
    Play {
        samples: Arc<[i16]>,
        source: S,
        ear: Weak<SourceHandle>,
        deadline: Instant,
    },
    Stop,
}

/// What the engine asks of the player. Every order ends what runs, and a newer order replaces
/// one that the player has not read. The generation counts the ends of the connection.
#[derive(Clone)]
struct Order<S> {
    number: u64,
    generation: u64,
    job: Job<S>,
}

enum Ending {
    Newer,
    Played,
    Gone,
}

fn newer<S>(orders: &watch::Receiver<Order<S>>) -> Option<Ending> {
    match orders.has_changed() {
        Ok(false) => None,
        Ok(true) => Some(Ending::Newer),
        Err(_) => Some(Ending::Gone),
    }
}

fn cut<S: Sink>(source: &S, given: &mut Option<S>) -> Ending {
    source.clear();
    *given = None;
    Ending::Played
}

/// A capture of one frame: nothing when it did not start.
type Capture = Pin<Box<dyn Future<Output = Option<bool>> + Send>>;

/// Gives a frame to the source only before the deadline, read at the first poll, right before
/// the native call.
fn capture_by<S: Sink>(source: &S, frame: [i16; FRAME_SAMPLES], deadline: Instant) -> Capture {
    let source = source.clone();
    Box::pin(async move {
        if Instant::now() >= deadline {
            return None;
        }
        Some(source.give(frame).await)
    })
}

/// A capture that the source took and whose completion did not come in time: the source
/// refuses every other capture until it comes.
struct Outstanding<S> {
    source: S,
    capture: Capture,
}

/// Waits for the outstanding completion of a capture on this source, until the capture limit
/// and the deadline. Returns whether the source can take a frame.
async fn completed<S: Sink>(
    outstanding: &mut Option<Outstanding<S>>,
    source: &S,
    deadline: Instant,
) -> bool {
    let Some(mut held) = outstanding.take() else {
        return true;
    };
    if !held.source.same(source) {
        return true;
    }
    let limit = later(Instant::now(), CAPTURE_LIMIT).min(deadline);
    if tokio::time::timeout_at(limit, &mut held.capture)
        .await
        .is_ok()
    {
        return true;
    }
    *outstanding = Some(held);
    false
}

/// The frames of a sound and the silence after it, into the own ear and the source, each at
/// the time at which the source takes it: the source gets the lead-in first, the own ear not.
async fn play<S: Sink>(
    orders: &watch::Receiver<Order<S>>,
    samples: &[i16],
    source: &S,
    ear: &Weak<SourceHandle>,
    deadline: Instant,
    given: &mut Option<S>,
    outstanding: &mut Option<Outstanding<S>>,
) -> Ending {
    for (heard, frame) in with_lead_in(samples) {
        if Instant::now() >= deadline {
            return cut(source, given);
        }
        if let Some(ending) = newer(orders) {
            return ending;
        }
        if !completed(outstanding, source, deadline).await {
            tracing::info!("the soundboard source did not complete an earlier frame in time");
            return cut(source, given);
        }
        if let Some(ear) = ear.upgrade() {
            ear.push(&stereo(&heard));
        }
        let mut tries = 0;
        loop {
            if let Some(ending) = newer(orders) {
                return ending;
            }
            let now = Instant::now();
            if given.is_none() {
                *given = Some(source.clone());
            }
            let limit = later(now, CAPTURE_LIMIT).min(deadline);
            let mut capture = capture_by(source, frame, deadline);
            match tokio::time::timeout_at(limit, &mut capture).await {
                Ok(None) => return cut(source, given),
                Ok(Some(true)) => break,
                Ok(Some(false)) => {
                    tries += 1;
                    if tries == CAPTURE_TRIES {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => {
                    tracing::info!("the soundboard source took no frame in time");
                    *outstanding = Some(Outstanding {
                        source: source.clone(),
                        capture,
                    });
                    return cut(source, given);
                }
            }
        }
    }
    Ending::Played
}

/// The one task that gives frames to the own source and the own ear and empties the source.
/// At the start of every order it empties the source that it gave frames to since its last
/// clear, so no frame of an earlier order follows that clear. A capture that timed out is
/// dropped when its completion comes while the player is idle, and at an order of a newer
/// generation, with its source.
async fn player<S: Sink>(
    mut orders: watch::Receiver<Order<S>>,
    commands: mpsc::WeakUnboundedSender<Command>,
) {
    let mut given: Option<S> = None;
    let mut outstanding: Option<Outstanding<S>> = None;
    let mut generation = 0;
    loop {
        let changed = match &mut outstanding {
            Some(held) => tokio::select! {
                changed = orders.changed() => changed,
                _ = &mut held.capture => {
                    outstanding = None;
                    continue;
                }
            },
            None => orders.changed().await,
        };
        if changed.is_err() {
            return;
        }
        loop {
            let order = orders.borrow_and_update().clone();
            if order.generation != generation {
                generation = order.generation;
                outstanding = None;
            }
            if let Some(source) = given.take() {
                source.clear();
            }
            let Job::Play {
                samples,
                source,
                ear,
                deadline,
            } = order.job
            else {
                break;
            };
            let ending = play(
                &orders,
                &samples,
                &source,
                &ear,
                deadline,
                &mut given,
                &mut outstanding,
            )
            .await;
            match ending {
                Ending::Newer => {}
                Ending::Played => {
                    tell(&commands, Message::Played(order.number));
                    break;
                }
                Ending::Gone => return,
            }
        }
    }
}

/// A play given to the player, with the only strong handle of its ear.
struct Running {
    number: u64,
    ear: Arc<SourceHandle>,
    deadline: Instant,
}

/// The zeros given to a track that a prepare published: an order with no ear.
struct Priming {
    number: u64,
    deadline: Instant,
}

/// The own track: the track object is its identity, and every attempt has a track and a
/// source of its own.
enum Track<S> {
    None,
    Waiting {
        until: Instant,
    },
    Publishing {
        attempt: u64,
        track: LocalAudioTrack,
        source: S,
        /// The end of the request.
        until: Instant,
    },
    Published {
        track: LocalAudioTrack,
        source: S,
        id: String,
    },
}

/// The source and the track object of the first answered publication of a connection, or of
/// the first after a withdrawal: the engine makes no other until the connection ends or the
/// permission takes the source away.
struct Kept<S> {
    track: LocalAudioTrack,
    source: S,
    id: String,
}

/// The own track and its player, made at the first prepare or play of the engine.
struct Own<S = Arc<NativeAudioSource>> {
    orders: watch::Sender<Order<S>>,
    /// The number of the last order.
    number: u64,
    generation: u64,
    track: Track<S>,
    kept: Option<Kept<S>>,
    /// Counts the publication attempts of the engine.
    attempt: u64,
    pending: Option<Pending>,
    /// A prepare waits for the publication.
    prepared: bool,
    /// A prepare asked for the current attempt.
    primes: bool,
    play: Option<Running>,
    priming: Option<Priming>,
    /// The mute state is not settled, and is applied again until then.
    mute_until: Option<Instant>,
    tick_armed: bool,
    /// The time at which the tick that is handled now was due.
    due: Option<Instant>,
    /// The identifiers of the track objects that the permission took: never taken or published
    /// again, and their entries in the map are unpublished. Kept until the connection ends.
    dead: HashSet<String>,
    /// An entry of a dead object was seen in the map and is to be read again.
    dead_seen: bool,
    #[cfg(feature = "test-support")]
    dead_tracks: Vec<LocalAudioTrack>,
    /// The permission took the own publication, its request or its kept object, or a request
    /// had no answer: the track is published again, as a prepare, whenever the source is
    /// allowed, until a publication is answered or the connection ends.
    withdrawn: bool,
    /// The attempt whose request was not answered when the permission took the source away:
    /// its publication is dead.
    refused: Option<u64>,
}

impl<S: Sink> Own<S> {
    fn new(runtime: &tokio::runtime::Handle, commands: mpsc::WeakUnboundedSender<Command>) -> Self {
        let (orders, taken) = watch::channel(Order {
            number: 0,
            generation: 0,
            job: Job::Stop,
        });
        runtime.spawn(player(taken, commands));
        Self {
            orders,
            number: 0,
            generation: 0,
            track: Track::None,
            kept: None,
            attempt: 0,
            pending: None,
            prepared: false,
            primes: false,
            play: None,
            priming: None,
            mute_until: None,
            tick_armed: false,
            due: None,
            dead: HashSet::new(),
            dead_seen: false,
            #[cfg(feature = "test-support")]
            dead_tracks: Vec::new(),
            withdrawn: false,
            refused: None,
        }
    }

    fn order(&mut self, job: Job<S>) -> u64 {
        self.number += 1;
        self.orders.send_replace(Order {
            number: self.number,
            generation: self.generation,
            job,
        });
        self.number
    }

    /// The track is to be muted: no play and no priming runs.
    fn muted(&self) -> bool {
        self.play.is_none() && self.priming.is_none()
    }

    fn published(&self) -> bool {
        matches!(self.track, Track::Published { .. })
    }

    #[cfg(feature = "test-support")]
    fn track_id(&self) -> Option<&str> {
        match &self.track {
            Track::Published { id, .. } => Some(id),
            _ => None,
        }
    }

    /// A play is the newest command: what waits or runs ends. Returns false when it passed its
    /// deadline: then it acted as a stop.
    fn play_asked(&mut self, pending: Pending, now: Instant) -> bool {
        self.pending = None;
        let expired = now > pending.latest;
        let primed = self.priming.take().is_some();
        if self.play.take().is_some() || primed || expired {
            self.order(Job::Stop);
        }
        if !expired {
            self.pending = Some(pending);
        }
        !expired
    }

    fn can_start(&self, now: Instant) -> bool {
        self.published()
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| now <= pending.latest)
    }

    /// Gives the waiting play to the player; `unmute` applies the mute state of the running
    /// play before the player can read the order.
    fn start(&mut self, ear: SourceHandle, now: Instant, unmute: impl FnOnce(&Self)) -> bool {
        if !self.can_start(now) {
            return false;
        }
        let (Track::Published { source, .. }, Some(Pending { samples, latest })) =
            (&self.track, self.pending.take())
        else {
            return false;
        };
        let source = source.clone();
        let ear = Arc::new(ear);
        let weak = Arc::downgrade(&ear);
        self.play = Some(Running {
            number: self.number + 1,
            ear,
            deadline: latest,
        });
        unmute(self);
        self.order(Job::Play {
            samples,
            source,
            ear: weak,
            deadline: latest,
        });
        true
    }

    /// Gives the zeros of the priming to the player, with no ear, after a publication that a
    /// prepare asked for while no play waits or runs; `unmute` as for a play.
    fn prime(&mut self, now: Instant, unmute: impl FnOnce(&Self)) -> bool {
        if self.play.is_some() || self.pending.is_some() || self.priming.is_some() {
            return false;
        }
        let Track::Published { source, .. } = &self.track else {
            return false;
        };
        let source = source.clone();
        let samples: Arc<[i16]> = vec![0; PRIMING_FRAMES * FRAME_SAMPLES].into();
        let deadline = Pending::new(samples.clone(), now).latest;
        self.priming = Some(Priming {
            number: self.number + 1,
            deadline,
        });
        unmute(self);
        self.order(Job::Play {
            samples,
            source,
            ear: Weak::new(),
            deadline,
        });
        true
    }

    fn stop(&mut self) {
        self.pending = None;
        self.play = None;
        self.priming = None;
        self.order(Job::Stop);
    }

    /// Returns whether the play or the priming of the number was the running one.
    fn played(&mut self, number: u64) -> bool {
        if self
            .priming
            .as_ref()
            .is_some_and(|priming| priming.number == number)
        {
            self.priming = None;
            self.orders.send_if_modified(|order| {
                if order.number == number {
                    order.job = Job::Stop;
                }
                false
            });
            true
        } else if self.play.as_ref().is_some_and(|play| play.number == number) {
            self.play = None;
            self.orders.send_if_modified(|order| {
                if order.number == number {
                    order.job = Job::Stop;
                }
                false
            });
            true
        } else {
            false
        }
    }

    /// A running play or priming whose end was not told by its deadline and a tick.
    fn overdue(&self, now: Instant) -> bool {
        let deadline = self
            .play
            .as_ref()
            .map(|play| play.deadline)
            .or(self.priming.as_ref().map(|priming| priming.deadline));
        deadline.is_some_and(|deadline| now > later(deadline, WAIT))
    }

    fn drop_spent(&mut self, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| now > pending.latest)
        {
            self.pending = None;
        }
    }

    fn end_wait(&mut self) {
        self.track = Track::None;
        self.pending = None;
        self.prepared = false;
        self.primes = false;
    }

    /// The publication is gone: the next publication starts from none, and what waits for it
    /// stays.
    fn lose(&mut self) {
        self.track = Track::None;
        self.play = None;
        self.priming = None;
        self.primes = false;
        self.mute_until = None;
        self.order(Job::Stop);
    }

    /// The read says lost: the kept track object is muted, so that a publication of it carries
    /// that state.
    fn lost_publication(&mut self) {
        self.lose();
        if let Some(kept) = &self.kept
            && !kept.track.is_muted()
        {
            kept.track.mute();
        }
    }

    /// The kept track object is in the map: it is the own publication, with no request.
    fn take_kept(&mut self) {
        if let Some(kept) = &self.kept {
            self.track = Track::Published {
                track: kept.track.clone(),
                source: kept.source.clone(),
                id: kept.id.clone(),
            };
            self.prepared = false;
        }
    }

    /// The connection ended: the player stays, and the track, its kept object, what waits and
    /// a capture that the player keeps go.
    fn reset(&mut self) {
        self.generation += 1;
        self.lose();
        self.kept = None;
        self.pending = None;
        self.prepared = false;
        self.dead.clear();
        self.dead_seen = false;
        self.withdrawn = false;
        self.refused = None;
    }

    /// The permission took the source away: every track object that the engine holds is dead,
    /// the kept one, the published one and that of a request that runs. A publication is lost
    /// at once; the answer of a request is dead. Returns whether an object died, so that the map
    /// is to be read for its entries.
    fn withdraw(&mut self) -> bool {
        #[cfg(feature = "test-support")]
        {
            let tracks = match &self.track {
                Track::Publishing { track, .. } | Track::Published { track, .. } => {
                    Some(track.clone())
                }
                Track::None | Track::Waiting { .. } => None,
            };
            self.dead_tracks
                .extend(self.kept.as_ref().map(|kept| kept.track.clone()));
            self.dead_tracks.extend(tracks);
        }
        let kept = self.kept.take().map(|kept| kept.id);
        let held = match &self.track {
            Track::None => {
                self.withdrawn |= kept.is_some();
                None
            }
            Track::Waiting { .. } => {
                self.withdrawn |= self.prepared || self.pending.is_some();
                self.end_wait();
                None
            }
            Track::Publishing { attempt, track, .. } => {
                self.refused = Some(*attempt);
                self.withdrawn = true;
                Some(track.rtc_track().id())
            }
            Track::Published { track, id, .. } => {
                if !track.is_muted() {
                    track.mute();
                }
                let id = id.clone();
                self.withdrawn = true;
                self.lose();
                Some(id)
            }
        };
        let died = kept.is_some() || held.is_some();
        self.dead.extend(kept);
        self.dead.extend(held);
        self.dead_seen |= died;
        died
    }

    /// The answer of a request that the permission took: its object is dead and is not kept.
    fn refused_answer(&mut self, published: bool) {
        self.refused = None;
        if published {
            self.track = Track::None;
            self.primes = false;
        } else {
            self.end_wait();
        }
    }

    /// The source is allowed again: what the permission took is published again as a prepare
    /// once no request runs. The intent stays until a publication is answered: a permission
    /// that denies the source again before the request ends only that wait. Returns whether a
    /// publication step is to run.
    fn allow_again(&mut self) -> bool {
        if !self.withdrawn || matches!(self.track, Track::Publishing { .. }) {
            return false;
        }
        self.prepared = true;
        true
    }

    /// Starts a publication attempt that ends at `until`, read at `now`: returns its number and
    /// its track.
    fn attempt_by(
        &mut self,
        until: Instant,
        now: Instant,
        make: impl FnOnce() -> (S, LocalAudioTrack),
    ) -> Option<(u64, LocalAudioTrack)> {
        if now >= until {
            self.end_wait();
            return None;
        }
        let (source, track) = self.object(make);
        self.attempt += 1;
        self.track = Track::Publishing {
            attempt: self.attempt,
            track: track.clone(),
            source,
            until,
        };
        self.primes = self.prepared;
        self.prepared = false;
        Some((self.attempt, track))
    }

    /// The current attempt was answered: its track is the own publication, and every prepare
    /// that waited, also one that came during the attempt, is satisfied. Returns whether a
    /// prepare asked for it.
    fn answered(&mut self) -> bool {
        let primes = std::mem::take(&mut self.primes) || self.prepared;
        self.prepared = false;
        self.withdrawn = false;
        if let Track::Publishing { track, source, .. } =
            std::mem::replace(&mut self.track, Track::None)
        {
            let id = track.rtc_track().id();
            self.track = Track::Published { track, source, id };
        }
        self.keep();
        primes
    }

    /// The request that has no answer `ANSWER_MARGIN` after its end ends as one that failed:
    /// its object is dead and is not kept, and the track is published anew as a prepare once
    /// the source is allowed. Returns whether it ended.
    fn end_unanswered(&mut self, now: Instant) -> bool {
        let Track::Publishing { track, until, .. } = &self.track else {
            return false;
        };
        if now <= later(*until, ANSWER_MARGIN) {
            return false;
        }
        let id = track.rtc_track().id();
        #[cfg(feature = "test-support")]
        self.dead_tracks.push(track.clone());
        if self.kept.as_ref().is_some_and(|kept| kept.id == id) {
            self.kept = None;
        }
        self.dead.insert(id);
        self.dead_seen = true;
        self.refused = None;
        self.withdrawn = true;
        self.end_wait();
        true
    }

    /// The identifier of the track object of the request that runs.
    fn requested(&self) -> Option<String> {
        match &self.track {
            Track::Publishing { track, .. } => Some(track.rtc_track().id()),
            _ => None,
        }
    }

    /// The first answered publication of a connection keeps its object.
    fn keep(&mut self) {
        if self.kept.is_some() {
            return;
        }
        if let Track::Published { track, source, id } = &self.track {
            self.kept = Some(Kept {
                track: track.clone(),
                source: source.clone(),
                id: id.clone(),
            });
        }
    }

    /// The source and the track object of an attempt: the kept ones, muted, or new ones before
    /// the first answered publication of the connection.
    fn object(&self, make: impl FnOnce() -> (S, LocalAudioTrack)) -> (S, LocalAudioTrack) {
        match &self.kept {
            Some(kept) => {
                kept.track.mute();
                (kept.source.clone(), kept.track.clone())
            }
            None => make(),
        }
    }

    fn open(&self) -> bool {
        matches!(self.track, Track::Waiting { .. } | Track::Publishing { .. })
            || self.dead_seen
            || self.mute_until.is_some()
            || self.play.is_some()
            || self.priming.is_some()
    }

    /// The time of the next tick, when one is to be started: one at a time, while something is
    /// open.
    fn arm(&mut self, now: Instant) -> Option<Instant> {
        let due = self.due.take();
        if self.tick_armed || !self.open() {
            return None;
        }
        self.tick_armed = true;
        Some(due.map_or_else(|| later(now, WAIT), |due| later(due, WAIT).max(now)))
    }

    /// Applies the mute state again with `set` while it is not settled, until its end.
    fn retry_mute(&mut self, now: Instant, set: impl FnOnce(&Self) -> bool) {
        let Some(until) = self.mute_until else {
            return;
        };
        if now >= until {
            self.mute_until = None;
            return;
        }
        let settled = set(self);
        if !mute_again(self.published(), settled, until, now) {
            self.mute_until = None;
        }
    }

    fn ticked(&mut self, at: Instant) {
        self.tick_armed = false;
        self.due = Some(at);
    }
}

#[cfg(feature = "test-support")]
struct Hold {
    every: bool,
    held: Vec<(RemoteTrackPublication, String)>,
}

pub(super) struct State {
    commands: mpsc::WeakUnboundedSender<Command>,
    own: Option<Own>,
    plays: u64,
    received: HashMap<TrackSid, Received>,
    arrivals: u64,
    gates: Gates,
    volume: f32,
    muted: HashSet<AccountId>,
    listen: Option<Listening>,
    #[cfg(feature = "test-support")]
    taken: Vec<&'static str>,
    #[cfg(feature = "test-support")]
    beside: Option<Vec<TrackSource>>,
    #[cfg(feature = "test-support")]
    guards: Vec<bool>,
    #[cfg(feature = "test-support")]
    published_muted: Vec<bool>,
    #[cfg(feature = "test-support")]
    hold: Option<Hold>,
    #[cfg(feature = "test-support")]
    step: Option<Duration>,
    #[cfg(feature = "test-support")]
    listen_started: Option<Instant>,
    #[cfg(feature = "test-support")]
    listened: Vec<Duration>,
    #[cfg(feature = "test-support")]
    answer_hold: Option<oneshot::Sender<oneshot::Sender<()>>>,
    /// The generation of the microphone publication at the request of the own track, while no
    /// microphone publication ran then.
    #[cfg(feature = "test-support")]
    microphone_at_request: Option<u64>,
    #[cfg(feature = "test-support")]
    microphone_during: Vec<bool>,
    /// Each priming started: its track object, its order number and whether it ended.
    #[cfg(feature = "test-support")]
    primings: Vec<(String, u64, bool)>,
    #[cfg(feature = "test-support")]
    dead_held: bool,
    /// The identifiers of the dead entries that the check unpublished.
    #[cfg(feature = "test-support")]
    dead_unpublished: Vec<TrackSid>,
    #[cfg(feature = "test-support")]
    answer_silent: bool,
    #[cfg(feature = "test-support")]
    unsettled_reads: u32,
    #[cfg(feature = "test-support")]
    mute_delay: Option<Duration>,
    #[cfg(feature = "test-support")]
    mute_events: u64,
    #[cfg(feature = "test-support")]
    mute_rankings: u64,
    #[cfg(feature = "test-support")]
    mute_changes: Vec<(TrackSid, bool)>,
    #[cfg(feature = "test-support")]
    pub(super) refreshed_tokens: Vec<String>,
    /// The room event that the actor handles now is a mute event: true for a mute, false for
    /// an unmute.
    #[cfg(feature = "test-support")]
    pub(super) mute_event: Option<bool>,
    #[cfg(feature = "test-support")]
    announced: Vec<(AccountId, SoundPlayId, Instant)>,
    #[cfg(feature = "test-support")]
    play_unmutes: Vec<(Instant, bool)>,
    #[cfg(feature = "test-support")]
    remote_mutes: Vec<(TrackSid, bool, Instant)>,
}

impl State {
    pub(super) fn new(commands: mpsc::WeakUnboundedSender<Command>) -> Self {
        Self {
            commands,
            own: None,
            plays: 0,
            received: HashMap::new(),
            arrivals: 0,
            gates: Gates::default(),
            volume: 1.0,
            muted: HashSet::new(),
            listen: None,
            #[cfg(feature = "test-support")]
            taken: Vec::new(),
            #[cfg(feature = "test-support")]
            beside: None,
            #[cfg(feature = "test-support")]
            guards: Vec::new(),
            #[cfg(feature = "test-support")]
            published_muted: Vec::new(),
            #[cfg(feature = "test-support")]
            hold: None,
            #[cfg(feature = "test-support")]
            step: None,
            #[cfg(feature = "test-support")]
            listen_started: None,
            #[cfg(feature = "test-support")]
            listened: Vec::new(),
            #[cfg(feature = "test-support")]
            answer_hold: None,
            #[cfg(feature = "test-support")]
            microphone_at_request: None,
            #[cfg(feature = "test-support")]
            microphone_during: Vec::new(),
            #[cfg(feature = "test-support")]
            primings: Vec::new(),
            #[cfg(feature = "test-support")]
            dead_held: false,
            #[cfg(feature = "test-support")]
            dead_unpublished: Vec::new(),
            #[cfg(feature = "test-support")]
            answer_silent: false,
            #[cfg(feature = "test-support")]
            unsettled_reads: 0,
            #[cfg(feature = "test-support")]
            mute_delay: None,
            #[cfg(feature = "test-support")]
            mute_events: 0,
            #[cfg(feature = "test-support")]
            mute_rankings: 0,
            #[cfg(feature = "test-support")]
            mute_changes: Vec::new(),
            #[cfg(feature = "test-support")]
            refreshed_tokens: Vec::new(),
            #[cfg(feature = "test-support")]
            mute_event: None,
            #[cfg(feature = "test-support")]
            announced: Vec::new(),
            #[cfg(feature = "test-support")]
            play_unmutes: Vec::new(),
            #[cfg(feature = "test-support")]
            remote_mutes: Vec::new(),
        }
    }

    /// A received soundboard track was unsubscribed or unpublished: it leaves the mix, and the
    /// newest track of its person that is left plays.
    pub(super) fn drop_received(&mut self, sid: &TrackSid) {
        if self.received.is_empty() {
            return;
        }
        if self.received.remove(sid).is_some() {
            self.sync_gains();
        }
    }

    /// The media connection ended: its own track and its received tracks go.
    pub(super) fn end_connection(&mut self) {
        if let Some(own) = &mut self.own {
            own.reset();
        }
        self.received.clear();
        self.listen = None;
    }

    fn own_or_new(&mut self, runtime: &tokio::runtime::Handle) -> &mut Own {
        self.own
            .get_or_insert_with(|| Own::new(runtime, self.commands.clone()))
    }

    fn listened(&mut self, number: u64) {
        if self
            .listen
            .as_ref()
            .is_some_and(|listening| listening.play.number == number)
        {
            self.listen = None;
            #[cfg(feature = "test-support")]
            if let Some(started) = self.listen_started.take() {
                self.listened.push(started.elapsed());
            }
        }
    }

    fn gain_of(&self, person: AccountId, now: Instant) -> f32 {
        gain(
            self.volume,
            self.muted.contains(&person),
            self.gates.open(person, now),
        )
    }

    /// Of the received tracks of a person only the played one has the gain of that person:
    /// the others are set to nothing first, so that two of them are never mixed together.
    fn sync_gains(&mut self) {
        let now = Instant::now();
        let mut people: Vec<AccountId> = self
            .received
            .values()
            .map(|received| received.person)
            .collect();
        people.sort();
        people.dedup();
        let playing: Vec<(TrackSid, f32, Option<Open>)> = people
            .into_iter()
            .filter_map(|person| {
                let of_person: Vec<(&TrackSid, &Received)> = self
                    .received
                    .iter()
                    .filter(|(_, received)| received.person == person)
                    .collect();
                let chosen = if let [(sid, _)] = of_person.as_slice() {
                    Some(*sid)
                } else {
                    let ranks: Vec<(&TrackSid, Rank)> = of_person
                        .iter()
                        .map(|(sid, received)| (*sid, received.rank()))
                        .collect();
                    played(ranks.iter().map(|(sid, rank)| (*sid, rank)))
                };
                chosen.map(|sid| {
                    (
                        sid.clone(),
                        self.gain_of(person, now),
                        self.gates.grant(person, now),
                    )
                })
            })
            .collect();
        for (sid, received) in &mut self.received {
            if !playing.iter().any(|(played, _, _)| played == sid) {
                received.grant.set(None);
                received.source.set_gain(0.0);
                received.gain = 0.0;
            }
        }
        for (sid, gain, open) in playing {
            if let Some(received) = self.received.get_mut(&sid) {
                received.source.set_gain(gain);
                received.gain = gain;
                received.grant.set(open);
            }
        }
    }

    /// A play of a person started: the gate opens, and closes by itself after the lead-in, the
    /// length and the margin.
    fn announce(&mut self, person: AccountId, play: SoundPlayId, length: Duration) {
        let length = length.min(LONGEST_SOUND);
        if self.gates.announce(person, play, length, Instant::now()) {
            self.tell_later(gate_time(length), Message::GateDue);
        }
        self.sync_gains();
    }

    /// A play of a person ended: its gate closes after the margin at the latest.
    fn ended(&mut self, person: AccountId, play: SoundPlayId) {
        if self.gates.ended(person, play, Instant::now()) {
            self.tell_later(GATE_MARGIN, Message::GateDue);
        }
        self.sync_gains();
    }

    fn gate_due(&mut self) {
        self.gates.expire(Instant::now());
        self.sync_gains();
    }

    fn tell_later(&self, after: Duration, message: Message) {
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            tell(&commands, message);
        });
    }
}

fn tell(commands: &mpsc::WeakUnboundedSender<Command>, message: Message) {
    if let Some(commands) = commands.upgrade() {
        let _ = commands.send(Command::Soundboard(message));
    }
}

fn stereo(frame: &[i16; FRAME_SAMPLES]) -> [i16; BLOCK_SAMPLES] {
    let mut block = [0i16; BLOCK_SAMPLES];
    for (pair, sample) in block
        .as_chunks_mut::<PLAYOUT_CHANNELS>()
        .0
        .iter_mut()
        .zip(frame)
    {
        pair.fill(*sample);
    }
    block
}

fn frames(samples: &[i16]) -> impl Iterator<Item = [i16; FRAME_SAMPLES]> + '_ {
    samples.chunks(FRAME_SAMPLES).map(|part| {
        let mut frame = [0i16; FRAME_SAMPLES];
        frame[..part.len()].copy_from_slice(part);
        frame
    })
}

/// The frames of a sound and the silence after it: the mix of this device starts a source
/// only once it holds three blocks, so a clip of one frame is heard too.
fn with_tail(samples: &[i16]) -> impl Iterator<Item = [i16; FRAME_SAMPLES]> + '_ {
    frames(samples).chain(std::iter::repeat_n([0i16; FRAME_SAMPLES], TAIL_FRAMES))
}

/// The frames of a play, each as a pair: for the own ear the sound from the first frame, for
/// the source the lead-in of zeros, the sound and the silence after it.
fn with_lead_in(
    samples: &[i16],
) -> impl Iterator<Item = ([i16; FRAME_SAMPLES], [i16; FRAME_SAMPLES])> + '_ {
    let lead_in = std::iter::repeat_n([0i16; FRAME_SAMPLES], LEAD_FRAMES);
    with_tail(samples)
        .chain(lead_in.clone())
        .zip(lead_in.chain(with_tail(samples)))
}

async fn listen(
    ear: Weak<SourceHandle>,
    samples: Arc<[i16]>,
    commands: mpsc::WeakUnboundedSender<Command>,
    number: u64,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    for frame in with_tail(&samples) {
        tick.tick().await;
        let Some(ear) = ear.upgrade() else {
            return;
        };
        ear.push(&stereo(&frame));
    }
    tell(&commands, Message::Listened(number));
}

fn start_listen(
    number: u64,
    ear: SourceHandle,
    samples: Arc<[i16]>,
    runtime: &tokio::runtime::Handle,
    commands: mpsc::WeakUnboundedSender<Command>,
) -> Listening {
    let ear = Arc::new(ear);
    let task = runtime.spawn(listen(Arc::downgrade(&ear), samples, commands, number));
    Listening {
        play: Play { number, ear },
        _task: Task(Some(task)),
    }
}

fn quiet(frame: &[i16]) -> bool {
    frame
        .iter()
        .all(|sample| sample.unsigned_abs() <= QUIET_SAMPLE)
}

/// A frame of a received soundboard track in the hold: when it was received, whether it is
/// quiet, and whether a grant lets it play.
#[derive(Debug)]
struct Stored {
    frame: Vec<i16>,
    at: Instant,
    quiet: bool,
    granted: bool,
}

/// The frames of a received soundboard track that wait for a grant (ADR 0709). For each
/// received frame it gives the source exactly one frame: the received one, the oldest granted
/// one, or a quiet one. The granted frames are in front of those that wait.
#[derive(Debug, Default)]
struct SoundHold {
    frames: VecDeque<Stored>,
    /// The quiet frames received in a row, up to the last received frame.
    quiet_run: usize,
    /// The number of the grant that the hold acted on last.
    acted: Option<u32>,
    /// A frame that is not quiet was granted under that grant.
    heard: bool,
    /// That grant reached a play boundary after its end event.
    over: bool,
}

impl SoundHold {
    fn next(&mut self, frame: Vec<i16>, number: u32, phase: Phase, now: Instant) -> Vec<i16> {
        let quiet = quiet(&frame);
        let run_before = self.quiet_run;
        self.quiet_run = if quiet {
            run_before.saturating_add(1)
        } else {
            0
        };
        let mut front = self
            .frames
            .iter()
            .take_while(|stored| stored.granted)
            .count();
        while self
            .frames
            .get(front)
            .is_some_and(|stored| now.saturating_duration_since(stored.at) > HOLD_TIME)
        {
            self.frames.remove(front);
        }
        self.drop_quiet_waiting(front);
        if self.quiet_run >= BOUNDARY_FRAMES {
            self.frames.truncate(front);
        }
        if phase != Phase::Closed && self.acted != Some(number) {
            self.acted = Some(number);
            self.over = false;
            self.heard = false;
            for stored in self.frames.iter_mut().skip(front) {
                stored.granted = true;
                self.heard |= !stored.quiet;
            }
            front = self.frames.len();
        }
        if phase == Phase::Ending && self.heard && run_before.max(self.quiet_run) >= BOUNDARY_FRAMES
        {
            self.over = true;
        }
        let granted = phase == Phase::Running || (phase == Phase::Ending && !self.over);
        self.heard |= granted && !quiet;
        if phase == Phase::Closed {
            self.frames.drain(..front);
            front = 0;
        }
        if self.frames.is_empty() && (granted || quiet) {
            return frame;
        }
        let silence = vec![0; frame.len()];
        let stored = Stored {
            frame,
            at: now,
            quiet,
            granted,
        };
        if granted {
            self.frames.insert(front, stored);
        } else if !quiet || self.frames.len() > front {
            self.frames.push_back(stored);
        }
        if self.frames.front().is_some_and(|stored| stored.granted) {
            return self
                .frames
                .pop_front()
                .map_or(silence, |stored| stored.frame);
        }
        if self.frames.len() > HOLD_FRAMES {
            self.frames.pop_front();
            self.drop_quiet_waiting(0);
        }
        silence
    }

    /// The frames that wait, from `front` on, start with one that is not quiet.
    fn drop_quiet_waiting(&mut self, front: usize) {
        while self.frames.get(front).is_some_and(|stored| stored.quiet) {
            self.frames.remove(front);
        }
    }
}

/// Carries the frames of a received track into its source, which it holds weakly: the source
/// leaves the mix when its receiver is dropped, before this task ends. `clock` gives the time
/// at which a frame is received.
async fn carry<S: Stream<Item = AudioFrame<'static>> + Unpin>(
    mut stream: S,
    source: Weak<SourceHandle>,
    grant: Arc<Grant>,
    clock: impl Fn() -> Instant,
) {
    let mut hold = SoundHold::default();
    while let Some(frame) = stream.next().await {
        let Some(source) = source.upgrade() else {
            return;
        };
        let now = clock();
        let (number, phase) = grant.get(now);
        #[cfg(feature = "test-support")]
        if !quiet(&frame.data)
            && let Ok(mut loud_at) = grant.loud_at.lock()
        {
            loud_at.push(now);
        }
        #[cfg(feature = "test-support")]
        let run = hold.quiet_run;
        let frame = hold.next(frame.data.into_owned(), number, phase, now);
        #[cfg(feature = "test-support")]
        if hold.quiet_run == 0
            && run > 0
            && let Ok(mut runs) = grant.runs.lock()
        {
            runs.push(run);
        }
        #[cfg(feature = "test-support")]
        grant.waiting.store(
            hold.frames
                .iter()
                .filter(|stored| !stored.granted && !stored.quiet)
                .count(),
            Ordering::Relaxed,
        );
        source.push(&frame);
    }
}

/// A soundboard track that a participant of a person holds subscribed in the room now.
struct Current {
    sid: TrackSid,
    track: RemoteAudioTrack,
    publication: RemoteTrackPublication,
    joined: i64,
    identity: String,
}

fn current_tracks(room: Option<&Room>, person: AccountId) -> Vec<Current> {
    let Some(room) = room else {
        return Vec::new();
    };
    room.remote_participants()
        .into_iter()
        .filter(|(identity, _)| account_of(identity.as_str()) == Some(person))
        .flat_map(|(identity, participant)| {
            let joined = participant.joined_at();
            participant
                .track_publications()
                .into_values()
                .filter_map(move |publication| {
                    if publication.kind() != TrackKind::Audio || !takes(publication.source()) {
                        return None;
                    }
                    let Some(RemoteTrack::Audio(track)) = publication.track() else {
                        return None;
                    };
                    Some(Current {
                        sid: publication.sid(),
                        track,
                        publication,
                        joined,
                        identity: identity.as_str().to_owned(),
                    })
                })
        })
        .collect()
}

/// The own publication in the map of the participant now.
fn our_publication(room: &Room, id: &str) -> Option<LocalTrackPublication> {
    let publications = room.local_participant().track_publications();
    ours(
        publications.into_values().map(|publication| {
            let track = publication.track().map(|track| track.rtc_track().id());
            (publication, track)
        }),
        id,
    )
}

/// Gives the own track the intended mute state. Returns whether nothing is left to apply. On
/// the own publication the state is confirmed; while it is out of the map the track object
/// takes it, so that a publication of the call library carries it.
fn set_mute<S: Sink>(own: &Own<S>, room: Option<&Room>) -> bool {
    let Some(room) = room else {
        return true;
    };
    let Track::Published { track, id, .. } = &own.track else {
        return true;
    };
    let muted = own.muted();
    let Some(publication) = our_publication(room, id) else {
        if track.is_muted() != muted {
            if muted {
                track.mute();
            } else {
                track.unmute();
            }
        }
        return false;
    };
    let before = Seen::of(&publication);
    if publication.is_muted() != muted || own.mute_until.is_some() {
        if muted {
            publication.mute();
        } else {
            publication.unmute();
        }
    }
    let after = our_publication(room, id).map(|publication| Seen::of(&publication));
    mute_settled(&before, after.as_ref(), muted)
}

impl Engine {
    pub fn soundboard(&self, command: Soundboard) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::Asked(command)));
    }

    /// The soundboard of this engine now. Nothing when the engine has ended.
    #[cfg(feature = "test-support")]
    pub fn soundboard_check(
        &self,
    ) -> impl Future<Output = Option<SoundboardCheck>> + Send + 'static + use<> {
        let (reply, check) = oneshot::channel();
        self.soundboard_check_to(reply);
        async move { check.await.ok() }
    }

    /// Sends the soundboard of this engine to `reply` once the engine has taken every command
    /// that was given to it before.
    #[cfg(feature = "test-support")]
    pub(crate) fn soundboard_check_to(&self, reply: oneshot::Sender<SoundboardCheck>) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::Check(reply)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_withdraw(&self) {
        let _ = self.commands.send(Command::Soundboard(Message::Withdraw));
    }

    /// Gives the actor a running play whose end is never told; the answer holds its ear
    /// weakly.
    #[cfg(feature = "test-support")]
    pub fn soundboard_unended(
        &self,
        deadline: Instant,
    ) -> impl Future<Output = Option<Weak<SourceHandle>>> + Send + 'static + use<> {
        let (reply, ear) = oneshot::channel();
        let _ = self
            .commands
            .send(Command::Soundboard(Message::Unended(deadline, reply)));
        async move { ear.await.ok() }
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_lose(&self) {
        let _ = self.commands.send(Command::Soundboard(Message::Lose));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_hold_subscription(&self) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::HoldSubscription {
                every: false,
            }));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_hold_every_subscription(&self) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::HoldSubscription {
                every: true,
            }));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_publish_late(&self, wait: Duration, step: Duration) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::PublishLate(wait, step)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_release_subscription(&self) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::ReleaseSubscription(None)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_release_subscription_of(&self, sid: TrackSid) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::ReleaseSubscription(Some(sid))));
    }

    /// Holds the answer of the next publication of the own track: the release comes when its
    /// request starts.
    #[cfg(feature = "test-support")]
    pub fn soundboard_hold_answer(
        &self,
    ) -> impl Future<Output = Option<oneshot::Sender<()>>> + Send + 'static + use<> {
        let (told, release) = oneshot::channel();
        let _ = self
            .commands
            .send(Command::Soundboard(Message::HoldAnswer(told)));
        async move { release.await.ok() }
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_hold_dead(&self, held: bool) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::HoldDead(held)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_publish_dead(&self) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::PublishDead));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_silence_answer(&self) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::SilenceAnswer));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_delay_mute_changes(&self, delay: Duration) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::DelayMuteChanges(delay)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_unsettled_reads(&self, reads: u32) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::UnsettledReads(reads)));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_drop_received(&self, sid: TrackSid) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::DropReceived(sid)));
    }
}

/// Takes the first held entry that matches out of the hold, and leaves the others held.
#[cfg(feature = "test-support")]
fn release_first<T>(held: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> Vec<T> {
    held.iter()
        .position(matches)
        .map(|index| held.remove(index))
        .into_iter()
        .collect()
}

impl Actor {
    pub(super) fn tell_soundboard_allowed(&self, state: &mut EngineState) {
        let may_send = self.may_send(UNKNOWN_SOURCE);
        state.soundboard_allowed = allowed(self.room.is_some(), state.connection, may_send);
    }

    /// The permission of this participant changed, to one that allows the source Unknown or
    /// not, as the event carries it. The fact changes only when it differs. The own track
    /// follows only while the engine holds a publication of it, a request, or what the
    /// permission took (ADR 0709).
    pub(super) fn soundboard_permission(&mut self, may_send: bool) {
        let (connection, held) = {
            let state = self.state.borrow();
            (state.connection, state.soundboard_allowed)
        };
        let fact = allowed(self.room.is_some(), connection, may_send);
        if fact != held {
            self.change(|state| state.soundboard_allowed = fact);
        }
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        if matches!(own.track, Track::None)
            && !own.withdrawn
            && own.kept.is_none()
            && !own.dead_seen
        {
            return;
        }
        if may_send {
            if own.allow_again() {
                tracing::info!("the soundboard source is allowed again: a new track is published");
                self.publish_soundboard();
            }
        } else {
            tracing::info!("the soundboard source was taken away: the track is withdrawn");
            if own.withdraw() {
                self.publish_soundboard();
            }
            self.apply_soundboard_mute();
        }
        self.arm_soundboard_tick();
    }

    /// A room event after which the call library can hold an entry of a dead object again
    /// (ADR 0709): with no dead object it reads nothing.
    pub(super) fn soundboard_room_changed(&mut self) {
        if self
            .soundboard
            .own
            .as_ref()
            .is_none_or(|own| own.dead.is_empty())
        {
            return;
        }
        self.publish_soundboard();
        self.arm_soundboard_tick();
    }

    /// Unpublishes every entry of the map whose track is a dead object, also while the call
    /// library connects anew, before it publishes the entry again. Returns whether such an
    /// entry stays.
    fn soundboard_dead(&mut self) -> bool {
        let (Some(room), Some(own)) = (&self.room, &mut self.soundboard.own) else {
            return false;
        };
        if own.dead.is_empty() {
            return false;
        }
        let running = own.requested();
        let participant = room.local_participant();
        let found = dead_entries(
            &own.dead,
            participant
                .track_publications()
                .into_values()
                .filter_map(|publication| publication.track())
                .map(|track| {
                    let id = track.rtc_track().id();
                    (track, Some(id))
                }),
        );
        let mut stays = false;
        for track in found {
            let sid_before = track.sid();
            let entry =
                our_publication(room, &track.rtc_track().id()).map(|publication| publication.sid());
            let sid_after = track.sid();
            let Some(entry) = entry else {
                continue;
            };
            if running.as_deref() == Some(track.rtc_track().id().as_str()) {
                stays = true;
                continue;
            }
            #[cfg(feature = "test-support")]
            if self.soundboard.dead_held {
                stays = true;
                continue;
            }
            #[cfg(feature = "test-support")]
            if self.soundboard.unsettled_reads > 0 {
                self.soundboard.unsettled_reads -= 1;
                stays = true;
                continue;
            }
            if !unpublish_now(&entry, &sid_before, &sid_after) {
                stays = true;
                continue;
            }
            #[cfg(feature = "test-support")]
            self.soundboard.dead_unpublished.push(entry.clone());
            let participant = participant.clone();
            let mut unpublish =
                Box::pin(async move { participant.unpublish_track(&entry).await.map(|_| ()) });
            match (&mut unpublish).now_or_never() {
                Some(result) => {
                    if let Err(error) = result {
                        tracing::debug!(%error, "a dead soundboard entry was not unpublished");
                    }
                    tracing::info!("a dead soundboard publication was unpublished");
                }
                None => {
                    self.runtime.spawn(async move {
                        let _ = unpublish.await;
                    });
                    stays = true;
                }
            }
        }
        own.dead_seen = stays;
        stays
    }

    pub(super) fn soundboard(&mut self, message: Message) {
        match message {
            Message::Asked(asked) => {
                #[cfg(feature = "test-support")]
                self.soundboard.taken.push(asked.name());
                self.soundboard_asked(asked);
            }
            Message::Published(attempt, result) => self.soundboard_published(attempt, result),
            Message::Played(number) => {
                #[cfg(feature = "test-support")]
                for priming in &mut self.soundboard.primings {
                    if priming.1 == number
                        && self.soundboard.own.as_ref().is_some_and(|own| {
                            own.priming
                                .as_ref()
                                .is_some_and(|priming| priming.number == number)
                        })
                    {
                        priming.2 = true;
                    }
                }
                if let Some(own) = &mut self.soundboard.own
                    && own.played(number)
                {
                    self.apply_soundboard_mute();
                }
            }
            Message::Tick(at) => self.soundboard_tick(at),
            Message::GateDue => self.soundboard.gate_due(),
            #[cfg(feature = "test-support")]
            Message::MuteChanged => {
                self.soundboard.mute_rankings += 1;
                self.soundboard.sync_gains();
            }
            Message::Listened(number) => self.soundboard.listened(number),
            #[cfg(feature = "test-support")]
            Message::Check(reply) => {
                let _ = reply.send(self.soundboard_check());
            }
            #[cfg(feature = "test-support")]
            Message::Withdraw => {
                let publication = self.room.as_ref().and_then(|room| {
                    let id = self.soundboard.own.as_ref()?.track_id()?;
                    our_publication(room, id)
                });
                if let Some(publication) = publication {
                    self.withdraw(publication);
                }
            }
            #[cfg(feature = "test-support")]
            Message::Unended(deadline, reply) => {
                let ear = Arc::new(self.mixer.add(self.soundboard.volume));
                let _ = reply.send(Arc::downgrade(&ear));
                let own = self.soundboard.own_or_new(&self.runtime);
                own.play = Some(Running {
                    number: own.number,
                    ear,
                    deadline,
                });
            }
            #[cfg(feature = "test-support")]
            Message::Lose => {
                if let Some(own) = &mut self.soundboard.own {
                    own.lost_publication();
                }
                self.apply_soundboard_mute();
            }
            #[cfg(feature = "test-support")]
            Message::PublishLate(wait, step) => {
                let own = self.soundboard.own_or_new(&self.runtime);
                own.prepared = true;
                own.track = Track::Waiting {
                    until: later(Instant::now(), wait),
                };
                self.soundboard.step = Some(step);
                self.publish_soundboard();
            }
            #[cfg(feature = "test-support")]
            Message::HoldSubscription { every } => {
                self.soundboard.hold = Some(Hold {
                    every,
                    held: Vec::new(),
                });
            }
            #[cfg(feature = "test-support")]
            Message::ReleaseSubscription(sid) => {
                let released = match (sid, &mut self.soundboard.hold) {
                    (None, hold) => hold.take().map_or_else(Vec::new, |hold| hold.held),
                    (Some(sid), Some(hold)) => {
                        release_first(&mut hold.held, |(publication, _)| publication.sid() == sid)
                    }
                    (Some(_), None) => Vec::new(),
                };
                for (publication, identity) in released {
                    self.soundboard_take(publication, &identity);
                }
            }
            #[cfg(feature = "test-support")]
            Message::DropReceived(sid) => self.soundboard.drop_received(&sid),
            #[cfg(feature = "test-support")]
            Message::HoldAnswer(told) => self.soundboard.answer_hold = Some(told),
            #[cfg(feature = "test-support")]
            Message::HoldDead(held) => {
                self.soundboard.dead_held = held;
                if !held {
                    self.publish_soundboard();
                }
            }
            #[cfg(feature = "test-support")]
            Message::PublishDead => {
                let track = self
                    .soundboard
                    .own
                    .as_ref()
                    .and_then(|own| own.dead_tracks.last().cloned());
                if let (Some(track), Some(room)) = (track, &self.room) {
                    let participant = room.local_participant();
                    let options = TrackPublishOptions {
                        source: TrackSource::Unknown,
                        ..TrackPublishOptions::default()
                    };
                    self.runtime.spawn(async move {
                        let result = participant
                            .publish_track(LocalTrack::Audio(track), options)
                            .await;
                        tracing::info!(
                            published = result.is_ok(),
                            "a dead soundboard object was published again"
                        );
                    });
                }
            }
            #[cfg(feature = "test-support")]
            Message::SilenceAnswer => self.soundboard.answer_silent = true,
            #[cfg(feature = "test-support")]
            Message::UnsettledReads(reads) => self.soundboard.unsettled_reads = reads,
            #[cfg(feature = "test-support")]
            Message::DelayMuteChanges(delay) => self.soundboard.mute_delay = Some(delay),
        }
        self.arm_soundboard_tick();
    }

    fn soundboard_asked(&mut self, asked: Soundboard) {
        let board = &mut self.soundboard;
        match asked {
            Soundboard::Prepare => {
                board.own_or_new(&self.runtime).prepared = true;
                self.publish_soundboard();
            }
            Soundboard::Play(samples, asked) => {
                let pending = Pending::new(samples, asked);
                let own = board.own_or_new(&self.runtime);
                if !own.play_asked(pending, Instant::now()) {
                    tracing::info!("a soundboard play passed its time before it started");
                    self.apply_soundboard_mute();
                    return;
                }
                self.publish_soundboard();
                if !self.start_soundboard_play() {
                    self.apply_soundboard_mute();
                }
            }
            Soundboard::Stop => {
                if let Some(own) = &mut board.own {
                    own.stop();
                }
                board.listen = None;
                self.apply_soundboard_mute();
            }
            Soundboard::StopPlay => {
                if let Some(own) = &mut board.own {
                    own.stop();
                }
                self.apply_soundboard_mute();
            }
            Soundboard::Listen(samples) => {
                if self.joined() {
                    let board = &mut self.soundboard;
                    #[cfg(feature = "test-support")]
                    {
                        board.listen_started = Some(Instant::now());
                    }
                    board.plays += 1;
                    board.listen = Some(start_listen(
                        board.plays,
                        self.mixer.add(board.volume),
                        samples,
                        &self.runtime,
                        board.commands.clone(),
                    ));
                }
            }
            Soundboard::Volume(volume) => {
                board.volume = volume_of(volume);
                let running = board.own.iter().filter_map(|own| own.play.as_ref());
                let listening = board.listen.iter().map(|listening| &listening.play.ear);
                for ear in running.map(|play| &play.ear).chain(listening) {
                    ear.set_gain(board.volume);
                }
                board.sync_gains();
            }
            Soundboard::MutePerson(person, muted) => {
                if muted {
                    board.muted.insert(person);
                } else {
                    board.muted.remove(&person);
                }
                board.sync_gains();
            }
            Soundboard::Announce {
                person,
                play,
                length,
            } => {
                #[cfg(feature = "test-support")]
                board.announced.push((person, play, Instant::now()));
                board.announce(person, play, length);
                self.soundboard_settle(person, None);
            }
            Soundboard::Ended { person, play } => board.ended(person, play),
        }
    }

    fn arm_soundboard_tick(&mut self) {
        if let Some(own) = &mut self.soundboard.own
            && let Some(at) = own.arm(Instant::now())
        {
            let commands = self.soundboard.commands.clone();
            self.runtime.spawn(async move {
                tokio::time::sleep_until(at).await;
                tell(&commands, Message::Tick(at));
            });
        }
    }

    fn soundboard_tick(&mut self, at: Instant) {
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        own.ticked(at);
        if own.overdue(Instant::now()) {
            tracing::info!("a soundboard play did not end by its deadline");
            own.stop();
            self.apply_soundboard_mute();
        }
        if let Some(own) = &mut self.soundboard.own
            && own.end_unanswered(Instant::now())
        {
            tracing::info!("a soundboard publication had no answer by its deadline");
            if self.may_send(UNKNOWN_SOURCE)
                && let Some(own) = &mut self.soundboard.own
            {
                own.allow_again();
            }
            self.publish_soundboard();
            self.apply_soundboard_mute();
        }
        if self
            .soundboard
            .own
            .as_ref()
            .is_some_and(|own| matches!(own.track, Track::Waiting { .. }) || own.dead_seen)
        {
            self.publish_soundboard();
        }
        if self
            .soundboard
            .own
            .as_ref()
            .is_some_and(|own| own.mute_until.is_some())
        {
            self.retry_soundboard_mute();
        }
    }

    fn picture_publication_under_way(&self) -> bool {
        let state = self.state.borrow();
        let shares: Vec<ShareState> = state.own_shares.values().cloned().collect();
        let publishing = self
            .own_shares
            .values()
            .any(|share| matches!(share.picture, Publication::Publishing));
        let arriving = self
            .arriving
            .iter()
            .any(|track| matches!(track, Arriving::Picture(_)));
        picture_under_way(
            self.camera.as_ref().map(|_| &state.camera),
            self.controls.camera_held,
            &shares,
            publishing,
            arriving,
        )
    }

    /// Reads, in this order and with no wait between, the identifier of the own track, the
    /// state of the room, the map of the publications, the state of the room and the
    /// identifier again.
    fn soundboard_lost(&self) -> bool {
        let (Some(room), Some(own)) = (&self.room, &self.soundboard.own) else {
            return false;
        };
        let Track::Published { track, id, .. } = &own.track else {
            return false;
        };
        let sid_before = track.sid();
        let before = room.connection_state();
        let present = our_publication(room, id).is_some();
        let after = room.connection_state();
        let sid_after = track.sid();
        lost(
            &sid_before,
            before,
            present,
            after,
            &sid_after,
            self.connection(),
        )
    }

    /// Publishes the own track, once a connection holds and no picture publication is
    /// under way (ADR 0737). It stays until the connection ends or the publication is lost.
    fn publish_soundboard(&mut self) {
        let lost = self.soundboard_lost();
        let dead = self.soundboard_dead();
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        if lost {
            tracing::info!("the soundboard track is gone and is published again");
            own.lost_publication();
        }
        let waited = match own.track {
            Track::None => None,
            Track::Waiting { until } => Some(until),
            Track::Published { .. } => {
                own.prepared = false;
                return;
            }
            Track::Publishing { .. } => return,
        };
        if dead {
            let now = Instant::now();
            if wait_goes_on(now, waited, own.prepared, own.pending.is_some()) {
                own.track = Track::Waiting {
                    until: waited.unwrap_or_else(|| later(now, WAIT_LIMIT)),
                };
            } else {
                own.end_wait();
            }
            return;
        }
        let kept = own.kept.is_some();
        let in_map = match (&own.kept, &self.room) {
            (Some(kept), Some(room)) => our_publication(room, &kept.id).is_some(),
            _ => false,
        };
        if object_step(kept, in_map) == Object::Take {
            tracing::info!("the kept soundboard track is published");
            own.take_kept();
            if !self.start_soundboard_play() {
                self.apply_soundboard_mute();
            }
            return;
        }
        let now = Instant::now();
        own.drop_spent(now);
        if !wait_goes_on(now, waited, own.prepared, own.pending.is_some()) {
            own.end_wait();
            return;
        }
        let connection = connection_now(
            self.connection(),
            self.room.as_ref().map(|room| room.connection_state()),
        );
        let under_way = self.picture_publication_under_way();
        #[cfg(feature = "test-support")]
        self.soundboard.guards.push(under_way);
        let step = next_step(
            connection,
            self.joined(),
            under_way,
            self.may_send(UNKNOWN_SOURCE),
        );
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        match step {
            Step::Wait => {
                own.track = Track::Waiting {
                    until: waited.unwrap_or_else(|| later(now, WAIT_LIMIT)),
                };
                return;
            }
            Step::Nothing => {
                own.end_wait();
                return;
            }
            Step::Publish => {}
        }
        let until = publish_until(now, waited);
        if now >= until {
            own.end_wait();
            return;
        }
        let Some(room) = &self.room else {
            return;
        };
        let participant = room.local_participant();
        #[cfg(feature = "test-support")]
        {
            self.soundboard.beside = Some(
                participant
                    .track_publications()
                    .values()
                    .map(|publication| publication.source())
                    .collect(),
            );
        }
        #[cfg(feature = "test-support")]
        if let Some(step) = self.soundboard.step.take() {
            std::thread::sleep(step);
        }
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        let made = own.attempt_by(until, Instant::now(), || {
            let source = own_source();
            let track = own_track(&source);
            (Arc::new(source), track)
        });
        let Some((attempt, track)) = made else {
            return;
        };
        let options = TrackPublishOptions {
            source: TrackSource::Unknown,
            audio_encoding: Some(AudioEncoding {
                max_bitrate: BITRATE,
            }),
            dtx: false,
            red: false,
            ..TrackPublishOptions::default()
        };
        let commands = self.soundboard.commands.clone();
        #[cfg(feature = "test-support")]
        let held = self.soundboard.answer_hold.take();
        #[cfg(feature = "test-support")]
        let silent = held.is_some() && std::mem::take(&mut self.soundboard.answer_silent);
        #[cfg(feature = "test-support")]
        {
            self.soundboard.microphone_at_request =
                matches!(self.publication, Publication::None).then_some(self.publish_generation);
        }
        self.runtime.spawn(async move {
            #[cfg(feature = "test-support")]
            let released = held.map(|told| {
                let (release, released) = oneshot::channel::<()>();
                let _ = told.send(release);
                released
            });
            let result = publish_by(until, || {
                participant.publish_track(LocalTrack::Audio(track), options)
            })
            .await;
            #[cfg(feature = "test-support")]
            if let Some(released) = released {
                let _ = released.await;
                if silent {
                    return;
                }
            }
            tell(&commands, Message::Published(attempt, result));
        });
        self.arm_soundboard_tick();
    }

    fn soundboard_published(
        &mut self,
        attempt: u64,
        result: Result<LocalTrackPublication, String>,
    ) {
        #[cfg(feature = "test-support")]
        {
            let during = self
                .soundboard
                .microphone_at_request
                .take()
                .is_some_and(|generation| {
                    generation != self.publish_generation
                        && !matches!(self.publication, Publication::None)
                });
            self.soundboard.microphone_during.push(during);
        }
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        let current =
            matches!(own.track, Track::Publishing { attempt: held, .. } if held == attempt);
        if current && own.refused == Some(attempt) {
            if let Ok(publication) = &result {
                tracing::info!(track = %publication.sid(),
                    "the answer to a soundboard publication came after its source was taken away");
            }
            own.refused_answer(result.is_ok());
            if self.may_send(UNKNOWN_SOURCE)
                && let Some(own) = &mut self.soundboard.own
            {
                own.allow_again();
            }
            self.publish_soundboard();
            self.apply_soundboard_mute();
            return;
        }
        match result {
            Ok(publication) if current => {
                tracing::info!(track = %publication.sid(), "the soundboard track was published");
                #[cfg(feature = "test-support")]
                self.soundboard.published_muted.push(publication.is_muted());
                let Some(own) = &mut self.soundboard.own else {
                    return;
                };
                let primes = own.answered();
                if !self.start_soundboard_play() && !(primes && self.prime_soundboard()) {
                    self.apply_soundboard_mute();
                }
            }
            Ok(publication) => {
                tracing::info!(track = %publication.sid(),
                    "the answer to a soundboard publication of a closed connection is dropped");
            }
            Err(error) if current => {
                tracing::info!(%error, "the soundboard track was not published");
                own.end_wait();
            }
            Err(_) => {}
        }
    }

    fn start_soundboard_play(&mut self) -> bool {
        let now = Instant::now();
        let board = &mut self.soundboard;
        let Some(own) = &mut board.own else {
            return false;
        };
        if !own.can_start(now) {
            own.drop_spent(now);
            return false;
        }
        let room = self.room.as_ref();
        let mut settled = true;
        #[cfg(feature = "test-support")]
        let unmuted = own
            .track_id()
            .and_then(|id| our_publication(room?, id))
            .is_some_and(|publication| !publication.is_muted());
        let started = own.start(self.mixer.add(board.volume), now, |own| {
            settled = set_mute(own, room);
        });
        #[cfg(feature = "test-support")]
        if started {
            board.play_unmutes.push((now, unmuted));
        }
        self.settle_soundboard_mute(settled);
        started
    }

    fn prime_soundboard(&mut self) -> bool {
        let room = self.room.as_ref();
        let Some(own) = &mut self.soundboard.own else {
            return false;
        };
        let mut settled = true;
        let primed = own.prime(Instant::now(), |own| {
            settled = set_mute(own, room);
        });
        #[cfg(feature = "test-support")]
        if primed
            && let Some(own) = &self.soundboard.own
            && let (Track::Published { id, .. }, Some(priming)) = (&own.track, &own.priming)
        {
            self.soundboard
                .primings
                .push((id.clone(), priming.number, false));
        }
        if primed {
            tracing::info!("the soundboard track is primed");
            self.settle_soundboard_mute(settled);
        }
        primed
    }

    /// Gives the own track the intended mute state. While it is not settled, as while the call
    /// library publishes the track again, the tick applies it again.
    fn apply_soundboard_mute(&mut self) {
        let settled = self.set_soundboard_mute();
        self.settle_soundboard_mute(settled);
    }

    fn settle_soundboard_mute(&mut self, settled: bool) {
        let Some(own) = &mut self.soundboard.own else {
            return;
        };
        if settled {
            own.mute_until = None;
        } else if own.mute_until.is_none() {
            own.mute_until = Some(later(Instant::now(), MUTE_LIMIT));
        }
    }

    fn retry_soundboard_mute(&mut self) {
        let room = self.room.as_ref();
        if let Some(own) = &mut self.soundboard.own {
            own.retry_mute(Instant::now(), |own| set_mute(own, room));
        }
    }

    fn set_soundboard_mute(&self) -> bool {
        self.soundboard
            .own
            .as_ref()
            .is_none_or(|own| set_mute(own, self.room.as_ref()))
    }

    /// A soundboard track of another person was subscribed. The event names the person only:
    /// the call library can tell a subscription after its publication was removed, or added
    /// again, and the received tracks of that person follow the room.
    pub(super) fn soundboard_received(
        &mut self,
        track: &RemoteAudioTrack,
        publication: RemoteTrackPublication,
        identity: &str,
    ) {
        let _ = track;
        #[cfg(feature = "test-support")]
        if let Some(hold) = &mut self.soundboard.hold
            && (hold.every || hold.held.is_empty())
        {
            hold.held.push((publication, identity.to_owned()));
            return;
        }
        self.soundboard_take(publication, identity);
    }

    fn soundboard_take(&mut self, publication: RemoteTrackPublication, identity: &str) {
        let Some(person) = account_of(identity) else {
            publication.set_subscribed(false);
            return;
        };
        self.soundboard_settle(person, Some(&publication.sid()));
    }

    /// Makes the received tracks of a person those that the room holds now, each from the
    /// track object that the room holds. The track of the event is numbered by it, or keeps
    /// its number.
    fn soundboard_settle(&mut self, person: AccountId, event: Option<&TrackSid>) {
        let current = current_tracks(self.room.as_ref(), person);
        let board = &mut self.soundboard;
        let sids: Vec<TrackSid> = current.iter().map(|track| track.sid.clone()).collect();
        let held: Vec<TrackSid> = board
            .received
            .iter()
            .filter(|(_, received)| received.person == person)
            .map(|(sid, _)| sid.clone())
            .collect();
        let plan = receive_plan(&sids, &held, event);
        if plan == Plan::default() {
            return;
        }
        let mut dropped = HashMap::new();
        for sid in &plan.drop {
            if let Some(received) = board.received.remove(sid) {
                dropped.insert(sid.clone(), received.arrival);
            }
        }
        let (given, counter) = arrivals(&plan, event, &dropped, board.arrivals);
        board.arrivals = counter;
        for sid in plan.build {
            let (Some(current), Some(arrival)) = (
                current.iter().find(|track| track.sid == sid),
                given.get(&sid).copied(),
            ) else {
                continue;
            };
            let source = Arc::new(self.mixer.add(0.0));
            let stream = NativeAudioStream::new(
                current.track.rtc_track(),
                SAMPLE_RATE as i32,
                PLAYOUT_CHANNELS as i32,
            );
            let grant = Granting::new(Instant::now());
            let task = self.runtime.spawn(carry(
                stream,
                Arc::downgrade(&source),
                grant.shared.clone(),
                Instant::now,
            ));
            board.received.insert(
                sid,
                Received {
                    person,
                    joined: current.joined,
                    identity: current.identity.clone(),
                    arrival,
                    muted: MuteOf::Publication(current.publication.clone()),
                    source,
                    task,
                    gain: 0.0,
                    grant,
                },
            );
        }
        board.sync_gains();
    }

    /// The mute state of a soundboard publication of another person changed. Only a person
    /// with more than one received track is ranked again.
    pub(super) fn soundboard_mute_changed(
        &mut self,
        participant: &RemoteParticipant,
        publication: &TrackPublication,
    ) {
        #[cfg(feature = "test-support")]
        if publication.kind() == TrackKind::Audio
            && takes(publication.source())
            && let Some(muted) = self.soundboard.mute_event
        {
            let event = (publication.sid(), muted, Instant::now());
            self.soundboard.remote_mutes.push(event);
        }
        let people = self
            .soundboard
            .received
            .values()
            .map(|received| received.person);
        let read = || {
            (publication.kind() == TrackKind::Audio && takes(publication.source()))
                .then(|| account_of(participant.identity().as_str()))
                .flatten()
        };
        let Some(person) = ranked_on_mute(people, read) else {
            return;
        };
        let mut of_person = self
            .soundboard
            .received
            .values()
            .filter(|received| received.person == person);
        if of_person.nth(1).is_none() {
            return;
        }
        #[cfg(feature = "test-support")]
        {
            self.soundboard.mute_events += 1;
            if let Some(muted) = self.soundboard.mute_event {
                self.soundboard
                    .mute_changes
                    .push((publication.sid(), muted));
            }
            if let Some(delay) = self.soundboard.mute_delay {
                self.soundboard.tell_later(delay, Message::MuteChanged);
                return;
            }
            self.soundboard.mute_rankings += 1;
        }
        self.soundboard.sync_gains();
    }

    #[cfg(feature = "test-support")]
    fn soundboard_check(&self) -> SoundboardCheck {
        let publications = self.room.as_ref().map_or_else(Vec::new, |room| {
            room.local_participant()
                .track_publications()
                .into_values()
                .collect()
        });
        let mut own: Vec<_> = publications
            .iter()
            .map(|publication| {
                (
                    publication.name(),
                    publication.source(),
                    publication.is_muted(),
                )
            })
            .collect();
        own.sort_by(|a, b| a.0.cmp(&b.0));
        let mut soundboard: Vec<_> = publications
            .iter()
            .filter(|publication| publication.name() == TRACK_NAME)
            .map(|publication| {
                (
                    publication.sid(),
                    publication.track().map(|track| track.rtc_track().id()),
                )
            })
            .collect();
        soundboard.sort_by(|a, b| a.0.cmp(&b.0));
        let mut sids: Vec<_> = publications
            .iter()
            .map(|publication| (publication.name(), publication.sid()))
            .collect();
        sids.sort();
        let connected = connection_now(
            self.connection(),
            self.room.as_ref().map(|room| room.connection_state()),
        ) == Connection::Connected;
        let held = self.soundboard.own.as_ref();
        let track = held.and_then(|own| match &own.track {
            Track::Publishing { track, .. } | Track::Published { track, .. } => {
                Some(track.rtc_track().id())
            }
            Track::None | Track::Waiting { .. } => None,
        });
        let mut by_sid: Vec<_> = self.soundboard.received.iter().collect();
        by_sid.sort_by(|a, b| a.0.cmp(b.0));
        let received = by_sid
            .iter()
            .map(|(_, received)| (received.person, received.gain))
            .collect();
        let received_tracks = by_sid
            .iter()
            .map(|(sid, received)| (received.person, (*sid).clone()))
            .collect();
        let arrivals = by_sid
            .iter()
            .map(|(_, received)| match received.arrival {
                Arrival::Seen => None,
                Arrival::Told(number) => Some(number),
            })
            .collect();
        let mut remote: Vec<_> = self.room.as_ref().map_or_else(Vec::new, |room| {
            room.remote_participants()
                .into_values()
                .flat_map(|participant| participant.track_publications().into_values())
                .filter(|publication| {
                    publication.source() == TrackSource::Unknown
                        && publication.kind() == livekit::prelude::TrackKind::Audio
                })
                .map(|publication| (publication.sid(), publication.is_subscribed()))
                .collect()
        });
        remote.sort();
        let mut remote_muted: Vec<_> = self.room.as_ref().map_or_else(Vec::new, |room| {
            room.remote_participants()
                .into_values()
                .flat_map(|participant| participant.track_publications().into_values())
                .filter(|publication| {
                    publication.source() == TrackSource::Unknown
                        && publication.kind() == livekit::prelude::TrackKind::Audio
                })
                .map(|publication| (publication.sid(), publication.is_muted()))
                .collect()
        });
        remote_muted.sort();
        SoundboardCheck {
            own,
            soundboard,
            track,
            player: held.map(|own| own.number),
            playing: held.is_some_and(|own| own.play.is_some()),
            priming: held.is_some_and(|own| own.priming.is_some()),
            beside: self.soundboard.beside.clone(),
            received,
            taken: self.soundboard.taken.clone(),
            guards: self.soundboard.guards.clone(),
            published_muted: self.soundboard.published_muted.clone(),
            unclosed: self.soundboard.gates.unclosed(),
            listening: self.soundboard.listen.is_some(),
            publications: sids,
            connected,
            attempts: held.map_or(0, |own| own.attempt),
            received_tracks,
            arrivals,
            remote,
            held_subscriptions: self
                .soundboard
                .hold
                .iter()
                .flat_map(|hold| &hold.held)
                .map(|(publication, _)| publication.sid())
                .collect(),
            listened: self.soundboard.listened.clone(),
            quiet_runs: by_sid
                .iter()
                .map(|(_, received)| {
                    received
                        .grant
                        .shared
                        .runs
                        .lock()
                        .map(|runs| runs.clone())
                        .unwrap_or_default()
                })
                .collect(),
            held_loud: by_sid
                .iter()
                .map(|(_, received)| received.grant.shared.waiting.load(Ordering::Relaxed))
                .collect(),
            loud_at: by_sid
                .iter()
                .map(|(_, received)| {
                    received
                        .grant
                        .shared
                        .loud_at
                        .lock()
                        .map(|loud_at| loud_at.clone())
                        .unwrap_or_default()
                })
                .collect(),
            voice_at: self
                .remotes
                .values()
                .filter_map(|remote| Some((remote.account_id?, remote.level.loud_at())))
                .collect(),
            microphone_during: self.soundboard.microphone_during.clone(),
            primings: self
                .soundboard
                .primings
                .iter()
                .map(|(id, _, ended)| (id.clone(), *ended))
                .collect(),
            dead_unpublished: self.soundboard.dead_unpublished.clone(),
            remote_muted,
            unsettled_reads: self.soundboard.unsettled_reads,
            mute_events: self.soundboard.mute_events,
            mute_rankings: self.soundboard.mute_rankings,
            mute_changes: self.soundboard.mute_changes.clone(),
            announced: self.soundboard.announced.clone(),
            play_unmutes: self.soundboard.play_unmutes.clone(),
            remote_mutes: self.soundboard.remote_mutes.clone(),
            refreshed_tokens: self.soundboard.refreshed_tokens.clone(),
            at: Instant::now(),
        }
    }
}

#[cfg(test)]
#[path = "soundboard_tests.rs"]
mod tests;
