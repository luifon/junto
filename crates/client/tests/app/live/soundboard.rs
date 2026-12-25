//! The soundboard of a call in the window (ADR 0524): the panel of the call controls and of
//! the call window, its two parts, the fetch of the server sounds, the states that refuse a
//! play, the permission and the keyboard.

use super::*;
use crate::support::TestServer;
use junto_client::state::soundboard::{BoardCommand, FetchEnds, HandledNotices, SoundList};
use junto_client::text::soundboard as words;
use junto_client_core::live::StreamStatus;
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::ids::{
    AccountId, CallId, ServerId, ServerRoleId, SoundId, SoundPlayId,
};
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::soundboard::{
    PlaySound, PlayingSound, ServerSound, SoundKind, encode,
};
use junto_client_core::sound_cache::SoundCache;
use junto_client_core::soundboard::{UserSound, UserSoundboard};

/// The pitch of the sounds that the test makes.
const TONE_HZ: f32 = 660.0;

/// A sound of `millis` milliseconds that the test makes: a tone of 660 Hz.
fn tone(millis: u32) -> Vec<u8> {
    encode(&tone_samples(millis, TONE_HZ))
}

/// The samples of a tone of `hz` of the level of [`tone`], at 48 kHz.
fn tone_samples(millis: u32, hz: f32) -> std::sync::Arc<[i16]> {
    (0..48 * millis)
        .map(|index| {
            let phase = index as f32 * std::f32::consts::TAU * hz / 48_000.0;
            (phase.sin() * 6_000.0) as i16
        })
        .collect()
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
    /// When the member pressed Join.
    joined_at: std::time::Instant,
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

/// The time limit of a request of the window in [`proxied_scene_with_long_requests`].
const LONG_REQUEST: Duration = Duration::from_secs(600);

/// As [`proxied_scene`], with a limit of 10 minutes for each request of the window, for a test
/// that holds an answer at the proxy over steps that took more than the 40 s of the client on a
/// busy machine (ADR 0714).
fn proxied_scene_with_long_requests(
    cx: &mut TestAppContext,
    permissions: &[ServerPermission],
) -> Scene {
    let _limit = junto_client_core::api::ReqwestTransport::request_limit_for_test(LONG_REQUEST);
    proxied_scene(cx, permissions)
}

/// The Soundboard button is greyed with the reason of a person without "use soundboard".
fn greyed(window: &mut Window) -> bool {
    control(window, "own-soundboard").is_some_and(|(label, disabled)| {
        disabled && label.contains(junto_client::text::soundboard::NOT_ALLOWED)
    })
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
    let mut scene = scene_joined(cx, permissions, proxied, before_join);
    past_the_grant(&mut scene.window);
    scene
}

/// The unusable state of the soundboard in the view that the window drew last: `None` without
/// a call or a soundboard.
fn drawn_unusable(
    window: &mut Window,
) -> Option<Option<junto_client::state::soundboard::Unusable>> {
    window.settle();
    window.shell.read_with(&window.cx, |shell, _| {
        shell
            .drawn()
            .and_then(|view| view.call.as_ref())
            .and_then(|call| call.soundboard.as_ref())
            .map(|board| board.unusable)
    })
}

const NOT_GRANTED: junto_client::state::soundboard::Unusable =
    junto_client::state::soundboard::Unusable::NotGranted;

/// The media server has allowed the soundboard track of the member, or another reason than
/// its grant disables the soundboard.
fn past_the_grant(window: &mut Window) {
    window.until("the media server has given the grant", |window| {
        drawn_unusable(window) != Some(Some(NOT_GRANTED))
    });
}

/// As [`scene_of`], from the moment at which the call is connected and lists the member,
/// whether the media server has allowed the soundboard track yet or not.
fn scene_joined(
    cx: &mut TestAppContext,
    permissions: &[ServerPermission],
    proxied: bool,
    before_join: impl FnOnce(&mut Window),
) -> Scene {
    let mut scene = scene_before_join(cx, permissions, proxied, before_join);
    scene.press_join();
    scene.until_connected();
    scene
}

/// As [`scene_joined`], before the member presses Join.
fn scene_before_join(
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
    let joined_at = std::time::Instant::now();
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
        joined_at,
    }
}

impl Scene {
    fn press_join(&mut self) {
        self.joined_at = std::time::Instant::now();
        self.window.click("join-call");
    }

    fn until_connected(&mut self) {
        self.window
            .until("the call is connected and lists the member", |window| {
                window
                    .view()
                    .call
                    .is_some_and(|call| call.phase == Phase::Connected)
                    && own(window).is_some_and(|occupant| occupant.presence == Presence::Here)
            });
    }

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

/// The panel opens from the call controls and from the call window, and shows both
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

/// Both parts list their sounds with emoji and name, and the panel fetches the files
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

/// Without "use soundboard" the call controls and the call window show the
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
    // The server sends the add of a sound only to holders of "use soundboard": the window
    // has no notice of it to handle, and the barrier is its state without the permission.
    quiet_now(window, &scene.admin);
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

/// A microphone that the system refuses and a muted one leave the soundboard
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

/// The panel opens by keyboard, Tab reaches the button of a sound, Space plays it, and
/// Escape closes the panel.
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
        .until("the sound plays", |window| !plays(window).is_empty());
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

/// A sound added in the settings is in "My sounds" of the panel.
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

/// A holder of "use soundboard" with the panel open sees each change of the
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

/// Requires that the window plays no sound for a while.
#[track_caller]
fn no_play_listed(world: &World, window: &mut Window) {
    let before = plays(window);
    let started = std::time::Instant::now();
    while started.elapsed() < NO_PLAY_WAIT {
        window.run_tasks();
        assert_eq!(plays(window), before, "the window plays a sound");
        world.run(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
}

/// A moderator moves the person to another call while the panel is
/// open with a refusal. A press on a sound as it was drawn for the first call plays nothing
/// in the second; the next drawing puts the panel away, and the refusal is not shown in the
/// new call.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_move_to_another_call_puts_the_panel_away_and_a_press_drawn_before_plays_nothing(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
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
    no_play_listed(&scene.world, &mut scene.window);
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

/// The permission "use soundboard" is taken from a member who also holds "manage soundboard"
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
    quiet_after_adds(&mut scene.window, &scene.admin, 4);
    let step = Step::begin();
    scene.proxy().hold_ending("/file");
    open_panel_in(&mut scene.window, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the first file request waits at the proxy",
        |_| file_requests(proxy) >= 1,
    );
    let asked = file_requests(scene.proxy());
    let before = handled(&mut scene.window, &scene.admin);
    scene.change_role_in(ServerPermission::UseSoundboard, false, step);
    quiet_after_permissions(&mut scene.window, &scene.admin, step, before);
    assert_eq!(
        file_requests(scene.proxy()),
        asked,
        "a file was asked for while the permission was taken"
    );
    scene.proxy().release();
    settled(&mut scene.window, step);
    assert_eq!(
        file_requests(scene.proxy()),
        asked,
        "a file was asked for after the permission was taken"
    );
    scene.leave();
}

/// One file of the server answers a fault. The other sounds can be played,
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

/// Without "use soundboard" the window asks the server for no list and no
/// file of its sounds, in the call and with the call window.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_use_soundboard_the_window_asks_for_no_sound_list_and_no_file(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[]);
    add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    assert!(not_allowed(window));
    window.press_as_drawn("own-soundboard");
    window.pass(Duration::from_millis(300));
    assert!(!window.shows("soundboard-panel"));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(not_allowed(&mut detached));
    detached.press_as_drawn("own-soundboard");
    detached.pass(Duration::from_millis(300));
    assert!(!detached.shows("soundboard-panel"));
    assert!(not_allowed(&mut detached));
    drop(detached);
    window.click("return-call");
    // The server sends the add of a sound only to holders of "use soundboard": the window
    // has no notice of it to handle, and the barrier is its state without the permission.
    quiet_now(window, &scene.admin);
    assert_eq!(list_requests(scene.proxy()), 0);
    assert_eq!(file_requests(scene.proxy()), 0);
    scene.leave();
}

/// An open panel stays when "use soundboard" is taken, in the main window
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
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until(
        "the server sound is listed and its file is in the cache",
        |window| {
            window.shows(server_key(&fanfare))
                && cache.samples(server_id, &fanfare).unwrap().is_some()
        },
    );
    quiet_now(&mut scene.window, &scene.admin);
    let lists = list_requests(scene.proxy());
    let files = file_requests(scene.proxy());
    let before = handled(&mut scene.window, &scene.admin);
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
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    assert_eq!(list_requests(scene.proxy()), lists);
    assert_eq!(file_requests(scene.proxy()), files);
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
    detached.until("the button is not greyed", |window| {
        window.shows("own-soundboard") && !greyed(window)
    });
    open_panel(&mut detached);
    detached.until("the server sound is listed", |window| {
        window.shows(server_key(&fanfare))
    });
    drop(detached);
    quiet_now(&mut scene.window, &scene.admin);
    let lists = list_requests(scene.proxy());
    let files = file_requests(scene.proxy());
    let before = handled(&mut scene.window, &scene.admin);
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
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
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
        let drawn = window.frame();
        step.check("the window draws its frame");
        if drawn > 0 {
            rest_in(window, step);
        }
    });
}

#[track_caller]
fn rest_in(window: &mut Window, step: Step) {
    loop {
        let worked = window.cx.executor().tick();
        step.check("the application comes to rest");
        if !worked {
            return;
        }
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
        let held = holds(window);
        step.check(what);
        if held {
            return;
        }
        window.pass(Duration::from_millis(20));
        step.check(what);
    }
}

/// The window has handled what it was given, and a further fixed time has passed in which
/// it could have asked for more.
#[track_caller]
fn settled(window: &mut Window, step: Step) {
    settle_in(window, step);
    window.pass(Duration::from_secs(1));
    step.check("the fixed time after the window came to rest");
    settle_in(window, step);
}

/// The soundboard notices of the server of the scene that the window has handled.
fn handled(window: &mut Window, admin: &Admin) -> HandledNotices {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_notices_for_test(admin.handle.id())
    })
}

/// The barrier before a count of requests: the event stream of the server is live, the
/// window has handled the notices that `noticed` waits for, and then the fixed time of
/// [`settled`] has passed. After a sound is added, it lets the event of the add arrive before
/// the panel opens, so that the notice does not read the list again.
#[track_caller]
fn quiet(
    window: &mut Window,
    admin: &Admin,
    step: Step,
    what: &str,
    noticed: impl Fn(HandledNotices) -> bool,
) {
    within(
        window,
        step,
        &format!("the event stream is live and the window handled {what}"),
        |window| {
            stream_status(window, admin) == Some(StreamStatus::Live)
                && noticed(handled(window, admin))
        },
    );
    settled(window, step);
}

/// As [`quiet`], when no notice is due: the window has handled the state that it holds.
#[track_caller]
fn quiet_now(window: &mut Window, admin: &Admin) {
    quiet(
        window,
        admin,
        Step::begin(),
        "the state that it holds",
        |_| true,
    );
}

/// As [`quiet`], after `count` sounds were added to the server: the window has handled the
/// notice of each add.
#[track_caller]
fn quiet_after_adds(window: &mut Window, admin: &Admin, count: usize) {
    quiet(
        window,
        admin,
        Step::begin(),
        "the add of each sound",
        |now| now.sounds >= count,
    );
}

/// As [`quiet`], for the notices of a change of permissions after `before`: the notice and
/// the snapshot that it loads.
#[track_caller]
fn quiet_after_permissions(window: &mut Window, admin: &Admin, step: Step, before: HandledNotices) {
    quiet(
        window,
        admin,
        step,
        "the notice of changed permissions and its snapshot",
        |now| now.permissions > before.permissions && now.replaced > before.replaced,
    );
}

/// The list requests that the server answered with the list (status 200): a request that the
/// proxy holds, refuses or loses is not counted.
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
    /// As [`Scene::change_role`], within the step.
    #[track_caller]
    fn change_role_by(&mut self, permission: ServerPermission, given: bool, step: Step) {
        let member_id = own_account(&mut self.window);
        let role = self
            .roles
            .iter()
            .find(|(held, _)| *held == permission)
            .map(|(_, role)| *role)
            .unwrap();
        let api = self.admin.handle.api();
        let changed = if given {
            step.run(
                &self.world,
                "the change of the role",
                api.assign_server_role(member_id, role),
            )
        } else {
            step.run(
                &self.world,
                "the change of the role",
                api.unassign_server_role(member_id, role),
            )
        };
        changed.unwrap();
    }

    /// As [`Scene::revoke`] or [`Scene::grant`], within the step.
    #[track_caller]
    fn change_role_in(&mut self, permission: ServerPermission, given: bool, step: Step) {
        self.change_role_by(permission, given, step);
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

/// The time limit of a request of [`proxied_scene_with_long_requests`], which runs from before
/// the proxy sees the request, less a margin for the time before it arrives.
const OUTSTANDING: Duration = LONG_REQUEST.saturating_sub(Duration::from_secs(60));

/// The one list request of the window waits at the proxy unanswered, the window has handled
/// no end of its fetch, and the request is younger than the time limit of the client: the
/// request is still out.
#[track_caller]
fn first_list_outstanding(window: &mut Window, admin: &Admin, proxy: &crate::support::FaultProxy) {
    let seen = proxy.seen("/api/v1/server/sounds");
    let ends = fetch_ends(window, admin);
    assert!(
        seen.len() == 1
            && seen[0].answer.is_none()
            && seen[0].arrived.elapsed() < OUTSTANDING
            && ends == FetchEnds::default(),
        "the first list request is no longer out when the revoke is handled, so the test does \
         not show a revoke during the first read: {} list requests, the first unanswered: {}, \
         {:?} after it arrived; the ends of the fetch: {ends:?}",
        seen.len(),
        seen.first().is_some_and(|seen| seen.answer.is_none()),
        seen.first().map(|seen| seen.arrived.elapsed())
    );
}

/// The revoke stopped the running fetch of the list while its work ran and the client still
/// waited for the answer of `request`, the first list request: in the client it had not
/// ended, by its time limit or otherwise.
#[track_caller]
fn first_list_pending_at_the_revoke(window: &mut Window, admin: &Admin, request: u64) {
    let stopped = window.state.read_with(&window.cx, |state, _| {
        state.soundboard_stopped_fetches_for_test()
    });
    assert!(
        stopped.first().is_some_and(|fetch| {
            fetch.server_id == admin.handle.id() && !fetch.ended && fetch.open.contains(&request)
        }),
        "the client no longer waited for the first list request ({request}) when the revoke \
         stopped the fetch, so the test does not show a revoke during the first read: \
         {stopped:?}"
    );
}

/// The permission "use soundboard" is taken while the first read of the list waits at
/// the proxy, and given again with the panel still open. The revoke is handled while that
/// request is still out, in the client and at the proxy: the steps before it can take longer
/// than the 40 s limit of a request of the client. The grant reads the list exactly once.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_grant_after_a_revoke_during_the_first_list_read_reads_the_list_once(cx: &mut TestAppContext) {
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet_after_adds(&mut scene.window, &scene.admin, 1);
    let step = Step::begin();
    scene.proxy().hold_request("GET", "/server/sounds");
    open_panel_in(&mut scene.window, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the first list request waits at the proxy",
        |_| list_requests(proxy) == 1 && crate::support::held_by_proxies().len() == 1,
    );
    let request = crate::support::held_by_proxies()[0];
    let held = Step::begin();
    let before = handled(&mut scene.window, &scene.admin);
    // The state that the notice loads waits at the proxy until the window has handled the
    // notice: otherwise a slow window can take the new state first, which ends the fetch
    // before the notice does.
    scene.proxy().hold_answer_ending("GET", "/snapshot");
    scene.change_role_by(ServerPermission::UseSoundboard, false, held);
    let admin = &scene.admin;
    within(
        &mut scene.window,
        held,
        "the window handled the notice of the revoke",
        |window| handled(window, admin).permissions > before.permissions,
    );
    scene.proxy().release_answers();
    within(
        &mut scene.window,
        held,
        "the window holds the new permissions",
        |window| !holds(window, admin, ServerPermission::UseSoundboard),
    );
    first_list_pending_at_the_revoke(&mut scene.window, &scene.admin, request);
    first_list_outstanding(
        &mut scene.window,
        &scene.admin,
        scene.proxy.as_ref().unwrap(),
    );
    within(
        &mut scene.window,
        held,
        "the panel states the reason",
        |window| on_screen(window, "soundboard-panel") && on_screen(window, "soundboard-reason"),
    );
    scene.proxy().release_requests();
    // From here no request of the window is held: the step bounds only the hold.
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    assert_eq!(list_requests(scene.proxy()), 1);
    assert_eq!(answered_lists(scene.proxy()), 0);

    let before = handled(&mut scene.window, &scene.admin);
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
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    assert_eq!(list_requests(scene.proxy()), 2);
    assert_eq!(answered_lists(scene.proxy()), 1);
    assert!(scene.window.shows("soundboard-panel"));
    scene.window.press("escape");
    scene.leave();
}

/// Between the notice of changed permissions and the snapshot with the
/// new permissions, which waits at the proxy, the window asks for no list and no file of
/// the server sounds, after a revoke and after a grant. After the snapshot a revoke asks
/// for nothing and a grant reads the list once.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn no_sound_is_asked_for_between_a_permission_notice_and_its_snapshot(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    quiet_after_adds(&mut scene.window, &scene.admin, 1);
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
    quiet_now(&mut scene.window, &scene.admin);

    for given in [false, true] {
        let snapshots = snapshot_requests(scene.proxy());
        let (lists, files) = (list_requests(scene.proxy()), file_requests(scene.proxy()));
        let answered = answered_lists(scene.proxy());
        let before = handled(&mut scene.window, &scene.admin);
        let step = Step::begin();
        scene.proxy().hold_request("GET", "/snapshot");
        scene.change_role_by(ServerPermission::UseSoundboard, given, step);
        let proxy = scene.proxy.as_ref().unwrap();
        within(
            &mut scene.window,
            step,
            "the snapshot after the notice waits at the proxy",
            |_| snapshot_requests(proxy) > snapshots,
        );
        // The stream of the server waits for this snapshot and cannot be live: the count
        // waits for the window to have handled the notice.
        let admin = &scene.admin;
        within(
            &mut scene.window,
            step,
            "the window handled the notice of changed permissions",
            |window| handled(window, admin).permissions > before.permissions,
        );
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
        quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
        assert_eq!(
            (list_requests(scene.proxy()), answered_lists(scene.proxy())),
            (lists + usize::from(given), answered + usize::from(given)),
            "the lists read after the snapshot, given: {given}"
        );
    }
    scene.window.press("escape");
    scene.leave();
}

