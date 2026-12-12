//! The soundboard of a call in the window (ADR 0524): the panel of the call controls and of
//! the call window, its two parts, a play with its progress and its stop, the states that
//! refuse a play, a refusal of the server, the keyboard, and the mark that the other people
//! see on the tile and the row of the player.

use super::*;
use crate::support::TestServer;
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::ids::AccountId;
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::soundboard::{PlayingSound, ServerSound, SoundKind, encode};
use junto_client_core::sound_cache::SoundCache;
use junto_client_core::soundboard::{UserSound, UserSoundboard};

/// A sound of `millis` milliseconds that the test makes: a tone of 660 Hz.
fn tone(millis: u32) -> Vec<u8> {
    let samples: Vec<i16> = (0..48 * millis)
        .map(|index| {
            let phase = index as f32 * std::f32::consts::TAU * 660.0 / 48_000.0;
            (phase.sin() * 6_000.0) as i16
        })
        .collect();
    encode(&samples)
}

fn data_dir(window: &mut Window) -> DataDir {
    window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone())
}

fn add_user_sound(window: &mut Window, name: &str, emoji: Option<&str>, millis: u32) -> UserSound {
    UserSoundboard::new(data_dir(window))
        .add(&tone(millis), name, emoji)
        .unwrap()
}

fn add_server_sound(
    world: &World,
    admin: &Admin,
    name: &str,
    emoji: Option<&str>,
    millis: u32,
) -> ServerSound {
    world
        .run(
            admin
                .handle
                .api()
                .add_server_sound(tone(millis), name, emoji),
        )
        .unwrap()
}

fn user_key(sound: &UserSound) -> &'static str {
    crate::harness::selector(format!("soundboard-sound:user:{}", sound.id))
}

fn server_key(sound: &ServerSound) -> &'static str {
    crate::harness::selector(format!("soundboard-sound:server:{}", sound.id))
}

fn progress_of(selector: &str) -> &'static str {
    crate::harness::selector(selector.replacen("soundboard-sound:", "soundboard-progress:", 1))
}

/// The drawn control with this name: its accessible label and whether it is disabled.
fn control(window: &mut Window, name: &str) -> Option<(String, bool)> {
    window.settle();
    junto_client::ui::record_controls();
    window.in_shell(|_, window, _| window.refresh());
    window.settle();
    junto_client::ui::take_controls()
        .into_iter()
        .find(|control| control.name.as_ref() == name)
        .map(|control| {
            (
                control
                    .label
                    .map(|label| label.to_string())
                    .unwrap_or_default(),
                control.disabled,
            )
        })
}

/// Whether the window draws this text.
fn draws(window: &mut Window, text: &str) -> bool {
    crate::admin_pages::drawn_text(window)
        .iter()
        .any(|painted| painted.text == text)
}

fn own_account(window: &mut Window) -> AccountId {
    window.view().person.account_id.unwrap()
}

/// What the server lists as the sound that a person of the call plays, as the administrator
/// reads it.
fn listed_sound(caller: &Caller, target: &CallTarget, account: AccountId) -> Option<PlayingSound> {
    caller.handle.live().view().model.and_then(|model| {
        model
            .call_at(&target.place)
            .and_then(|call| call.participant(account))
            .and_then(|participant| participant.sound.clone())
    })
}

