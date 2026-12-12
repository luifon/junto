//! A sound of a soundboard that the person plays in the call of this device (ADR 0524). The
//! server is asked first; the samples are read and the engine sends them only after its
//! answer. Only the newest request starts, and only while no stop came after it and the server
//! has not ended its play.

use std::collections::VecDeque;
use std::sync::Arc;

use junto_client_core::api::ApiError;
use junto_client_core::protocol::events::Cursor;
use junto_client_core::protocol::ids::{CallId, ServerId, SoundPlayId, StreamEpoch};
use junto_client_core::protocol::soundboard::{PlaySound, ServerSound, SoundKind, SoundPlayed};
use junto_client_core::sound_cache::SoundCache;
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use tokio::sync::oneshot;

/// A sound to play and where its samples are read.
#[derive(Debug, Clone)]
pub enum SoundToPlay {
    /// A sound of the soundboard of the person. Its name stays on the device.
    User {
        board: UserSoundboard,
        sound: UserSound,
    },
    /// A sound of the soundboard of the server, read from the cache of its files.
    Server {
        cache: SoundCache,
        sound: ServerSound,
    },
    /// Samples that a test gives, played as a sound of the person.
    #[cfg(test)]
    Samples(Arc<[i16]>),
}

impl SoundToPlay {
    pub(crate) fn request(&self, call_id: CallId) -> PlaySound {
        match self {
            Self::User { sound, .. } => user_request(call_id, sound),
            Self::Server { sound, .. } => PlaySound {
                call_id,
                kind: SoundKind::Server,
                sound_id: Some(sound.id),
                emoji: None,
                duration_ms: None,
            },
            #[cfg(test)]
            Self::Samples(samples) => PlaySound {
                call_id,
                kind: SoundKind::User,
                sound_id: None,
                emoji: None,
                duration_ms: Some(u32::try_from(samples.len() / 48).unwrap_or(u32::MAX).max(1)),
            },
        }
    }

    /// The samples, after the file passed its checks again. `None` when the file is gone or
    /// fails them.
    pub(crate) fn samples(&self, server_id: ServerId) -> Option<Arc<[i16]>> {
        let samples = match self {
            Self::User { board, sound } => board.samples(sound.id).ok(),
            Self::Server { cache, sound } => cache.samples(server_id, sound).ok().flatten(),
            #[cfg(test)]
            Self::Samples(samples) => Some(samples.to_vec()),
        };
        samples.filter(|samples| !samples.is_empty()).map(Arc::from)
    }
}

/// The request for a sound of the person: its emoji and its duration, not its name.
fn user_request(call_id: CallId, sound: &UserSound) -> PlaySound {
    PlaySound {
        call_id,
        kind: SoundKind::User,
        sound_id: None,
        emoji: sound.emoji.clone(),
        duration_ms: Some(sound.duration_ms),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    #[error("this device is in no call")]
    NotInCall,
    /// The server refused the play; the error carries its reason.
    #[error(transparent)]
    Refused(ApiError),
    /// The state of the microphone that the play followed did not reach the server, which
    /// would refuse the play: it was not sent. The error is the one of the report.
    #[error("the state of the microphone did not reach the server: {0}")]
    StateNotTold(ApiError),
    /// The server accepted the play and the file could not be read: the play was stopped.
    #[error("the file of the sound could not be read")]
    Unreadable,
    /// A newer play, a stop, a mute or a block came before the request was sent: it was not
    /// sent.
    #[error("a newer play, a stop or a close of the microphone came first")]
    Cancelled,
    #[error("the call ended")]
    Ended,
}

pub(crate) type PlayReply = oneshot::Sender<Result<SoundPlayId, PlayError>>;

/// The answer of the server to a play request, with the samples when it accepted, for the
/// session to start.
pub(crate) struct Answered {
    /// The number of the request in the session.
    pub number: u64,
    pub answer: Result<SoundPlayed, ApiError>,
    /// `None` after a refusal, or when the file could not be read.
    pub samples: Option<Arc<[i16]>>,
    /// The reply, when the session did not take it with the acceptance.
    pub reply: Option<PlayReply>,
}

/// A play that the server accepted and whose file is read now. The session holds its reply,
/// so a stop or the end of the call tells the server and ends the reply without the file.
pub(crate) struct Reading {
    pub number: u64,
    pub play_id: SoundPlayId,
    pub reply: PlayReply,
}

/// The play of this device: the identifier of the server, the position of the change that
/// started it when the server named one, the history that was current when it was accepted,
/// and the number of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OwnSound {
    pub play_id: SoundPlayId,
    pub cursor: Option<Cursor>,
    pub epoch: Option<StreamEpoch>,
    pub engine_play: u64,
}