/// The permission "use soundboard" is given while the panel is open, and the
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
    quiet_after_adds(&mut scene.window, &scene.admin, 1);
    open_panel(&mut scene.window);
    scene
        .window
        .until("the open panel lists the sound", |window| {
            window.shows(server_key(&fanfare))
        });
    let before = handled(&mut scene.window, &scene.admin);
    scene.revoke(ServerPermission::UseSoundboard);
    scene.window.until("the panel states the reason", |window| {
        window.shows("soundboard-panel") && window.shows("soundboard-reason")
    });
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    let lists = list_requests(scene.proxy());
    assert_eq!((lists, answered_lists(scene.proxy())), (1, 1));

    let snapshots = snapshot_requests(scene.proxy());
    let before = handled(&mut scene.window, &scene.admin);
    let step = Step::begin();
    scene.proxy().hold_request("GET", "/snapshot");
    scene.change_role_by(ServerPermission::UseSoundboard, true, step);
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
    // The stream waits for its held events and cannot be live: the count waits for the
    // window to have handled the notice and the snapshot.
    within(
        &mut scene.window,
        step,
        "the window handled the notice of changed permissions and its snapshot",
        |window| {
            let now = handled(window, admin);
            now.permissions > before.permissions && now.replaced > before.replaced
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
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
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

/// The list that the panel read in one seat of a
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
    quiet_after_adds(&mut scene.window, &scene.admin, 1);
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
    quiet_now(&mut scene.window, &scene.admin);
    let lists = list_requests(scene.proxy());
    assert_eq!(lists, 1);

    let before = handled(&mut scene.window, &scene.admin);
    scene.revoke(ServerPermission::UseSoundboard);
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    let before = handled(&mut scene.window, &scene.admin);
    scene.grant(ServerPermission::UseSoundboard);
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
    assert_eq!(
        list_requests(scene.proxy()),
        lists,
        "a snapshot in the new seat read the list before its panel opened"
    );

    let step = Step::begin();
    scene.proxy().hold_request("GET", "/server/sounds");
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

/// A
/// fetch of the server sounds deleted the file of a listed sound and waits for the file of
/// another at the proxy when a notice of changed permissions stops it. The fetch started with
/// no fetch running, so only that notice ends it, and the panel draws the list that it read
/// until then. Until the snapshot is installed the panel shows no sound as ready, and no file is
/// asked for before the list is read again.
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
    let (gong, bell, step) = deleting_fetch(&mut scene);
    assert!(
        ready_in(&mut scene.window, step, &gong),
        "before the notice the panel draws the list that it read"
    );
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    let files = file_requests(scene.proxy());

    let snapshots = snapshot_requests(scene.proxy());
    let before = handled(&mut scene.window, &scene.admin);
    scene.proxy().hold_request("GET", "/snapshot");
    let noticed = std::time::Instant::now();
    scene.change_role_by(ServerPermission::ManageSoundboard, false, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the snapshot after the notice waits at the proxy",
        |_| snapshot_requests(proxy) > snapshots,
    );
    // The stream of the server waits for this snapshot and cannot be live: the count waits
    // for the window to have handled the notice.
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the window handled the notice of changed permissions",
        |window| handled(window, admin).permissions > before.permissions,
    );
    settled(&mut scene.window, step);
    let gong_ready = control_in(&mut scene.window, step, server_key(&gong))
        .is_some_and(|(_, disabled)| !disabled);
    assert!(
        !gong_ready && on_screen(&mut scene.window, "soundboard-reading"),
        "after the notice the panel shows a sound of the stopped fetch as ready"
    );
    assert_eq!(file_requests(scene.proxy()), files);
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
        "the list is read again and the other sound is ready",
        |window| {
            on_screen(window, server_key(&bell))
                && !on_screen(window, server_key(&gong))
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    quiet_after_permissions(&mut scene.window, &scene.admin, Step::begin(), before);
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

impl Step {
    /// The time left in the step.
    fn remaining(self) -> Duration {
        self.0.saturating_duration_since(std::time::Instant::now())
    }

    /// Runs `work` on the runtime of the test, as [`World::run`] does, within the step.
    #[track_caller]
    fn run<F: std::future::Future>(self, world: &World, what: &str, work: F) -> F::Output {
        self.check(what);
        let remaining = self.remaining();
        let output = world.run(async move { tokio::time::timeout(remaining, work).await });
        self.check(what);
        output.unwrap_or_else(|_| {
            panic!("within the step of {STEP_PATIENCE:?} this did not end: {what}")
        })
    }
}

/// Waits until `holds` without running the window: the client core and the proxy go on, and
/// the window handles what they told it only at its next turn.
#[track_caller]
fn unhandled(
    window: &mut Window,
    step: Step,
    what: &str,
    mut holds: impl FnMut(&mut Window) -> bool,
) {
    crate::limit::step(what);
    loop {
        let held = holds(window);
        step.check(what);
        if held {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether the panel draws the button of this sound as one that can be played.
#[track_caller]
fn ready_in(window: &mut Window, step: Step, sound: &ServerSound) -> bool {
    control_in(window, step, server_key(sound)).is_some_and(|(_, disabled)| !disabled)
}

/// Two sounds of the server whose files the cache held for the open panel, and a fetch that
/// the removal of the first started: it deleted the file of the first, which the list of the
/// panel still names, and waits at the proxy for the file of the second, which the test took
/// from the cache. Returns the two sounds and the step of the held request.
fn deleting_fetch(scene: &mut Scene) -> (ServerSound, ServerSound, Step) {
    let gong = add_server_sound(&scene.world, &scene.admin, "Gong", None, 300);
    let bell = add_server_sound(&scene.world, &scene.admin, "Bell", None, 500);
    quiet_after_adds(&mut scene.window, &scene.admin, 2);
    open_panel(&mut scene.window);
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until(
        "both sounds are listed and their files are in the cache",
        |window| {
            window.shows(server_key(&gong))
                && window.shows(server_key(&bell))
                && cache.samples(server_id, &gong).unwrap().is_some()
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    quiet_now(&mut scene.window, &scene.admin);
    let name = junto_client_core::sound_cache::file_name(server_id, &bell.sha256).unwrap();
    std::fs::remove_file(
        data_dir(&mut scene.window)
            .root()
            .join("sound-cache")
            .join(name),
    )
    .unwrap();
    let files = file_requests(scene.proxy());

    let step = Step::begin();
    scene.proxy().hold_request("GET", "/file");
    let api = scene.admin.handle.api();
    step.run(
        &scene.world,
        "the removal of the first sound",
        api.remove_server_sound(gong.id),
    )
    .unwrap();
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the fetch deleted the file of the removed sound and waits for the other",
        |_| file_requests(proxy) == files + 1 && cache.samples(server_id, &gong).unwrap().is_none(),
    );
    assert!(
        on_screen(&mut scene.window, server_key(&gong)),
        "a fetch that runs takes the rows of the list that was read"
    );
    (gong, bell, step)
}

/// The rest of [`deleting_fetch`] for a denying state that the window handles before the
/// notice of changed permissions: "use soundboard" is taken, and the client core installs the
/// snapshot that denies it before the window runs, so that the window follows the state
/// first and stops the fetch there.
fn denied_before_the_notice(scene: &mut Scene, step: Step) {
    scene.proxy().hold_request("GET", "/server/sounds");
    let member_id = own_account(&mut scene.window);
    let role = scene.roles[0].1;
    let api = scene.admin.handle.api();
    step.run(
        &scene.world,
        "the revoke",
        api.unassign_server_role(member_id, role),
    )
    .unwrap();
    let admin = &scene.admin;
    unhandled(
        &mut scene.window,
        step,
        "the client core installed the snapshot that denies the soundboard",
        |window| {
            !holds(window, admin, ServerPermission::UseSoundboard)
                && stream_status(window, admin) == Some(StreamStatus::Live)
        },
    );
    settle_in(&mut scene.window, step);
    within(
        &mut scene.window,
        step,
        "the panel states the reason",
        |window| on_screen(window, "soundboard-reason"),
    );
}

/// A fetch deleted the file of a sound that the
/// panel lists, and the window handles the state that denies "use soundboard" before the
/// notice of changed permissions, which stops the fetch. After the grant, while the list is
/// read again, the panel shows no sound of the earlier list as ready.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_fetch_stopped_by_a_denying_state_before_its_notice_leaves_no_sound_ready(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let (gong, bell, step) = deleting_fetch(&mut scene);
    denied_before_the_notice(&mut scene, step);
    let lists = list_requests(scene.proxy());
    scene.change_role_in(ServerPermission::UseSoundboard, true, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the list that the grant reads waits at the proxy",
        |_| list_requests(proxy) == lists + 1,
    );
    settle_in(&mut scene.window, step);
    assert!(
        !ready_in(&mut scene.window, step, &gong)
            && on_screen(&mut scene.window, "soundboard-reading"),
        "while the list is read again the panel shows the sound whose file the stopped fetch \
         deleted as ready"
    );
    scene.proxy().release_requests();
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    within(
        &mut scene.window,
        step,
        "the list read again lists the other sound, ready",
        |window| {
            on_screen(window, server_key(&bell))
                && !on_screen(window, server_key(&gong))
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    scene.window.press("escape");
    scene.leave();
}

/// The ends of the running fetches of the server of the scene that the window has handled.
fn fetch_ends(window: &mut Window, admin: &Admin) -> FetchEnds {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_fetch_ends_for_test(admin.handle.id())
    })
}

/// The fetches of the server sounds that the window started.
fn fetches_started(window: &mut Window) -> u64 {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_fetches_started_for_test()
    })
}

/// The part of the panel for the sounds of the server, in the view that the window drew last,
/// without settling it.
fn drawn_server_list(window: &mut Window) -> Option<SoundList> {
    window.shell.read_with(&window.cx, |shell, _| {
        shell
            .drawn()
            .and_then(|view| view.call.as_ref())
            .and_then(|call| call.soundboard.as_ref())
            .map(|board| board.server.clone())
    })
}

/// Takes a newer list turn of the server of the scene, as a newer fetch takes it, within the
/// step. The turn may wait for the lock of the data directory, so it is taken on a thread that
/// the runtime of the test does not own: the shutdown of that runtime waits for its blocking
/// threads, and a turn that never ends would hold the test after the step failed.
#[track_caller]
fn take_newer_turn(scene: &mut Scene, step: Step) {
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    let (taken, turn) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = taken.send(cache.list_turn(server_id));
    });
    step.run(&scene.world, "a newer list turn of the server", turn)
        .unwrap()
        .unwrap();
}

/// The cache
/// itself ends the fetch that deleted the file of a listed sound with `stopped`, before any
/// notice, because a newer list turn of the server started meanwhile. The administration page
/// reads the list without a turn of the cache: the turn that the test takes stands for a newer
/// fetch. The panel shows no sound of the earlier list as ready, and, as the state lets the
/// person use the soundboard and the panel is open, the window reads the list once more. A read
/// that the cache stops again reads nothing further: the panel waits until it opens again.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_fetch_that_the_cache_stopped_leaves_no_sound_ready(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let (gong, bell, step) = deleting_fetch(&mut scene);
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    take_newer_turn(&mut scene, step);
    let ended = fetch_ends(&mut scene.window, &scene.admin);
    let lists = list_requests(scene.proxy());
    step.check("the held file request waits until the newer turn is taken");
    scene.proxy().release_requests();
    scene.proxy().hold_request("GET", "/server/sounds");
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the window handled the end of the stopped fetch",
        |window| fetch_ends(window, admin).stopped == ended.stopped + 1,
    );
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the list is read once more and waits at the proxy",
        |_| list_requests(proxy) == lists + 1,
    );
    settle_in(&mut scene.window, step);
    assert!(
        cache.samples(server_id, &bell).unwrap().is_none(),
        "the stopped fetch wrote the file"
    );
    assert_eq!(
        fetch_ends(&mut scene.window, &scene.admin),
        FetchEnds {
            stopped: ended.stopped + 1,
            ..ended
        }
    );
    assert_eq!(
        drawn_server_list(&mut scene.window),
        Some(SoundList::Reading),
        "after the cache stopped the fetch the panel does not wait for the list read once more"
    );
    assert!(
        !ready_in(&mut scene.window, step, &gong),
        "after the cache stopped the fetch the panel shows the sound whose file it deleted as \
         ready"
    );

    take_newer_turn(&mut scene, step);
    let ended = fetch_ends(&mut scene.window, &scene.admin);
    let started = fetches_started(&mut scene.window);
    step.check("the held list request waits until the newer turn is taken");
    scene.proxy().release_requests();
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the window handled the end of the read once more, stopped too",
        |window| fetch_ends(window, admin).stopped == ended.stopped + 1,
    );
    settled(&mut scene.window, step);
    assert_eq!(
        fetches_started(&mut scene.window),
        started,
        "after a second stopped fetch a fetch of the list started"
    );
    assert_eq!(
        list_requests(scene.proxy()),
        lists + 1,
        "after a second stopped fetch the list was read again"
    );
    assert_eq!(
        drawn_server_list(&mut scene.window),
        Some(SoundList::Reading)
    );

    let step = Step::begin();
    scene.window.press("escape");
    open_panel_in(&mut scene.window, step);
    within(
        &mut scene.window,
        step,
        "the panel that opens again reads the list and the other sound is ready",
        |window| {
            on_screen(window, server_key(&bell))
                && !on_screen(window, server_key(&gong))
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    scene.window.press("escape");
    scene.leave();
}

/// As in `a_fetch_stopped_by_a_denying_state_before_its_notice_leaves_no_sound_ready`, and the
/// list request that the grant
/// makes is refused. The panel states the failure, not the list of before the stopped fetch.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_read_after_a_stopped_fetch_shows_the_failure_and_not_the_earlier_list(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let (gong, bell, step) = deleting_fetch(&mut scene);
    denied_before_the_notice(&mut scene, step);
    scene.proxy().release_requests();
    scene
        .proxy()
        .fail_ending("/server/sounds", [crate::support::Fault::Refused]);
    let refused = |proxy: &crate::support::FaultProxy| {
        proxy
            .seen("/api/v1/server/sounds")
            .iter()
            .filter(|seen| {
                seen.method == "GET"
                    && seen
                        .answer
                        .as_ref()
                        .is_some_and(|(status, _)| *status != 200)
            })
            .count()
    };
    let before = refused(scene.proxy());
    let ended = fetch_ends(&mut scene.window, &scene.admin);
    scene.change_role_in(ServerPermission::UseSoundboard, true, step);
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the proxy refused the list that the grant reads",
        |_| refused(proxy) > before,
    );
    let admin = &scene.admin;
    within(
        &mut scene.window,
        step,
        "the window handled the end of the fetch whose list was refused",
        |window| fetch_ends(window, admin).failed == ended.failed + 1,
    );
    settle_in(&mut scene.window, step);
    assert!(
        matches!(
            drawn_server_list(&mut scene.window),
            Some(SoundList::Failed(_))
        ) && on_screen(&mut scene.window, "soundboard-failed")
            && !on_screen(&mut scene.window, server_key(&gong))
            && !on_screen(&mut scene.window, server_key(&bell)),
        "after the refused read the panel shows the list of before the stopped fetch"
    );
    scene.window.press("escape");
    scene.leave();
}

/// A fetch runs for the list that the panel
/// read, and deleted the file of a listed sound, when a notice of a changed sound starts a new
/// fetch, whose list request waits at the proxy. The new fetch stops the running one, and the
/// window draws the panel again in that update: with no other change of the state, the drawn
/// panel waits for the list and shows no sound of the earlier list as ready.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_sound_notice_that_replaces_a_running_fetch_draws_no_sound_of_the_earlier_list_as_ready(
    cx: &mut TestAppContext,
) {
    use junto_client_core::protocol::events::Event;

    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let (gong, bell, step) = deleting_fetch(&mut scene);
    assert!(
        ready_in(&mut scene.window, step, &gong),
        "while the first fetch runs the panel draws the list that it read"
    );
    scene.proxy().hold_request("GET", "/server/sounds");
    let lists = list_requests(scene.proxy());
    let server_id = scene.admin.handle.id();
    // The notice comes alone: no change of the state of the server comes with it, which would
    // make the window draw again by itself.
    let changed = Event::ServerSoundChanged {
        sound: bell.clone(),
    };
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.soundboard_notice_for_test(server_id, changed, cx)
        });
    step.check("the window handles the notice");
    let proxy = scene.proxy.as_ref().unwrap();
    within(
        &mut scene.window,
        step,
        "the list request of the new fetch waits at the proxy",
        |_| list_requests(proxy) == lists + 1,
    );
    settle_in(&mut scene.window, step);
    let gong_ready = ready_in(&mut scene.window, step, &gong);
    let bell_ready = ready_in(&mut scene.window, step, &bell);
    assert!(
        !gong_ready
            && !bell_ready
            && drawn_server_list(&mut scene.window) == Some(SoundList::Reading),
        "after a new fetch replaced the running one the drawn panel shows a sound of the \
         earlier list as ready (Gong: {gong_ready}, Bell: {bell_ready})"
    );
    step.check("the panel is drawn before the held requests are released");
    scene.proxy().release_requests();
    let cache = SoundCache::new(data_dir(&mut scene.window));
    within(
        &mut scene.window,
        step,
        "the new list lists the other sound, ready",
        |window| {
            on_screen(window, server_key(&bell))
                && !on_screen(window, server_key(&gong))
                && cache.samples(server_id, &bell).unwrap().is_some()
        },
    );
    scene.window.press("escape");
    scene.leave();
}