#[track_caller]
fn until_listed(
    world: &World,
    window: &mut Window,
    caller: &Caller,
    target: &CallTarget,
    account: AccountId,
    what: &str,
    holds: impl Fn(Option<&PlayingSound>) -> bool,
) {
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        window.run_tasks();
        if holds(listed_sound(caller, target, account).as_ref()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "after {PATIENCE:?} the server does not list this: {what}; it lists {:?}",
            listed_sound(caller, target, account)
        );
        world.run(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
}

/// A server with a media server, its administrator in the call of the voice channel, and the
/// window of a member who joins that call. With `players`, the member holds
/// "use soundboard" by a server role.
struct Scene {
    world: World,
    _server: TestServer,
    admin: Admin,
    caller: Caller,
    _directory: tempfile::TempDir,
    window: Window,
    target: CallTarget,
}

fn scene(cx: &mut TestAppContext, players: bool) -> Scene {
    scene_with(cx, players, |_| {})
}

fn scene_with(
    cx: &mut TestAppContext,
    players: bool,
    before_join: impl FnOnce(&mut Window),
) -> Scene {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let member_id = own_account(&mut window);
    if players {
        let role = world
            .run(admin.handle.api().create_server_role(&CreateServerRole {
                color: None,
                hoist: false,
                name: "Players".to_owned(),
                permissions: vec![ServerPermission::UseSoundboard],
            }))
            .unwrap();
        world
            .run(admin.handle.api().assign_server_role(member_id, role.id))
            .unwrap();
        window.until("the member holds use soundboard", |window| {
            window
                .state
                .read_with(&window.cx, |state, _| {
                    state.server(admin.handle.id()).and_then(|server| {
                        server.live().view().model.map(|model| {
                            model
                                .account
                                .server_permissions
                                .contains(&ServerPermission::UseSoundboard)
                        })
                    })
                })
                .unwrap_or(false)
        });
    }
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id: window.view().workspace().unwrap().id,
            channel_id: room(&mut window).id,
        },
    };
    enter(&world, &caller, target);
    before_join(&mut window);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected and lists the member", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
            && own(window).is_some_and(|occupant| occupant.presence == Presence::Here)
    });
    Scene {
        world,
        _server: server,
        admin,
        caller,
        _directory: directory,
        window,
        target,
    }
}

impl Scene {
    fn leave(self) {
        let Scene {
            world,
            caller,
            mut window,
            ..
        } = self;
        window.click("own-leave");
        world.run(caller.calls.leave());
    }
}

fn open_panel(window: &mut Window) {
    window.click("own-soundboard");
    window.until("the soundboard panel is open", |window| {
        window.shows("soundboard-panel")
    });
}

/// Test 1: the panel opens from the call controls and from the call window, and shows both
/// parts with their empty states.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_soundboard_opens_from_the_call_controls_and_the_call_window_with_its_empty_states(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let window = &mut scene.window;
    open_panel(window);
    window.until("both parts state that they are empty", |window| {
        window.shows("soundboard-user-empty") && window.shows("soundboard-server-empty")
    });
    assert!(draws(
        window,
        "You have no sounds yet. Add them in Settings, Soundboard."
    ));
    assert!(draws(window, "This server has no sounds."));
    window.press("escape");
    window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });

    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(detached.shows("own-soundboard"));
    open_panel(&mut detached);
    detached.until("both parts state that they are empty", |window| {
        window.shows("soundboard-user-empty") && window.shows("soundboard-server-empty")
    });
    drop(detached);
    window.click("return-call");
    scene.leave();
}

/// Test 2: both parts list their sounds with emoji and name, and the panel fetches the files
/// of the server's sounds into the cache when it opens.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_soundboard_lists_both_parts_and_fetches_the_server_sounds_into_the_cache(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let drum = add_server_sound(&scene.world, &scene.admin, "Drum roll", None, 400);
    let window = &mut scene.window;
    let applause = add_user_sound(window, "Applause", Some("👏"), 500);
    let cache = SoundCache::new(data_dir(window));
    let server_id = scene.admin.handle.id();
    assert!(cache.samples(server_id, &fanfare).unwrap().is_none());
    assert!(cache.samples(server_id, &drum).unwrap().is_none());

    open_panel(window);
    window.until("every sound is listed", |window| {
        window.shows(user_key(&applause))
            && window.shows(server_key(&fanfare))
            && window.shows(server_key(&drum))
    });
    assert!(!window.shows("soundboard-user-empty") && !window.shows("soundboard-server-empty"));
    let label = |window: &mut Window, name| control(window, name).unwrap().0;
    assert!(label(window, user_key(&applause)).contains("👏 Applause"));
    assert!(label(window, server_key(&fanfare)).contains("🎺 Fanfare"));
    assert!(label(window, server_key(&drum)).contains("Drum roll"));
    window.until("the files of the server's sounds are in the cache", |_| {
        cache.samples(server_id, &fanfare).unwrap().is_some()
            && cache.samples(server_id, &drum).unwrap().is_some()
    });
    scene.leave();
}

