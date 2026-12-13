//! The soundboard of a call in the window (ADR 0524): the panel of the call controls and of
//! the call window, its two parts, the fetch of the server sounds, the states that refuse a
//! play, the permission and the keyboard.

use super::*;
use crate::support::TestServer;
use junto_client_core::live::StreamStatus;
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::ids::{AccountId, ServerRoleId};
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::soundboard::{PlayingSound, ServerSound, encode};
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

/// Whether the window draws the Soundboard button disabled with the reason that the person
/// does not hold "use soundboard".
fn not_allowed(window: &mut Window) -> bool {
    use junto_client::state::soundboard::Unusable;
    control(window, "own-soundboard").is_some_and(|(label, disabled)| {
        disabled
            && label == junto_client::text::soundboard::button_label(Some(Unusable::NotAllowed))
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
    /// The proxy in front of the server that the window reaches, when the scene has one.
    proxy: Option<crate::support::FaultProxy>,
    /// The roles of the member, by the permission that each gives.
    roles: Vec<(ServerPermission, ServerRoleId)>,
}

fn scene(cx: &mut TestAppContext, players: bool) -> Scene {
    scene_with(cx, players, |_| {})
}

fn scene_with(
    cx: &mut TestAppContext,
    players: bool,
    before_join: impl FnOnce(&mut Window),
) -> Scene {
    let permissions = if players {
        vec![ServerPermission::UseSoundboard]
    } else {
        Vec::new()
    };
    scene_of(cx, &permissions, false, before_join)
}

/// A scene whose window reaches the server through a proxy, and whose member holds each of
/// `permissions` by a role of its own.
fn proxied_scene(cx: &mut TestAppContext, permissions: &[ServerPermission]) -> Scene {
    scene_of(cx, permissions, true, |_| {})
}

/// Whether the window holds this permission on the server of the scene.
fn holds(window: &mut Window, admin: &Admin, permission: ServerPermission) -> bool {
    window
        .state
        .read_with(&window.cx, |state, _| {
            state.server(admin.handle.id()).and_then(|server| {
                server
                    .live()
                    .view()
                    .model
                    .map(|model| model.account.server_permissions.contains(&permission))
            })
        })
        .unwrap_or(false)
}

fn scene_of(
    cx: &mut TestAppContext,
    permissions: &[ServerPermission],
    proxied: bool,
    before_join: impl FnOnce(&mut Window),
) -> Scene {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let proxy = proxied.then(|| world.run(crate::support::FaultProxy::start(&server)));
    let address = proxy
        .as_ref()
        .map_or_else(|| server.address(), |proxy| proxy.address());
    let (directory, mut window) = member(cx, &world, &address, &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let member_id = own_account(&mut window);
    let mut roles = Vec::new();
    for (index, permission) in permissions.iter().enumerate() {
        let role = world
            .run(admin.handle.api().create_server_role(&CreateServerRole {
                color: None,
                hoist: false,
                name: format!("Players {index}"),
                permissions: vec![*permission],
            }))
            .unwrap();
        world
            .run(admin.handle.api().assign_server_role(member_id, role.id))
            .unwrap();
        roles.push((*permission, role.id));
        let permission = *permission;
        window.until("the member holds the permission", |window| {
            holds(window, &admin, permission)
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
        proxy,
        roles,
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

    /// The administrator takes the role that gives `permission` from the member, and the
    /// window holds the permission no longer.
    fn revoke(&mut self, permission: ServerPermission) {
        let member_id = own_account(&mut self.window);
        let role = self
            .roles
            .iter()
            .find(|(held, _)| *held == permission)
            .map(|(_, role)| *role)
            .unwrap();
        self.world
            .run(
                self.admin
                    .handle
                    .api()
                    .unassign_server_role(member_id, role),
            )
            .unwrap();
        let admin = &self.admin;
        self.window
            .until("the window no longer holds the permission", |window| {
                !holds(window, admin, permission)
            });
    }

    /// The administrator gives the role of `permission` to the member again.
    fn grant(&mut self, permission: ServerPermission) {
        let member_id = own_account(&mut self.window);
        let role = self
            .roles
            .iter()
            .find(|(held, _)| *held == permission)
            .map(|(_, role)| *role)
            .unwrap();
        self.world
            .run(self.admin.handle.api().assign_server_role(member_id, role))
            .unwrap();
        let admin = &self.admin;
        self.window
            .until("the window holds the permission", |window| {
                holds(window, admin, permission)
            });
    }

    fn proxy(&self) -> &crate::support::FaultProxy {
        self.proxy.as_ref().unwrap()
    }
}

/// The requests of the window for the files of server sounds.
fn file_requests(proxy: &crate::support::FaultProxy) -> usize {
    proxy
        .all()
        .iter()
        .filter(|seen| {
            let path = seen.path.split('?').next().unwrap_or_default();
            path.starts_with("/api/v1/server/sounds/") && path.ends_with("/file")
        })
        .count()
}

/// The requests of the window for the list of server sounds.
fn list_requests(proxy: &crate::support::FaultProxy) -> usize {
    proxy.seen("/api/v1/server/sounds").len()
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

/// Test 4a: without "use soundboard" the call controls and the call window show the
/// Soundboard button disabled with its reason (ADR 0790), and the server's sounds are not
/// requested.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_use_soundboard_the_soundboard_button_is_disabled_and_no_server_sound_is_requested(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, false);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    assert!(window.shows("own-microphone"));
    assert!(not_allowed(window));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(detached.shows("own-microphone"));
    assert!(not_allowed(&mut detached));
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

/// Test 4b to 4e: a microphone that the system refuses and a muted one leave the soundboard
/// usable; a blocked microphone and a server without a soundboard each disable the button
/// with its reason, and the open panel states it.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn each_state_that_refuses_a_sound_disables_the_soundboard_with_its_reason(
    cx: &mut TestAppContext,
) {
    use junto_client::state::soundboard::Unusable;
    use junto_client::text::soundboard as words;
    use junto_media::engine::MicrophoneState;
    use junto_media::permission::MicrophoneAccess;

    let mut scene = scene_with(cx, true, |window| {
        window.permission.set(MicrophoneAccess::Refused);
    });
    let member_id = own_account(&mut scene.window);
    let window = &mut scene.window;
    let reason = |window: &mut Window| control(window, "own-soundboard").unwrap();

    // No microphone: the system refuses it. A sound needs no microphone.
    window.until("the microphone has no permission", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .is_some_and(|call| call.microphone == MicrophoneState::NoPermission)
    });
    window.until("the soundboard can be used", |window| !reason(window).1);
    assert_eq!(reason(window).0, words::button_label(None));
    window.permission.set(MicrophoneAccess::Allowed);
    window.click("warning-retry-microphone");
    window.until("the microphone runs", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .is_some_and(|call| call.microphone == MicrophoneState::Running)
    });

    // Own microphone muted with the key of the mute, with the panel open: the soundboard
    // stays usable and the panel states no reason.
    open_panel(window);
    window
        .state
        .update(&mut window.cx, |state, _| state.toggle_mute());
    window.until("the window knows the mute", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().muted)
    });
    let (label, disabled) = reason(window);
    assert!(!disabled, "{label}");
    assert!(!window.shows("soundboard-reason"));
    window
        .state
        .update(&mut window.cx, |state, _| state.toggle_mute());
    window.until("the window knows the unmute", |window| {
        !window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().muted)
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
    assert_eq!(
        reason(window).0,
        words::button_label(Some(Unusable::Blocked))
    );
    assert!(draws(window, words::BLOCKED));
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
    assert_eq!(
        reason(window).0,
        words::button_label(Some(Unusable::Unsupported))
    );
    assert!(draws(window, words::UNSUPPORTED));
    scene.leave();
}

/// Test 6: the panel opens by keyboard, Tab reaches the button of a sound, and Escape closes
/// the panel.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_soundboard_opens_and_closes_by_keyboard(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let applause = add_user_sound(&mut scene.window, "Applause", Some("👏"), 4_000);
    scene.window.tab_to("own-soundboard");
    scene.window.press("enter");
    scene.window.until("the panel is open", |window| {
        window.shows("soundboard-panel") && window.shows(user_key(&applause))
    });
    scene.window.tab_to(user_key(&applause));
    scene
        .window
        .until("the focus is on the button of the sound", |window| {
            focus_on(window, user_key(&applause))
        });
    scene.window.press("space");
    scene
        .window
        .until("the panel states that playing is not available", |window| {
            window.shows("soundboard-refused")
        });
    assert!(draws(
        &mut scene.window,
        junto_client::state::soundboard::NOT_AVAILABLE
    ));
    scene.window.press("escape");
    scene.window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    scene.leave();
}

/// Whether the control with this name holds the keyboard focus.
fn focus_on(window: &mut Window, name: &'static str) -> bool {
    window.settle();
    match (
        window.cx.debug_bounds("focus-report"),
        window.cx.debug_bounds(name),
    ) {
        (Some(focused), Some(control)) => focused.center() == control.center(),
        _ => false,
    }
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

/// The time in which a play that a press started would be listed.
const NO_PLAY_WAIT: Duration = Duration::from_secs(2);

/// Requires that the server lists no sound of `account` in the call of `target` for a while.
#[track_caller]
fn no_play_listed(
    world: &World,
    window: &mut Window,
    caller: &Caller,
    target: &CallTarget,
    account: AccountId,
) {
    let started = std::time::Instant::now();
    while started.elapsed() < NO_PLAY_WAIT {
        window.run_tasks();
        assert!(
            listed_sound(caller, target, account).is_none(),
            "the server lists a play: {:?}",
            listed_sound(caller, target, account)
        );
        world.run(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
}

/// Step 7a fix 2 and 9: a moderator moves the person to another call while the panel is
/// open with a refusal. A press on a sound as it was drawn for the first call plays nothing
/// in the second; the next drawing puts the panel away, and the refusal is not shown in the
/// new call.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_move_to_another_call_puts_the_panel_away_and_a_press_drawn_before_plays_nothing(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let member_id = own_account(&mut scene.window);
    let focus = second_room(&scene.world, &scene.admin, &mut scene.window, "Focus");
    let applause = add_user_sound(&mut scene.window, "Applause", Some("👏"), 3_000);
    let broken = add_user_sound(&mut scene.window, "Broken", None, 3_000);
    open_panel(&mut scene.window);
    scene.window.until("the sounds are listed", |window| {
        window.shows(user_key(&applause)) && window.shows(user_key(&broken))
    });
    std::fs::remove_file(
        data_dir(&mut scene.window)
            .root()
            .join("soundboard")
            .join(format!("{}.wav", broken.id)),
    )
    .unwrap();
    scene.window.click(user_key(&broken));
    scene.window.until("the refusal is stated", |window| {
        window.shows("soundboard-refused")
    });

    moved_without_a_drawing(
        &scene.world,
        &scene.admin,
        &scene.window,
        &scene.target,
        &focus,
    );
    scene.window.press_as_drawn(user_key(&applause));
    no_play_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &focus,
        member_id,
    );
    scene
        .window
        .until("the panel of the first call is put away", |window| {
            !window.shows("soundboard-panel")
        });
    // The window still shows the first channel: the person opens the one of the new call.
    let room = scene.window.channel_row("Focus").unwrap();
    scene.window.click(room);
    scene
        .window
        .until("the soundboard of the new call can be used", |window| {
            control(window, "own-soundboard").is_some_and(|(_, disabled)| !disabled)
        });
    open_panel(&mut scene.window);
    scene.window.until("the panel lists the sounds", |window| {
        window.shows(user_key(&applause))
    });
    assert!(!scene.window.shows("soundboard-refused"));
    scene.window.press("escape");
    scene.leave();
}

/// Step 7a fix 1: "use soundboard" is taken from a member who also holds "manage soundboard"
/// while the panel fetches the files of several sounds into an empty cache. After the window
/// holds the permission no longer, the cache asks for no further file.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_revoked_use_soundboard_stops_the_fetch_of_the_server_sounds(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(
        cx,
        &[
            ServerPermission::UseSoundboard,
            ServerPermission::ManageSoundboard,
        ],
    );
    // Sounds of different lengths have different files: the cache keeps a file by its
    // SHA-256, so each sound needs a request of its own.
    for (name, millis) in [("One", 300), ("Two", 400), ("Three", 500), ("Four", 600)] {
        add_server_sound(&scene.world, &scene.admin, name, None, millis);
    }
    scene.proxy().hold_ending("/file");
    open_panel(&mut scene.window);
    let proxy = scene.proxy.as_ref().unwrap();
    scene
        .window
        .until("the first file request waits at the proxy", |_| {
            file_requests(proxy) >= 1
        });
    scene.revoke(ServerPermission::UseSoundboard);
    let asked = file_requests(scene.proxy());
    scene.proxy().release();
    scene.window.pass(Duration::from_secs(2));
    assert_eq!(
        file_requests(scene.proxy()),
        asked,
        "a file was asked for after the permission was taken"
    );
    scene.leave();
}

/// Step 7a fix 7: one file of the server answers a fault. The other sounds can be played,
/// and the failed one is disabled with its reason.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn one_failed_file_disables_its_sound_and_the_others_can_be_played(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    // Sounds of different lengths have different files: the cache keeps a file by its
    // SHA-256.
    let sounds: Vec<ServerSound> = [("One", 300), ("Two", 400), ("Three", 500)]
        .into_iter()
        .map(|(name, millis)| add_server_sound(&scene.world, &scene.admin, name, None, millis))
        .collect();
    scene.proxy().answer_with(
        "GET",
        &format!("/server/sounds/{}/file", sounds[1].id),
        500,
        br#"{"error":{"code":"internal","message":"the file could not be read"}}"#.to_vec(),
    );
    open_panel(&mut scene.window);
    scene.window.until("every sound is listed", |window| {
        sounds.iter().all(|sound| window.shows(server_key(sound)))
    });
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until("the other files are in the cache", |_| {
        cache.samples(server_id, &sounds[0]).unwrap().is_some()
            && cache.samples(server_id, &sounds[2]).unwrap().is_some()
    });
    let window = &mut scene.window;
    window.until("the failed sound is disabled", |window| {
        control(window, server_key(&sounds[1])).is_some_and(|(_, disabled)| disabled)
    });
    for usable in [&sounds[0], &sounds[2]] {
        assert!(!control(window, server_key(usable)).unwrap().1);
    }
    assert_eq!(
        crate::soundboard_call::description(window, server_key(&sounds[1])).as_deref(),
        Some(junto_client::text::soundboard::NOT_DOWNLOADED)
    );
    window.press("escape");
    scene.leave();
}

