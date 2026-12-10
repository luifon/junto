//! A sound of a soundboard that the person plays in the call of this device (ADR 0524). The
//! server is asked first; the samples are read and the engine sends them only after its
//! answer. Only the newest request starts, and only while no stop came after it and the server
//! has not ended its play.

use std::collections::VecDeque;
use std::sync::Arc;

use junto_client_core::api::ApiError;
use junto_client_core::protocol::events::Cursor;
use junto_client_core::protocol::ids::{CallId, ServerId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlaySound, ServerSound, SoundKind};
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
        }
    }

    /// The samples, after the file passed its checks again. `None` when the file is gone or
    /// fails them.
    pub(crate) fn samples(&self, server_id: ServerId) -> Option<Arc<[i16]>> {
        let samples = match self {
            Self::User { board, sound } => board.samples(sound.id).ok(),
            Self::Server { cache, sound } => cache.samples(server_id, sound).ok().flatten(),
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
    /// The server accepted the play and the file could not be read: the play was stopped.
    #[error("the file of the sound could not be read")]
    Unreadable,
    #[error("the call ended")]
    Ended,
}

pub(crate) type PlayReply = oneshot::Sender<Result<SoundPlayId, PlayError>>;

/// A play that the server accepted, with its samples, for the session to start.
pub(crate) struct Accepted {
    /// The number of the request in the session.
    pub number: u64,
    pub play_id: SoundPlayId,
    /// The position from which the server shows the play.
    pub cursor: Cursor,
    pub samples: Arc<[i16]>,
    pub reply: PlayReply,
}

/// The play of this device: the identifier of the server, the position from which the server
/// shows it, and the number of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OwnSound {
    pub play_id: SoundPlayId,
    pub cursor: Cursor,
    pub engine_play: u64,
}

/// The plays that were stated and are stated no more that are kept.
const ENDED_KEPT: usize = 32;

/// What the participant of this device states of its play: from the events, the states of
/// the call and the reloads alike. The statement of a play can arrive before the answer to its
/// request, and its end too.
#[derive(Debug, Default)]
pub(crate) struct Stated {
    now: Option<SoundPlayId>,
    /// The position of the newest statement.
    at: Option<Cursor>,
    /// Plays that were stated and are stated no more, the newest last.
    ended: VecDeque<SoundPlayId>,
}

impl Stated {
    /// Takes a statement of the state at `at`. A statement older than the newest one of the
    /// same history tells nothing new.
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

    /// Whether the server ended `play`, which it shows from `cursor` on: a statement ended
    /// it after it stated it, or a statement at or after `cursor` shows no play or another
    /// one. A statement of another history is read as after the play.
    pub fn ended(&self, play: SoundPlayId, cursor: Cursor) -> bool {
        self.ended.contains(&play)
            || (self.now != Some(play)
                && self
                    .at
                    .is_some_and(|at| at.epoch != cursor.epoch || at.position >= cursor.position))
    }
}

/// The request that the session asked for last and has not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending {
    number: u64,
    stopped: bool,
}

/// What the session does with an accepted play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Acceptance {
    /// The engine sends it.
    Start,
    /// It is not sent; `stop` tells whether the server is told to stop it: it was stopped
    /// before its answer, or a newer request followed it, which the server may refuse.
    Drop { stop: bool },
}

/// The plays of the session: the newest request, the running play and the statements.
#[derive(Debug, Default)]
pub(crate) struct Plays {
    asked: u64,
    pending: Option<Pending>,
    running: Option<OwnSound>,
    stated: Stated,
}

impl Plays {
    /// A new request: its number. An older request that waits does not start any more.
    pub fn ask(&mut self) -> u64 {
        self.asked += 1;
        self.pending = Some(Pending {
            number: self.asked,
            stopped: false,
        });
        self.asked
    }

    /// The server accepted the request `number`. It starts when it is the newest request, no
    /// stop came after it, and the server has not ended it.
    pub fn accepted(&mut self, number: u64, play_id: SoundPlayId, cursor: Cursor) -> Acceptance {
        let Some(pending) = self.pending.filter(|pending| pending.number == number) else {
            return Acceptance::Drop { stop: true };
        };
        self.pending = None;
        if pending.stopped {
            Acceptance::Drop { stop: true }
        } else if self.stated.ended(play_id, cursor) {
            Acceptance::Drop { stop: false }
        } else {
            Acceptance::Start
        }
    }