/// Test 3: a click sends the play, the button shows its progress and Stop, Stop ends it, and
/// a second click replaces the first.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_click_plays_a_sound_with_progress_and_stop_and_a_second_click_replaces_it(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 4_000);
    let member_id = own_account(&mut scene.window);
    let applause = add_user_sound(&mut scene.window, "Applause", Some("👏"), 4_000);
    open_panel(&mut scene.window);
    scene.window.until("the server sound is listed", |window| {
        window.shows(server_key(&fanfare))
    });

    scene.window.click(server_key(&fanfare));
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        member_id,
        "the server sound plays",
        |sound| {
            sound.is_some_and(|sound| {
                sound.kind == SoundKind::Server && sound.sound_id == Some(fanfare.id)
            })
        },
    );
    scene
        .window
        .until("the button shows progress and Stop", |window| {
            window.shows(progress_of(server_key(&fanfare))) && window.shows("soundboard-stop")
        });

    scene.window.click(user_key(&applause));
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        member_id,
        "the sound of the person replaces it",
        |sound| {
            sound.is_some_and(|sound| {
                sound.kind == SoundKind::User && sound.emoji.as_deref() == Some("👏")
            })
        },
    );
    scene
        .window
        .until("the progress moved to the new sound", |window| {
            window.shows(progress_of(user_key(&applause)))
                && !window.shows(progress_of(server_key(&fanfare)))
        });

    scene.window.click("soundboard-stop");
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        member_id,
        "the stop ends the play",
        |sound| sound.is_none(),
    );
    scene
        .window
        .until("the progress and Stop are gone", |window| {
            !window.shows(progress_of(user_key(&applause))) && !window.shows("soundboard-stop")
        });
    scene.leave();
}

/// Test 4a: without "use soundboard" the call controls and the call window have no
/// Soundboard button (ADR 0790), and the server's sounds are not requested.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_use_soundboard_there_is_no_soundboard_button_and_no_server_sound_is_requested(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, false);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    assert!(window.shows("own-microphone"));
    assert!(!window.shows("own-soundboard"));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(detached.shows("own-microphone"));
    assert!(!detached.shows("own-soundboard"));
    drop(detached);
    window.click("return-call");
    window.pass(Duration::from_secs(1));
    let cache = SoundCache::new(data_dir(window));
    assert!(
        cache
            .samples(scene.admin.handle.id(), &fanfare)
            .unwrap()
            .is_none()
    );
    let cached = std::fs::read_dir(data_dir(window).root().join("sound-cache"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(cached, 0);
    scene.leave();
}

/// Test 4b to 4e: a muted, a blocked and an unusable microphone and a server without a
/// soundboard each disable the button with its reason, and the open panel states it.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn each_state_that_refuses_a_sound_disables_the_soundboard_with_its_reason(
    cx: &mut TestAppContext,
) {
    use junto_media::engine::MicrophoneState;
    use junto_media::permission::MicrophoneAccess;

    let mut scene = scene_with(cx, true, |window| {
        window.permission.set(MicrophoneAccess::Refused);
    });
    let member_id = own_account(&mut scene.window);
    let window = &mut scene.window;
    let reason = |window: &mut Window| control(window, "own-soundboard").unwrap();

    // No microphone: the system refuses it.
    window.until("the microphone has no permission", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .is_some_and(|call| call.microphone == MicrophoneState::NoPermission)
    });
    let (label, disabled) = reason(window);
    assert!(disabled, "{label}");
    assert!(label.contains("No microphone can be used"), "{label}");
    window.permission.set(MicrophoneAccess::Allowed);
    window.click("warning-retry-microphone");
    window.until("the soundboard can be used", |window| !reason(window).1);

    // Own microphone muted with the key of the mute, with the panel open: the panel states
    // the reason too. A click on the microphone button would put the panel away.
    open_panel(window);
    window
        .state
        .update(&mut window.cx, |state, _| state.toggle_mute());
    window.until("the soundboard states the muted microphone", |window| {
        window.shows("soundboard-reason")
    });
    let (label, disabled) = reason(window);
    assert!(
        disabled && label.contains("Your microphone is muted"),
        "{label}"
    );
    assert!(draws(
        window,
        "Your microphone is muted. Open it to play a sound."
    ));
    window
        .state
        .update(&mut window.cx, |state, _| state.toggle_mute());
    window.until("the soundboard can be used", |window| {
        !reason(window).1 && !window.shows("soundboard-reason")
    });

    // Microphone blocked by a moderator.
    let channel_id = channel_of(&scene.target);
    scene
        .world
        .run(
            scene
                .admin
                .handle
                .api()
                .block_microphone(channel_id, member_id),
        )
        .unwrap();
    let window = &mut scene.window;
    window.until("the soundboard states the block", |window| {
        reason(window).0.contains("Your microphone is blocked")
    });
    assert!(reason(window).1);
    scene
        .world
        .run(
            scene
                .admin
                .handle
                .api()
                .unblock_microphone(channel_id, member_id),
        )
        .unwrap();
    let window = &mut scene.window;
    window.until("the soundboard can be used", |window| !reason(window).1);

    // A server without a soundboard: every test server has one, so the window forgets it.
    let server_id = scene.admin.handle.id();
    window.state.update(&mut window.cx, |state, cx| {
        state.forget_soundboard_support_for_test(server_id, cx);
    });
    window.until("the soundboard states the server", |window| {
        reason(window)
            .0
            .contains("This server does not support the soundboard")
    });
    assert!(reason(window).1);
    scene.leave();
}