/// Step 7a fix 13: without "use soundboard" the window asks the server for no list and no
/// file of its sounds, in the call and with the call window.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_use_soundboard_the_window_asks_for_no_sound_list_and_no_file(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[]);
    add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    assert!(not_allowed(window));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(not_allowed(&mut detached));
    drop(detached);
    window.click("return-call");
    window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), 0);
    assert_eq!(file_requests(scene.proxy()), 0);
    scene.leave();
}

/// Step 7a fix 13: an open panel stays when "use soundboard" is taken, in the main window
/// and in the call window: it states the reason and shows no server sound, and nothing more
/// is asked of the server. When the permission returns, the open panel reads the list again.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_revoked_use_soundboard_keeps_the_open_panel_with_its_reason_in_both_windows(
    cx: &mut TestAppContext,
) {
    use junto_client::text::soundboard as words;

    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    open_panel(&mut scene.window);
    scene.window.until("the server sound is listed", |window| {
        window.shows(server_key(&fanfare))
    });
    scene.revoke(ServerPermission::UseSoundboard);
    scene.window.until(
        "the panel states that the permission is missing",
        |window| {
            window.shows("soundboard-panel")
                && window.shows("soundboard-reason")
                && !window.shows(server_key(&fanfare))
                && not_allowed(window)
        },
    );
    assert!(draws(&mut scene.window, words::NOT_ALLOWED));
    let lists = list_requests(scene.proxy());
    let files = file_requests(scene.proxy());
    scene.window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), lists);
    assert!(scene.window.shows("soundboard-panel"));

    scene.grant(ServerPermission::UseSoundboard);
    scene
        .window
        .until("the open panel reads the list again", |window| {
            list_requests(scene.proxy.as_ref().unwrap()) > lists
                && window.shows(server_key(&fanfare))
                && !window.shows("soundboard-reason")
        });
    assert!(scene.window.shows("soundboard-panel"));
    scene.window.press("escape");

    scene.window.click("detach-call");
    scene.window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = scene.window.call_window();
    detached.until("the button", |window| window.shows("own-soundboard"));
    open_panel(&mut detached);
    detached.until("the server sound is listed", |window| {
        window.shows(server_key(&fanfare))
    });
    drop(detached);
    scene.revoke(ServerPermission::UseSoundboard);
    let mut detached = scene.window.call_window();
    detached.until(
        "the panel of the call window states that the permission is missing",
        |window| {
            window.shows("soundboard-panel")
                && window.shows("soundboard-reason")
                && !window.shows(server_key(&fanfare))
                && not_allowed(window)
        },
    );
    assert!(draws(&mut detached, words::NOT_ALLOWED));
    drop(detached);
    let lists = list_requests(scene.proxy());
    scene.window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), lists);
    assert_eq!(file_requests(scene.proxy()), files);
    scene.window.click("return-call");
    scene.leave();
}

