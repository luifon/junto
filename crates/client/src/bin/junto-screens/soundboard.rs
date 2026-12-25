//! The screens of the soundboard of a call (ADR 0524): its panel with sounds and empty, each
//! state that refuses a play with its reason, a play with its progress and Stop, a refused
//! play, the controls of a person without "play sounds", and the mark of a person who
//! plays a sound on the tile and the row. The section "Soundboard" of the settings and the
//! page "Soundboard" of the administration (ADR 0709): empty, with sounds, each refusal, and
//! the forms of a row.

use std::sync::Arc;
use std::time::{Duration, Instant};

use junto_client::shell::Shell;
use junto_client::state::sound_plays::SoundPlays;
use junto_client::state::soundboard::{OwnPlay, ServerSounds, SoundKey, SoundboardKnown};
use junto_client::state::view::ServerSnapshot;
use junto_client_core::protocol::call::{BlockReason, Call, MicrophoneBlock};
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::{ServerId, SoundId, SoundPlayId};
use junto_client_core::protocol::soundboard::{PlayingSound, ServerSound, SoundKind};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};
use junto_client_core::soundboard::UserSound;
use junto_client_core::{EntryKey, Owner};
use junto_media::calls::Phase;
use junto_media::engine::MicrophoneState;

use junto_client::shell::admin::Mode;
use junto_client::shell::{BoardForm, Open, SettingsSection};
use junto_client::state::admin::sounds::Sounds;
use junto_client::state::admin::{AdminPage, Ask, AskKind, AskState};
use junto_client::state::board::{BoardPlace, BoardSettings, Import, ImportedFile};
use junto_client::text::soundboard as txt;

use super::{
    MediaSnapshot, Screen, Studio, acme_with_luca, admin, harbor, id, in_call, person,
    select_channel, with_call,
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
        by_workspace: [acme].into_iter().collect(),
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
        board: Default::default(),
        plays: Default::default(),
    }
}

fn empty() -> SoundboardKnown {
    let acme: ServerId = id(1);
    SoundboardKnown {
        supported: [acme].into_iter().collect(),
        by_workspace: [acme].into_iter().collect(),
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
        board: Default::default(),
        plays: Default::default(),
    }
}

/// "Acme Studio" where Luca holds "play sounds" in the workspace of Daily, with this change of the call of Daily.
fn players(change: impl Fn(&mut Call) + 'static) -> Vec<ServerSnapshot> {
    let mut server = acme_with_luca(change);
    if let Some(model) = &mut server.model {
        for workspace in &mut Arc::make_mut(model).workspaces {
            Arc::make_mut(workspace)
                .permissions
                .push(WorkspacePermission::PlaySounds);
        }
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

/// Rests the pointer on the middle of the drawn control `name`, so that its tooltip opens.
fn point_at(
    name: &'static str,
) -> impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) {
    move |_, window, cx| {
        let Some(control) = junto_client::ui::take_controls()
            .into_iter()
            .rev()
            .find(|control| control.name.as_ref() == name)
        else {
            return;
        };
        window.dispatch_event(
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: control.bounds.center(),
                pressed_button: None,
                modifiers: gpui::Modifiers::default(),
            }),
            cx,
        );
    }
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
    // The controls of a person without "play sounds": the Soundboard button is greyed (an
    // exception to ADR 0790), and its reason opens under the pointer.
    studio.draw(
        Screen::call("soundboard-without-permission", connected()),
        board(filled(), false),
    )?;
    studio.draw_answered(
        Screen::call("soundboard-without-permission-reason", connected()),
        |shell, window, cx| {
            junto_client::ui::record_controls();
            board(filled(), false)(shell, window, cx);
        },
        point_at("own-soundboard"),
    )?;
    // The same in the call window.
    let detached = |shell: &mut Shell, window: &mut gpui::Window, cx: &mut gpui::Context<Shell>| {
        board(filled(), false)(shell, window, cx);
        shell.show_cameras_fixture(std::collections::HashMap::new(), false, true, cx);
    };
    studio.draw(
        Screen::call("soundboard-detached-without-permission", connected()),
        detached,
    )?;
    studio.draw_answered(
        Screen::call("soundboard-detached-without-permission-reason", connected()),
        move |shell, window, cx| {
            junto_client::ui::record_controls();
            detached(shell, window, cx);
        },
        point_at("own-soundboard"),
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
    let not_granted = with_call(connected(), |call| call.withheld.soundboard = true);
    studio.draw(
        Screen::call("soundboard-disabled-not-granted", not_granted).servers(players(|_| {})),
        board(filled(), true),
    )?;
    // A muted person and a person without a microphone play sounds (ADR 0524).
    let mut muted = connected();
    muted.calls.muted = true;
    studio.draw(
        Screen::call("soundboard-panel-muted", muted).servers(players(|_| {})),
        board(filled(), true),
    )?;
    studio.draw(
        Screen::call("soundboard-tile-without-mark", connected()).servers(players(|_| {})),
        board(filled(), false),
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
        plays: playing_now("Luca", Some("👏")),
        ..filled()
    };
    studio.draw(
        Screen::call("soundboard-running", connected()).servers(players(|_| {})),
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
        let known = SoundboardKnown {
            plays: playing_now("Ana", emoji),
            ..filled()
        };
        studio.draw(
            Screen::call(name, connected()).servers(players(|_| {})),
            board(known, false),
        )?;
    }
    draw_fixes(studio)?;
    draw_settings(studio)?;
    draw_admin(studio)
}