/// The commands that the window sent to the soundboard of its media engine.
fn commands(window: &mut Window) -> Vec<BoardCommand> {
    window
        .state
        .read_with(&window.cx, |state, _| state.soundboard_commands_for_test())
}

fn plays(window: &mut Window) -> Vec<usize> {
    commands(window)
        .into_iter()
        .filter_map(|command| match command {
            BoardCommand::Play(samples) => Some(samples.len()),
            _ => None,
        })
        .collect()
}

/// The play requests that reached the proxy.
fn play_requests(proxy: &crate::support::FaultProxy) -> Vec<PlaySound> {
    proxy
        .seen(PLAY_PATH)
        .into_iter()
        .filter(|seen| seen.method == "POST")
        .map(|seen| serde_json::from_slice(&seen.body).unwrap())
        .collect()
}

const PLAY_PATH: &str = "/api/v1/call/sound";

/// The call of the scene as the server of the window lists it.
fn call_id(window: &mut Window, target: &CallTarget) -> CallId {
    window.state.read_with(&window.cx, |state, _| {
        state
            .server(target.server_id)
            .and_then(|server| server.live().view().model)
            .and_then(|model| model.call_at(&target.place).map(|call| call.id))
            .unwrap()
    })
}

fn ready(window: &mut Window, sound: &ServerSound) {
    let key = server_key(sound);
    window.until("the sound is ready", |window| {
        control(window, key).is_some_and(|(_, disabled)| !disabled)
    });
}

/// The member presses a server sound in a call in which the window's microphone is in the
/// state that `before_join` set: the play request reaches the server.
fn press_sends_a_play(cx: &mut TestAppContext, before_join: impl FnOnce(&mut Window)) {
    let mut scene = scene_of(cx, &[ServerPermission::UseSoundboard], true, before_join);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    open_panel(window);
    ready(window, &fanfare);
    assert!(!window.shows("soundboard-reason"));
    window.click(server_key(&fanfare));
    let proxy = scene.proxy.as_ref().unwrap();
    window.until("the play request was sent", |_| {
        play_requests(proxy).len() == 1
    });
    assert_eq!(play_requests(proxy)[0].sound_id, Some(fanfare.id));
    scene.window.permission.release();
    scene.leave();
}

/// A muted person may play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_muted_person_sees_the_soundboard_enabled_and_a_press_sends_the_play(cx: &mut TestAppContext) {
    press_sends_a_play(cx, |window| {
        let calls = window
            .state
            .read_with(&window.cx, |state, _| state.calls().clone());
        calls.set_muted(true);
    });
}

/// A person whose system gives no microphone may play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_person_without_a_microphone_sees_the_soundboard_enabled_and_a_press_sends_the_play(
    cx: &mut TestAppContext,
) {
    press_sends_a_play(cx, |window| {
        window
            .permission
            .set(junto_media::permission::MicrophoneAccess::Refused);
    });
}

/// A person at the permission prompt of the system may play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_person_at_the_permission_prompt_sees_the_soundboard_enabled_and_a_press_sends_the_play(
    cx: &mut TestAppContext,
) {
    press_sends_a_play(cx, |window| {
        window
            .permission
            .set(junto_media::permission::MicrophoneAccess::NotAsked);
        window.permission.hold();
    });
}

/// A press sends one play request, and after its answer the samples of the sound
/// play on the own track once. The start event of the play reaches the window while the answer
/// is held, and plays nothing, also when the clock of the window then moves 2 s. The server stores the end of the play an hour late, and the
/// clocks of the own play and of the window are held from the press, so that neither the end
/// event, nor the time of the own play, nor the end of its mark puts the play away before Stop
/// is checked.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_press_sends_one_play_and_plays_the_sound_after_its_answer(cx: &mut TestAppContext) {
    use sqlx::Connection;
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 4_000);
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let window = &mut scene.window;
    open_panel(window);
    ready(window, &fanfare);
    let proxy = scene.proxy.as_ref().unwrap();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    window.hold_clock();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&fanfare));
    window.until(
        "the start event of the play reached the window while its answer waits",
        |window| proxy.answers_waiting() == 1 && own_listed(window).is_some(),
    );
    // A timer of the window that played the sound some time after the start event runs out
    // here, within the length of the sound, which no timer of the play reaches.
    window.cx.executor().advance_clock(Duration::from_secs(2));
    window.park();
    window.pass(Duration::from_millis(300));
    assert!(
        plays(window).is_empty(),
        "a sound played before the answer, after the start event"
    );
    let listed = own_listed(window);
    proxy.release_answers();
    window.until("the sound plays", |window| !plays(window).is_empty());
    window.pass(Duration::from_millis(300));
    assert_eq!(plays(window), vec![48 * 4_000]);
    assert_eq!(play_requests(proxy).len(), 1);
    let request = play_requests(proxy).remove(0);
    assert_eq!(request.call_id, call_id(window, &scene.target));
    assert_eq!(request.kind, SoundKind::Server);
    assert_eq!(listed, Some(the_answered_play(window, proxy)));
    window.until("the button shows the progress and Stop", |window| {
        window.shows("soundboard-stop")
    });
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    scene.leave();
}

/// Of quick presses one request is sent at a time, and only the newest press plays.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn quick_presses_send_one_request_at_a_time_and_play_the_newest(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds: Vec<ServerSound> = [("One", 400), ("Two", 500), ("Three", 3_000)]
        .into_iter()
        .map(|(name, millis)| add_server_sound(&scene.world, &scene.admin, name, None, millis))
        .collect();
    let window = &mut scene.window;
    open_panel(window);
    for sound in &sounds {
        ready(window, sound);
    }
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the first request waits for its answer", |_| {
        proxy.answers_waiting() == 1
    });
    window.press_as_drawn(server_key(&sounds[1]));
    window.press_as_drawn(server_key(&sounds[2]));
    window.pass(Duration::from_millis(300));
    assert_eq!(
        play_requests(proxy).len(),
        1,
        "a second request was sent at once"
    );
    proxy.release();
    window.until("a sound plays", |window| !plays(window).is_empty());
    window.until("both requests were sent", |_| {
        play_requests(proxy).len() == 2
    });
    window.pass(Duration::from_millis(500));
    let sent: Vec<Option<SoundId>> = play_requests(proxy)
        .iter()
        .map(|request| request.sound_id)
        .collect();
    assert_eq!(sent, vec![Some(sounds[0].id), Some(sounds[2].id)]);
    assert_eq!(plays(window), vec![48 * 3_000]);
    scene.leave();
}

/// A refused play states the reason of the server in the panel, plays nothing and
/// moves no control.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_refused_press_plays_nothing_and_states_the_reason(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    open_panel(window);
    ready(window, &fanfare);
    let placed = |window: &mut Window| {
        window.settle();
        [server_key(&fanfare), "own-soundboard", "own-leave"].map(|name| {
            window
                .cx
                .debug_bounds(name)
                .unwrap_or_else(|| panic!("{name} is not drawn"))
        })
    };
    let before = placed(window);
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.fail(PLAY_PATH, [crate::support::Fault::Refused]);
    window.click(server_key(&fanfare));
    window.until("the panel states the refusal", |window| {
        window.shows("soundboard-refused")
    });
    window.pass(Duration::from_millis(300));
    assert!(plays(window).is_empty());
    assert_eq!(placed(window), before);
    let refused = window
        .state
        .read_with(&window.cx, |state, _| {
            state.known_soundboard().refused.clone()
        })
        .unwrap();
    assert!(
        !refused.is_empty() && refused != words::NOT_ALLOWED,
        "{refused}"
    );
    scene.leave();
}

/// Stop ends the play on the server and stops the own track. The events and the clock of the
/// own play are held from the press, so that neither the server's end of the play nor its time
/// puts the play away before Stop is pressed.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn stop_sends_the_end_of_the_play_and_stops_the_own_track(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 8_000);
    let window = &mut scene.window;
    open_panel(window);
    ready(window, &fanfare);
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    scene.proxy.as_ref().unwrap().hold_events();
    window.click(server_key(&fanfare));
    window.until("the button shows Stop", |window| {
        window.shows("soundboard-stop")
    });
    let play_id = window
        .state
        .read_with(&window.cx, |state, _| state.known_soundboard().play.clone())
        .unwrap()
        .play_id;
    window.click("soundboard-stop");
    let proxy = scene.proxy.as_ref().unwrap();
    let end = format!("{PLAY_PATH}/{play_id}");
    window.until("the end of the play was sent", |_| {
        proxy.seen(&end).iter().any(|seen| seen.method == "DELETE")
    });
    assert_eq!(commands(window).last(), Some(&BoardCommand::Stop));
    assert!(!window.shows("soundboard-stop"));
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_events();
    scene.leave();
}

/// A play of another person in the call of this device reaches the gate of the
/// engine with its call; a play of another call does not.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_play_of_the_own_call_reaches_the_engine_and_one_of_another_call_does_not(
    cx: &mut TestAppContext,
) {
    use junto_client_core::live::Notice;
    use junto_client_core::protocol::events::Event;
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 900);
    let call = call_id(&mut scene.window, &scene.target);
    let admin_id = scene.admin.handle.account().unwrap();
    let played = scene
        .world
        .run(scene.admin.handle.api().play_sound(&PlaySound {
            call_id: call,
            kind: SoundKind::Server,
            sound_id: Some(fanfare.id),
            emoji: None,
            duration_ms: None,
        }))
        .unwrap();
    let announce = BoardCommand::Announce {
        server_id: scene.target.server_id,
        call_id: call,
        person: admin_id,
        play: played.play_id,
        length: Duration::from_millis(900),
    };
    scene.window.until("the play reaches the engine", |window| {
        commands(window).contains(&announce)
    });
    scene.window.until("its end reaches the engine", |window| {
        commands(window).iter().any(|command| {
            matches!(command, BoardCommand::Ended { play, .. } if *play == played.play_id)
        })
    });
    let before = commands(&mut scene.window).len();
    let other = Notice::Event {
        epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
        id: 0,
        at: time::OffsetDateTime::now_utc(),
        event: std::sync::Arc::new(Event::CallSoundStarted {
            call_id: CallId::generate(),
            place: scene.target.place,
            account_id: admin_id,
            sound: PlayingSound {
                play_id: SoundPlayId::generate(),
                kind: SoundKind::Server,
                sound_id: Some(fanfare.id),
                emoji: None,
            },
            duration_ms: 900,
        }),
    };
    let server_id = scene.target.server_id;
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.notice_fixture(server_id, &other, cx);
        });
    scene.window.pass(Duration::from_millis(200));
    assert_eq!(commands(&mut scene.window).len(), before);
    scene.leave();
}

/// The administrator of the scene plays a server sound in the call of the scene through the
/// API, as a client does.
fn admin_plays(scene: &mut Scene, sound: &ServerSound) -> SoundPlayId {
    let call = call_id(&mut scene.window, &scene.target);
    scene
        .world
        .run(scene.admin.handle.api().play_sound(&PlaySound {
            call_id: call,
            kind: SoundKind::Server,
            sound_id: Some(sound.id),
            emoji: None,
            duration_ms: None,
        }))
        .unwrap()
        .play_id
}

fn tile_mark(window: &mut Window, person: AccountId) -> bool {
    window.shows(crate::harness::selector(format!(
        "call-tile-sound:{person}"
    ))) && window.shows(crate::harness::selector(format!(
        "call-tile-sound-ring:{person}"
    )))
}

/// The tile of a person who plays shows the mark from the start event until the end
/// event; a snapshot that replaces the state of the server drops it. Each end is required
/// within 3 s of its cause, well before the clock of the device would end the mark of a sound
/// of 8 s.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_tile_of_a_player_shows_the_mark_from_the_start_event_until_the_end_event(
    cx: &mut TestAppContext,
) {
    use junto_client_core::live::Notice;
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 8_000);
    let admin_id = scene.admin.handle.account().unwrap();
    assert!(!tile_mark(&mut scene.window, admin_id));
    let play_id = admin_plays(&mut scene, &fanfare);
    scene.window.until("the tile shows the mark", |window| {
        tile_mark(window, admin_id)
    });
    let stopped = std::time::Instant::now();
    scene
        .world
        .run(scene.admin.handle.api().stop_sound(play_id))
        .unwrap();
    scene.window.until("the end event ends the mark", |window| {
        !tile_mark(window, admin_id)
    });
    // The sound lasts 8 s: a mark that only the clock of the device ended would last longer.
    assert!(
        stopped.elapsed() < Duration::from_secs(3),
        "{:?}",
        stopped.elapsed()
    );

    admin_plays(&mut scene, &fanfare);
    scene
        .window
        .until("the tile shows the mark again", |window| {
            tile_mark(window, admin_id)
        });
    let server_id = scene.target.server_id;
    let cursor = scene.window.state.read_with(&scene.window.cx, |state, _| {
        state
            .server(server_id)
            .and_then(|server| server.live().view().model)
            .unwrap()
            .cursor
    });
    let reloaded = std::time::Instant::now();
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.notice_fixture(server_id, &Notice::Reloaded { cursor }, cx);
        });
    // The sound lasts 8 s: the clock of the device would end the mark only then.
    while tile_mark(&mut scene.window, admin_id) {
        assert!(
            reloaded.elapsed() < Duration::from_secs(3),
            "the snapshot did not drop the mark within {:?}",
            reloaded.elapsed()
        );
        scene.window.pass(Duration::from_millis(20));
    }
    scene.leave();
}

/// The own play is marked on the own tile, and a sound without an emoji shows the
/// general sound sign.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_own_tile_shows_the_own_play_and_a_sound_without_an_emoji_shows_the_sound_sign(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let gong = add_server_sound(&scene.world, &scene.admin, "Gong", None, 3_000);
    let own = own_account(&mut scene.window);
    let window = &mut scene.window;
    open_panel(window);
    ready(window, &gong);
    window.click(server_key(&gong));
    window.until("the own tile shows the mark", |window| {
        tile_mark(window, own)
    });
    assert!(window.shows(crate::harness::selector(format!(
        "call-tile-sound-sign:{own}"
    ))));
    window.until("the mark ends with the play", |window| {
        !tile_mark(window, own)
    });
    scene.leave();
}

/// The tone of the sound that the administrator plays in the real check, apart from the
/// tones of the two microphones.
const BOARD_TONE_HZ: f32 = 1_000.0;

/// A place in what a sink played since `record_played`. It holds while the sink is not opened
/// again: an open forgets what the sink played before.
#[derive(Debug, Clone, Copy)]
struct Played {
    opens: usize,
    at: usize,
}

/// Forgets what the sink played and keeps all that it plays from now on: the start of that.
fn record(sound: &junto_media::audio::synthetic::SyntheticHost) -> Played {
    Played {
        opens: sound.record_played_counted(),
        at: 0,
    }
}

/// What the sink played from `from` on, with its rate, and the place where that ends. Fails
/// when the sink was opened again since `from`.
#[track_caller]
fn played_from(
    sound: &junto_media::audio::synthetic::SyntheticHost,
    from: Played,
) -> (Vec<f32>, u32, Played) {
    let (mut played, rate, opens) = sound.played_since_clear_counted();
    assert_eq!(
        opens, from.opens,
        "the sink was opened again, which forgot what it played before"
    );
    assert!(
        played.len() >= from.at,
        "the sink played {} samples, fewer than at the place {from:?}",
        played.len()
    );
    let end = Played {
        opens,
        at: played.len(),
    };
    played.drain(..from.at);
    (played, rate, end)
}

/// The loudest level of a tone in a half second of what the sink played from `from` on, the
/// last half second included.
#[track_caller]
fn loudest_heard(
    sound: &junto_media::audio::synthetic::SyntheticHost,
    hz: f32,
    from: Played,
) -> f32 {
    let (played, rate, _) = played_from(sound, from);
    let span = rate as usize / 2;
    let step = (rate as usize / 4).max(1);
    let level = |samples: &[f32]| junto_media::audio::synthetic::tone_level(samples, rate, hz);
    let Some(last) = played.len().checked_sub(span) else {
        return level(&played);
    };
    (0..=last)
        .step_by(step)
        .chain(std::iter::once(last))
        .map(|start| level(&played[start..start + span]))
        .fold(f32::MIN, f32::max)
}

/// The level of a tone in the last half second of what the sink played from `from` on, or in
/// all of it when that is shorter.
#[track_caller]
fn recently_heard(
    sound: &junto_media::audio::synthetic::SyntheticHost,
    hz: f32,
    from: Played,
) -> f32 {
    let (played, rate, _) = played_from(sound, from);
    let last = played.len().saturating_sub(rate as usize / 2);
    junto_media::audio::synthetic::tone_level(&played[last..], rate, hz)
}

/// How long a tone was heard in what the sink played from `from` on, by blocks of 20 ms; a
/// last shorter block counts by its length.
#[track_caller]
fn heard_for(
    sound: &junto_media::audio::synthetic::SyntheticHost,
    hz: f32,
    from: Played,
) -> Duration {
    let (played, rate, _) = played_from(sound, from);
    let block = (rate as usize / 50).max(1);
    let samples: usize = played
        .chunks(block)
        .filter(|samples| junto_media::audio::synthetic::tone_level(samples, rate, hz) > HEARD_DBFS)
        .map(<[f32]>::len)
        .sum();
    Duration::from_secs_f64(samples as f64 / f64::from(rate.max(1)))
}