impl Scene {
    /// The administrator gives or takes the role of `permission` from the member, without
    /// waiting for the window.
    fn change_role(&mut self, permission: ServerPermission, given: bool) {
        let member_id = own_account(&mut self.window);
        let role = self
            .roles
            .iter()
            .find(|(held, _)| *held == permission)
            .map(|(_, role)| *role)
            .unwrap();
        let api = self.admin.handle.api();
        let changed = if given {
            self.world.run(api.assign_server_role(member_id, role))
        } else {
            self.world.run(api.unassign_server_role(member_id, role))
        };
        changed.unwrap();
    }
}

/// The requests of the window for the state of the server.
fn snapshot_requests(proxy: &crate::support::FaultProxy) -> usize {
    proxy
        .all()
        .iter()
        .filter(|seen| seen.method == "GET" && seen.path.ends_with("/snapshot"))
        .count()
}

/// The longest step of the tests of the reads after a permission notice: below the time
/// limit of an HTTP request of the client (40 s), so that a request that the proxy holds in a
/// step never ends by itself.
const STEP_PATIENCE: Duration = Duration::from_secs(30);

/// The end of one step of these tests. Every wait of the step ends by then, the settling of
/// the window included: [`Window::settle`] and [`Window::until`] wait up to
/// [`crate::harness::PATIENCE`].
#[derive(Clone, Copy)]
struct Step(std::time::Instant);

