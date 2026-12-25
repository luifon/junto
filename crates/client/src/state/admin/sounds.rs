//! The page "Soundboard" of the administration (ADR 0524, ADR 0709): the sounds of the
//! server are no collection of the client core. The page reads them when it opens, after
//! each request of the person, and when an event of the server tells a change. The events of
//! the sounds go only to holders of "use soundboard", so a person who holds only "manage
//! soundboard" sees the changes of others when the page is read again.

use std::path::PathBuf;

use gpui::{AppContext as _, Context};
use junto_client_core::api::ApiError;
use junto_client_core::flow::FlowError;
use junto_client_core::live::Notice;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::events::Event;
use junto_client_core::protocol::ids::{ServerId, SoundId};
use junto_client_core::protocol::soundboard::{self, ChangeServerSound, ServerSound, SoundLabel};

use super::{AdminOpen, AdminPage, AskKind};
use crate::state::AppState;
use crate::state::board::{Import, import_file};
use crate::text;

/// The reason of a refusal of the server, as the page states it.
fn told(error: &ApiError) -> String {
    text::flow_error(&FlowError::from(error))
}

/// The sounds of the server whose page is open, as the page read them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Sounds {
    #[default]
    Reading,
    Read(Vec<ServerSound>),
    Failed(String),
}

/// What the page holds beside the state of the server.
#[derive(Default)]
pub struct SoundList {
    pub(crate) shown: Option<ServerId>,
    pub(crate) sounds: Sounds,
    /// The import of a chosen file for a new sound, and why the last one was refused.
    pub(crate) import: Option<Import>,
    pub(crate) import_refused: Option<String>,
    /// The sound whose form of a new name or whose emoji choices are open, with the name and
    /// the emoji that the page showed when they opened: a change of it replaces them.
    seen: Option<(SoundId, SoundLabel)>,
    reads: u64,
    imports: u64,
}

/// The answer to a request of the page, with the list of the sounds when the request read
/// it to tell which conflict the server meant.
struct Answered {
    refused: Option<String>,
    list: Option<Result<Vec<ServerSound>, ()>>,
    /// The name and the emoji that the person now sees of a sound that changed meanwhile.
    seen: Option<(SoundId, SoundLabel)>,
}

impl Answered {
    fn of<T>(answer: Result<T, ApiError>) -> Self {
        Self {
            refused: answer.err().map(|error| told(&error)),
            list: None,
            seen: None,
        }
    }
}

fn label(sound: &ServerSound) -> SoundLabel {
    SoundLabel {
        name: sound.name.clone(),
        emoji: sound.emoji.clone(),
    }
}

/// Why the server answered `conflict` to a change of a sound, from the list read after the
/// answer. The server compares `replaces` before it checks the names, so a sound that no
/// longer has the name and emoji of `replaces` changed meanwhile, whatever the names are.
fn conflict_reason(
    sound_id: SoundId,
    replaces: &SoundLabel,
    name: Option<&str>,
    list: &[ServerSound],
) -> &'static str {
    let unchanged = list
        .iter()
        .any(|sound| sound.id == sound_id && label(sound) == *replaces);
    let taken = name.is_some_and(|name| {
        list.iter()
            .any(|other| other.id != sound_id && soundboard::same_name(&other.name, name))
    });
    if unchanged && taken {
        text::soundboard::admin::NAME_TAKEN
    } else {
        text::soundboard::admin::OUTDATED
    }
}

/// A change of a sound of the server, from the name and the emoji that the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundChange {
    Name(String),
    Emoji(Option<String>),
}

/// Whether a step of the event stream can change the sounds of a server: an event of a
/// sound, a state that replaced the one before, or a reader that missed steps (`None`).
pub(crate) fn concerns_sounds(notice: Option<&Notice>) -> bool {
    match notice {
        None | Some(Notice::Reloaded { .. }) => true,
        Some(Notice::Event { event, .. }) => matches!(
            event.as_ref(),
            Event::ServerSoundAdded { .. }
                | Event::ServerSoundChanged { .. }
                | Event::ServerSoundRemoved { .. }
                | Event::PermissionsChanged { .. }
        ),
        Some(_) => false,
    }
}