/// A tone whose amplitude rises from a quarter to the whole over its length, so that the
/// level of the first part that arrives tells how far into the sound it is.
fn rising_tone(millis: u32) -> std::sync::Arc<[i16]> {
    let count = 48 * millis as usize;
    (0..count)
        .map(|index| {
            let rise = 0.25 + 0.75 * index as f32 / count as f32;
            let phase = std::f32::consts::TAU * BOARD_TONE_HZ * index as f32 / 48_000.0;
            (phase.sin() * rise * 0.5 * f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// The administrator plays a server sound; the window hears it on the
/// second track of the administrator and marks the tile until the end. A stop ends the mark
/// within 3 s and the sound. After the window mutes the sounds of the administrator, a play is
/// marked and not heard while its sound reaches the window, and the same sound is heard in the
/// next play once the window unmutes the administrator. The
/// server stores the end of each play an hour late, and the samples are sent once the window
/// has handled the start event, so that no play ends before its sound is sent; the clock of the
/// window is held from the second play on, so that no mark ends by the time of the window.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_sound_of_another_person_is_heard_marked_stopped_and_muted(cx: &mut TestAppContext) {
    use sqlx::Connection;
    const LENGTH: u32 = 3_000;
    let mut scene = scene(cx, true);
    let long = add_server_sound(&scene.world, &scene.admin, "Rain", None, 10_000);
    let admin_id = scene.admin.handle.account().unwrap();
    let server_id = scene.target.server_id;
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let mut notices = server_notices(&scene);
    let sender = scene.caller.calls.view().call.unwrap().identity;
    // A sound that outlasts every step of the test: only a stop ends it.
    let endless = || tone_samples(PATIENCE.as_millis() as u32 * 4, BOARD_TONE_HZ);

    let start = record(&scene.window.sound);
    admin_plays(&mut scene, &long);
    scene.window.until("the tile shows the mark", |window| {
        tile_mark(window, admin_id)
    });
    scene.caller.calls.soundboard_play(rising_tone(LENGTH));
    scene.window.until("the window hears the sound", |window| {
        loudest_heard(&window.sound, BOARD_TONE_HZ, start) > HEARD_DBFS
    });
    scene.window.until("the mark ends with the play", |window| {
        !tile_mark(window, admin_id)
    });
    scene.window.until("the sound ends", |window| {
        recently_heard(&window.sound, BOARD_TONE_HZ, start) < ABSENT_DBFS
    });

    let start = record(&scene.window.sound);
    scene.window.hold_clock();
    let play_id = admin_plays(&mut scene, &long);
    scene
        .window
        .until("the tile shows the mark of the long play", |window| {
            tile_mark(window, admin_id)
        });
    scene.caller.calls.soundboard_play(endless());
    scene
        .window
        .until("the window hears the long play", |window| {
            recently_heard(&window.sound, BOARD_TONE_HZ, start) > HEARD_DBFS
        });
    let stopped = std::time::Instant::now();
    scene
        .world
        .run(scene.admin.handle.api().stop_sound(play_id))
        .unwrap();
    scene.caller.calls.soundboard_stop();
    assert!(
        next_end_event(&scene.world, &mut notices, play_id).is_some(),
        "the server sent no end event of the play"
    );
    assert!(
        stopped.elapsed() < Duration::from_secs(3),
        "the end event of the stopped play came {:?} after the stop",
        stopped.elapsed()
    );
    scene.window.until("the stop ends the mark", |window| {
        !tile_mark(window, admin_id)
    });
    let world = &scene.world;
    scene.window.until(
        "the window receives the track of the sounds muted",
        |window| board_track_muted(world, window, &sender) == Some(true),
    );
    scene.window.until("the sound stops", |window| {
        recently_heard(&window.sound, BOARD_TONE_HZ, start) < ABSENT_DBFS
    });

    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.set_person_sounds_muted(server_id, admin_id, true, cx);
        });
    let start = record(&scene.window.sound);
    admin_plays(&mut scene, &long);
    scene.window.until("the muted play is marked", |window| {
        tile_mark(window, admin_id)
    });
    scene.caller.calls.soundboard_play(endless());
    let world = &scene.world;
    scene.window.until(
        "the window receives the track of the sounds unmuted",
        |window| board_track_muted(world, window, &sender) == Some(false),
    );
    // A second of what the sink played while the sound reached the window: the same sound is
    // heard once the window unmutes the person and a next play opens the gate again.
    let (_, rate, received) = played_from(&scene.window.sound, start);
    scene
        .window
        .until("the sink played a second more", |window| {
            played_from(&window.sound, received).0.len() >= rate as usize
        });
    let (played, rate, unmuted) = played_from(&scene.window.sound, received);
    let level = junto_media::audio::synthetic::tone_level(&played, rate, BOARD_TONE_HZ);
    assert!(level < ABSENT_DBFS, "the muted sound was heard: {level}");
    assert!(tile_mark(&mut scene.window, admin_id));
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.set_person_sounds_muted(server_id, admin_id, false, cx);
        });
    let play_id = admin_plays(&mut scene, &long);
    scene.window.until("the unmuted sound is heard", |window| {
        recently_heard(&window.sound, BOARD_TONE_HZ, unmuted) > HEARD_DBFS
    });
    scene
        .world
        .run(scene.admin.handle.api().stop_sound(play_id))
        .unwrap();
    scene.caller.calls.soundboard_stop();
    scene.window.release_clock();
    scene.leave();
}

/// The window's view of the soundboard track of the participant `identity`: whether it is
/// muted, while the window receives it.
fn board_track_muted(world: &World, window: &mut Window, identity: &str) -> Option<bool> {
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let check = world.run(calls.sound_check())?;
    check
        .remote_tracks
        .iter()
        .find(|(of, source, subscribed, _)| of == identity && source == "Unknown" && *subscribed)
        .map(|(_, _, _, muted)| *muted)
}

/// After Escape puts the panel away, a later change of the server sounds reads
/// no list, although the window holds the list that the panel read; opening the panel again
/// reads it.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn after_escape_a_later_change_of_the_server_sounds_reads_no_list(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    quiet_now(&mut scene.window, &scene.admin);
    open_panel(&mut scene.window);
    scene.window.until("the panel read the list", |window| {
        window.shows("soundboard-server-empty")
    });
    assert_eq!(list_requests(scene.proxy()), 1);
    scene.window.press("escape");
    assert!(!scene.window.shows("soundboard-panel"));
    add_server_sound(&scene.world, &scene.admin, "Gong", None, 300);
    quiet_after_adds(&mut scene.window, &scene.admin, 1);
    assert_eq!(list_requests(scene.proxy()), 1);
    open_panel(&mut scene.window);
    let proxy = scene.proxy.as_ref().unwrap();
    scene.window.until("the panel reads the list again", |_| {
        list_requests(proxy) == 2
    });
    scene.window.press("escape");
    scene.leave();
}

/// The play identifiers that the server gave in the answers to the play requests, in their
/// order.
fn answered_plays(proxy: &crate::support::FaultProxy) -> Vec<SoundPlayId> {
    proxy
        .seen(PLAY_PATH)
        .into_iter()
        .filter(|seen| seen.method == "POST")
        .filter_map(|seen| seen.answer)
        .filter(|(status, _)| *status == 200)
        .map(|(_, body)| {
            serde_json::from_slice::<junto_client_core::protocol::soundboard::SoundPlayed>(&body)
                .unwrap()
                .play_id
        })
        .collect()
}

/// The requests that ended this play, with the status of their answer once it came.
fn ends_of(proxy: &crate::support::FaultProxy, play_id: SoundPlayId) -> Vec<Option<u16>> {
    proxy
        .seen(&format!("{PLAY_PATH}/{play_id}"))
        .into_iter()
        .filter(|seen| seen.method == "DELETE")
        .map(|seen| seen.answer.map(|(status, _)| status))
        .collect()
}

/// The one play that the server took, once its answer passed the proxy.
fn the_answered_play(window: &mut Window, proxy: &crate::support::FaultProxy) -> SoundPlayId {
    window.until("the answer passed the proxy", |_| {
        answered_plays(proxy).len() == 1
    });
    answered_plays(proxy)[0]
}

/// Server sounds of the scene, of these names and lengths, ready in the open panel.
fn ready_sounds(scene: &mut Scene, sounds: &[(&str, u32)]) -> Vec<ServerSound> {
    let added: Vec<ServerSound> = sounds
        .iter()
        .map(|(name, millis)| add_server_sound(&scene.world, &scene.admin, name, None, *millis))
        .collect();
    open_panel(&mut scene.window);
    for sound in &added {
        ready(&mut scene.window, sound);
    }
    added
}

/// The server takes a play while a newer press waits, and the
/// request of the newer press is refused. The play that the server took is ended on the
/// server, nothing plays, and the refusal is stated.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_play_taken_while_a_newer_press_waits_is_ended_when_the_newer_request_fails(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("One", 4_000), ("Two", 4_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the first answer waits", |_| proxy.answers_waiting() == 1);
    window.press_as_drawn(server_key(&sounds[1]));
    proxy.fail(PLAY_PATH, [crate::support::Fault::Refused]);
    proxy.release();
    let first = the_answered_play(window, proxy);
    window.until("the newer press is refused", |window| {
        window.shows("soundboard-refused")
    });
    window.until("the first play is ended on the server", |_| {
        ends_of(proxy, first) == [Some(204)]
    });
    window.pass(Duration::from_millis(300));
    assert!(plays(window).is_empty(), "{:?}", plays(window));
    assert_eq!(play_requests(proxy).len(), 2);
    scene.leave();
}

/// While A plays, the request of B waits at the proxy; Stop and
/// then a press on C. C is sent only after the answer of B, the play of B is ended, and C
/// plays.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_press_after_stop_waits_for_the_request_that_stop_found_out(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("A", 8_000), ("B", 4_000), ("C", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    window.click(server_key(&sounds[0]));
    window.until("A plays", |window| window.shows("soundboard-stop"));
    proxy.hold_request("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[1]));
    window.until("the request of B waits", |_| {
        play_requests(proxy).len() == 2
    });
    window.press_as_drawn("soundboard-stop");
    window.press_as_drawn(server_key(&sounds[2]));
    window.pass(Duration::from_millis(500));
    assert_eq!(
        play_requests(proxy).len(),
        2,
        "the request of C was sent while the request of B was out"
    );
    proxy.release();
    window.until("C plays", |window| {
        plays(window).last() == Some(&(48 * 3_000))
    });
    let sent: Vec<Option<SoundId>> = play_requests(proxy)
        .iter()
        .map(|request| request.sound_id)
        .collect();
    assert_eq!(sent, [sounds[0].id, sounds[1].id, sounds[2].id].map(Some));
    let answered = answered_plays(proxy);
    window.until("the play of B is ended on the server", |_| {
        ends_of(proxy, answered[1]).contains(&Some(204))
    });
    assert_eq!(plays(window), [48 * 8_000, 48 * 3_000]);
    scene.leave();
}

fn own_play(window: &mut Window) -> Option<junto_client::state::soundboard::OwnPlay> {
    window
        .state
        .read_with(&window.cx, |state, _| state.known_soundboard().play.clone())
}

/// The window shows no play of its own: no progress, no Stop and no refusal, and no sound was
/// given to the own track.
#[track_caller]
fn plays_nothing(window: &mut Window) {
    window.pass(Duration::from_millis(500));
    assert!(plays(window).is_empty(), "{:?}", plays(window));
    assert_eq!(own_play(window), None);
    assert!(!window.shows("soundboard-stop"));
    assert!(!window.shows("soundboard-refused"));
}

/// The window shows that its call reconnects, with the same identity, and returns the view of
/// the connected call to show again.
fn show_reconnect(window: &mut Window) -> junto_media::calls::CallsView {
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let connected = calls.view();
    let mut view = connected.clone();
    if let Some(call) = view.call.as_mut() {
        call.phase = Phase::Reconnecting;
        call.interrupted_at = Some(time::OffsetDateTime::now_utc());
    }
    calls.show_view_for_test(view);
    window.until("the window shows the reconnect", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Reconnecting)
    });
    connected
}

/// The notices of the server of the scene that the client of the administrator, who is in
/// the call, receives from now on.
fn server_notices(scene: &Scene) -> junto_client_core::live::Notices {
    scene.admin.handle.live().notices()
}

/// The window waits until the end of `play_id` succeeded on the server. The event that the
/// server sent for the end of that play must state a time before the length of its sound has
/// passed since the press at `pressed`: the server took the request after the press, so it did
/// not end the play by its time.
#[track_caller]
fn ended_on_the_server(
    window: &mut Window,
    world: &World,
    proxy: &crate::support::FaultProxy,
    notices: &mut junto_client_core::live::Notices,
    play_id: SoundPlayId,
    pressed: time::OffsetDateTime,
    length: Duration,
) {
    let ended_at = end_event_time(window, world, proxy, notices, play_id);
    let after = ended_at - pressed;
    assert!(
        after < length,
        "the server ended the play {after} after its press, by its time"
    );
}

/// The window waits until the end of `play_id` succeeded on the server, and the time that the
/// server's end event of that play states.
#[track_caller]
fn end_event_time(
    window: &mut Window,
    world: &World,
    proxy: &crate::support::FaultProxy,
    notices: &mut junto_client_core::live::Notices,
    play_id: SoundPlayId,
) -> time::OffsetDateTime {
    window.until("the end of the play succeeded on the server", |_| {
        ends_of(proxy, play_id) == [Some(204)]
    });
    next_end_event(world, notices, play_id).expect("the server sent no end event of the play")
}

/// The time that the next end event of `play_id` among `notices` states, read as soon as it
/// arrives; nothing when none comes within [`PATIENCE`].
fn next_end_event(
    world: &World,
    notices: &mut junto_client_core::live::Notices,
    play_id: SoundPlayId,
) -> Option<time::OffsetDateTime> {
    use junto_client_core::live::Notice;
    use junto_client_core::protocol::events::Event;
    world.run(async {
        tokio::time::timeout(PATIENCE, async {
            loop {
                match notices.next().await {
                    Some(Ok(Notice::Event { at, event, .. })) => {
                        if matches!(event.as_ref(), Event::CallSoundEnded { play_id: ended, .. } if *ended == play_id)
                        {
                            return Some(at);
                        }
                    }
                    Some(_) => {}
                    None => return None,
                }
            }
        })
        .await
        .ok()
        .flatten()
    })
}

/// The answer of a
/// play arrives while the window shows that the call reconnects, with the same identity:
/// nothing plays, the end of that play succeeds on the server, and the server's end event of
/// that play states a time before the length of the sound after the press.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn an_answer_that_arrives_while_the_call_reconnects_plays_nothing(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let length = Duration::from_secs(8);
    let sounds = ready_sounds(&mut scene, &[("Fanfare", 8_000)]);
    let mut notices = server_notices(&scene);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    let pressed = time::OffsetDateTime::now_utc();
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the start event names the play", |window| {
        own_listed(window).is_some()
    });
    let listed = own_listed(window).unwrap();
    window.until("the answer waits", |_| proxy.answers_waiting() == 1);
    show_reconnect(window);
    proxy.release();
    let play_id = the_answered_play(window, proxy);
    assert_eq!(play_id, listed);
    ended_on_the_server(
        window,
        &scene.world,
        proxy,
        &mut notices,
        play_id,
        pressed,
        length,
    );
    plays_nothing(window);
    scene.leave();
}

/// A press waits while the request of an earlier press is out,
/// and the answer of that request arrives while the call reconnects. The waiting press is
/// dropped; once the call is connected again a fresh press sends its request and plays.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn after_a_reconnect_that_dropped_a_waiting_press_a_fresh_press_plays(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("One", 8_000), ("Two", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the answer waits", |_| proxy.answers_waiting() == 1);
    window.press_as_drawn(server_key(&sounds[1]));
    let connected = show_reconnect(window);
    proxy.release();
    let first = the_answered_play(window, proxy);
    window.until("the first play is ended on the server", |_| {
        ends_of(proxy, first) == [Some(204)]
    });
    plays_nothing(window);
    assert_eq!(play_requests(proxy).len(), 1, "the waiting press was sent");
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(connected);
    window.until("the window shows the connected call", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    window.press_as_drawn(server_key(&sounds[1]));
    window.until("the fresh press plays", |window| {
        plays(window) == [48 * 3_000]
    });
    let sent: Vec<Option<SoundId>> = play_requests(proxy)
        .iter()
        .map(|request| request.sound_id)
        .collect();
    assert_eq!(sent, [sounds[0].id, sounds[1].id].map(Some));
    scene.leave();
}

/// A press waits while the request of an earlier press is out, and the media server takes
/// the grant of the soundboard track away before that answer comes: the waiting press is
/// dropped and asks for no play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_press_that_waited_asks_for_no_play_once_the_grant_is_taken(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("One", 8_000), ("Two", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the answer waits", |_| proxy.answers_waiting() == 1);
    window.press_as_drawn(server_key(&sounds[1]));
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let mut view = calls.view();
    if let Some(call) = view.call.as_mut() {
        call.withheld.soundboard = true;
    }
    calls.show_view_for_test(view);
    window.until("the soundboard states the reason of the grant", |window| {
        drawn_unusable(window) == Some(Some(NOT_GRANTED))
    });
    proxy.release();
    window.until("the answer of the first press passed the proxy", |_| {
        !answered_plays(proxy).is_empty()
    });
    window.pass(Duration::from_secs(1));
    assert_eq!(play_requests(proxy).len(), 1, "the waiting press was sent");
    let first = the_answered_play(window, proxy);
    window.until("the first play is ended on the server", |_| {
        ends_of(proxy, first) == [Some(204)]
    });
    plays_nothing(window);
    scene.leave();
}

/// While a sound plays, the
/// request of A waits for its answer; Stop ends the shown play on the server and stops the own
/// track, then a press on B. The server took A, and the request of B fails. The end of A
/// succeeds on the server, and the server's end event of A states a time before the end that
/// the server stored for A. The server stores the end of each play an hour later than its
/// length, and the clocks of the own play and of the window are held from the first press, so
/// that neither the timer of the server, nor the time of the own play, nor the end of its mark
/// ends the first sound or A while the steps of the test run.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_play_taken_before_stop_and_a_newer_press_is_ended_when_the_newer_request_fails(
    cx: &mut TestAppContext,
) {
    use sqlx::Connection;
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000), ("A", 10_000), ("B", 3_000)]);
    let mut notices = server_notices(&scene);
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    window.hold_clock();
    window.click(server_key(&sounds[0]));
    window.until("the first sound plays", |window| {
        window.shows("soundboard-stop") && own_listed(window).is_some()
    });
    let rain = own_listed(window).unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[1]));
    window.until("the start event names the play of A", |window| {
        own_listed(window).is_some_and(|play| play != rain)
    });
    let taken = own_listed(window).unwrap();
    window.until("the answer of A waits", |_| proxy.answers_waiting() == 1);
    let stored_end = scene.world.run(stored_end_of(&mut database, taken));
    let sent = commands(window).len();
    window.press_as_drawn("soundboard-stop");
    window.until("Stop ends the shown play on the server", |_| {
        !ends_of(proxy, rain).is_empty()
    });
    assert_eq!(commands(window)[sent..], [BoardCommand::Stop]);
    window.press_as_drawn(server_key(&sounds[2]));
    proxy.fail(PLAY_PATH, [crate::support::Fault::Refused]);
    proxy.release();
    window.until("the press on B is refused", |window| {
        window.shows("soundboard-refused")
    });
    assert_eq!(answered_plays(proxy)[1], taken);
    let ended_at = end_event_time(window, &scene.world, proxy, &mut notices, taken);
    assert!(
        ended_at < stored_end,
        "the server ended the play at {ended_at}, its stored end {stored_end}: by its time"
    );
    assert_eq!(play_requests(proxy).len(), 3);
    assert_eq!(plays(window), [48 * 8_000]);
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    scene.leave();
}