impl Step {
    fn begin() -> Self {
        Self(std::time::Instant::now() + STEP_PATIENCE)
    }

    #[track_caller]
    fn check(self, what: &str) {
        assert!(
            std::time::Instant::now() < self.0,
            "within the step of {STEP_PATIENCE:?} this did not hold: {what}"
        );
    }
}

/// As [`Window::settle`], within the step.
#[track_caller]
fn settle_in(window: &mut Window, step: Step) {
    window.holding(|window| {
        rest_in(window, step);
        if window.frame() > 0 {
            rest_in(window, step);
        }
    });
}

#[track_caller]
fn rest_in(window: &mut Window, step: Step) {
    while window.cx.executor().tick() {
        step.check("the application comes to rest");
    }
}

/// Whether the window draws this element now, without settling it.
fn on_screen(window: &mut Window, selector: &'static str) -> bool {
    window.cx.debug_bounds(selector).is_some()
}

/// Waits until `holds`, as [`Window::until`] does, within the step.
#[track_caller]
fn within(window: &mut Window, step: Step, what: &str, mut holds: impl FnMut(&mut Window) -> bool) {
    crate::limit::step(what);
    loop {
        settle_in(window, step);
        if holds(window) {
            return;
        }
        step.check(what);
        window.pass(Duration::from_millis(20));
    }
}