/// The plays that were stated and are stated no more that are kept.
const ENDED_KEPT: usize = 32;
/// The histories that were replaced that are kept.
const EPOCHS_KEPT: usize = 8;

/// What the participant of this device states of its play in one history: from the events,
/// the states of the call and the reloads alike. The statement of a play can arrive before
/// the answer to its request, and its end too.
#[derive(Debug, Default)]
pub(crate) struct Stated {
    now: Option<SoundPlayId>,
    /// The position of the newest statement.
    at: Option<Cursor>,
    /// Plays that were stated and are stated no more, the newest last.
    ended: VecDeque<SoundPlayId>,
}

impl Stated {
    /// Takes a statement of the state at `at`. A statement older than the newest one tells
    /// nothing new. The caller gives statements of one history only.
    pub fn take(&mut self, stated: Option<SoundPlayId>, at: Cursor) {
        if self
            .at
            .is_some_and(|newest| newest.epoch == at.epoch && newest.position > at.position)
        {
            return;
        }
        self.at = Some(at);
        if self.now != stated {
            if let Some(was) = self.now {
                if self.ended.len() == ENDED_KEPT {
                    self.ended.pop_front();
                }
                self.ended.push_back(was);
            }
            self.now = stated;
        }
    }

    /// Whether the server ended `play`, whose own change ends at `cursor`: a statement ended
    /// it after it stated it, or a statement after that change shows no play or another one.
    /// A position of another history is neither earlier nor later.
    pub fn ended(&self, play: SoundPlayId, cursor: Option<Cursor>) -> bool {
        self.ended.contains(&play)
            || (self.now != Some(play)
                && cursor.is_some_and(|cursor| {
                    self.at
                        .is_some_and(|at| at.epoch == cursor.epoch && at.position > cursor.position)
                }))
    }
}

/// The request that the session asked for last and has not started, with the number of
/// fences of the sound when the person asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending {
    number: u64,
    stopped: bool,
    fences: u64,
}

/// What the session does with an accepted play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Acceptance {
    /// The engine sends it.
    Start,
    /// It is not sent; `stop` tells whether the server is told to stop it: it was stopped
    /// before its answer, a newer request followed it, which the server may refuse, or its
    /// answer is of a history that was replaced.
    Drop { stop: bool },
}

/// The plays of the session: the newest request, the running play and the statements of the
/// current history.
#[derive(Debug, Default)]
pub(crate) struct Plays {
    asked: u64,
    pending: Option<Pending>,
    running: Option<OwnSound>,
    /// The history whose statements are taken.
    epoch: Option<StreamEpoch>,
    /// The history that the event stream showed last. It can be older than `epoch`, which a
    /// read of the session can tell before the stream does.
    stream: Option<StreamEpoch>,
    /// The histories that were shown replaced, the newest last.
    replaced: VecDeque<StreamEpoch>,
    stated: Stated,
}

impl Plays {
    /// A new request, asked when the sound had `fences` fences: its number. An older request
    /// that waits does not start any more.
    pub fn ask(&mut self, fences: u64) -> u64 {
        self.asked += 1;
        self.pending = Some(Pending {
            number: self.asked,
            stopped: false,
            fences,
        });
        self.asked
    }