/// The answer of a play arrives after a moderator moved the
/// person to another call: nothing plays in the new call, and the play is ended on the
/// server.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn an_answer_that_arrives_after_a_move_to_another_call_plays_nothing(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let focus = second_room(&scene.world, &scene.admin, &mut scene.window, "Focus");
    let sounds = ready_sounds(&mut scene, &[("Fanfare", 4_000)]);
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    scene.window.press_as_drawn(server_key(&sounds[0]));
    scene
        .window
        .until("the answer waits", |_| proxy.answers_waiting() == 1);
    moved_without_a_drawing(
        &scene.world,
        &scene.admin,
        &scene.window,
        &scene.target,
        &focus,
    );
    scene.window.settle();
    proxy.release();
    let play_id = the_answered_play(&mut scene.window, proxy);
    scene.window.until("the end of the play succeeded", |_| {
        ends_of(proxy, play_id) == [Some(204)]
    });
    plays_nothing(&mut scene.window);
    let room = scene.window.channel_row("Focus").unwrap();
    scene.window.click(room);
    scene.leave();
}

/// The play of the person of the window that the start event announced.
fn own_listed(window: &mut Window) -> Option<SoundPlayId> {
    let own = own_account(window);
    window.state.read_with(&window.cx, |state, _| {
        state
            .known_soundboard()
            .plays
            .of(own)
            .map(|play| play.play_id)
    })
}

/// The play is ended on the server, and its start and end events
/// reach the window, before the answer: the answer plays nothing and shows no progress and no
/// refusal.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn an_answer_after_the_end_event_of_its_play_plays_nothing(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000)]);
    let server_id = scene.target.server_id;
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the start event names the play", |window| {
        own_listed(window).is_some()
    });
    let play_id = own_listed(window).unwrap();
    let api = window.state.read_with(&window.cx, |state, _| {
        state.server(server_id).unwrap().api()
    });
    scene.world.run(api.stop_sound(play_id)).unwrap();
    let window = &mut scene.window;
    window.until("the end event reached the window", |window| {
        own_listed(window).is_none()
    });
    proxy.release();
    assert_eq!(the_answered_play(window, proxy), play_id);
    plays_nothing(window);
    scene.leave();
}

/// The server ends the play by its time,
/// and the start and end events reach the window before the answer: no progress and no Stop
/// are shown. The server stores the end of the play an hour late, so that its timer does not
/// end it; once the window lists the play, the test gives the play back the end that the
/// server gave it, waits until that time has passed and has the administrator play a sound in
/// the call, which ends the plays of the call whose time has passed.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn an_answer_after_the_start_and_end_events_shows_no_progress(cx: &mut TestAppContext) {
    use sqlx::Connection;
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Click", 3_000)]);
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the answer of the play waits", |_| {
        proxy.answers_waiting() == 1
    });
    let stored = scene.world.run(async {
        sqlx::query_scalar::<_, String>("select play_id::text from call_sound_plays")
            .fetch_one(&mut database)
            .await
            .unwrap()
    });
    let window = &mut scene.window;
    window.until("the start event names the play", |window| {
        own_listed(window).is_some_and(|play| play.to_string() == stored)
    });
    let ends_at: time::OffsetDateTime = scene.world.run(async {
        sqlx::query_scalar(
            "update call_sound_plays set ends_at = ends_at - interval '1 hour' \
             where play_id::text = $1 returning ends_at",
        )
        .bind(&stored)
        .fetch_one(&mut database)
        .await
        .unwrap()
    });
    while time::OffsetDateTime::now_utc() <= ends_at {
        scene.window.pass(Duration::from_millis(20));
    }
    admin_plays(&mut scene, &sounds[0]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    window.until("the end event reached the window", |window| {
        !own_ended(window).is_empty() && own_listed(window).is_none()
    });
    proxy.release();
    let play_id = the_answered_play(window, proxy);
    assert_eq!(play_id.to_string(), stored);
    assert_eq!(own_ended(window), [play_id]);
    plays_nothing(window);
    scene.leave();
}

/// The request of a press reaches the server only after the length
/// of the sound and the margin of the server have passed since it was sent, so the server
/// keeps the play past its answer, and no event of the play has reached the window: the answer
/// plays the sound on the own track. The end of the stored play by the server is held until
/// the Play command, so the server keeps the play however long the answer takes.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn an_answer_after_the_length_of_the_sound_plays_while_the_server_keeps_the_play(
    cx: &mut TestAppContext,
) {
    use sqlx::Connection;
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let length = Duration::from_millis(1_000);
    let sounds = ready_sounds(&mut scene, &[("Click", 1_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_events();
    proxy.hold_request("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the request waits", |_| play_requests(proxy).len() == 1);
    let sent = std::time::Instant::now();
    window.pass(length + Duration::from_millis(400));
    assert!(sent.elapsed() > length + Duration::from_millis(370));
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    proxy.release_requests();
    // The server ends the play by its timer the length and 370 ms after it took the request.
    // The test holds that end: it locks the row of the play as soon as the play is stored,
    // until the window has given the Play command.
    let kept = scene.world.run(hold_the_stored_play(&mut database));
    let window = &mut scene.window;
    window.until("the sound plays", |window| plays(window) == [48 * 1_000]);
    assert_eq!(own_listed(window), None, "an event of the play came first");
    let answered = the_answered_play(window, proxy);
    assert_eq!(
        kept,
        answered.to_string(),
        "the stored play is the answered one"
    );
    assert_eq!(own_play(window).map(|play| play.play_id), Some(answered));
    scene
        .world
        .run(sqlx::query("rollback").execute(&mut database))
        .unwrap();
    proxy.release_events();
    scene.leave();
}

/// Waits until a play is stored, and locks its row in a transaction that stays open, so that
/// the server cannot end the play until the transaction ends. Returns the play.
async fn hold_the_stored_play(database: &mut sqlx::PgConnection) -> String {
    let started = std::time::Instant::now();
    loop {
        sqlx::query("begin").execute(&mut *database).await.unwrap();
        let stored: Option<(String,)> =
            sqlx::query_as("select play_id::text from call_sound_plays for update")
                .fetch_optional(&mut *database)
                .await
                .unwrap();
        if let Some((play,)) = stored {
            return play;
        }
        sqlx::query("rollback")
            .execute(&mut *database)
            .await
            .unwrap();
        assert!(started.elapsed() < PATIENCE, "the server stores no play");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// From now on the server stores the end of each play that it takes an hour later than the
/// length of its sound and its margin, so that its timer does not end the play while the test
/// runs, however long its steps take. The events of the play state the length of the sound.
async fn plays_end_an_hour_late(database: &mut sqlx::PgConnection) {
    for statement in [
        "create function end_an_hour_late() returns trigger language plpgsql as \
         $$ begin new.ends_at := new.ends_at + interval '1 hour'; return new; end $$",
        "create trigger end_an_hour_late before insert on call_sound_plays \
         for each row execute function end_an_hour_late()",
    ] {
        sqlx::query(statement)
            .execute(&mut *database)
            .await
            .unwrap();
    }
}

/// The end of `play_id` that the server stored, at which its timer ends the play.
async fn stored_end_of(
    database: &mut sqlx::PgConnection,
    play_id: SoundPlayId,
) -> time::OffsetDateTime {
    sqlx::query_scalar("select ends_at from call_sound_plays where play_id::text = $1")
        .bind(play_id.to_string())
        .fetch_one(database)
        .await
        .unwrap()
}

/// While the own track plays a sound, an end event of an older own
/// play stops nothing; the end event of the play that the track plays stops the track.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_end_event_of_the_own_play_stops_the_own_track_and_an_older_one_does_not(
    cx: &mut TestAppContext,
) {
    use junto_client_core::live::Notice;
    use junto_client_core::protocol::events::Event;
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Click", 500), ("Rain", 8_000)]);
    let (server_id, place) = (scene.target.server_id, scene.target.place);
    let call = call_id(&mut scene.window, &scene.target);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    let own = own_account(window);
    window.click(server_key(&sounds[0]));
    let older = the_answered_play(window, proxy);
    window.until("the first play ended", |window| {
        plays(window).len() == 1 && own_play(window).is_none() && own_listed(window).is_none()
    });
    window.click(server_key(&sounds[1]));
    window.until("the second play is seen", |window| {
        own_play(window).is_some_and(|play| play.play_id != older && play.seen)
    });
    let current = own_play(window).unwrap().play_id;
    let sent = commands(window).len();
    let stop_play = [BoardCommand::StopPlay(seat(window).unwrap())];
    let ended = Notice::Event {
        epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
        id: 0,
        at: time::OffsetDateTime::now_utc(),
        event: std::sync::Arc::new(Event::CallSoundEnded {
            call_id: call,
            place,
            account_id: own,
            play_id: older,
        }),
    };
    window.state.update(&mut window.cx, |state, cx| {
        state.notice_fixture(server_id, &ended, cx);
    });
    window.pass(Duration::from_millis(300));
    assert!(
        commands(window)[sent..].is_empty(),
        "{:?}",
        commands(window)
    );
    assert_eq!(own_play(window).map(|play| play.play_id), Some(current));
    let api = window.state.read_with(&window.cx, |state, _| {
        state.server(server_id).unwrap().api()
    });
    scene.world.run(api.stop_sound(current)).unwrap();
    let window = &mut scene.window;
    window.until("the end event puts the play away", |window| {
        own_play(window).is_none()
    });
    assert_eq!(commands(window)[sent..], stop_play);
    scene.leave();
}

/// The server's end event of the own play reaches the window more than the length of the
/// sound after its Play command: the window stops the posted sound, which the engine can
/// still play after a late start.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_end_event_after_the_length_of_the_own_play_stops_the_posted_sound(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let length = Duration::from_millis(3_000);
    let sounds = ready_sounds(&mut scene, &[("Click", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    // The window puts the own play away by its time, and at the end of its mark: the clock of
    // the own play is held from the press, and the clock of the window from the release of
    // the events, so that only the end event can put the play away.
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    proxy.hold_events();
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the sound plays", |window| plays(window) == [48 * 3_000]);
    let sent = commands(window).len();
    let stop_play = [BoardCommand::StopPlay(seat(window).unwrap())];
    let play_id = own_play(window).unwrap().play_id;
    let play = commands(window)
        .iter()
        .rposition(|command| matches!(command, BoardCommand::Play(_)))
        .unwrap();
    let played_at = command_times(window)[play];
    // The server took the request before its answer and ends the play 3,370 ms after that.
    while played_at.elapsed() < length + Duration::from_millis(500) {
        window.pass(Duration::from_millis(20));
    }
    assert_eq!(own_play(window).map(|play| play.play_id), Some(play_id));
    window.hold_clock();
    proxy.release_events();
    window.until("the end event puts the play away", |window| {
        own_play(window).is_none()
    });
    window.pass(Duration::from_millis(500));
    assert!(
        !own_ended(window).contains(&play_id),
        "the play was put away before its end event"
    );
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    assert_eq!(the_answered_play(window, proxy), play_id);
    assert_eq!(commands(window)[sent..], stop_play);
    scene.leave();
}

/// The mark of the own play ends by the clock of the device before the end event comes: the
/// window puts the play away and stops the posted sound when its mark ends, while neither the
/// clock of the window nor the clock of the own play has reached the own time of the play; the
/// late end event sends nothing. The answer of the play is held until the window took the start
/// event, so that the mark starts before the own play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_own_play_whose_mark_ends_before_its_end_event_stops_the_posted_sound(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Click", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the start event comes before the answer", |window| {
        proxy.answers_waiting() == 1 && own_listed(window).is_some()
    });
    // The timer of the mark was made at the start event, and the mark ends the length and the
    // margin of 370 ms after it, on the clock of the device. The own play is put away by its
    // own time the length and END_GRACE after its Play command: by a timer of the window, and
    // by the clock of the own play when the mark ends. The clock of the own play is held at the
    // answer. The waits of the window move its clock by no more than real time; once the play
    // is seen, the test keeps the clock of the window level with real time from the answer on,
    // but short of the own time of the play.
    let (real, clock) = (std::time::Instant::now(), window.cx.executor().now());
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(real));
    });
    proxy.release();
    window.until("the play is seen", |window| {
        own_play(window).is_some_and(|play| play.seen) && own_listed(window).is_some()
    });
    window.hold_clock();
    let sent = commands(window).len();
    let stop_play = [BoardCommand::StopPlay(seat(window).unwrap())];
    let play_id = own_play(window).unwrap().play_id;
    let short_of_own_time =
        clock + Duration::from_millis(3_000) + END_GRACE - Duration::from_millis(1);
    proxy.hold_events();
    while own_listed(window).is_some() {
        assert!(real.elapsed() < PATIENCE, "the mark stays");
        window.pass(Duration::from_millis(20));
        let level = (clock + real.elapsed()).min(short_of_own_time);
        let now = window.cx.executor().now();
        if level > now {
            window.cx.executor().advance_clock(level - now);
        }
        window.park();
    }
    assert!(window.cx.executor().now() <= short_of_own_time);
    assert_eq!(
        own_play(window),
        None,
        "the play is put away with its mark, before the timer of its own time"
    );
    assert_eq!(commands(window)[sent..], stop_play);
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_events();
    window.until("the end event of the play is handled", |window| {
        own_ended(window).contains(&play_id)
    });
    assert_eq!(commands(window)[sent..], stop_play);
    scene.leave();
}

/// A Listen started in the settings during an own play goes on when the server ends the
/// play: the window stops the posted sound only.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_listen_goes_on_when_the_server_ends_the_own_play(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let server_id = scene.target.server_id;
    let listened = UserSoundboard::new(data_dir(&mut scene.window))
        .add(&pitched(6_000, LISTENED_HZ), "Whistle", None)
        .unwrap();
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000)]);
    let window = &mut scene.window;
    window.click(server_key(&sounds[0]));
    window.until("the play is seen", |window| {
        own_play(window).is_some_and(|play| play.seen)
    });
    let current = own_play(window).unwrap().play_id;
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let listen = crate::harness::selector(format!("soundboard-listen:{}", listened.id));
    window.until("the sound is listed", |window| window.shows(listen));
    window.click(listen);
    window.until("the listen plays", |window| {
        matches!(commands(window).last(), Some(BoardCommand::Listen(_)))
            && heard(&window.sound, LISTENED_HZ) > HEARD_DBFS
    });
    assert_eq!(own_play(window).map(|play| play.play_id), Some(current));
    assert!(
        heard(&window.sound, TONE_HZ) > HEARD_DBFS,
        "the posted sound is not heard before the stop: {}",
        heard(&window.sound, TONE_HZ)
    );
    let sent = commands(window).len();
    let stop_play = [BoardCommand::StopPlay(seat(window).unwrap())];
    let api = window.state.read_with(&window.cx, |state, _| {
        state.server(server_id).unwrap().api()
    });
    scene.world.run(api.stop_sound(current)).unwrap();
    let window = &mut scene.window;
    window.until("the end event puts the play away", |window| {
        own_play(window).is_none()
    });
    assert_eq!(commands(window)[sent..], stop_play);
    window.until("the posted sound is gone", |window| {
        heard(&window.sound, TONE_HZ) < ABSENT_DBFS
    });
    assert!(
        heard(&window.sound, LISTENED_HZ) > HEARD_DBFS,
        "the listen goes on: {}",
        heard(&window.sound, LISTENED_HZ)
    );
    assert_eq!(commands(window)[sent..], stop_play);
    scene.leave();
}