/// The window has handled what it was given, and a further fixed time has passed in which
/// it could have asked for more.
#[track_caller]
fn settled(window: &mut Window, step: Step) {
    settle_in(window, step);
    window.pass(Duration::from_secs(1));
    settle_in(window, step);
}

/// The event stream of the server is live again and the window has handled it, then the
/// fixed time of [`settled`] has passed: a count of requests after it is final. After a sound
/// is added, it lets the event of the add arrive before the panel opens, so that the notice
/// does not read the list again.
#[track_caller]
fn quiet(window: &mut Window, admin: &Admin, step: Step) {
    within(window, step, "the event stream is live", |window| {
        stream_status(window, admin) == Some(StreamStatus::Live)
    });
    settled(window, step);
}

/// The requests of the window for the list of server sounds that the server answered.
fn answered_lists(proxy: &crate::support::FaultProxy) -> usize {
    proxy
        .seen("/api/v1/server/sounds")
        .iter()
        .filter(|seen| seen.method == "GET" && matches!(seen.answer, Some((200, _))))
        .count()
}

/// Opens the panel within the step: the press waits for no request.
#[track_caller]
fn open_panel_in(window: &mut Window, step: Step) {
    settle_in(window, step);
    window.press_as_drawn("own-soundboard");
    within(window, step, "the soundboard panel is open", |window| {
        on_screen(window, "soundboard-panel")
    });
}