    /// The engine sends `own`, in place of the play that ran.
    pub fn started(&mut self, own: OwnSound) {
        self.running = Some(own);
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

    /// Takes a statement of the participant of this device at `at`. Returns the running play
    /// when the server ended it.
    pub fn stated(&mut self, stated: Option<SoundPlayId>, at: Cursor) -> Option<OwnSound> {
        self.stated.take(stated, at);
        let stated = &self.stated;
        self.running
            .take_if(|own| stated.ended(own.play_id, own.cursor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use junto_client_core::protocol::ids::StreamEpoch;

    fn at(epoch: StreamEpoch, position: u64) -> Cursor {
        Cursor { epoch, position }
    }

    #[test]
    fn a_play_ends_when_a_statement_without_it_follows_one_with_it() {
        let epoch = StreamEpoch::generate();
        let (first, second) = (SoundPlayId::generate(), SoundPlayId::generate());
        let (first_at, second_at) = (at(epoch, 100), at(epoch, 200));
        let mut stated = Stated::default();
        stated.take(None, at(epoch, 10));
        assert!(!stated.ended(first, first_at));
        stated.take(Some(first), at(epoch, 90));
        stated.take(Some(first), at(epoch, 110));
        assert!(!stated.ended(first, first_at));
        stated.take(None, at(epoch, 120));
        assert!(stated.ended(first, first_at));
        stated.take(Some(second), at(epoch, 190));
        assert!(stated.ended(first, first_at));
        assert!(!stated.ended(second, second_at));
        stated.take(Some(first), at(epoch, 210));
        assert!(stated.ended(second, second_at));
    }

    /// A state at or after the position of the answer that shows no play ends it, also when
    /// no statement showed it; an older state, or an older statement after a newer one,
    /// does not.
    #[test]
    fn a_state_from_after_the_answer_without_the_play_ends_it() {
        let epoch = StreamEpoch::generate();
        let play = SoundPlayId::generate();
        let answer = at(epoch, 500);
        let mut stated = Stated::default();
        stated.take(None, at(epoch, 400));
        assert!(!stated.ended(play, answer));
        stated.take(Some(play), at(epoch, 600));
        stated.take(None, at(epoch, 450));
        assert!(!stated.ended(play, answer), "an older statement was taken");
        let mut reloaded = Stated::default();
        reloaded.take(None, at(epoch, 500));
        assert!(reloaded.ended(play, answer));
        let mut restarted = Stated::default();
        restarted.take(None, at(StreamEpoch::generate(), 1));
        assert!(restarted.ended(play, answer));
    }

    fn own(play_id: SoundPlayId, cursor: Cursor, engine_play: u64) -> OwnSound {
        OwnSound {
            play_id,
            cursor,
            engine_play,
        }
    }

    /// Plays A, B and C are asked for and C is answered first: it starts. The late answers of
    /// A, before any statement, and of B, after the statements of A, B and C, and an answer
    /// that comes after the statement of a newer play, start nothing and replace nothing.
    #[test]
    fn only_the_newest_request_starts_and_a_late_answer_replaces_nothing() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let (a, b, c) = (plays.ask(), plays.ask(), plays.ask());
        let ids = [
            SoundPlayId::generate(),
            SoundPlayId::generate(),
            SoundPlayId::generate(),
        ];
        assert_eq!(plays.accepted(c, ids[2], at(epoch, 300)), Acceptance::Start);
        plays.started(own(ids[2], at(epoch, 300), 7));
        assert_eq!(
            plays.accepted(a, ids[0], at(epoch, 100)),
            Acceptance::Drop { stop: true },
            "the late answer of an older request started"
        );
        for (index, id) in ids.iter().enumerate() {
            let position = 100 * (u64::try_from(index).unwrap() + 1);
            assert_eq!(plays.stated(Some(*id), at(epoch, position)), None);
        }
        assert_eq!(
            plays.accepted(b, ids[1], at(epoch, 200)),
            Acceptance::Drop { stop: true }
        );
        assert_eq!(plays.running.map(|own| own.engine_play), Some(7));

        let d = plays.ask();
        let newer = SoundPlayId::generate();
        assert_eq!(
            plays.stated(Some(newer), at(epoch, 500)),
            Some(own(ids[2], at(epoch, 300), 7))
        );
        let late = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(d, late, at(epoch, 450)),
            Acceptance::Drop { stop: false },
            "an answer after the statement of a newer play started"
        );
    }

    /// A stop between the request and its answer: the play does not start and the server is
    /// told to stop it. A stop while one play runs and a newer one waits ends both.
    #[test]
    fn a_stop_while_a_play_waits_for_its_answer_cancels_it() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let first = plays.ask();
        assert_eq!(plays.stop(), None);
        assert_eq!(
            plays.accepted(first, SoundPlayId::generate(), at(epoch, 10)),
            Acceptance::Drop { stop: true }
        );

        let running = plays.ask();
        let id = SoundPlayId::generate();
        assert_eq!(
            plays.accepted(running, id, at(epoch, 20)),
            Acceptance::Start
        );
        plays.started(own(id, at(epoch, 20), 3));
        let waiting = plays.ask();
        assert_eq!(plays.stop(), Some(own(id, at(epoch, 20), 3)));
        assert_eq!(
            plays.accepted(waiting, SoundPlayId::generate(), at(epoch, 30)),
            Acceptance::Drop { stop: true }
        );
        assert_eq!(plays.running, None);
    }

    /// A reload that shows no play stops the running one, and one during a request that waits
    /// keeps it from starting, also when no statement showed the play.
    #[test]
    fn a_reload_without_the_play_stops_it_or_keeps_it_from_starting() {
        let epoch = StreamEpoch::generate();
        let mut plays = Plays::default();
        let number = plays.ask();
        let id = SoundPlayId::generate();
        assert_eq!(plays.accepted(number, id, at(epoch, 50)), Acceptance::Start);
        plays.started(own(id, at(epoch, 50), 1));
        assert_eq!(plays.stated(None, at(epoch, 40)), None);
        assert_eq!(
            plays.stated(None, at(epoch, 60)),
            Some(own(id, at(epoch, 50), 1))
        );

        let number = plays.ask();
        let id = SoundPlayId::generate();
        assert_eq!(plays.stated(None, at(epoch, 90)), None);
        assert_eq!(
            plays.accepted(number, id, at(epoch, 80)),
            Acceptance::Drop { stop: false }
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