    /// Whether the request `number` is still to be sent while the sound has `fences` fences:
    /// it is the newest, and no stop and no fence (a mute, a block) came after it. One that
    /// is not sent does not start.
    pub fn sends(&mut self, number: u64, fences: u64) -> bool {
        let sends = self.pending.is_some_and(|pending| {
            pending.number == number && !pending.stopped && pending.fences == fences
        });
        if !sends && self.pending.is_some_and(|pending| pending.number == number) {
            self.pending = None;
        }
        sends
    }

    /// The request `number` got no play: the server refused it, or its file was not read.
    pub fn unanswered(&mut self, number: u64) {
        self.pending.take_if(|pending| pending.number == number);
    }

    /// The server accepted the request `number`, and the sound has `fences` fences. It starts
    /// when it is the newest request, no stop and no fence came after it, its answer is not
    /// of a replaced history, and the server has not ended it.
    pub fn accepted(
        &mut self,
        number: u64,
        play_id: SoundPlayId,
        cursor: Option<Cursor>,
        fences: u64,
    ) -> Acceptance {
        let Some(pending) = self.pending.filter(|pending| pending.number == number) else {
            return Acceptance::Drop { stop: true };
        };
        self.pending = None;
        let replaced = cursor.is_some_and(|cursor| self.replaced.contains(&cursor.epoch));
        if pending.stopped || pending.fences != fences || replaced {
            Acceptance::Drop { stop: true }
        } else if self.stated.ended(play_id, cursor) {
            Acceptance::Drop { stop: false }
        } else {
            Acceptance::Start
        }
    }

    /// The engine sends the play `play_id` as `engine_play`, in place of the play that ran.
    pub fn started(&mut self, play_id: SoundPlayId, cursor: Option<Cursor>, engine_play: u64) {
        self.running = Some(OwnSound {
            play_id,
            cursor,
            epoch: cursor.map(|cursor| cursor.epoch).or(self.epoch),
            engine_play,
        });
    }

    /// A stop of the person: the running play, which the caller stops; a request that waits
    /// does not start.
    pub fn stop(&mut self) -> Option<OwnSound> {
        if let Some(pending) = &mut self.pending {
            pending.stopped = true;
        }
        self.running.take()
    }

    /// The engine ended its play `engine_play`: the running play when it is that one.
    pub fn engine_ended(&mut self, engine_play: u64) -> Option<OwnSound> {
        self.running.take_if(|own| own.engine_play == engine_play)
    }

    /// A read that the session made now, its join answer or a state that it asked for, is of
    /// the history `epoch`: it is the history from now on. The statements of another one are
    /// dropped, and the running play is returned, for the caller to stop, when it was
    /// accepted in another history.
    pub fn epoch(&mut self, epoch: StreamEpoch) -> Option<OwnSound> {
        if self.replaced.contains(&epoch) {
            return None;
        }
        match self.epoch.replace(epoch) {
            Some(was) if was == epoch => return None,
            Some(was) => self.retire(was),
            None => {}
        }
        self.stated = Stated::default();
        self.running.take_if(|own| own.epoch != Some(epoch))
    }

    fn retire(&mut self, epoch: StreamEpoch) {
        if self.replaced.contains(&epoch) {
            return;
        }
        if self.replaced.len() == EPOCHS_KEPT {
            self.replaced.pop_front();
        }
        self.replaced.push_back(epoch);
    }

    /// The event stream holds a state of `epoch`. That replaces no history: the stream can
    /// still be in a history older than one that a read of the session told.
    pub fn streamed(&mut self, epoch: StreamEpoch) {
        self.stream = Some(epoch);
        self.epoch.get_or_insert(epoch);
    }

    /// The event stream reloaded into `epoch`: the history that it held before was replaced.
    /// The history of the plays follows when it was the one of the stream. Returns the
    /// running play, for the caller to stop, as [`Plays::epoch`] does.
    pub fn reloaded(&mut self, epoch: StreamEpoch) -> Option<OwnSound> {
        let was = self.stream.replace(epoch);
        let follows = self.epoch.is_none() || self.epoch == was;
        if let Some(was) = was.filter(|was| *was != epoch) {
            self.retire(was);
        }
        if follows { self.epoch(epoch) } else { None }
    }