/// The drawn control with this name, as [`control`] gives it, within the step.
#[track_caller]
fn control_in(window: &mut Window, step: Step, name: &str) -> Option<(String, bool)> {
    settle_in(window, step);
    junto_client::ui::record_controls();
    window.holding(|window| window.cx.update(|window, _| window.refresh()));
    settle_in(window, step);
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

impl Scene {
    /// As [`Scene::revoke`] or [`Scene::grant`], within the step.
    #[track_caller]
    fn change_role_in(&mut self, permission: ServerPermission, given: bool, step: Step) {
        self.change_role(permission, given);
        let admin = &self.admin;
        within(
            &mut self.window,
            step,
            "the window holds the new permissions",
            |window| holds(window, admin, permission) == given,
        );
    }
}

/// The status of the event stream of the server of the scene in the window.
fn stream_status(window: &mut Window, admin: &Admin) -> Option<StreamStatus> {
    window.state.read_with(&window.cx, |state, _| {
        state
            .server(admin.handle.id())
            .map(|server| server.live().view().status)
    })
}

/// Fix round 2 of S2a: "use soundboard" is taken while the first read of the list waits at
/// the proxy, and given again with the panel still open. The grant reads the list exactly
/// once.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_grant_after_a_revoke_during_the_first_list_read_reads_the_list_once(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    scene.proxy().hold_request("GET", "/server/sounds");
    let step = Step::begin();
    open_panel_in(&mut scene.window, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the first list request waits at the proxy",
        |_| list_requests(proxy) == 1,
    );
    scene.change_role_in(ServerPermission::UseSoundboard, false, step);
    within(
        &mut scene.window,
        step,
        "the panel states the reason",
        |window| on_screen(window, "soundboard-panel") && on_screen(window, "soundboard-reason"),
    );
    scene.proxy().release_requests();
    quiet(&mut scene.window, &scene.admin, Step::begin());
    assert_eq!(list_requests(scene.proxy()), 1);
    assert_eq!(answered_lists(scene.proxy()), 0);

    scene.change_role(ServerPermission::UseSoundboard, true);
    let step = Step::begin();
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the server answers the list that the grant reads",
        |_| answered_lists(proxy) == 1,
    );
    within(
        &mut scene.window,
        step,
        "the open panel lists the sound",
        |window| on_screen(window, server_key(&fanfare)) && !on_screen(window, "soundboard-reason"),
    );
    quiet(&mut scene.window, &scene.admin, Step::begin());
    assert_eq!(list_requests(scene.proxy()), 2);
    assert_eq!(answered_lists(scene.proxy()), 1);
    assert!(scene.window.shows("soundboard-panel"));
    scene.window.press("escape");
    scene.leave();
}

/// Fix round 2 of S2a: between the notice of changed permissions and the snapshot with the
/// new permissions, which waits at the proxy, the window asks for no list and no file of
/// the server sounds, after a revoke and after a grant. After the snapshot a revoke asks
/// for nothing and a grant reads the list once.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn no_sound_is_asked_for_between_a_permission_notice_and_its_snapshot(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    open_panel(&mut scene.window);
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until(
        "the sound is listed and its file is in the cache",
        |window| {
            window.shows(server_key(&fanfare))
                && cache.samples(server_id, &fanfare).unwrap().is_some()
        },
    );
    quiet(&mut scene.window, &scene.admin, Step::begin());

    for given in [false, true] {
        let snapshots = snapshot_requests(scene.proxy());
        let (lists, files) = (list_requests(scene.proxy()), file_requests(scene.proxy()));
        let answered = answered_lists(scene.proxy());
        scene.proxy().hold_request("GET", "/snapshot");
        scene.change_role(ServerPermission::UseSoundboard, given);
        let step = Step::begin();
        let proxy = scene.proxy.as_ref().unwrap();
        within(
            &mut scene.window,
            step,
            "the snapshot after the notice waits at the proxy",
            |_| snapshot_requests(proxy) > snapshots,
        );
        // The stream of the server waits for this snapshot: the count cannot wait for it.
        settled(&mut scene.window, step);
        let proxy = scene.proxy.as_ref().unwrap();
        assert_eq!(
            (list_requests(proxy), file_requests(proxy)),
            (lists, files),
            "a sound request between the notice and the snapshot, given: {given}"
        );
        assert_eq!(
            holds(
                &mut scene.window,
                &scene.admin,
                ServerPermission::UseSoundboard
            ),
            !given
        );
        scene.proxy().release_requests();
        let admin = &scene.admin;
        within(
            &mut scene.window,
            step,
            "the snapshot brings the new permissions",
            |window| holds(window, admin, ServerPermission::UseSoundboard) == given,
        );
        let step = Step::begin();
        if given {
            let proxy = scene.proxy.as_ref().unwrap();
            within(
                &mut scene.window,
                step,
                "the server answers the list that the grant reads",
                |_| answered_lists(proxy) > answered,
            );
            within(
                &mut scene.window,
                step,
                "the panel lists the sound again",
                |window| {
                    on_screen(window, server_key(&fanfare))
                        && !on_screen(window, "soundboard-reason")
                },
            );
        } else {
            within(
                &mut scene.window,
                step,
                "the panel states the reason",
                |window| {
                    on_screen(window, "soundboard-reason")
                        && !on_screen(window, server_key(&fanfare))
                },
            );
        }
        quiet(&mut scene.window, &scene.admin, Step::begin());
        assert_eq!(
            (list_requests(scene.proxy()), answered_lists(scene.proxy())),
            (lists + usize::from(given), answered + usize::from(given)),
            "the lists read after the snapshot, given: {given}"
        );
    }
    scene.window.press("escape");
    scene.leave();
}