/// A stop of the own play is taken only by the media
/// session of the identity that it names. A stop for the identity of an ended session of the
/// device leaves the posted sound of the newer session playing; one for the identity of that
/// session stops it. The events and the clock of the own play are held from the press, so
/// that the window itself stops nothing. Once the sound of the press is heard, the test posts
/// through the calls of the window a sound longer than the waits of the test, so that neither
/// its end nor the cut of the engine at its length comes before the stop. After each stop the
/// test asks the engine for its soundboard, which it answers once it has taken the commands
/// given before: the play runs on after the first stop and is heard from then on, and it has
/// ended after the second, while the sink goes on playing.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_stop_of_the_play_of_an_ended_session_leaves_the_play_of_the_newer_session(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let length = PATIENCE * 4;
    let first = seat(&mut scene.window).unwrap();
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
            && seat(window).is_some_and(|identity| identity != first)
    });
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    let current = seat(window).unwrap();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    proxy.hold_events();
    let start = record(&window.sound);
    window.click(server_key(&sounds[0]));
    window.until("the posted sound is heard", |window| {
        heard_for(&window.sound, TONE_HZ, start) >= Duration::from_millis(300)
    });
    assert_eq!(
        own_play(window).map(|play| play.identity),
        Some(current.clone())
    );
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let playing = |world: &World| {
        world
            .run(calls.soundboard_check())
            .expect("the engine of the call answers")
            .playing
    };
    let posted = std::time::Instant::now();
    calls.soundboard_play(tone_samples(length.as_millis() as u32, BOARD_TONE_HZ));
    window.until(
        "the long sound is heard in place of the sound of the press",
        |window| {
            recently_heard(&window.sound, BOARD_TONE_HZ, start) > HEARD_DBFS
                && recently_heard(&window.sound, TONE_HZ, start) < ABSENT_DBFS
        },
    );
    calls.soundboard_stop_play(&first);
    assert!(
        playing(&scene.world),
        "the engine took the stop for the ended session"
    );
    let window = &mut scene.window;
    let (_, _, after_the_first) = played_from(&window.sound, start);
    window.until(
        "the posted sound is heard after the stop of the first seat",
        |window| {
            heard_for(&window.sound, BOARD_TONE_HZ, after_the_first) >= Duration::from_millis(300)
        },
    );
    assert!(
        recently_heard(&window.sound, BOARD_TONE_HZ, after_the_first) > HEARD_DBFS,
        "the posted sound is not heard right before the stop of the current seat"
    );
    calls.soundboard_stop_play(&current);
    assert!(
        !playing(&scene.world),
        "the engine plays on after the stop for the current session"
    );
    let window = &mut scene.window;
    let (_, rate, stopped) = played_from(&window.sound, start);
    window.until("the posted sound is gone", |window| {
        let (played, _, _) = played_from(&window.sound, stopped);
        played.len() >= rate as usize / 2
            && recently_heard(&window.sound, BOARD_TONE_HZ, stopped) < ABSENT_DBFS
    });
    assert!(
        posted.elapsed() < length,
        "the posted sound ended by its length: {:?}",
        posted.elapsed()
    );
    assert!(
        !commands(window)
            .iter()
            .any(|command| matches!(command, BoardCommand::StopPlay(_))),
        "{:?}",
        commands(window)
    );
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_events();
    scene.leave();
}

/// The margin after the length of the own play after which the window puts it away by its time
/// (`END_GRACE` of the window).
const END_GRACE: Duration = Duration::from_secs(3);

/// When the window sent each command of [`commands`].
fn command_times(window: &mut Window) -> Vec<std::time::Instant> {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_command_times_for_test()
    })
}

/// The own plays whose end event the window handled after it put them away.
fn own_ended(window: &mut Window) -> Vec<SoundPlayId> {
    window
        .state
        .read_with(&window.cx, |state, _| state.soundboard_own_ended_for_test())
}

fn stops_of_the_play(commands: &[BoardCommand]) -> usize {
    commands
        .iter()
        .filter(|command| matches!(command, BoardCommand::StopPlay(_)))
        .count()
}

/// The device leaves the call during its own play, and the
/// events of the server are held, so that the window takes the left call while it holds the
/// play. The window puts the play away then and sends no stop of the play after the leave,
/// also when the events come.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_leave_during_the_own_play_sends_no_stop_of_the_play(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    window.click(server_key(&sounds[0]));
    window.until("the play is seen", |window| {
        own_play(window).is_some_and(|play| play.seen)
    });
    window.press("escape");
    proxy.hold_events();
    let sent = commands(window).len();
    window.click("own-leave");
    window.until(
        "the window took the left call and put the play away",
        |window| {
            seat(window).is_none() && window.view().call.is_none() && own_play(window).is_none()
        },
    );
    window.pass(Duration::from_millis(500));
    proxy.release_events();
    window.pass(Duration::from_millis(1_000));
    assert_eq!(
        stops_of_the_play(&commands(window)[sent..]),
        0,
        "{:?}",
        commands(window)
    );
    scene.world.run(scene.caller.calls.leave());
}

/// The start event and the end event of the own play are
/// both held. The window sends no stop of the play before the length of the sound and the margin
/// have passed since its Play command, and exactly one after them.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_the_events_of_the_own_play_its_time_stops_the_posted_sound_once(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let length = Duration::from_millis(1_000);
    let sounds = ready_sounds(&mut scene, &[("Click", 1_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_events();
    // The window puts the play away at a timer of its clock and reads the time of the device
    // then. The clock of the window is held from before the press, so that it stands at the
    // Play command where it stood at the press; from the Play command on, the test keeps it
    // level with real time since that command, in steps that draw no frame, and never moves
    // it past the length and the margin since that command, so a later timer cannot run out
    // inside a step and an earlier one runs out before the clock reaches that point.
    window.hold_clock();
    let clock = window.cx.executor().now();
    window.press_as_drawn(server_key(&sounds[0]));
    window.until("the sound plays", |window| plays(window) == [48 * 1_000]);
    assert_eq!(window.cx.executor().now(), clock);
    let play = commands(window)
        .iter()
        .rposition(|command| matches!(command, BoardCommand::Play(_)))
        .unwrap();
    let sent = play + 1;
    let stop_play = [BoardCommand::StopPlay(seat(window).unwrap())];
    let started = own_play(window).unwrap().started;
    let played_at = command_times(window)[play].max(started);
    let by_time = length + END_GRACE;
    while stops_of_the_play(&commands(window)[sent..]) == 0 {
        let moved = window.cx.executor().now().duration_since(clock);
        assert!(
            moved < by_time,
            "no stop of the play when the clock of the window had moved {moved:?} since the \
             Play command, {:?} of real time after it: {:?}",
            played_at.elapsed(),
            commands(window)
        );
        assert!(
            played_at.elapsed() < PATIENCE,
            "the clock of the window moved {moved:?} in {PATIENCE:?}"
        );
        window.pass(Duration::from_millis(20));
        let step = played_at.elapsed().min(by_time).saturating_sub(moved);
        window.cx.executor().advance_clock(step);
        window.park();
    }
    let moved = window.cx.executor().now().duration_since(clock);
    window.release_clock();
    assert_eq!(
        moved, by_time,
        "the stop of the play came when the clock of the window had moved {moved:?} since the \
         Play command"
    );
    assert!(own_play(window).is_none());
    let sent_after = command_times(window)[sent].duration_since(started);
    assert!(
        sent_after > by_time,
        "the stop of the play was sent {sent_after:?} after its Play command"
    );
    window.pass(Duration::from_millis(500));
    assert_eq!(commands(window)[sent..], stop_play);
    assert_eq!(own_listed(window), None, "an event of the play came");
    proxy.release_events();
    scene.leave();
}

/// The stored volume and muted people reach the engine of a call
/// only right before the first announce of the play of another person, and a later change of
/// the slider reaches it at once.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_first_announce_of_a_call_comes_after_the_volume_and_the_muted_people(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", None, 900);
    let server_id = scene.target.server_id;
    let muted = AccountId::generate();
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.set_soundboard_volume(40, false, cx);
            state.set_person_sounds_muted(server_id, muted, true, cx);
        });
    scene.window.pass(Duration::from_millis(300));
    assert_eq!(commands(&mut scene.window), Vec::<BoardCommand>::new());
    let play_id = admin_plays(&mut scene, &fanfare);
    scene.window.until("the play reaches the engine", |window| {
        commands(window).iter().any(
            |command| matches!(command, BoardCommand::Announce { play, .. } if *play == play_id),
        )
    });
    let sent = commands(&mut scene.window);
    assert_eq!(
        sent[..2],
        [
            BoardCommand::Volume(0.4),
            BoardCommand::MutePerson(server_id, muted, true)
        ],
        "{sent:?}"
    );
    assert!(
        matches!(&sent[2], BoardCommand::Announce { play, .. } if *play == play_id),
        "{sent:?}"
    );
    scene
        .window
        .state
        .update(&mut scene.window.cx, |state, cx| {
            state.set_soundboard_volume(70, false, cx);
        });
    assert_eq!(
        commands(&mut scene.window).last(),
        Some(&BoardCommand::Volume(0.7))
    );
    scene.leave();
}

/// The request that ends the play fails. The own track stops at
/// once, the panel states the reason, and Stop stays for that play: a second Stop sends the
/// end again.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_states_the_reason_and_keeps_stop_for_the_play(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("Rain", 8_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    // Neither the server's end of the play nor its time puts the play away while the cut
    // ends run: the events and the clock of the own play are held from the press.
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    proxy.hold_events();
    window.click(server_key(&sounds[0]));
    window.until("the button shows Stop", |window| {
        window.shows("soundboard-stop")
    });
    let play_id = own_play(window).unwrap().play_id;
    let end = format!("{PLAY_PATH}/{play_id}");
    proxy.fail(&end, [crate::support::Fault::Cut; 3]);
    window.click("soundboard-stop");
    window.until("the reason and Stop are shown", |window| {
        window.shows("soundboard-refused") && window.shows("soundboard-stop")
    });
    assert_eq!(commands(window).last(), Some(&BoardCommand::Stop));
    proxy.clear_faults(&end);
    window.click("soundboard-stop");
    window.until("the second Stop ends the play", |_| {
        ends_of(proxy, play_id).contains(&Some(204))
    });
    window.until("Stop and the reason are gone", |window| {
        !window.shows("soundboard-stop") && !window.shows("soundboard-refused")
    });
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_events();
    scene.leave();
}

/// After Stop of the window, the end of the play
/// succeeds on the server, and the administrator, whose engine was told of the play, hears the
/// sound of the window go silent within a deadline measured from the Stop.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn stop_ends_the_play_on_the_server_and_silences_it_for_the_others(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let rain =
        scene
            .world
            .run(scene.admin.handle.api().add_server_sound(
                pitched(8_000, BOARD_TONE_HZ),
                "Rain",
                None,
            ))
            .unwrap();
    open_panel(&mut scene.window);
    ready(&mut scene.window, &rain);
    scene.window.click(server_key(&rain));
    scene.window.until("the button shows Stop", |window| {
        window.shows("soundboard-stop")
    });
    let play_id = own_play(&mut scene.window).unwrap().play_id;
    let call = call_id(&mut scene.window, &scene.target);
    let member = own_account(&mut scene.window);
    scene.caller.calls.soundboard_announce(
        scene.target.server_id,
        call,
        member,
        play_id,
        Duration::from_secs(8),
    );
    let heard_by_admin = |scene: &Scene| heard(&scene.caller.sound, BOARD_TONE_HZ);
    let started = std::time::Instant::now();
    while heard_by_admin(&scene) <= HEARD_DBFS {
        assert!(
            started.elapsed() < PATIENCE,
            "the administrator does not hear the sound: {}",
            heard_by_admin(&scene)
        );
        scene.window.pass(Duration::from_millis(20));
    }
    let stopped = std::time::Instant::now();
    scene.window.click("soundboard-stop");
    let deadline = Duration::from_secs(3);
    while heard_by_admin(&scene) >= ABSENT_DBFS {
        assert!(
            stopped.elapsed() < deadline,
            "the sound is still heard {:?} after Stop: {}",
            stopped.elapsed(),
            heard_by_admin(&scene)
        );
        scene.window.pass(Duration::from_millis(20));
    }
    let silent = stopped.elapsed();
    assert!(
        silent < deadline,
        "the sound went silent {silent:?} after Stop"
    );
    let proxy = scene.proxy.as_ref().unwrap();
    scene.window.until("the end of the play succeeded", |_| {
        ends_of(proxy, play_id) == [Some(204)]
    });
    scene.leave();
}

/// Enter on Stop stops the play, and the focus
/// returns to the button of the sound after that stop and after the natural end of a play.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn enter_on_stop_stops_and_the_focus_returns_to_the_sound(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let long = add_user_sound(&mut scene.window, "Rain", None, 8_000);
    // Long enough that Tab reaches Stop before the natural end under load.
    let short = add_user_sound(&mut scene.window, "Click", None, 5_000);
    let window = &mut scene.window;
    window.tab_to("own-soundboard");
    window.press("enter");
    window.until("the panel is open", |window| {
        window.shows(user_key(&long)) && window.shows(user_key(&short))
    });
    for (sound, by_hand) in [(&long, true), (&short, false)] {
        window.tab_to(user_key(sound));
        window.press("space");
        window.until("Stop is shown", |window| window.shows("soundboard-stop"));
        window.tab_to("soundboard-stop");
        if by_hand {
            window.press("enter");
            window.until("the press stopped the play", |window| {
                !window.shows("soundboard-stop")
            });
            assert_eq!(commands(window).last(), Some(&BoardCommand::Stop));
        } else {
            window.until("the play ended", |window| !window.shows("soundboard-stop"));
        }
        window.until("the focus is on the sound", |window| {
            focus_on(window, user_key(sound))
        });
    }
    window.press("escape");
    scene.leave();
}

/// The top of a drawn element of the window.
fn top_of(window: &mut Window, selector: &'static str) -> gpui::Pixels {
    window.settle();
    window.cx.debug_bounds(selector).unwrap().origin.y
}

/// The tile menu of another person in a call with the soundboard offers to
/// mute the sounds of that person, below the volume and the pin. Choosing it stores the mute
/// and passes it to the engine of the call; the menu of the person's row in the channel list
/// offers the same item, which then unmutes.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_tile_menu_mutes_the_sounds_of_a_person_and_the_engine_follows(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", None, 900);
    let admin_id = scene.admin.handle.account().unwrap();
    let server_id = scene.target.server_id;
    let play_id = admin_plays(&mut scene, &fanfare);
    scene.window.until("the play reaches the engine", |window| {
        commands(window).iter().any(
            |command| matches!(command, BoardCommand::Announce { play, .. } if *play == play_id),
        )
    });
    scene
        .window
        .until("the play ends", |window| !tile_mark(window, admin_id));

    let window = &mut scene.window;
    window.right_click_named(format!("call-tile:{admin_id}"));
    window.until("the tile menu offers the item", |window| {
        window.shows("call-menu-person-sounds")
    });
    let item = top_of(window, "call-menu-person-sounds");
    assert!(top_of(window, "call-menu-volume") < item);
    sounds_item_follows_pin(window);
    window.click("call-menu-person-sounds");
    window.until("the engine mutes the person", |window| {
        commands(window).last() == Some(&BoardCommand::MutePerson(server_id, admin_id, true))
    });
    assert!(window.state.read_with(&window.cx, |state, _| {
        state
            .soundboard_listening()
            .sounds_muted(server_id, admin_id)
    }));
    window.until("the mute is in the file", |window| {
        junto_client_core::soundboard_settings::SoundboardSettingsStore::new(data_dir(window))
            .load()
            .is_ok_and(|stored| stored.sounds_muted(server_id, admin_id))
    });

    window.right_click_named(format!("occupant:{admin_id}"));
    window.until("the row menu offers the item", |window| {
        window.shows("call-menu-person-sounds")
    });
    window.click("call-menu-person-sounds");
    window.until("the engine unmutes the person", |window| {
        commands(window).last() == Some(&BoardCommand::MutePerson(server_id, admin_id, false))
    });
    window.until("the unmute is in the file", |window| {
        junto_client_core::soundboard_settings::SoundboardSettingsStore::new(data_dir(window))
            .load()
            .is_ok_and(|stored| !stored.sounds_muted(server_id, admin_id))
    });
    scene.leave();
}

/// The item for the sounds of a person comes right after the pin in the open menu: it is drawn
/// at the bottom of the pin, and Tab from the pin reaches it.
#[track_caller]
fn sounds_item_follows_pin(window: &mut Window) {
    window.settle();
    let pin = window.cx.debug_bounds("call-person-pin").unwrap();
    let item = window.cx.debug_bounds("call-menu-person-sounds").unwrap();
    assert!(
        (item.top() - pin.bottom()).abs() < gpui::px(1.0),
        "the item is not drawn right after the pin: {pin:?}, {item:?}"
    );
    window.tab_to("call-person-pin");
    window.press("tab");
    assert!(
        focus_on(window, "call-menu-person-sounds"),
        "Tab from the pin does not reach the item"
    );
}

/// The items of the open menu of a person in a call, by their names, from the top.
fn menu_order(window: &mut Window) -> Vec<&'static str> {
    const ITEMS: [&str; 13] = [
        "call-menu-volume",
        "call-person-pin",
        "call-person-unpin",
        "call-menu-person-sounds",
        "call-menu-watch-share",
        "call-menu-stop-watching",
        "call-menu-mute-share",
        "call-menu-allow-speak",
        "call-menu-block-microphone",
        "call-menu-lower-hand",
        "call-menu-block-sound",
        "call-menu-move",
        "call-menu-disconnect",
    ];
    window.settle();
    let mut drawn: Vec<(gpui::Pixels, &'static str)> = ITEMS
        .into_iter()
        .filter_map(|name| window.cx.debug_bounds(name).map(|at| (at.top(), name)))
        .collect();
    drawn.sort_by(|one, other| {
        one.0
            .partial_cmp(&other.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    drawn.into_iter().map(|(_, name)| name).collect()
}

/// Opens the menu of the card of the second share of `person`, which is not watched, and
/// returns its items from the top.
fn share_menu(window: &mut Window, person: AccountId) -> Vec<&'static str> {
    window.right_click_named(format!("share-card:{person}:1"));
    window.until("the share menu is open", |window| {
        window.shows("call-menu-watch-share") || window.shows("call-menu-stop-watching")
    });
    menu_order(window)
}

/// In the menu of the share of another person, the item for the
/// sounds of the person comes right after the pin, before Watch or Stop watching and the mute
/// of the sound of the share. On a server without a soundboard the menu has the same items
/// without it.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_share_menu_offers_the_sounds_item_right_after_the_pin(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let admin_id = scene.admin.handle.account().unwrap();
    let server_id = scene.target.server_id;
    scene.caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Display(1),
        sound: SoundChoice::System,
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    let window = &mut scene.window;
    window.until(
        "the first share of the administrator is watched",
        |window| {
            window
                .state
                .read_with(&window.cx, |state, _| state.calls().view().call)
                .is_some_and(|call| call.watched.is_some())
        },
    );
    scene.caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Window(11),
        sound: SoundChoice::Application(SyntheticCapture::player()),
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    let window = &mut scene.window;
    window.until("the second share of the administrator is shown", |window| {
        window.shows_named(format!("share-card:{admin_id}:1"))
    });
    let offered = share_menu(window, admin_id);
    let item = offered
        .iter()
        .position(|name| *name == "call-menu-person-sounds")
        .unwrap_or_else(|| panic!("the share menu has no item for the sounds: {offered:?}"));
    assert_eq!(offered[item - 1], "call-person-pin", "{offered:?}");
    assert!(
        offered[item + 1..]
            .iter()
            .any(|name| name.contains("watch")),
        "{offered:?}"
    );
    sounds_item_follows_pin(window);
    window.press("escape");
    window.state.update(&mut window.cx, |state, cx| {
        state.forget_soundboard_support_for_test(server_id, cx);
    });
    window.until("the soundboard states the server", |window| {
        control(window, "own-soundboard")
            .is_some_and(|(label, _)| label.contains(words::UNSUPPORTED))
    });
    let without = share_menu(window, admin_id);
    let mut expected = offered.clone();
    expected.remove(item);
    assert_eq!(without, expected);
    assert_eq!(
        without,
        [
            "call-menu-volume",
            "call-person-pin",
            "call-menu-watch-share",
            "call-menu-mute-share"
        ]
    );
    window.press("escape");
    scene.leave();
}

/// In a call on a server without a soundboard, the menus of another person
/// offer no item for the sounds of that person.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_a_soundboard_the_menus_of_a_person_offer_no_item_for_the_sounds(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let admin_id = scene.admin.handle.account().unwrap();
    let server_id = scene.admin.handle.id();
    let window = &mut scene.window;
    window.state.update(&mut window.cx, |state, cx| {
        state.forget_soundboard_support_for_test(server_id, cx);
    });
    window.until("the soundboard states the server", |window| {
        control(window, "own-soundboard")
            .is_some_and(|(label, _)| label.contains(words::UNSUPPORTED))
    });
    window.right_click_named(format!("call-tile:{admin_id}"));
    window.until("the tile menu is open", |window| {
        window.shows("call-menu-volume")
    });
    assert!(!window.shows("call-menu-person-sounds"));
    window.press("escape");
    window.right_click_named(format!("occupant:{admin_id}"));
    window.until("the row menu is open", |window| {
        window.shows("call-menu-volume")
    });
    assert!(!window.shows("call-menu-person-sounds"));
    window.press("escape");
    assert!(commands(window).is_empty());
    scene.leave();
}