    /// Takes a statement of the participant of this device at `at`. A statement of another
    /// history than the current one is dropped. Returns the running play when the server
    /// ended it.
    pub fn stated(&mut self, stated: Option<SoundPlayId>, at: Cursor) -> Option<OwnSound> {
        self.stream.get_or_insert(at.epoch);
        if *self.epoch.get_or_insert(at.epoch) != at.epoch {
            return None;
        }
        self.stated.take(stated, at);
        let stated = &self.stated;
        self.running
            .take_if(|own| stated.ended(own.play_id, own.cursor))
    }

    #[cfg(test)]
    pub fn running(&self) -> Option<OwnSound> {
        self.running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(epoch: StreamEpoch, position: u64) -> Cursor {
        Cursor { epoch, position }
    }

    #[test]
    fn a_play_ends_when_a_statement_without_it_follows_one_with_it() {
        let epoch = StreamEpoch::generate();
        let (first, second) = (SoundPlayId::generate(), SoundPlayId::generate());
        let (first_at, second_at) = (Some(at(epoch, 100)), Some(at(epoch, 200)));
        let mut stated = Stated::default();
        stated.take(None, at(epoch, 10));
        assert!(!stated.ended(first, first_at));
        stated.take(Some(first), at(epoch, 90));
        stated.take(Some(first), at(epoch, 110));
        assert!(!stated.ended(first, first_at));
        stated.take(None, at(epoch, 120));
        assert!(stated.ended(first, first_at));
        assert!(stated.ended(first, None));
        stated.take(Some(second), at(epoch, 190));
        assert!(stated.ended(first, first_at));
        assert!(!stated.ended(second, second_at));
        stated.take(Some(first), at(epoch, 210));
        assert!(stated.ended(second, second_at));
    }

    /// A state after the change of the play that shows no play ends it, also when no
    /// statement showed it; a state at that change, an older state, an older statement after
    /// a newer one, a state of another history and an answer without a position do not.
    #[test]
    fn a_state_from_after_the_change_of_the_play_without_the_play_ends_it() {
        let epoch = StreamEpoch::generate();
        let play = SoundPlayId::generate();
        let answer = Some(at(epoch, 500));
        let mut stated = Stated::default();
        stated.take(None, at(epoch, 400));
        assert!(!stated.ended(play, answer));
        stated.take(Some(play), at(epoch, 600));
        stated.take(None, at(epoch, 450));
        assert!(!stated.ended(play, answer), "an older statement was taken");
        let mut reloaded = Stated::default();
        reloaded.take(None, at(epoch, 500));
        assert!(!reloaded.ended(play, answer));
        reloaded.take(None, at(epoch, 501));
        assert!(reloaded.ended(play, answer));
        assert!(!reloaded.ended(play, None));
        let mut restarted = Stated::default();
        restarted.take(None, at(StreamEpoch::generate(), 1_000));
        assert!(!restarted.ended(play, answer));
    }

    /// The play commits at position N, its timer ends it at N + 1, and another event commits
    /// at N + 2. A client that missed the start and holds a state at N + 1 does not start
    /// the play, whose answer names its own change N.
    #[test]
    fn a_play_that_ended_before_the_held_state_does_not_start() {
        let epoch = StreamEpoch::generate();
        let change = |change: u64| at(epoch, (change << 16) | 0xffff);
        let mut plays = Plays::default();
        let number = plays.ask(0);
        assert_eq!(plays.stated(None, change(41)), None);
        assert_eq!(plays.stated(None, change(43)), None);
        assert_eq!(
            plays.accepted(number, SoundPlayId::generate(), Some(change(42)), 0),
            Acceptance::Drop { stop: false },
            "a play that the held state ended started"
        );
        let number = plays.ask(0);
        assert_eq!(
            plays.accepted(number, SoundPlayId::generate(), Some(change(43)), 0),
            Acceptance::Start
        );
    }

    /// An answer without a position starts; only a statement of the play and then one
    /// without it, or a stop, ends it.
    #[test]
    fn an_answer_without_a_position_starts_and_ends_by_the_statements() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        assert_eq!(plays.stated(None, at(epoch, 900)), None);
        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(plays.accepted(number, id, None, 0), Acceptance::Start);
        plays.started(id, None, 4);
        assert_eq!(plays.stated(None, at(epoch, 950)), None);
        assert_eq!(plays.stated(Some(id), at(epoch, 960)), None);
        assert_eq!(
            plays
                .stated(None, at(epoch, 970))
                .map(|own| own.engine_play),
            Some(4)
        );
    }