/// Test 5: a play that the server refuses, here by its limit of five plays in ten seconds,
/// states the reason in the panel and moves no control.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_refused_play_states_the_reason_of_the_server_and_moves_no_control(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let member_id = own_account(&mut scene.window);
    let sounds: Vec<UserSound> = ["One", "Two"]
        .into_iter()
        .map(|name| add_user_sound(&mut scene.window, name, Some("🔔"), 3_000))
        .collect();
    open_panel(&mut scene.window);
    scene.window.until("the sounds are listed", |window| {
        sounds.iter().all(|sound| window.shows(user_key(sound)))
    });
    let mut plays = Vec::new();
    for turn in 0..5 {
        let sound = &sounds[turn % 2];
        scene.window.click(user_key(sound));
        let before = plays.clone();
        until_listed(
            &scene.world,
            &mut scene.window,
            &scene.caller,
            &scene.target,
            member_id,
            "a new play",
            |listed| listed.is_some_and(|listed| !before.contains(&listed.play_id)),
        );
        plays.push(
            listed_sound(&scene.caller, &scene.target, member_id)
                .unwrap()
                .play_id,
        );
    }
    let window = &mut scene.window;
    let names: Vec<&'static str> = sounds
        .iter()
        .map(user_key)
        .chain([
            "soundboard-stop",
            "own-soundboard",
            "own-microphone",
            "own-leave",
        ])
        .collect();
    let bounds = |window: &mut Window| -> Vec<_> {
        window.settle();
        names
            .iter()
            .map(|name| window.cx.debug_bounds(name))
            .collect()
    };
    let placed = bounds(window);
    window.click(user_key(&sounds[1]));
    window.until("the refusal is stated", |window| {
        window.shows("soundboard-refused")
    });
    assert!(
        crate::admin_pages::drawn_text(window)
            .iter()
            .any(|painted| painted
                .text
                .starts_with("The server limits attempts. Try again in"))
    );
    assert_eq!(bounds(window), placed);
    scene.leave();
}