/// Twelve sounds of Luca and the sounds of "Acme Studio".
fn twelve() -> SoundboardKnown {
    let names = [
        "Applause",
        "Drum roll",
        "Door bell",
        "Cheer",
        "Laugh",
        "Whistle",
        "Thunder",
        "Horn",
        "Chime",
        "Bells",
        "Clock",
        "Rooster",
    ];
    SoundboardKnown {
        user: Some(Ok(names
            .iter()
            .zip(1..)
            .map(|(name, number)| user_sound(number, name, (number % 4 != 0).then_some("🔔")))
            .collect())),
        ..filled()
    }
}

fn draw_fixes(studio: &mut Studio) -> Result<(), String> {
    let detached = |known: SoundboardKnown| {
        move |shell: &mut Shell, window: &mut gpui::Window, cx: &mut gpui::Context<Shell>| {
            board(known, false)(shell, window, cx);
            shell.show_cameras_fixture(std::collections::HashMap::new(), false, true, cx);
            shell.open_call_layer_fixture("soundboard", window, cx);
        }
    };
    studio.draw(
        Screen::call("soundboard-detached-smallest", connected())
            .servers(players(|_| {}))
            .size(480.0, 320.0),
        detached(twelve()),
    )?;
    let refused_twelve = SoundboardKnown {
        refused: Some(txt::REMOVED.to_owned()),
        ..twelve()
    };
    studio.draw(
        Screen::call("soundboard-detached-smallest-refused", connected())
            .servers(players(|_| {}))
            .size(480.0, 320.0),
        detached(refused_twelve),
    )?;
    for (name, media) in [
        ("soundboard-disabled-joining", in_call(Phase::Connecting)),
        (
            "soundboard-disabled-reconnecting",
            in_call(Phase::Reconnecting),
        ),
    ] {
        studio.draw(
            Screen::call(name, media).servers(players(|_| {})),
            board(filled(), true),
        )?;
    }
    for (name, reason) in [
        ("soundboard-refused-removed", txt::REMOVED),
        ("soundboard-refused-blocked", txt::BLOCKED),
    ] {
        let refused = SoundboardKnown {
            refused: Some(reason.to_owned()),
            ..filled()
        };
        studio.draw(
            Screen::call(name, connected()).servers(players(|_| {})),
            board(refused, true),
        )?;
    }
    // The menu of Ana open: its row has the background of a hovered row.
    studio.draw_after(
        Screen::call("soundboard-row-mark-menu-open", connected()).servers(players(|_| {})),
        Box::new(|shell, window, cx| {
            let known = SoundboardKnown {
                plays: playing_now("Ana", Some("🎺")),
                ..filled()
            };
            board(known, false)(shell, window, cx);
            shell.open_person_menu(id(34), person("Ana"), window, cx);
        }),
        |shell| shell.person_menu_of().is_some(),
    )?;
    // The menu of Ana in the call: the item for her sounds follows the volume.
    studio.draw_answered(
        Screen::call("soundboard-call-person-menu-open", connected()).servers(players(|_| {})),
        |shell, window, cx| {
            junto_client::ui::record_controls();
            board(filled(), false)(shell, window, cx);
            shell.state().update(cx, |state, cx| {
                state.show_owner_fixture(
                    Owner {
                        entry: EntryKey {
                            server_id: id(1),
                            generation: 1,
                        },
                        account_id: person("Luca"),
                    },
                    cx,
                );
            });
        },
        |shell, window, cx| {
            // The pointer rests on the name of Ana in her row, the first seat of the fourth
            // channel, left of its menu button, where no tooltip opens.
            let row = junto_client::ui::take_controls()
                .into_iter()
                .rev()
                .find(|control| control.name.as_ref() == "menu-button:occupant-4000");
            if let Some(row) = row {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: gpui::point(
                            row.bounds.left() - gpui::px(240.0),
                            row.bounds.center().y,
                        ),
                        pressed_button: None,
                        modifiers: gpui::Modifiers::default(),
                    }),
                    cx,
                );
            }
            shell.open_person_menu(id(34), person("Ana"), window, cx);
        },
    )
}