/// With the event stream held, A plays, and its Stop fails only
/// later; B replaces it and its Stop succeeds. The failure of the Stop of A arrives within the
/// length of A: the panel shows no Stop for A, which the server has replaced.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_of_a_replaced_play_shows_no_stop(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("A", 10_000), ("B", 8_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_events();
    window.click(server_key(&sounds[0]));
    window.until("A plays", |window| window.shows("soundboard-stop"));
    let first = own_play(window).unwrap().play_id;
    let started = std::time::Instant::now();
    let end = format!("{PLAY_PATH}/{first}");
    proxy.hold_request("DELETE", &format!("/call/sound/{first}"));
    proxy.fail(&end, [crate::support::Fault::Refused]);
    window.click("soundboard-stop");
    window.until("the end of A waits", |_| proxy.seen(&end).len() == 1);
    window.until("Stop is gone", |window| !window.shows("soundboard-stop"));
    window.click(server_key(&sounds[1]));
    window.until("B plays", |window| {
        window.shows("soundboard-stop")
            && own_play(window).is_some_and(|play| play.play_id != first)
    });
    let second = own_play(window).unwrap().play_id;
    window.click("soundboard-stop");
    window.until("the end of B succeeded", |_| {
        ends_of(proxy, second) == [Some(204)]
    });
    window.until("Stop is gone", |window| !window.shows("soundboard-stop"));
    proxy.release_requests();
    window.until("the end of A failed", |_| {
        ends_of(proxy, first) == [Some(400)]
    });
    window.pass(Duration::from_millis(500));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the failure of A came after its length"
    );
    assert!(!window.shows("soundboard-stop"), "Stop is shown for A");
    assert_eq!(own_play(window), None);
    proxy.release_events();
    scene.leave();
}

/// Stop of the shown play `play_id`, whose end the proxy holds and then refuses: the window
/// waits until the end waits at the proxy and Stop is gone.
fn stop_with_a_held_refusal(
    window: &mut Window,
    proxy: &crate::support::FaultProxy,
    play_id: SoundPlayId,
) {
    let end = format!("{PLAY_PATH}/{play_id}");
    proxy.hold_request("DELETE", &format!("/call/sound/{play_id}"));
    proxy.fail(&end, [crate::support::Fault::Refused]);
    window.click("soundboard-stop");
    window.until("the end of the play waits", |_| proxy.seen(&end).len() == 1);
    window.until("Stop is gone", |window| !window.shows("soundboard-stop"));
}

/// The own plays whose failed Stop the window handled, newest last.
fn stop_failures(window: &mut Window) -> Vec<SoundPlayId> {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_stop_failures_for_test()
    })
}

/// The own plays whose Stop the window restored at a failed Stop, newest last.
fn stop_restores(window: &mut Window) -> Vec<SoundPlayId> {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_stop_restores_for_test()
    })
}

/// The names of what every drawing of the panel since [`junto_client::ui::record_controls`]
/// had of a play that is stopped: Stop and the reason of a refusal, in their order, also one
/// that a later drawing did not have. The last drawing is made here and must have the button
/// of `sound`, so that a record without drawings of the panel fails.
#[track_caller]
fn stops_drawn(window: &mut Window, sound: &ServerSound) -> Vec<String> {
    window.cx.update(|window, _| window.refresh());
    window.settle();
    let drawn = junto_client::ui::take_controls();
    assert!(
        drawn
            .iter()
            .any(|control| control.name == server_key(sound)),
        "no drawing of the panel was recorded: {drawn:?}"
    );
    drawn
        .into_iter()
        .map(|control| control.name.to_string())
        .filter(|name| ["soundboard-stop", "soundboard-refused"].contains(&name.as_str()))
        .collect()
}

/// The refused end of `play_id`, a play of 10 seconds that started at `started`, reached the
/// window before the end of its time, and the window shows Stop for that play with the
/// reason.
#[track_caller]
fn stop_restored(
    window: &mut Window,
    proxy: &crate::support::FaultProxy,
    play_id: SoundPlayId,
    started: std::time::Instant,
) {
    window.until("the end of the play failed", |_| {
        ends_of(proxy, play_id) == [Some(400)]
    });
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "the refusal came {:?} after the start of the play",
        started.elapsed()
    );
    window.until("Stop and the reason are shown", |window| {
        window.shows("soundboard-stop") && window.shows("soundboard-refused")
    });
    assert_eq!(own_play(window).map(|play| play.play_id), Some(play_id));
}

/// With the event stream held, A and
/// then B are answered and play; Stop of B, whose end is refused later. The start event of A,
/// an earlier play, reaches the window after the Stop and before the refusal: Stop and the
/// reason are shown for B.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_after_the_start_event_of_an_earlier_play_shows_stop(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("A", 10_000), ("B", 10_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_events();
    window.click(server_key(&sounds[0]));
    window.until("A plays", |window| own_play(window).is_some());
    let first = own_play(window).unwrap().play_id;
    window.click(server_key(&sounds[1]));
    window.until("B plays", |window| {
        own_play(window).is_some_and(|play| play.play_id != first)
    });
    let (second, started) = own_play(window)
        .map(|play| (play.play_id, play.started))
        .unwrap();
    stop_with_a_held_refusal(window, proxy, second);
    proxy.release_events();
    window.until("the start events of A and B reached the window", |window| {
        own_listed(window) == Some(second)
    });
    proxy.release_requests();
    stop_restored(window, proxy, second, started);
    scene.leave();
}

/// The answer of A, pressed in an earlier call, waits while the
/// person is moved to another call, where B plays. After the Stop of B the answer of A
/// arrives and its play is ended; then the end of B is refused: Stop and the reason are shown
/// for B. From before the press of B the clock of the own play and the clock of the window are
/// held, the server stores the end of B an hour late, and from the start event of B the events
/// wait, so that B is still current at the refusal however long the steps take: neither its
/// time nor its end event nor the end of its mark has come.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_after_a_late_answer_of_an_earlier_call_shows_stop(cx: &mut TestAppContext) {
    use sqlx::Connection;
    // The answer of A waits from its press to after the Stop of B, which took more than the
    // 40 s limit of a request of the client on a loaded machine.
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let focus = second_room(&scene.world, &scene.admin, &mut scene.window, "Focus");
    let sounds = ready_sounds(&mut scene, &[("A", 4_000), ("B", 10_000)]);
    let proxy = scene.proxy.as_ref().unwrap();
    proxy.hold_answer_ending("POST", "/call/sound");
    scene.window.press_as_drawn(server_key(&sounds[0]));
    scene
        .window
        .until("the answer of A waits", |_| proxy.answers_waiting() == 1);
    let kept = proxy
        .all()
        .iter()
        .position(|seen| seen.method == "POST" && seen.path == PLAY_PATH)
        .unwrap();
    proxy.release_answers_except(kept);
    moved_without_a_drawing(
        &scene.world,
        &scene.admin,
        &scene.window,
        &scene.target,
        &focus,
    );
    scene
        .window
        .until("the panel of the earlier call is put away", |window| {
            !window.shows("soundboard-panel")
        });
    let room = scene.window.channel_row("Focus").unwrap();
    scene.window.click(room);
    scene
        .window
        .until("the soundboard of the new call can be used", |window| {
            control(window, "own-soundboard").is_some_and(|(_, disabled)| !disabled)
        });
    open_panel(&mut scene.window);
    ready(&mut scene.window, &sounds[1]);
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let window = &mut scene.window;
    let held_at = std::time::Instant::now();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(held_at));
    });
    window.hold_clock();
    window.click(server_key(&sounds[1]));
    window.until("B plays and its start event is handled", |window| {
        window.shows("soundboard-stop")
            && own_play(window).is_some_and(|play| play.seen)
            && own_listed(window) == own_play(window).map(|play| play.play_id)
    });
    proxy.hold_events();
    let second = own_play(window).unwrap().play_id;
    stop_with_a_held_refusal(window, proxy, second);
    proxy.release_answers_except(usize::MAX);
    window.until("the answer of A passed the proxy", |_| {
        answered_plays(proxy).len() == 2
    });
    let first = answered_plays(proxy)[0];
    assert_ne!(first, second);
    window.until("the window ended the play of A", |_| {
        !ends_of(proxy, first).is_empty()
    });
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(held_at + Duration::from_secs(4)));
    });
    proxy.release_requests();
    window.until("the end of the play failed", |_| {
        ends_of(proxy, second) == [Some(400)]
    });
    window.until("Stop and the reason are shown", |window| {
        window.shows("soundboard-stop") && window.shows("soundboard-refused")
    });
    assert_eq!(
        own_play(window).map(|play| (play.play_id, play.started)),
        Some((second, held_at)),
        "B is restored 4 s into its time"
    );
    assert_eq!(
        own_listed(window),
        Some(second),
        "B is still the listed play"
    );
    assert!(
        !own_ended(window).contains(&second),
        "the end event of B was handled"
    );
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_events();
    scene.leave();
}

/// As below, with B not yet seen when it is stopped: the events wait until the request of C
/// reached the server. Only the start event of C, which no kept answer names, keeps the
/// refused Stop of B from being restored. The server stores the end of each play an hour late,
/// so that its end of C comes neither with the start event of C nor before the answer of C, and
/// the clock of the window is held from the press of C to the checks, so that the mark of C does
/// not end before them.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_of_an_unseen_play_after_the_start_event_of_a_newer_press_shows_no_stop(
    cx: &mut TestAppContext,
) {
    use sqlx::Connection;
    let mut scene = proxied_scene_with_long_requests(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("B", 10_000), ("C", 3_000)]);
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(plays_end_an_hour_late(&mut database));
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    let held_at = std::time::Instant::now();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(held_at));
    });
    proxy.hold_events();
    window.click(server_key(&sounds[0]));
    window.until("B plays, not seen", |window| {
        window.shows("soundboard-stop") && own_play(window).is_some_and(|play| !play.seen)
    });
    let second = own_play(window).unwrap().play_id;
    stop_with_a_held_refusal(window, proxy, second);
    proxy.hold_answer_ending("POST", "/call/sound");
    window.hold_clock();
    window.press_as_drawn(server_key(&sounds[1]));
    window.until("the answer of C waits", |_| proxy.answers_waiting() == 1);
    proxy.release_events();
    window.until("the start event of C reached the window", |window| {
        own_listed(window).is_some_and(|play| play != second)
    });
    junto_client::ui::record_controls();
    proxy.release_requests();
    window.until("the end of B failed", |_| {
        ends_of(proxy, second) == [Some(400)]
    });
    window.until("the window handled the refusal of the end of B", |window| {
        stop_failures(window).contains(&second)
    });
    window.pass(Duration::from_millis(500));
    let drawn = stops_drawn(window, &sounds[0]);
    assert!(
        drawn.is_empty(),
        "a drawing had Stop or the reason for B after the refusal of its end: {drawn:?}"
    );
    assert!(!window.shows("soundboard-stop"), "Stop is shown for B");
    assert!(!window.shows("soundboard-refused"), "the reason is shown");
    assert_eq!(own_play(window), None);
    window.release_clock();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release();
    window.until("C plays", |window| {
        plays(window).last() == Some(&(48 * 3_000))
    });
    scene.leave();
}

/// After the Stop of B, a press on C is sent, and its answer
/// waits. The start event of C reaches the window before the refusal of the end of B: C
/// replaced B on the server, so no Stop and no reason are shown for B once the window has
/// handled the refusal. The clock of the own play is held from before the press of B, so the
/// time of B does not end it. C plays after its answer.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_failed_stop_after_the_start_event_of_a_newer_press_shows_no_stop(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let sounds = ready_sounds(&mut scene, &[("B", 10_000), ("C", 3_000)]);
    let window = &mut scene.window;
    let proxy = scene.proxy.as_ref().unwrap();
    let held_at = std::time::Instant::now();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(held_at));
    });
    window.click(server_key(&sounds[0]));
    window.until("B plays", |window| {
        window.shows("soundboard-stop") && own_listed(window).is_some()
    });
    let (second, started) = own_play(window)
        .map(|play| (play.play_id, play.started))
        .unwrap();
    stop_with_a_held_refusal(window, proxy, second);
    proxy.hold_answer_ending("POST", "/call/sound");
    window.press_as_drawn(server_key(&sounds[1]));
    window.until("the start event of C reached the window", |window| {
        own_listed(window).is_some_and(|play| play != second)
    });
    // The server ends C by its time; its end event before the answer would play nothing.
    proxy.hold_events();
    junto_client::ui::record_controls();
    proxy.release_requests();
    window.until("the end of B failed", |_| {
        ends_of(proxy, second) == [Some(400)]
    });
    window.until("the window handled the refusal of the end of B", |window| {
        stop_failures(window).contains(&second)
    });
    assert!(
        !stop_restores(window).contains(&second),
        "the window restored Stop for B at the refusal of its end"
    );
    window.pass(Duration::from_millis(500));
    let elapsed = held_at.saturating_duration_since(started);
    assert!(
        elapsed < Duration::from_secs(10),
        "B is {elapsed:?} into its 10 s on the held clock"
    );
    let drawn = stops_drawn(window, &sounds[0]);
    assert!(
        drawn.is_empty(),
        "a drawing had Stop or the reason for B after the refusal of its end: {drawn:?}"
    );
    assert!(!window.shows("soundboard-stop"), "Stop is shown for B");
    assert!(!window.shows("soundboard-refused"), "the reason is shown");
    assert_eq!(own_play(window), None);
    assert!(
        !stop_restores(window).contains(&second),
        "the window restored Stop for B at the refusal of its end"
    );
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
    proxy.release_answers();
    window.until("C plays", |window| {
        plays(window).last() == Some(&(48 * 3_000))
    });
    proxy.release();
    scene.leave();
}

/// A server with a media server, its administrator and the window of a member in a call of
/// a direct message between them, or of a group of the two and a third person.
fn place_scene(cx: &mut TestAppContext, group: bool) -> (Scene, AccountId) {
    use crate::admin_pages::{invite, joined};
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let third = group.then(|| {
        let code = invite(&world, &admin.handle, Vec::new());
        joined(&world, &server, &code, "Third")
    });
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let own = own_account(&mut window);
    let other = admin.handle.account().unwrap();
    let (row, place) = match &third {
        Some((_, third)) => {
            let created = world
                .run(
                    admin
                        .handle
                        .api()
                        .create_group("Project".into(), vec![own, third.account().unwrap()]),
                )
                .unwrap();
            (
                created.id,
                CallPlace::Group {
                    conversation_id: created.id,
                },
            )
        }
        None => {
            let pair = world
                .run(admin.handle.api().open_conversation(own))
                .unwrap();
            (pair.id, CallPlace::direct(own, other))
        }
    };
    window.until("the conversation is listed", |window| {
        window.shows_named(format!("direct-row:{row}"))
    });
    window.click_named(format!("direct-row:{row}"));
    let target = CallTarget {
        server_id: admin.handle.id(),
        place,
    };
    world.run(caller.calls.join(target)).unwrap();
    let accept = if group {
        "invitation-join"
    } else {
        "direct-call-accept"
    };
    window.until("the invitation", |window| window.shows(accept));
    let joined_at = std::time::Instant::now();
    window.click(accept);
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
            && window.shows_named(format!("call-tile:{other}"))
    });
    drop(third);
    past_the_grant(&mut window);
    let scene = Scene {
        world,
        _server: server,
        admin,
        caller,
        _directory: directory,
        window,
        target,
        proxy: None,
        roles: Vec::new(),
        joined_at,
    };
    (scene, other)
}

/// The labels of the accessibility tree of the frame that the window draws now: a menu item
/// paints its title outside the record of painted text.
fn drawn_labels(window: &mut Window) -> Vec<String> {
    assert!(window.activate_accessibility());
    window.cx.update(|window, _| window.refresh());
    window.settle();
    let json = window
        .cx
        .update(|window, _| window.debug_a11y_tree_json())
        .unwrap();
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    tree["nodes"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|node| node["aria"]["label"].as_str().map(str::to_owned))
        .collect()
}