/// Review finding A of S2a: "use soundboard" is given while the panel is open, and the
/// snapshot with the new permissions is installed while the event stream still connects,
/// because its subscription waits at the proxy. The list is read exactly once, after the
/// stream is live.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_grant_whose_snapshot_arrives_while_the_stream_connects_reads_the_list_once_it_is_live(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    open_panel(&mut scene.window);
    scene
        .window
        .until("the open panel lists the sound", |window| {
            window.shows(server_key(&fanfare))
        });
    scene.revoke(ServerPermission::UseSoundboard);
    scene.window.until("the panel states the reason", |window| {
        window.shows("soundboard-panel") && window.shows("soundboard-reason")
    });
    quiet(&mut scene.window, &scene.admin, Step::begin());
    let lists = list_requests(scene.proxy());
    assert_eq!((lists, answered_lists(scene.proxy())), (1, 1));

    let snapshots = snapshot_requests(scene.proxy());
    scene.proxy().hold_request("GET", "/snapshot");
    scene.change_role(ServerPermission::UseSoundboard, true);
    let step = Step::begin();
    let proxy = scene.proxy.as_ref().unwrap();
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the snapshot after the notice waits and the stream connects",
        |window| {
            snapshot_requests(proxy) > snapshots
                && stream_status(window, admin) == Some(StreamStatus::Connecting)
        },
    );
    scene.proxy().hold_events();
    scene.proxy().release_requests();
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the snapshot is installed while the stream connects",
        |window| {
            holds(window, admin, ServerPermission::UseSoundboard)
                && stream_status(window, admin) == Some(StreamStatus::Connecting)
        },
    );
    settled(&mut scene.window, step);
    assert_eq!(
        stream_status(&mut scene.window, &scene.admin),
        Some(StreamStatus::Connecting)
    );
    assert_eq!(list_requests(scene.proxy()), lists);

    scene.proxy().release_events();
    let step = Step::begin();
    let admin = &scene.admin;
    within(&mut scene.window, step, "the stream is live", |window| {
        stream_status(window, admin) == Some(StreamStatus::Live)
    });
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the server answers the list that the grant reads",
        |_| answered_lists(proxy) == 2,
    );
    within(
        &mut scene.window,
        step,
        "the open panel lists the sound",
        |window| on_screen(window, server_key(&fanfare)) && !on_screen(window, "soundboard-reason"),
    );
    quiet(&mut scene.window, &scene.admin, Step::begin());
    assert_eq!(list_requests(scene.proxy()), lists + 1);
    scene.window.press("escape");
    scene.leave();
}

/// The identity that the server gave the window for its call.
fn seat(window: &mut Window) -> Option<String> {
    window
        .state
        .read_with(&window.cx, |state, _| state.calls().view().call)
        .map(|call| call.identity)
}

/// Fix round 1 of the S2a rewrite, item 3: the list that the panel read in one seat of a
/// call stays in that seat. In a new seat on the same server, a snapshot reads no list
/// before the panel opens, and the panel that opens shows no row of the earlier seat before
/// its own list is read.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_new_seat_on_the_same_server_reads_and_shows_no_list_of_the_seat_before(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    open_panel(&mut scene.window);
    scene.window.until("the panel lists the sound", |window| {
        window.shows(server_key(&fanfare))
    });
    scene.window.press("escape");
    let first = seat(&mut scene.window);
    assert!(first.is_some());
    scene.window.click("own-leave");
    scene
        .window
        .until("the window left the call", |window| seat(window).is_none());
    scene.window.click("join-call");
    scene.window.until("the new seat is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
            && seat(window).is_some_and(|identity| Some(identity) != first)
    });
    quiet(&mut scene.window, &scene.admin, Step::begin());
    let lists = list_requests(scene.proxy());
    assert_eq!(lists, 1);

    scene.revoke(ServerPermission::UseSoundboard);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    scene.grant(ServerPermission::UseSoundboard);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    assert_eq!(
        list_requests(scene.proxy()),
        lists,
        "a snapshot in the new seat read the list before its panel opened"
    );

    scene.proxy().hold_request("GET", "/server/sounds");
    let step = Step::begin();
    open_panel_in(&mut scene.window, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the list request of the new seat waits at the proxy",
        |_| list_requests(proxy) == lists + 1,
    );
    settled(&mut scene.window, step);
    assert!(
        on_screen(&mut scene.window, "soundboard-reading")
            && !on_screen(&mut scene.window, server_key(&fanfare)),
        "the panel of the new seat shows the list of the seat before"
    );
    scene.proxy().release_requests();
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the panel lists the sound of its own read",
        |window| answered_lists(proxy) == 2 && on_screen(window, server_key(&fanfare)),
    );
    scene.window.press("escape");
    scene.leave();
}

