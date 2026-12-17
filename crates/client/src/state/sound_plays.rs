//! The plays of the soundboard in the call of this device, from the two events of a play
//! (ADR 0524): the tiles show who plays, and the media engine hears the sound of another
//! person only while the server announced a play of that person (ADR 0709).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::Context;
use junto_client_core::live::Notice;
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::events::Event;
use junto_client_core::protocol::ids::{AccountId, CallId, ServerId, SoundId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlayingSound, SoundKind};

use super::soundboard::BoardCommand;

/// A play ends by the clock of this device this long after the end of its sound, when its
/// end event has not come (ADR 0524).
pub const END_MARGIN: Duration = Duration::from_millis(370);

/// The play that one person of the call of this device runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningPlay {
    pub play_id: SoundPlayId,
    pub kind: SoundKind,
    pub sound_id: Option<SoundId>,
    pub emoji: Option<String>,
    pub ends: Instant,
}

/// The running plays of the people of the call of this device, by person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundPlays {
    plays: HashMap<AccountId, RunningPlay>,
}

impl SoundPlays {
    /// A play starts: it replaces a running play of the same person.
    pub fn started(
        &mut self,
        person: AccountId,
        sound: &PlayingSound,
        duration_ms: u32,
        now: Instant,
    ) -> Instant {
        let ends = now + Duration::from_millis(u64::from(duration_ms)) + END_MARGIN;
        self.plays.insert(
            person,
            RunningPlay {
                play_id: sound.play_id,
                kind: sound.kind,
                sound_id: sound.sound_id,
                emoji: sound.emoji.clone(),
                ends,
            },
        );
        ends
    }

    /// A play ends: only the running play of that identifier.
    pub fn ended(&mut self, person: AccountId, play_id: SoundPlayId) -> bool {
        if self
            .plays
            .get(&person)
            .is_some_and(|play| play.play_id == play_id)
        {
            self.plays.remove(&person);
            return true;
        }
        false
    }

    /// Ends the plays whose time and margin have passed. Returns whether one ended.
    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.plays.len();
        self.plays.retain(|_, play| play.ends > now);
        self.plays.len() != before
    }

    /// Keeps the plays of the people who are still in the call.
    pub fn keep_people(&mut self, inside: impl Fn(AccountId) -> bool) -> bool {
        let before = self.plays.len();
        self.plays.retain(|person, _| inside(*person));
        self.plays.len() != before
    }

    pub fn clear(&mut self) {
        self.plays.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.plays.is_empty()
    }

    /// The running play of a person.
    pub fn of(&self, person: AccountId) -> Option<&RunningPlay> {
        self.plays.get(&person)
    }

    /// The play that the tile of a person shows: none while a block of the microphone of the
    /// person is shown.
    pub fn shown(&self, person: AccountId, blocked: bool) -> Option<&RunningPlay> {
        self.of(person).filter(|_| !blocked)
    }
}

impl super::AppState {
    /// A notice of a server: a play that starts or ends in the call of this device is marked
    /// on the tile of its person and goes to the media engine; a snapshot that replaces the
    /// state of the server of the call drops every mark.
    pub(super) fn sound_plays_noticed(
        &mut self,
        server_id: ServerId,
        notice: &Notice,
        cx: &mut Context<Self>,
    ) {
        let event = match notice {
            Notice::Event { event, .. } => event,
            Notice::Reloaded { .. } => {
                if !self.known.soundboard.plays.is_empty()
                    && self.own_call_server() == Some(server_id)
                {
                    self.known.soundboard.plays.clear();
                    cx.notify();
                }
                return;
            }
            _ => return,
        };
        match event.as_ref() {
            Event::CallSoundStarted {
                call_id,
                place,
                account_id,
                sound,
                duration_ms,
            } => {
                let Some(own) = self.own_call_account(server_id, *call_id, place) else {
                    return;
                };
                let ends = self.known.soundboard.plays.started(
                    *account_id,
                    sound,
                    *duration_ms,
                    Instant::now(),
                );
                self.end_marks_at(ends, cx);
                // The own track is never received, so a play of the person of this device
                // opens no gate.
                if *account_id == own {
                    self.own_play_noticed(sound.play_id, false);
                } else {
                    self.board_engine(BoardCommand::Announce {
                        server_id,
                        call_id: *call_id,
                        person: *account_id,
                        play: sound.play_id,
                        length: Duration::from_millis(u64::from(*duration_ms)),
                    });
                }
                cx.notify();
            }
            Event::CallSoundEnded {
                call_id,
                place,
                account_id,
                play_id,
            } => {
                let Some(own) = self.own_call_account(server_id, *call_id, place) else {
                    return;
                };
                if self.known.soundboard.plays.ended(*account_id, *play_id) {
                    cx.notify();
                }
                if *account_id == own {
                    self.own_play_noticed(*play_id, true);
                    cx.notify();
                } else {
                    self.board_engine(BoardCommand::Ended {
                        server_id,
                        call_id: *call_id,
                        person: *account_id,
                        play: *play_id,
                    });
                }
            }
            _ => {}
        }
    }

    fn own_call_server(&self) -> Option<ServerId> {
        self.known
            .media
            .calls
            .call
            .as_ref()
            .map(|call| call.target.server_id)
    }