/// The menu of the tile of `person` offers the item for the sounds with `label`, drawn, right
/// after the volume and the pin.
#[track_caller]
fn sounds_item_reads(window: &mut Window, person: AccountId, label: &str) {
    window.right_click_named(format!("call-tile:{person}"));
    window.until("the tile menu offers the item", |window| {
        window.shows("call-menu-person-sounds")
    });
    let other = if label == words::MUTE_PERSON_SOUNDS {
        words::UNMUTE_PERSON_SOUNDS
    } else {
        words::MUTE_PERSON_SOUNDS
    };
    let labels = drawn_labels(window);
    assert!(
        labels.iter().any(|drawn| drawn == label) && !labels.iter().any(|drawn| drawn == other),
        "the item does not read {label}: {labels:?}"
    );
    let item = top_of(window, "call-menu-person-sounds");
    assert!(top_of(window, "call-menu-volume") < item);
    sounds_item_follows_pin(window);
}

/// Whether the window holds the sounds of `person` of the server as muted.
fn sounds_muted(window: &mut Window, server_id: ServerId, person: AccountId) -> bool {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_listening().sounds_muted(server_id, person)
    })
}

/// In a call of a direct message or of a group, the tile menu of
/// another person offers to mute the sounds of that person, right after the volume and the
/// pin; choosing it mutes the person on the server of the call and stores it, and the item
/// then reads "Unmute". The own tile has no such item.
fn the_sounds_item_in_a_call_place(cx: &mut TestAppContext, group: bool) {
    let (mut scene, other) = place_scene(cx, group);
    let server_id = scene.target.server_id;
    let own = own_account(&mut scene.window);
    let window = &mut scene.window;
    sounds_item_reads(window, other, words::MUTE_PERSON_SOUNDS);
    window.click("call-menu-person-sounds");
    window.until("the person is muted", |window| {
        sounds_muted(window, server_id, other)
    });
    window.until("the mute is in the file", |window| {
        junto_client_core::soundboard_settings::SoundboardSettingsStore::new(data_dir(window))
            .load()
            .is_ok_and(|stored| stored.sounds_muted(server_id, other))
    });
    sounds_item_reads(window, other, words::UNMUTE_PERSON_SOUNDS);
    window.click("call-menu-person-sounds");
    window.until("the person is unmuted", |window| {
        !sounds_muted(window, server_id, other)
    });
    window.right_click_named(format!("call-tile:{own}"));
    window.until("the own tile menu is open", |window| {
        window.shows("call-person-pin")
    });
    assert!(!window.shows("call-menu-person-sounds"));
    window.press("escape");
    scene.leave();
}

#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_direct_message_call_offers_to_mute_the_sounds_of_the_other_person(cx: &mut TestAppContext) {
    the_sounds_item_in_a_call_place(cx, false);
}

#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_group_call_offers_to_mute_the_sounds_of_another_person(cx: &mut TestAppContext) {
    the_sounds_item_in_a_call_place(cx, true);
}

/// Locks the row of the member in `call_members` in a transaction that stays open: the
/// admission check of the server, which lists the member in the call and lets its device send
/// the soundboard track, cannot change the row until the transaction ends.
async fn hold_the_admission(database: &mut sqlx::PgConnection, member: AccountId) {
    sqlx::query("begin").execute(&mut *database).await.unwrap();
    let locked: Vec<(i32,)> =
        sqlx::query_as("select 1 from call_members where account_id::text = $1 for update")
            .bind(member.to_string())
            .fetch_all(&mut *database)
            .await
            .unwrap();
    assert_eq!(locked.len(), 1, "the member has one seat");
}

/// The requests of the window that name a sound: the list, a file or a play.
fn sound_requests(proxy: &crate::support::FaultProxy) -> usize {
    proxy
        .all()
        .iter()
        .filter(|seen| seen.path.contains("/sound"))
        .count()
}

/// The grant of the soundboard track (ADR 0524, ADR 0709): after the join of a member who
/// holds "use soundboard", the Soundboard button is disabled with the reason of the grant
/// until the media server allows the track, a press of it opens no panel and asks for
/// nothing, and no play is asked for in that time. Then it is usable by itself, the first
/// opening of the panel prepares the track, and the other person hears the first sound. The
/// test holds the admission of the member on the server until the media connection of the
/// window is made, and then the task of its media engine, so that the window lists the
/// member while the grant of the media server waits for the engine. Prints the time from the
/// press of Join to the usable button.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn the_soundboard_turns_on_by_itself_once_the_media_server_allows_its_track(
    cx: &mut TestAppContext,
) {
    use sqlx::Connection;
    let mut scene = scene_before_join(cx, &[ServerPermission::UseSoundboard], true, |_| {});
    let member = own_account(&mut scene.window);
    scene.proxy().hold_answer_ending("POST", "/call/join");
    scene.press_join();
    let joined_at = scene.joined_at;
    let proxy = scene.proxy.as_ref().unwrap();
    scene
        .window
        .until("the answer of the join waits at the proxy", |_| {
            proxy.answers_waiting() == 1
        });
    let mut database = scene
        .world
        .run(sqlx::PgConnection::connect(scene._server.database_url()))
        .unwrap();
    scene.world.run(hold_the_admission(&mut database, member));
    proxy.release_answers();
    let calls = scene
        .window
        .state
        .read_with(&scene.window.cx, |state, _| state.calls().clone());
    scene
        .window
        .until("the media connection is made before the admission", |_| {
            calls
                .view()
                .call
                .is_some_and(|call| call.phase == Phase::Entering)
        });
    let held = scene.world.run(calls.hold_engine()).unwrap();
    assert!(
        calls
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Entering && call.withheld.soundboard),
        "{:?}",
        calls.view().call
    );
    scene
        .world
        .run(sqlx::query("rollback").execute(&mut database))
        .unwrap();
    scene.until_connected();
    let connected_at = std::time::Instant::now();
    let proxy = scene.proxy.as_ref().unwrap();
    let window = &mut scene.window;
    window.until("the soundboard states the reason of the grant", |window| {
        drawn_unusable(window) == Some(Some(NOT_GRANTED))
    });
    let mut waiting_from = Some(std::time::Instant::now());
    let (label, disabled) = control(window, "own-soundboard").unwrap();
    assert!(disabled, "{label}");
    assert_eq!(label, words::button_label(Some(NOT_GRANTED)));
    window.click("own-soundboard");
    window.pass(Duration::from_secs(3));
    assert_eq!(drawn_unusable(window), Some(Some(NOT_GRANTED)));
    assert!(!window.shows("soundboard-panel"));
    assert_eq!(sound_requests(proxy), 0);
    let sent = commands(window);
    assert!(sent.is_empty(), "{sent:?}");
    assert!(
        calls
            .view()
            .call
            .is_some_and(|call| call.withheld.soundboard)
    );
    drop(held);
    let usable_at = loop {
        match drawn_unusable(window) {
            Some(Some(NOT_GRANTED)) => {
                if waiting_from.is_none() {
                    waiting_from = Some(std::time::Instant::now());
                    let (label, disabled) = control(window, "own-soundboard").unwrap();
                    assert!(disabled, "{label}");
                    assert_eq!(label, words::button_label(Some(NOT_GRANTED)));
                }
            }
            Some(None) => break std::time::Instant::now(),
            other => assert!(
                waiting_from.is_none(),
                "after the reason of the grant: {other:?}"
            ),
        }
        assert!(
            connected_at.elapsed() < PATIENCE,
            "after {PATIENCE:?} from the connected call the soundboard is not usable: {:?}",
            drawn_unusable(window)
        );
        window.pass(Duration::from_millis(10));
    };
    eprintln!(
        "the soundboard is usable {:?} after Join; the reason of the grant was drawn: {}",
        usable_at - joined_at,
        waiting_from.map_or("no".to_owned(), |from: std::time::Instant| format!(
            "for {:?}",
            usable_at - from
        ))
    );
    assert!(play_requests(scene.proxy()).is_empty());
    let sent = commands(&mut scene.window);
    assert!(sent.is_empty(), "{sent:?}");

    let rain = pitched_server_sound(&scene);
    open_panel(&mut scene.window);
    prepared_once(&mut scene.window);
    sound_heard(&mut scene, &rain);
    assert_eq!(play_requests(scene.proxy()).len(), 1);
    scene.leave();
}

/// A server sound of the scene whose tone the other person measures.
fn pitched_server_sound(scene: &Scene) -> ServerSound {
    scene
        .world
        .run(
            scene
                .admin
                .handle
                .api()
                .add_server_sound(pitched(3_000, BOARD_TONE_HZ), "Rain", None),
        )
        .unwrap()
}

/// The panel prepared the own track once in the call, and nothing played.
#[track_caller]
fn prepared_once(window: &mut Window) {
    let sent = commands(window);
    let prepares = sent
        .iter()
        .filter(|command| **command == BoardCommand::Prepare)
        .count();
    assert!(prepares == 1 && plays(window).is_empty(), "{sent:?}");
}

/// When the other person received the soundboard track of `member` unmuted for the play whose
/// unmute the engine of the member gave at `given.0`; nothing while the track is not received
/// unmuted, or only for an earlier unmute, as the one of a priming. When the track was unmuted
/// already (`given.1`), no further mute event comes: then it is unmuted for the play from the
/// start of the play.
fn unmuted_for(
    received: &junto_media::engine::soundboard::SoundboardCheck,
    member: AccountId,
    given: (tokio::time::Instant, bool),
) -> Option<std::time::Instant> {
    let (given_at, already) = given;
    received
        .received_tracks
        .iter()
        .filter(|(person, sid)| {
            *person == member && received.remote_muted.contains(&(sid.clone(), false))
        })
        .find_map(|(_, sid)| {
            let last = received.remote_mutes.iter().rfind(|(of, ..)| of == sid);
            match last {
                Some((_, false, at)) if *at >= given_at => Some(*at),
                Some((_, false, _)) if already => Some(given_at),
                Some(_) => None,
                // The track was published to this person unmuted: no event of it came.
                None => (received.at >= given_at).then_some(received.at),
            }
        })
        .map(tokio::time::Instant::into_std)
}

/// The member presses `sound` in the open panel, and the administrator hears it. The server
/// ends the play by its length after it took the request, and the other person hears the sound
/// only while its announce holds the gate open, while a press, a drawing or the media of a
/// loaded machine can take longer than the sound. So the answer of the play waits at the proxy
/// until the press has returned, the play is announced to the other person once the other
/// person receives the soundboard track of the member unmuted, and the events of the server
/// and the clock of the own play are held until the other person hears it: neither the end
/// event nor the time of the play puts the play away before Stop is drawn. The other person
/// receives the track unmuted for this play ([`unmuted_for`]) within `GRANT_OF_A_LISTENER` of
/// when the window gave the play to the engine: a listener whose announce came with that play
/// would have closed its gate by then. Both times are those of the engines and the window, so
/// a late step of the test does not move them; a step so late that the sound of 3 s is over
/// before its announce still fails, at the hearing.
fn sound_heard(scene: &mut Scene, sound: &ServerSound) {
    let proxy = scene.proxy.as_ref().unwrap();
    let window = &mut scene.window;
    ready(window, sound);
    let call = call_id(window, &scene.target);
    let member = own_account(window);
    let sender = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let started = scene
        .world
        .run(sender.soundboard_check())
        .expect("the engine of the member answers")
        .play_unmutes
        .len();
    let given = plays(window).len();
    window.state.update(&mut window.cx, |state, _| {
        state.hold_own_play_clock_for_test(Some(std::time::Instant::now()));
    });
    proxy.hold_events();
    proxy.hold_answer_ending("POST", "/call/sound");
    window.click(server_key(sound));
    window.until("the answer of the play waits at the proxy", |_| {
        proxy.answers_waiting() == 1
    });
    proxy.release_answers();
    window.until(
        "the answer of the play gives the sound to the own track",
        |window| plays(window).len() > given,
    );
    let given_at = commands(window)
        .iter()
        .zip(command_times(window))
        .rev()
        .find_map(|(command, at)| matches!(command, BoardCommand::Play(_)).then_some(at))
        .unwrap();
    let play_id = own_play(window).unwrap().play_id;
    loop {
        let sent = scene
            .world
            .run(sender.soundboard_check())
            .expect("the engine of the member answers");
        let received = scene
            .world
            .run(scene.caller.calls.soundboard_check())
            .expect("the engine of the other person answers");
        let unmuted = sent
            .play_unmutes
            .get(started)
            .and_then(|given| unmuted_for(&received, member, *given));
        let after = |at: std::time::Instant| at.saturating_duration_since(given_at);
        let seen = after(unmuted.unwrap_or(received.at.into_std()));
        assert!(
            seen < GRANT_OF_A_LISTENER,
            "{seen:?} after the play the other person {} the soundboard track of the member \
             unmuted for that play: the own unmutes of the member {:?}, the received tracks \
             {:?}, muted {:?}, their mute events {:?}, read at {:?}, the play given at \
             {given_at:?}",
            if unmuted.is_some() {
                "received"
            } else {
                "does not receive"
            },
            &sent.play_unmutes[started..],
            received.received_tracks,
            received.remote_muted,
            received.remote_mutes,
            received.at
        );
        if unmuted.is_some() {
            eprintln!(
                "the other person receives the soundboard track of the member unmuted {seen:?} \
                 after the play"
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    scene.caller.calls.soundboard_announce(
        scene.target.server_id,
        call,
        member,
        play_id,
        Duration::from_secs(3),
    );
    let window = &mut scene.window;
    window.until("the button shows Stop", |window| {
        window.shows("soundboard-stop")
    });
    assert_eq!(own_play(window).map(|play| play.play_id), Some(play_id));
    assert_eq!(answered_plays(proxy).last(), Some(&play_id));
    let started = std::time::Instant::now();
    while heard(&scene.caller.sound, BOARD_TONE_HZ) <= HEARD_DBFS {
        assert!(
            started.elapsed() < PATIENCE,
            "the other person does not hear the sound: {}",
            heard(&scene.caller.sound, BOARD_TONE_HZ)
        );
        scene.window.pass(Duration::from_millis(20));
    }
    proxy.release_events();
    scene.window.state.update(&mut scene.window.cx, |state, _| {
        state.hold_own_play_clock_for_test(None);
    });
}

/// A grant that a block of a moderator took away, with the panel opened before the block:
/// after the end of the block, while the engine of the member has not taken the new grant of
/// the media server (its task is held), the open panel and the Soundboard button state the
/// reason of the grant, a press asks for no play, and that holds past a room check. Once the
/// engine takes the grant, the button is usable by itself, the panel prepares no second time,
/// and the other person hears the first press and the second (ADR 0709).
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_grant_taken_away_disables_the_soundboard_until_the_engine_has_the_next_one(
    cx: &mut TestAppContext,
) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let rain = pitched_server_sound(&scene);
    let CallPlace::Channel { channel_id, .. } = scene.target.place else {
        panic!("the scene calls in a voice channel");
    };
    let member = own_account(&mut scene.window);
    open_panel(&mut scene.window);
    prepared_once(&mut scene.window);
    ready(&mut scene.window, &rain);

    let api = scene.admin.handle.api();
    scene
        .world
        .run(api.block_microphone(channel_id, member))
        .unwrap();
    let calls = scene
        .window
        .state
        .read_with(&scene.window.cx, |state, _| state.calls().clone());
    scene
        .window
        .until("the media server has taken the grant away", |window| {
            drawn_unusable(window) == Some(Some(junto_client::state::soundboard::Unusable::Blocked))
                && calls
                    .view()
                    .call
                    .is_some_and(|call| call.withheld.soundboard)
        });
    let held = scene.world.run(calls.hold_engine()).unwrap();
    scene
        .world
        .run(api.unblock_microphone(channel_id, member))
        .unwrap();
    let window = &mut scene.window;
    window.until("the soundboard states the reason of the grant", |window| {
        drawn_unusable(window) == Some(Some(NOT_GRANTED))
    });
    let (label, disabled) = control(window, "own-soundboard").unwrap();
    assert!(disabled, "{label}");
    assert_eq!(label, words::button_label(Some(NOT_GRANTED)));
    assert!(draws(window, words::NOT_GRANTED));
    let (_, disabled) = control(window, server_key(&rain)).unwrap();
    assert!(disabled);
    window.click(server_key(&rain));
    window.pass(Duration::from_secs(3));
    assert_eq!(drawn_unusable(window), Some(Some(NOT_GRANTED)));
    assert!(play_requests(scene.proxy.as_ref().unwrap()).is_empty());
    assert!(plays(window).is_empty());

    drop(held);
    window.until("the soundboard is usable again", |window| {
        drawn_unusable(window) == Some(None)
    });
    prepared_once(window);
    let first = sound_heard_at(&mut scene, &rain);
    let proxy = scene.proxy.as_ref().unwrap();
    assert_eq!(play_requests(proxy).len(), 1);
    scene.window.until("the first play ends", |window| {
        !window.shows("soundboard-stop")
    });
    let started = std::time::Instant::now();
    while heard(&scene.caller.sound, BOARD_TONE_HZ) > ABSENT_DBFS {
        assert!(started.elapsed() < PATIENCE, "the first sound does not end");
        scene.window.pass(Duration::from_millis(20));
    }
    let second = sound_heard_at(&mut scene, &rain);
    eprintln!(
        "the other person hears the first press at {first} dBFS and the second at {second} dBFS"
    );
    assert_eq!(play_requests(scene.proxy.as_ref().unwrap()).len(), 2);
    scene.leave();
}

/// The time from an announce to the close of the gate of a listener for the sound of 3 s of
/// `sound_heard`: the lead-in of 120 ms, the sound and the margin of 1 s (ADR 0709).
const GRANT_OF_A_LISTENER: Duration = Duration::from_millis(4_120);

/// As `sound_heard`: the highest level of the sound at the other person over a second from
/// when it is first heard.
fn sound_heard_at(scene: &mut Scene, sound: &ServerSound) -> f32 {
    sound_heard(scene, sound);
    let started = std::time::Instant::now();
    let mut level = heard(&scene.caller.sound, BOARD_TONE_HZ);
    while started.elapsed() < Duration::from_secs(1) {
        level = level.max(heard(&scene.caller.sound, BOARD_TONE_HZ));
        scene.window.pass(Duration::from_millis(20));
    }
    level
}