fn imported() -> ImportedFile {
    ImportedFile {
        bytes: Arc::from(vec![0u8; 16]),
        duration_ms: 2_400,
        suggested: "Door bell".to_owned(),
    }
}

/// The settings at the section "Soundboard", with this soundboard, and then `then`.
fn settings(
    known: SoundboardKnown,
    then: impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) + 'static,
) -> impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) {
    move |shell, window, cx| {
        shell.state().update(cx, |state, cx| {
            state.show_fixture(Vec::new(), cx);
            state.show_soundboard_fixture(known, cx);
        });
        shell.open(Open::Settings, window, cx);
        shell.open_settings_section(SettingsSection::Soundboard, window, cx);
        then(shell, window, cx);
    }
}

/// The most sounds that a person may have.
fn most_sounds() -> Vec<UserSound> {
    let names = [
        "Applause",
        "Drum roll",
        "Door bell",
        "Fanfare",
        "Gong",
        "Rain",
        "Thunder",
        "Whistle",
        "Cheer",
        "Laugh",
    ];
    (0..junto_client_core::protocol::soundboard::MOST_SOUNDS as u32)
        .map(|number| {
            let name = names[number as usize % names.len()];
            let emoji = ["👏", "🥁", "🔔", "🎺", "🌧️"]
                .get(number as usize % 7)
                .copied();
            user_sound(number + 1, &format!("{name} {}", number + 1), emoji)
        })
        .collect()
}

fn with_board(board: BoardSettings) -> SoundboardKnown {
    SoundboardKnown { board, ..filled() }
}

fn draw_settings(studio: &mut Studio) -> Result<(), String> {
    let nothing = |_: &mut Shell, _: &mut gpui::Window, _: &mut gpui::Context<Shell>| {};
    studio.draw(
        Screen::new("settings-soundboard-empty", vec![]),
        settings(empty(), nothing),
    )?;
    studio.draw(
        Screen::new("settings-soundboard", vec![]),
        settings(filled(), nothing),
    )?;
    // The Soundboard volume moved down from full.
    studio.draw(
        Screen::new("settings-soundboard-volume", vec![]),
        settings(filled(), |shell, _, cx| {
            shell.state().update(cx, |state, cx| {
                state.set_soundboard_volume(60, false, cx);
            });
        }),
    )?;
    for (name, reason) in [
        (
            "settings-soundboard-refused-large",
            "This file is larger than 10 MB.",
        ),
        (
            "settings-soundboard-refused-type",
            "Only .wav and .mp3 files can be added.",
        ),
        (
            "settings-soundboard-refused-long",
            "This sound is longer than 10 seconds.",
        ),
    ] {
        let board = BoardSettings {
            refused: Some((BoardPlace::Import, reason.to_owned())),
            ..BoardSettings::default()
        };
        studio.draw(
            Screen::new(name, vec![]),
            settings(with_board(board), nothing),
        )?;
    }
    let new = BoardSettings {
        import: Some(Import::Ready(imported())),
        ..BoardSettings::default()
    };
    studio.draw(
        Screen::new("settings-soundboard-new", vec![]),
        settings(with_board(new), nothing),
    )?;
    // Each refusal of a name with the name that it refuses in the field, and the most sounds
    // over a full list.
    for (name, typed, reason) in [
        (
            "settings-soundboard-refused-name-empty",
            "",
            txt::NAME_LENGTH,
        ),
        (
            "settings-soundboard-refused-name-long",
            "Door bell that rings three times!",
            txt::NAME_LENGTH,
        ),
        (
            "settings-soundboard-refused-name-taken",
            "Applause",
            txt::NAME_TAKEN,
        ),
        ("settings-soundboard-refused-full", "Door bell", txt::FULL),
    ] {
        // One import for both fixtures: the form fills the field once for an import.
        let file = imported();
        let known = move || {
            let board = BoardSettings {
                import: Some(Import::Ready(file.clone())),
                refused: Some((BoardPlace::New, reason.to_owned())),
                ..BoardSettings::default()
            };
            let mut known = with_board(board);
            if name == "settings-soundboard-refused-full" {
                known.user = Some(Ok(most_sounds()));
            }
            known
        };
        let first = known();
        // The form fills the field with the suggested name when it is first drawn: the name
        // is typed after that drawing, and the refusal is shown again.
        studio.draw_answered(
            Screen::new(name, vec![]),
            settings(first, nothing),
            move |shell, window, cx| {
                shell.type_new_sound_name(typed, window, cx);
                shell.state().update(cx, |state, cx| {
                    state.show_soundboard_fixture(known(), cx);
                });
            },
        )?;
    }
    studio.draw(
        Screen::new("settings-soundboard-rename", vec![]),
        settings(filled(), |shell, window, cx| {
            shell.open_board_form(Some(BoardForm::Rename(id(901))), window, cx);
        }),
    )?;
    studio.draw(
        Screen::new("settings-soundboard-emoji", vec![]),
        settings(filled(), |shell, window, cx| {
            shell.open_board_form(Some(BoardForm::Emoji(id(901))), window, cx);
        }),
    )?;
    Ok(())
}

