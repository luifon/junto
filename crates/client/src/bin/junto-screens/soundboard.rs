//! The screens of the soundboard of a call (ADR 0524): its panel with sounds and empty, each
//! state that refuses a play with its reason, a play with its progress and Stop, a refused
//! play, the controls of a person without "use soundboard", and the mark of a person who
//! plays a sound on the tile and the row.

use std::sync::Arc;
use std::time::{Duration, Instant};

use junto_client::shell::Shell;
use junto_client::state::soundboard::{OwnPlay, ServerSounds, SoundKey, SoundboardKnown};
use junto_client::state::view::ServerSnapshot;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::call::{BlockReason, Call, MicrophoneBlock};
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::{ServerId, SoundId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlayingSound, ServerSound, SoundKind};
use junto_client_core::soundboard::UserSound;
use junto_media::calls::Phase;
use junto_media::engine::MicrophoneState;

use super::{
    MediaSnapshot, Screen, Studio, acme_with_luca, harbor, id, in_call, person, select_channel,
    with_call,
};

fn user_sound(number: u32, name: &str, emoji: Option<&str>) -> UserSound {
    UserSound {
        id: id(900 + number),
        name: name.to_owned(),
        emoji: emoji.map(str::to_owned),
        file: format!("{number}.wav"),
        duration_ms: 3_000,
        added_unix: 1_700_000_000,
    }
}

fn server_sound(number: u32, name: &str, emoji: Option<&str>) -> ServerSound {
    ServerSound {
        id: id(950 + number),
        name: name.to_owned(),
        emoji: emoji.map(str::to_owned),
        duration_ms: 2_000,
        size: 192_044,
        sha256: "0".repeat(64),
    }
}

/// The sounds of Luca and of "Acme Studio".
fn filled() -> SoundboardKnown {
    let acme: ServerId = id(1);
    SoundboardKnown {
        supported: [acme].into_iter().collect(),
        user: Some(Ok(vec![
            user_sound(1, "Applause", Some("👏")),
            user_sound(2, "Drum roll", Some("🥁")),
            user_sound(3, "Door bell", None),
        ])),
        server: [(
            acme,
            ServerSounds::Read {
                sounds: vec![
                    server_sound(1, "Fanfare", Some("🎺")),
                    server_sound(2, "Rain", Some("🌧️")),
                    server_sound(3, "Gong", None),
                ],
                failed: vec![id(953)],
            },
        )]
        .into_iter()
        .collect(),
        play: None,
        refused: None,
    }
}

fn empty() -> SoundboardKnown {
    let acme: ServerId = id(1);
    SoundboardKnown {
        supported: [acme].into_iter().collect(),
        user: Some(Ok(Vec::new())),
        server: [(
            acme,
            ServerSounds::Read {
                sounds: Vec::new(),
                failed: Vec::new(),
            },
        )]
        .into_iter()
        .collect(),
        play: None,
        refused: None,
    }
}

/// "Acme Studio" where Luca holds "use soundboard", with this change of the call of Daily.
fn players(change: impl Fn(&mut Call) + 'static) -> Vec<ServerSnapshot> {
    let mut server = acme_with_luca(change);
    if let Some(model) = &mut server.model {
        Arc::make_mut(model)
            .account
            .server_permissions
            .push(ServerPermission::UseSoundboard);
    }
    vec![server, harbor()]
}

/// Daily with the soundboard of `known`, and its panel open when `open`.
fn board(
    known: SoundboardKnown,
    open: bool,
) -> impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) {
    move |shell, window, cx| {
        select_channel(shell, "Daily", cx);
        shell.state().update(cx, |state, cx| {
            state.show_soundboard_fixture(known, cx);
        });
        if open {
            shell.open_call_layer_fixture("soundboard", window, cx);
        }
    }
}

fn connected() -> MediaSnapshot {
    in_call(Phase::Connected)
}

pub(super) fn draw(studio: &mut Studio) -> Result<(), String> {
    studio.draw(
        Screen::call("soundboard-panel", connected()).servers(players(|_| {})),
        board(filled(), true),
    )?;
    studio.draw(
        Screen::call("soundboard-panel-empty", connected()).servers(players(|_| {})),
        board(empty(), true),
    )?;
    // The controls of a person without "use soundboard": no Soundboard button (ADR 0790).
    studio.draw(
        Screen::call("soundboard-without-permission", connected()),
        board(filled(), false),
    )?;
    let mut muted = connected();
    muted.calls.muted = true;
    studio.draw(
        Screen::call("soundboard-disabled-muted", muted).servers(players(|_| {})),
        board(filled(), true),
    )?;
    let blocked = with_call(connected(), |call| {
        call.microphone_block = Some(MicrophoneBlock {
            by: person("Ana"),
            reason: BlockReason::Moderator,
        });
        call.microphone = MicrophoneState::Closed;
    });
    studio.draw(
        Screen::call("soundboard-disabled-blocked", blocked).servers(players(|_| {})),
        board(filled(), true),
    )?;
    let no_microphone = with_call(connected(), |call| {
        call.microphone = MicrophoneState::NoPermission;
    });
    studio.draw(
        Screen::call("soundboard-disabled-no-microphone", no_microphone).servers(players(|_| {})),
        board(filled(), true),
    )?;
    let unsupported = SoundboardKnown {
        supported: Default::default(),
        ..filled()
    };
    studio.draw(
        Screen::call("soundboard-disabled-unsupported", connected()).servers(players(|_| {})),
        board(unsupported, true),
    )?;
    let running = SoundboardKnown {
        play: Some(OwnPlay {
            key: SoundKey::User(id(901)),
            play_id: id(990),
            identity: "seat-Luca".to_owned(),
            started: Instant::now()
                .checked_sub(Duration::from_millis(1_200))
                .unwrap_or_else(Instant::now),
            duration: Duration::from_secs(3),
            seen: true,
        }),
        ..filled()
    };
    studio.draw(
        Screen::call("soundboard-running", connected()).servers(players(|call| {
            for participant in &mut call.participants {
                if participant.account_id == person("Luca") {
                    participant.sound = Some(playing(Some("👏")));
                }
            }
        })),
        board(running, true),
    )?;
    let refused = SoundboardKnown {
        refused: Some(junto_client::text::flow_error(
            &junto_client_core::flow::FlowError::Limited {
                code: ErrorCode::RateLimited,
                retry_after: Some(Duration::from_secs(7)),
            },
        )),
        ..filled()
    };
    studio.draw(
        Screen::call("soundboard-refused", connected()).servers(players(|_| {})),
        board(refused, true),
    )?;
    for (name, emoji) in [
        ("soundboard-tile-and-row-emoji", Some("🎺")),
        ("soundboard-tile-and-row-without-emoji", None),
    ] {
        studio.draw(
            Screen::call(name, connected()).servers(players(move |call| {
                for participant in &mut call.participants {
                    if participant.account_id == person("Ana") {
                        participant.sound = Some(playing(emoji));
                    }
                }
            })),
            board(filled(), false),
        )?;
    }
    Ok(())
}

fn playing(emoji: Option<&str>) -> PlayingSound {
    let play_id: SoundPlayId = id(991);
    let sound_id: SoundId = id(951);
    PlayingSound {
        play_id,
        kind: if emoji.is_some() {
            SoundKind::Server
        } else {
            SoundKind::User
        },
        sound_id: emoji.map(|_| sound_id),
        emoji: emoji.map(str::to_owned),
    }
}