    /// Positions of two histories are never compared. A change of the history drops the
    /// statements of the old one and returns a play accepted in it; a statement or an answer
    /// of the old history after the change starts nothing; an answer of a new history with
    /// only statements of the old one starts.
    #[test]
    fn positions_of_two_histories_are_never_compared() {
        let (old, new) = (StreamEpoch::generate(), StreamEpoch::generate());
        let mut plays = Plays::default();
        assert_eq!(plays.epoch(old), None);
        assert_eq!(plays.stated(None, at(old, 900)), None);
        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(number, id, Some(at(new, 10)), 0),
            Acceptance::Start,
            "an answer of a new history was compared with a statement of the old one"
        );
        plays.started(id, Some(at(new, 10)), 1);
        assert_eq!(plays.epoch(new), None);

        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(number, id, Some(at(new, 20)), 0),
            Acceptance::Start
        );
        plays.started(id, Some(at(new, 20)), 2);
        let newest = StreamEpoch::generate();
        assert_eq!(
            plays.epoch(newest).map(|own| own.engine_play),
            Some(2),
            "a play of the replaced history goes on"
        );
        let waiting = plays.ask(0);
        assert_eq!(plays.stated(Some(id), at(new, 30)), None);
        assert_eq!(
            plays.accepted(waiting, SoundPlayId::generate(), Some(at(new, 40)), 0),
            Acceptance::Drop { stop: true },
            "an answer of a replaced history started"
        );
        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(number, id, Some(at(newest, 5)), 0),
            Acceptance::Start
        );
        plays.started(id, Some(at(newest, 5)), 3);
        assert_eq!(plays.stated(None, at(new, 1_000)), None);
        assert_eq!(plays.running().map(|own| own.engine_play), Some(3));
        assert_eq!(
            plays.stated(None, at(newest, 6)).map(|own| own.engine_play),
            Some(3)
        );
    }

    /// Plays A, B and C are asked for and C is answered first: it starts. The late answers of
    /// A, before any statement, and of B, after the statements of A, B and C, and an answer
    /// that comes after the statement of a newer play, start nothing and replace nothing.
    #[test]
    fn only_the_newest_request_starts_and_a_late_answer_replaces_nothing() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let (a, b, c) = (plays.ask(0), plays.ask(0), plays.ask(0));
        let ids = [
            SoundPlayId::generate(),
            SoundPlayId::generate(),
            SoundPlayId::generate(),
        ];
        assert_eq!(
            plays.accepted(c, ids[2], Some(at(epoch, 300)), 0),
            Acceptance::Start
        );
        plays.started(ids[2], Some(at(epoch, 300)), 7);
        assert_eq!(
            plays.accepted(a, ids[0], Some(at(epoch, 100)), 0),
            Acceptance::Drop { stop: true },
            "the late answer of an older request started"
        );
        for (index, id) in ids.iter().enumerate() {
            let position = 100 * (u64::try_from(index).unwrap() + 1);
            assert_eq!(plays.stated(Some(*id), at(epoch, position)), None);
        }
        assert_eq!(
            plays.accepted(b, ids[1], Some(at(epoch, 200)), 0),
            Acceptance::Drop { stop: true }
        );
        assert_eq!(plays.running().map(|own| own.engine_play), Some(7));

        let d = plays.ask(0);
        let newer = SoundPlayId::generate();
        assert_eq!(
            plays
                .stated(Some(newer), at(epoch, 500))
                .map(|own| own.engine_play),
            Some(7)
        );
        let late = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(d, late, Some(at(epoch, 450)), 0),
            Acceptance::Drop { stop: false },
            "an answer after the statement of a newer play started"
        );
    }

    /// A stop between the request and its answer: the play does not start and the server is
    /// told to stop it. A stop while one play runs and a newer one waits ends both. A request
    /// that a newer one or a stop followed before it was sent is not sent.
    #[test]
    fn a_stop_while_a_play_waits_for_its_answer_cancels_it() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let first = plays.ask(0);
        assert!(plays.sends(first, 0));
        assert_eq!(plays.stop(), None);
        assert_eq!(
            plays.accepted(first, SoundPlayId::generate(), Some(at(epoch, 10)), 0),
            Acceptance::Drop { stop: true }
        );

        let running = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(running, id, Some(at(epoch, 20)), 0),
            Acceptance::Start
        );
        plays.started(id, Some(at(epoch, 20)), 3);
        let waiting = plays.ask(0);
        assert_eq!(plays.stop().map(|own| own.engine_play), Some(3));
        assert_eq!(
            plays.accepted(waiting, SoundPlayId::generate(), Some(at(epoch, 30)), 0),
            Acceptance::Drop { stop: true }
        );
        assert_eq!(plays.running(), None);

        let replaced = plays.ask(0);
        let newest = plays.ask(0);
        assert!(!plays.sends(replaced, 0));
        plays.stop();
        assert!(!plays.sends(newest, 0));
    }

    /// A reload that shows no play stops the running one, and one during a request that waits
    /// keeps it from starting, also when no statement showed the play.
    #[test]
    fn a_reload_without_the_play_stops_it_or_keeps_it_from_starting() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(number, id, Some(at(epoch, 50)), 0),
            Acceptance::Start
        );
        plays.started(id, Some(at(epoch, 50)), 1);
        assert_eq!(plays.stated(None, at(epoch, 40)), None);
        assert_eq!(
            plays.stated(None, at(epoch, 60)).map(|own| own.engine_play),
            Some(1)
        );

        let number = plays.ask(0);
        let id = SoundPlayId::generate();
        assert_eq!(plays.stated(None, at(epoch, 90)), None);
        assert_eq!(
            plays.accepted(number, id, Some(at(epoch, 80)), 0),
            Acceptance::Drop { stop: false }
        );
    }

    /// A fence of the sound (a mute, a block) after a request keeps it from being sent, and
    /// from starting when it was sent; a request asked after the fence starts.
    #[test]
    fn a_fence_after_a_request_keeps_it_from_being_sent_or_started() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let waiting = plays.ask(3);
        assert!(
            !plays.sends(waiting, 4),
            "a play from before a mute was sent"
        );
        let sent = plays.ask(4);
        assert!(plays.sends(sent, 4));
        assert_eq!(
            plays.accepted(sent, SoundPlayId::generate(), Some(at(epoch, 10)), 5),
            Acceptance::Drop { stop: true },
            "a play from before a mute started"
        );
        let after = plays.ask(5);
        assert_eq!(
            plays.accepted(after, SoundPlayId::generate(), Some(at(epoch, 20)), 5),
            Acceptance::Start
        );
    }

    #[test]
    fn the_request_of_a_sound_of_the_person_has_no_name_and_no_identifier() {
        let sound = UserSound {
            id: junto_client_core::protocol::ids::SoundId::generate(),
            name: "Private name".to_owned(),
            emoji: Some("🔔".to_owned()),
            file: "x.wav".to_owned(),
            duration_ms: 1_250,
            added_unix: 0,
        };
        let request = user_request(CallId::generate(), &sound);
        let text = serde_json::to_string(&request).unwrap();
        assert!(!text.contains("Private name"), "{text}");
        assert_eq!(request.duration_ms, Some(1_250));
        assert_eq!(request.sound_id, None);
        assert_eq!(request.kind, SoundKind::User);
    }
}