/// Fix round 1 of the S2a rewrite, item 4: a fetch of the server sounds deleted the file of a
/// listed sound and waits for the file of another at the proxy when a notice of changed
/// permissions stops it. Until the snapshot is installed the panel shows no sound as ready,
/// and no file is asked for before the list is read again.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_permission_notice_during_a_fetch_shows_no_sound_as_ready_and_asks_for_no_file(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(
        cx,
        &[
            ServerPermission::UseSoundboard,
            ServerPermission::ManageSoundboard,
        ],
    );
    let gong = add_server_sound(&scene.world, &scene.admin, "Gong", None, 300);
    quiet(&mut scene.window, &scene.admin, Step::begin());
    open_panel(&mut scene.window);
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until(
        "the sound is listed and its file is in the cache",
        |window| {
            window.shows(server_key(&gong)) && cache.samples(server_id, &gong).unwrap().is_some()
        },
    );
    quiet(&mut scene.window, &scene.admin, Step::begin());
    let files = file_requests(scene.proxy());

    scene.proxy().hold_request("GET", "/file");
    let step = Step::begin();
    let bell = add_server_sound(&scene.world, &scene.admin, "Bell", None, 500);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the file of the added sound waits at the proxy",
        |_| file_requests(proxy) == files + 1,
    );
    scene
        .world
        .run(scene.admin.handle.api().remove_server_sound(gong.id))
        .unwrap();
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the next fetch deleted the file of the removed sound and waits for the other",
        |_| file_requests(proxy) == files + 2 && cache.samples(server_id, &gong).unwrap().is_none(),
    );

    let snapshots = snapshot_requests(scene.proxy());
    scene.proxy().hold_request("GET", "/snapshot");
    scene.change_role(ServerPermission::ManageSoundboard, false);
    let noticed = std::time::Instant::now();
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the snapshot after the notice waits at the proxy",
        |_| snapshot_requests(proxy) > snapshots,
    );
    settled(&mut scene.window, step);
    let gong_ready = control_in(&mut scene.window, step, server_key(&gong))
        .is_some_and(|(_, disabled)| !disabled);
    assert!(
        !gong_ready && on_screen(&mut scene.window, "soundboard-reading"),
        "after the notice the panel shows a sound of the stopped fetch as ready"
    );
    assert_eq!(file_requests(scene.proxy()), files + 2);
    scene.proxy().release_requests();
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the snapshot brings the new permissions",
        |window| !holds(window, admin, ServerPermission::ManageSoundboard),
    );

    let step = Step::begin();
    within(
        &mut scene.window,
        step,
        "the list is read again and the added sound is ready",
        |window| {
            on_screen(window, server_key(&bell))
                && !on_screen(window, server_key(&gong))
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    quiet(&mut scene.window, &scene.admin, Step::begin());
    let seen = scene.proxy().all();
    let read_again = seen
        .iter()
        .filter(|seen| {
            seen.method == "GET" && seen.path.split('?').next() == Some("/api/v1/server/sounds")
        })
        .map(|seen| seen.arrived)
        .filter(|arrived| *arrived > noticed)
        .min()
        .expect("the list is read after the notice");
    let early = seen
        .iter()
        .filter(|seen| {
            let path = seen.path.split('?').next().unwrap_or_default();
            path.starts_with("/api/v1/server/sounds/") && path.ends_with("/file")
        })
        .filter(|seen| seen.arrived > noticed && seen.arrived < read_again)
        .count();
    assert_eq!(
        early, 0,
        "a file was asked for before the list was read again"
    );
    scene.window.press("escape");
    scene.leave();
}
