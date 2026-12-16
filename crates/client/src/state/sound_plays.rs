//! The plays of the soundboard in the call of this device, from the two events of a play
//! (ADR 0524): the media engine hears the sound of another person only while the server
//! announced a play of that person (ADR 0709).

use std::time::Duration;

use gpui::Context;
use junto_client_core::live::Notice;
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::events::Event;
use junto_client_core::protocol::ids::{AccountId, CallId, ServerId};

use super::soundboard::BoardCommand;

impl super::AppState {
    /// A notice of a server: a play that starts or ends in the call of this device goes to
    /// the media engine.
    pub(super) fn sound_plays_noticed(
        &mut self,
        server_id: ServerId,
        notice: &Notice,
        _cx: &mut Context<Self>,
    ) {
        let Notice::Event { event, .. } = notice else {
            return;
        };
        match event.as_ref() {
            Event::CallSoundStarted {
                call_id,
                place,
                account_id,
                sound,
                duration_ms,
            } if self.of_own_call(server_id, *call_id, place, *account_id) => {
                self.board_engine(BoardCommand::Announce {
                    server_id,
                    call_id: *call_id,
                    person: *account_id,
                    play: sound.play_id,
                    length: Duration::from_millis(u64::from(*duration_ms)),
                });
            }
            Event::CallSoundEnded {
                call_id,
                place,
                account_id,
                play_id,
            } if self.of_own_call(server_id, *call_id, place, *account_id) => {
                self.board_engine(BoardCommand::Ended {
                    server_id,
                    call_id: *call_id,
                    person: *account_id,
                    play: *play_id,
                });
            }
            _ => {}
        }
    }

    /// A play of another person in the call of this device. The own track is never received,
    /// so a play of the person of this device opens no gate.
    fn of_own_call(
        &self,
        server_id: ServerId,
        call_id: CallId,
        place: &CallPlace,
        person: AccountId,
    ) -> bool {
        let Some(call) = self
            .known
            .media
            .calls
            .call
            .as_ref()
            .filter(|call| call.target.server_id == server_id && call.target.place == *place)
        else {
            return false;
        };
        self.client
            .server(server_id)
            .and_then(|server| server.live().view().model)
            .is_some_and(|model| {
                model.account.id != person
                    && model.call_at(&call.target.place).map(|held| held.id) == Some(call_id)
            })
    }
}