/// "Acme Studio" where Luca holds "manage soundboard".
fn managers() -> Vec<ServerSnapshot> {
    admin::servers(|model| {
        model.account.server_permissions = vec![ServerPermission::ManageSoundboard];
    })
}

/// The administration at the page "Soundboard" with these sounds, and then `then`.
fn admin_page(
    sounds: Sounds,
    import: Option<Import>,
    import_refused: Option<String>,
    then: impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) + 'static,
) -> impl FnOnce(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>) {
    move |shell, window, cx| {
        shell.state().update(cx, |state, cx| {
            state.show_soundboard_fixture(filled(), cx);
        });
        admin::open_page(shell, AdminPage::Soundboard, window, cx);
        shell.state().update(cx, |state, cx| {
            state.show_server_sounds_fixture(sounds, import, import_refused, cx);
        });
        then(shell, window, cx);
    }
}

fn server_list() -> Sounds {
    Sounds::Read(vec![
        server_sound(1, "Fanfare", Some("🎺")),
        server_sound(2, "Rain", Some("🌧️")),
        server_sound(3, "Gong", None),
    ])
}

fn draw_admin(studio: &mut Studio) -> Result<(), String> {
    let nothing = |_: &mut Shell, _: &mut gpui::Window, _: &mut gpui::Context<Shell>| {};
    studio.draw(
        Screen::new("admin-soundboard-empty", managers()),
        admin_page(Sounds::Read(Vec::new()), None, None, nothing),
    )?;
    studio.draw(
        Screen::new("admin-soundboard", managers()),
        admin_page(server_list(), None, None, nothing),
    )?;
    studio.draw(
        Screen::new("admin-soundboard-add", managers()),
        admin_page(
            server_list(),
            Some(Import::Ready(imported())),
            None,
            nothing,
        ),
    )?;
    studio.draw(
        Screen::new("admin-soundboard-add-refused", managers()),
        admin_page(
            server_list(),
            None,
            Some("Only .wav and .mp3 files can be added.".to_owned()),
            nothing,
        ),
    )?;
    for (name, typed, reason) in [
        (
            "admin-soundboard-conflict-taken",
            "Rain",
            txt::admin::NAME_TAKEN,
        ),
        (
            "admin-soundboard-conflict-changed",
            "Trumpet",
            txt::admin::OUTDATED,
        ),
    ] {
        studio.draw(
            Screen::new(name, managers()),
            admin_page(server_list(), None, None, move |shell, window, cx| {
                shell.set_admin_mode(Some(Mode::RenameSound(id(951))), typed, window, cx);
                let ask = Ask {
                    what: AskKind::ChangeSound(id(951)),
                    state: AskState::Refused(reason.to_owned()),
                };
                admin::tell(shell, Some(ask), None, cx);
            }),
        )?;
    }
    studio.draw(
        Screen::new("admin-soundboard-emoji", managers()),
        admin_page(server_list(), None, None, |shell, window, cx| {
            shell.set_admin_mode(Some(Mode::SoundEmoji(id(951))), "", window, cx);
        }),
    )?;
    Ok(())
}

/// The play of a person that the events of the call announced, with a minute to run.
fn playing_now(name: &str, emoji: Option<&str>) -> SoundPlays {
    let mut plays = SoundPlays::default();
    plays.started(person(name), &playing(emoji), 60_000, Instant::now());
    plays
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