/// Test 6: every action of the panel works by keyboard.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn every_action_of_the_soundboard_works_by_keyboard(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let member_id = own_account(&mut scene.window);
    let applause = add_user_sound(&mut scene.window, "Applause", Some("👏"), 4_000);
    scene.window.tab_to("own-soundboard");
    scene.window.press("enter");
    scene.window.until("the panel is open", |window| {
        window.shows("soundboard-panel") && window.shows(user_key(&applause))
    });
    scene.window.tab_to(user_key(&applause));
    scene.window.press("space");
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        member_id,
        "the sound plays",
        |sound| sound.is_some(),
    );
    scene
        .window
        .until("Stop is shown", |window| window.shows("soundboard-stop"));
    scene.window.tab_to("soundboard-stop");
    scene.window.press("enter");
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        member_id,
        "the stop ends the play",
        |sound| sound.is_none(),
    );
    scene.window.press("escape");
    scene.window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    scene.leave();
}

/// Test 7: while the administrator plays a sound, the window shows it on the tile (the blue
/// ring and the emoji badge) and on the row of the administrator in the own call; both end
/// with the play. A sound without an emoji shows the general sound sign. The own play of the
/// window shows the same on its own tile and row.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_other_people_see_the_sound_on_the_tile_and_the_row_of_the_player(cx: &mut TestAppContext) {
    use junto_media::calls::SoundToPlay;

    let mut scene = scene(cx, true);
    let admin_id = scene.caller.handle.live().view().model.unwrap().account.id;
    let board = UserSoundboard::new(scene.admin.device.client.data_dir().clone());
    let horn = board.add(&tone(2_500), "Horn", Some("📯")).unwrap();
    let plain = board.add(&tone(2_500), "Plain", None).unwrap();
    let tile_badge = crate::harness::selector(format!("call-tile-sound:{admin_id}"));
    let tile_sign = crate::harness::selector(format!("call-tile-sound-sign:{admin_id}"));
    let row_mark = crate::harness::selector(format!("occupant-sound:{admin_id}"));
    let admin_occupant = |window: &mut Window| {
        occupants(window)
            .into_iter()
            .find(|occupant| occupant.account_id == admin_id)
    };

    for (sound, emoji) in [(horn, Some("📯")), (plain, None)] {
        scene
            .world
            .run(scene.caller.calls.play_sound(SoundToPlay::User {
                board: board.clone(),
                sound,
            }))
            .unwrap();
        scene
            .window
            .until("the tile and the row show the sound", |window| {
                window.shows(tile_badge)
                    && window.shows(row_mark)
                    && admin_occupant(window)
                        .and_then(|occupant| occupant.sound)
                        .is_some_and(|mark| mark.emoji.as_deref() == emoji)
            });
        assert_eq!(scene.window.shows(tile_sign), emoji.is_none());
        scene.window.until("the mark ends with the play", |window| {
            !window.shows(tile_badge)
                && !window.shows(row_mark)
                && admin_occupant(window).is_some_and(|occupant| occupant.sound.is_none())
        });
    }

    let own_id = own_account(&mut scene.window);
    let bell = add_user_sound(&mut scene.window, "Bell", Some("🔔"), 2_500);
    open_panel(&mut scene.window);
    scene.window.click(user_key(&bell));
    let own_badge = crate::harness::selector(format!("call-tile-sound:{own_id}"));
    let own_row = crate::harness::selector(format!("occupant-sound:{own_id}"));
    scene.window.press("escape");
    scene
        .window
        .until("the own tile and row show the sound", |window| {
            window.shows(own_badge)
                && window.shows(own_row)
                && own(window)
                    .and_then(|occupant| occupant.sound)
                    .is_some_and(|mark| mark.emoji.as_deref() == Some("🔔"))
        });
    scene
        .window
        .until("the own mark ends with the play", |window| {
            !window.shows(own_badge) && !window.shows(own_row)
        });
    scene.leave();
}

/// A sound of `millis` milliseconds at `hz`, apart from the tones of the microphones.
fn pitched(millis: u32, hz: f32) -> Vec<u8> {
    let samples: Vec<i16> = (0..48 * millis)
        .map(|index| {
            let phase = index as f32 * std::f32::consts::TAU * hz / 48_000.0;
            (phase.sin() * 12_000.0) as i16
        })
        .collect();
    encode(&samples)
}

/// The pitch of a sound that the person listens to in the settings.
const LISTENED_HZ: f32 = 1_000.0;