    /// The account of this device on the server, when the call of this event is the call of
    /// this device.
    fn own_call_account(
        &self,
        server_id: ServerId,
        call_id: CallId,
        place: &CallPlace,
    ) -> Option<AccountId> {
        let call = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .filter(|call| call.target.server_id == server_id && call.target.place == *place)?;
        let model = self.client.server(server_id)?.live().view().model?;
        (model.call_at(&call.target.place).map(|held| held.id) == Some(call_id))
            .then_some(model.account.id)
    }

    /// The marks end by the clock of this device at the end of their play and its margin.
    fn end_marks_at(&mut self, ends: Instant, cx: &mut Context<Self>) {
        let wait = ends.saturating_duration_since(Instant::now());
        let timer = cx.background_executor().timer(wait);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.known.soundboard.plays.expire(Instant::now()) {
                    this.reconcile_soundboard();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Follows a change of the state: a person who left the call loses the mark. The marks
    /// of a call that the device left were dropped with it.
    pub(super) fn reconcile_sound_plays(&mut self) {
        if self.known.soundboard.plays.is_empty() {
            return;
        }
        let Some(call) = self.known.media.calls.call.as_ref() else {
            self.known.soundboard.plays.clear();
            return;
        };
        let inside: Vec<AccountId> = self
            .client
            .server(call.target.server_id)
            .and_then(|server| server.live().view().model)
            .and_then(|model| {
                model.call_at(&call.target.place).map(|held| {
                    held.participants
                        .iter()
                        .map(|participant| participant.account_id)
                        .collect()
                })
            })
            .unwrap_or_default();
        self.known
            .soundboard
            .plays
            .keep_people(|person| inside.contains(&person));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(emoji: Option<&str>) -> PlayingSound {
        PlayingSound {
            play_id: SoundPlayId::generate(),
            kind: SoundKind::Server,
            sound_id: Some(SoundId::generate()),
            emoji: emoji.map(str::to_owned),
        }
    }

    #[test]
    fn a_start_marks_the_person_and_a_new_start_replaces_the_play() {
        let mut plays = SoundPlays::default();
        let (ana, ben) = (AccountId::generate(), AccountId::generate());
        let now = Instant::now();
        let first = sound(Some("🎺"));
        plays.started(ana, &first, 1_000, now);
        assert_eq!(plays.of(ana).map(|play| play.play_id), Some(first.play_id));
        assert_eq!(
            plays.of(ana).and_then(|play| play.emoji.clone()),
            Some("🎺".to_owned())
        );
        assert!(plays.of(ben).is_none());
        let second = sound(None);
        plays.started(ana, &second, 2_000, now);
        assert_eq!(plays.of(ana).map(|play| play.play_id), Some(second.play_id));
        assert_eq!(plays.of(ana).and_then(|play| play.emoji.clone()), None);
    }

    #[test]
    fn an_end_of_the_same_play_ends_it_and_an_end_of_another_play_changes_nothing() {
        let mut plays = SoundPlays::default();
        let ana = AccountId::generate();
        let older = sound(None);
        let running = sound(None);
        plays.started(ana, &older, 1_000, Instant::now());
        plays.started(ana, &running, 1_000, Instant::now());
        assert!(!plays.ended(ana, older.play_id));
        assert_eq!(
            plays.of(ana).map(|play| play.play_id),
            Some(running.play_id)
        );
        assert!(!plays.ended(AccountId::generate(), running.play_id));
        assert!(plays.of(ana).is_some());
        assert!(plays.ended(ana, running.play_id));
        assert!(plays.of(ana).is_none());
    }

    #[test]
    fn the_own_clock_ends_a_play_at_its_length_and_the_margin() {
        let mut plays = SoundPlays::default();
        let ana = AccountId::generate();
        let start = Instant::now();
        let ends = plays.started(ana, &sound(None), 1_000, start);
        assert_eq!(ends, start + Duration::from_millis(1_370));
        assert!(!plays.expire(start + Duration::from_millis(1_369)));
        assert!(plays.of(ana).is_some());
        assert!(plays.expire(start + Duration::from_millis(1_370)));
        assert!(plays.of(ana).is_none());
    }

    #[test]
    fn a_shown_block_of_the_microphone_hides_the_mark() {
        let mut plays = SoundPlays::default();
        let ana = AccountId::generate();
        plays.started(ana, &sound(Some("🎺")), 5_000, Instant::now());
        assert!(plays.shown(ana, false).is_some());
        assert!(plays.shown(ana, true).is_none());
        assert!(plays.of(ana).is_some());
    }

    #[test]
    fn a_person_who_leaves_loses_the_mark() {
        let mut plays = SoundPlays::default();
        let (ana, ben) = (AccountId::generate(), AccountId::generate());
        plays.started(ana, &sound(None), 5_000, Instant::now());
        plays.started(ben, &sound(None), 5_000, Instant::now());
        assert!(plays.keep_people(|person| person == ben));
        assert!(plays.of(ana).is_none());
        assert!(plays.of(ben).is_some());
        plays.clear();
        assert!(plays.is_empty());
    }
}