impl AppState {
    fn sound_page(&self) -> Option<ServerId> {
        match self.admin.open {
            Some(AdminOpen::Server {
                server_id,
                page: AdminPage::Soundboard,
            }) => Some(server_id),
            _ => None,
        }
    }

    /// The page reads the sounds of its server when it opens; another page puts them away.
    pub(super) fn follow_server_sounds(&mut self, cx: &mut Context<Self>) {
        let open = self.sound_page();
        if self.admin.sounds.shown == open {
            return;
        }
        self.admin.sounds = SoundList {
            shown: open,
            reads: self.admin.sounds.reads,
            imports: self.admin.sounds.imports + 1,
            ..SoundList::default()
        };
        if open.is_some() {
            self.read_server_sounds(cx);
        }
    }

    /// Reads the sounds of the server of the page again. The list that the page shows stays
    /// until the answer arrives.
    pub fn read_server_sounds(&mut self, cx: &mut Context<Self>) {
        let Some(server_id) = self.admin.sounds.shown else {
            return;
        };
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        self.admin.sounds.reads += 1;
        let number = self.admin.sounds.reads;
        let api = server.api();
        let work = self
            .client
            .runtime()
            .handle()
            .spawn(async move { api.server_sounds().await });
        cx.spawn(async move |this, cx| {
            let answer = work.await;
            let _ = this.update(cx, |this, cx| {
                let list = &mut this.admin.sounds;
                if list.reads != number || list.shown != Some(server_id) {
                    return;
                }
                match answer {
                    Ok(Ok(sounds)) => list.sounds = Sounds::Read(sounds),
                    Ok(Err(error)) => {
                        if !matches!(list.sounds, Sounds::Read(_)) {
                            list.sounds =
                                Sounds::Failed(text::flow_error(&FlowError::from(&error)));
                        }
                    }
                    Err(_) => {
                        if !matches!(list.sounds, Sounds::Read(_)) {
                            list.sounds = Sounds::Failed(text::soundboard::admin::NOT_READ.into());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A step of the event stream of a server: the page of its sounds and the panel of the
    /// soundboard of a call on it read them again when it can change them.
    pub(in crate::state) fn soundboard_noticed(
        &mut self,
        server_id: ServerId,
        notice: Option<&Notice>,
        cx: &mut Context<Self>,
    ) {
        if !concerns_sounds(notice) {
            return;
        }
        if self.admin.sounds.shown == Some(server_id) {
            self.read_server_sounds(cx);
        }
        self.server_sounds_changed(server_id, notice, cx);
    }

    /// Imports a chosen file for a new sound of the server of the page. The form of the new
    /// sound opens with its result; a refusal of the import is stated at the button.
    pub fn import_server_sound(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.admin.sounds.shown.is_none() {
            return;
        }
        self.admin.sounds.imports += 1;
        let number = self.admin.sounds.imports;
        self.admin.sounds.import = Some(Import::Reading);
        self.admin.sounds.import_refused = None;
        let importing = cx.background_spawn(async move { import_file(&path) });
        cx.spawn(async move |this, cx| {
            let imported = importing.await;
            let _ = this.update(cx, |this, cx| {
                let list = &mut this.admin.sounds;
                if list.imports != number {
                    return;
                }
                match imported {
                    Ok(file) => list.import = Some(Import::Ready(file)),
                    Err(reason) => {
                        list.import = None;
                        list.import_refused = Some(reason);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts away the form of the new sound of the page.
    pub fn cancel_server_import(&mut self, cx: &mut Context<Self>) {
        self.admin.sounds.imports += 1;
        self.admin.sounds.import = None;
        self.admin.sounds.import_refused = None;
        cx.notify();
    }

    /// Sends one request of the page. The page shows it as sending, states a refusal of the
    /// server with its reason, and reads the list again after every answer: a person without
    /// "use soundboard" receives no event of the change. A request that read the list itself
    /// gives the page that list, or, when that read failed, no list and no second read.
    fn sound_ask<F>(
        &mut self,
        what: AskKind,
        request: impl FnOnce(junto_client_core::api::ServerApi) -> F,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) where
        F: std::future::Future<Output = Answered> + Send + 'static,
    {
        let Some(server_id) = self.admin.sounds.shown else {
            return;
        };
        let Some(server) = self.client.server(server_id) else {
            return;
        };
        let stamp = self.admin.begin(what);
        let work = self.client.runtime().handle().spawn(request(server.api()));
        cx.spawn(async move |this, cx| {
            let answer = work.await.unwrap_or_else(|_| Answered {
                refused: Some(text::flow_error(&FlowError::Unavailable)),
                list: None,
                seen: None,
            });
            let _ = this.update(cx, |this, cx| {
                let ok = answer.refused.is_none();
                if this.admin.settle(stamp, answer.refused) && ok {
                    done(this, cx);
                }
                if this.admin.sounds.shown == Some(server_id) {
                    let list = &mut this.admin.sounds;
                    if let Some((sound_id, label)) = answer.seen
                        && list
                            .seen
                            .as_ref()
                            .is_some_and(|(seen, _)| *seen == sound_id)
                    {
                        list.seen = Some((sound_id, label));
                    }
                    match answer.list {
                        None => this.read_server_sounds(cx),
                        Some(Ok(sounds)) => {
                            this.admin.sounds.reads += 1;
                            this.admin.sounds.sounds = Sounds::Read(sounds);
                        }
                        Some(Err(())) => {}
                    }
                }
                this.changed(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// The form of a new name or the emoji choices of this sound open, or none (`None`):
    /// a change of the sound replaces the name and the emoji that the page shows now.
    pub fn see_server_sound(&mut self, sound_id: Option<SoundId>) {
        let list = &mut self.admin.sounds;
        list.seen = sound_id.and_then(|sound_id| match &list.sounds {
            Sounds::Read(sounds) => sounds
                .iter()
                .find(|sound| sound.id == sound_id)
                .map(|sound| (sound_id, label(sound))),
            Sounds::Reading | Sounds::Failed(_) => None,
        });
    }

    /// Adds the imported file as a sound of the server, with a name and an emoji.
    /// A name that the server would refuse is refused here with its reason.
    pub fn add_server_sound(
        &mut self,
        name: &str,
        emoji: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let Some(Import::Ready(file)) = &self.admin.sounds.import else {
            return Ok(());
        };
        let bytes = file.bytes.to_vec();
        let name = soundboard::name(name).map_err(text::soundboard::name_refusal)?;
        if self.listed_name(&name, None, cx) {
            return Err(text::soundboard::admin::NAME_TAKEN);
        }
        self.sound_ask(
            AskKind::AddSound,
            move |api| async move {
                Answered::of(api.add_server_sound(bytes, &name, emoji.as_deref()).await)
            },
            |this, cx| {
                this.admin.sounds.import = None;
                cx.notify();
            },
            cx,
        );
        Ok(())
    }

    /// Whether a sound of the list that the page shows, other than `except`, has this name.
    /// A person without "use soundboard" gets no event, so the list can be older than the
    /// server's: the page then reads it again, and the next try is checked against that.
    fn listed_name(&mut self, name: &str, except: Option<SoundId>, cx: &mut Context<Self>) -> bool {
        let taken = match &self.admin.sounds.sounds {
            Sounds::Read(sounds) => sounds
                .iter()
                .any(|other| Some(other.id) != except && soundboard::same_name(&other.name, name)),
            Sounds::Reading | Sounds::Failed(_) => false,
        };
        if taken {
            self.read_server_sounds(cx);
        }
        taken
    }

    /// Changes the name or the emoji of a sound of the server. The request names the name
    /// and the emoji that the page showed when the form or the emoji choices opened
    /// (`replaces`): the server refuses it when another person changed the sound since. A name
    /// that another sound of the list has is refused here. The server answers `conflict`
    /// both for a sound that changed meanwhile and for a name that another sound has, with
    /// one code: the page reads the list once to tell which, and shows that list. False when
    /// no form of the sound is open, and nothing is sent.
    pub fn change_server_sound(
        &mut self,
        sound_id: SoundId,
        change: SoundChange,
        cx: &mut Context<Self>,
    ) -> Result<bool, &'static str> {
        let Some(replaces) = self
            .admin
            .sounds
            .seen
            .as_ref()
            .filter(|(seen, _)| *seen == sound_id)
            .map(|(_, label)| label.clone())
        else {
            return Ok(false);
        };
        let request = match change {
            SoundChange::Name(name) => {
                let name = soundboard::name(&name).map_err(text::soundboard::name_refusal)?;
                if self.listed_name(&name, Some(sound_id), cx) {
                    return Err(text::soundboard::admin::NAME_TAKEN);
                }
                ChangeServerSound {
                    name: Some(name),
                    emoji: None,
                    replaces: Some(replaces.clone()),
                }
            }
            SoundChange::Emoji(emoji) => ChangeServerSound {
                name: None,
                emoji: Some(emoji),
                replaces: Some(replaces.clone()),
            },
        };
        self.sound_ask(
            AskKind::ChangeSound(sound_id),
            move |api| async move {
                match api.change_server_sound(sound_id, &request).await {
                    Err(error) if error.code() == Some(ErrorCode::Conflict) => {
                        match api.server_sounds().await {
                            Ok(sounds) => {
                                let reason = conflict_reason(
                                    sound_id,
                                    &replaces,
                                    request.name.as_deref(),
                                    &sounds,
                                );
                                let seen = sounds
                                    .iter()
                                    .find(|sound| sound.id == sound_id)
                                    .map(|sound| (sound_id, label(sound)));
                                Answered {
                                    refused: Some(reason.to_owned()),
                                    list: Some(Ok(sounds)),
                                    seen,
                                }
                            }
                            Err(_) => Answered {
                                refused: Some(
                                    text::soundboard::admin::CONFLICT_NOT_READ.to_owned(),
                                ),
                                list: Some(Err(())),
                                seen: None,
                            },
                        }
                    }
                    answer => Answered::of(answer),
                }
            },
            |_, _| {},
            cx,
        );
        Ok(true)
    }

    pub fn remove_server_sound(&mut self, sound_id: SoundId, cx: &mut Context<Self>) {
        self.sound_ask(
            AskKind::RemoveSound(sound_id),
            move |api| async move { Answered::of(api.remove_server_sound(sound_id).await) },
            |_, _| {},
            cx,
        );
    }

    /// Draws this list and import in place of what the server of the page told, for the
    /// screen tool.
    #[cfg(feature = "test-support")]
    pub fn show_server_sounds_fixture(
        &mut self,
        sounds: Sounds,
        import: Option<Import>,
        import_refused: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let shown = self.sound_page();
        let list = &mut self.admin.sounds;
        list.shown = shown;
        list.sounds = sounds;
        list.import = import;
        list.import_refused = import_refused;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_events_and_a_missed_step_concern_the_sounds() {
        assert!(concerns_sounds(None));
        let event = |event: Event| Notice::Event {
            epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
            id: 1,
            at: time::OffsetDateTime::UNIX_EPOCH,
            event: std::sync::Arc::new(event),
        };
        assert!(concerns_sounds(Some(&event(Event::ServerSoundRemoved {
            sound_id: SoundId::generate(),
        }))));
        assert!(!concerns_sounds(Some(&Notice::PresenceChanged)));
    }

    fn sound(name: &str) -> ServerSound {
        ServerSound {
            id: SoundId::generate(),
            name: name.to_owned(),
            emoji: None,
            duration_ms: 400,
            size: 100,
            sha256: "0".repeat(64),
        }
    }

    #[test]
    fn a_conflict_is_a_change_made_meanwhile_before_it_is_a_taken_name() {
        let gong = sound("Gong");
        let seen = label(&gong);
        let renamed = ServerSound {
            name: "Temple".to_owned(),
            ..gong.clone()
        };
        let chime = sound("Chime");
        assert_eq!(
            conflict_reason(gong.id, &seen, Some("chime"), &[renamed, chime.clone()]),
            text::soundboard::admin::OUTDATED
        );
        assert_eq!(
            conflict_reason(gong.id, &seen, Some("chime"), &[gong.clone(), chime]),
            text::soundboard::admin::NAME_TAKEN
        );
        assert_eq!(
            conflict_reason(gong.id, &seen, Some("Chime"), std::slice::from_ref(&gong)),
            text::soundboard::admin::OUTDATED
        );
        assert_eq!(
            conflict_reason(gong.id, &seen, None, &[]),
            text::soundboard::admin::OUTDATED
        );
    }
}