/// Step 7b, test 6: Listen in the settings during a call plays the sound in the playout of
/// the call of this device, and sends nothing: the other person hears nothing of it, and
/// the server lists no sound of the person.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn listen_during_a_call_reaches_the_own_playout_and_nothing_reaches_the_call(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let member_id = own_account(&mut scene.window);
    let sound = UserSoundboard::new(data_dir(&mut scene.window))
        .add(&pitched(4_000, LISTENED_HZ), "Chime", None)
        .unwrap();
    let window = &mut scene.window;
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let listen = crate::harness::selector(format!("soundboard-listen:{}", sound.id));
    window.until("the sound is listed", |window| window.shows(listen));
    assert!(heard(&window.sound, LISTENED_HZ) < ABSENT_DBFS);
    window.click(listen);
    window.until("the own playout plays the sound", |window| {
        heard(&window.sound, LISTENED_HZ) > -40.0
    });
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_millis(2_500) {
        window.run_tasks();
        assert!(
            heard(&scene.caller.sound, LISTENED_HZ) < ABSENT_DBFS,
            "the other person hears the listened sound"
        );
        assert!(
            listed_sound(&scene.caller, &scene.target, member_id).is_none(),
            "the server lists a sound of the person"
        );
        scene
            .world
            .run(async { tokio::time::sleep(Duration::from_millis(50)).await });
    }
    assert!(heard(&scene.caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS);
    window.press("escape");
    scene.leave();
}

/// Step 7b, test 2: a sound added in the settings is in "My sounds" of the panel.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_sound_added_in_the_settings_is_in_my_sounds_of_the_panel(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let mut scene = scene(cx, true);
    let window = &mut scene.window;
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let file = files.path().join("Whistle.wav");
    std::fs::write(&file, pitched(600, LISTENED_HZ)).unwrap();
    window.in_shell(move |shell, _, cx| shell.use_soundboard_file(file, cx));
    window.until("the form of the new sound", |window| {
        window.shows("soundboard-new-add")
    });
    window.click("soundboard-new-add");
    let store = UserSoundboard::new(data_dir(window));
    window.until("stored", |_| store.list().unwrap().len() == 1);
    let whistle = store.list().unwrap().remove(0);
    window.press("escape");
    window.until("the settings are closed", |window| {
        !window.shows("settings-dialog")
    });
    open_panel(window);
    window.until("My sounds lists it", |window| {
        window.shows(user_key(&whistle))
    });
    assert!(
        control(window, user_key(&whistle))
            .unwrap()
            .0
            .contains("Whistle")
    );
    window.press("escape");
    scene.leave();
}

/// Step 7b, test 8: a holder of "use soundboard" with the panel open sees each change of the
/// sounds of the server that another client makes, through the events of the server.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_panel_follows_the_changes_of_the_server_sounds_through_events(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    open_panel(&mut scene.window);
    scene.window.until("the empty server part", |window| {
        window.shows("soundboard-server-empty")
    });
    let gong = add_server_sound(&scene.world, &scene.admin, "Gong", None, 300);
    scene
        .window
        .until("the added sound", |window| window.shows(server_key(&gong)));
    scene
        .world
        .run(scene.admin.handle.api().change_server_sound(
            gong.id,
            &junto_client_core::protocol::soundboard::ChangeServerSound {
                name: Some("Temple bell".to_owned()),
                emoji: Some(Some("🔔".to_owned())),
                replaces: Some(junto_client_core::protocol::soundboard::SoundLabel {
                    name: "Gong".to_owned(),
                    emoji: None,
                }),
            },
        ))
        .unwrap();
    scene.window.until("the changed sound", |window| {
        control(window, server_key(&gong))
            .is_some_and(|(label, _)| label.contains("🔔 Temple bell"))
    });
    scene
        .world
        .run(scene.admin.handle.api().remove_server_sound(gong.id))
        .unwrap();
    scene.window.until("the removed sound", |window| {
        !window.shows(server_key(&gong)) && window.shows("soundboard-server-empty")
    });
    scene.window.press("escape");
    scene.leave();
}
