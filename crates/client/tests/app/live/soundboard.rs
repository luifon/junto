//! The soundboard of a call in the window (ADR 0524): the panel of the call controls and of
//! the call window, its two parts, a play with its progress and its stop, the states that
//! refuse a play, a refusal of the server, the keyboard, and the mark that the other people
//! see on the tile and the row of the player.

use super::*;
use crate::support::TestServer;
use junto_client_core::live::LiveView;
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::{AccountId, ServerRoleId, SoundPlayId};
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::soundboard::{
    PlaySound, PlayingSound, ServerSound, SoundKind, encode,
};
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
    sound_in(&caller.handle.live().view(), target, account)
}

fn sound_in(view: &LiveView, target: &CallTarget, account: AccountId) -> Option<PlayingSound> {
    view.model.as_ref().and_then(|model| {
        model
            .call_at(&target.place)
            .and_then(|call| call.participant(account))
            .and_then(|participant| participant.sound.clone())
    })
}

/// Each play that the server lists for a person, from the notices of the administrator's
/// event stream from the start of the record on: every event that announces the person with
/// a play records it, so a play whose start and end arrive close together is recorded too. A
/// notice that the stream skipped steps (a reload, or a reader too slow) records the state
/// read then and is counted: only there can a play be missed. The record is a set: a state
/// read after a skip can hold a newer play than notices that the reader still takes after
/// it, so no check uses the order of the record.
struct ListedPlays {
    seen: std::sync::Arc<std::sync::Mutex<Vec<SoundPlayId>>>,
    gaps: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl ListedPlays {
    fn record(caller: &Caller, target: &CallTarget, account: AccountId) -> Self {
        use junto_client_core::live::Notice;
        use junto_client_core::protocol::events::Event;
        use std::sync::atomic::Ordering;

        let live = caller.handle.live();
        let mut notices = live.notices();
        let target = *target;
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let gaps = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let note = {
            let seen = seen.clone();
            move |sound: Option<&PlayingSound>| {
                if let Some(sound) = sound {
                    let mut seen = seen.lock().unwrap();
                    if !seen.contains(&sound.play_id) {
                        seen.push(sound.play_id);
                    }
                }
            }
        };
        note(sound_in(&live.view(), &target, account).as_ref());
        let (stopped, skipped) = (stop.clone(), gaps.clone());
        let reader = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            runtime.block_on(async move {
                while !stopped.load(Ordering::SeqCst) {
                    let Ok(next) =
                        tokio::time::timeout(Duration::from_millis(20), notices.next()).await
                    else {
                        continue;
                    };
                    match next {
                        Some(Ok(Notice::Event { event, .. })) => match &*event {
                            Event::CallParticipantJoined {
                                place, participant, ..
                            }
                            | Event::CallParticipantUpdated {
                                place, participant, ..
                            } if *place == target.place && participant.account_id == account => {
                                note(participant.sound.as_ref());
                            }
                            _ => {}
                        },
                        Some(Ok(Notice::Reloaded { .. }) | Err(_)) => {
                            skipped.fetch_add(1, Ordering::SeqCst);
                            note(sound_in(&live.view(), &target, account).as_ref());
                        }
                        Some(Ok(_)) => {}
                        None => return,
                    }
                }
            });
        });
        Self {
            seen,
            gaps,
            stop,
            reader: Some(reader),
        }
    }

    fn plays(&self) -> Vec<SoundPlayId> {
        self.seen.lock().unwrap().clone()
    }

    /// How often the event stream skipped steps since the start of the record.
    fn gaps(&self) -> usize {
        self.gaps.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Clicks `selector` and returns the one play that the record gained for the click: the
    /// first new play within [`PATIENCE`], then no other within [`CLICK_HOLD`]. `Err`, a
    /// setup that is not valid, when the stream skipped steps during the click. Fails when
    /// the record gained no play or more than one without a skip.
    #[track_caller]
    fn click(&self, window: &mut Window, selector: &'static str) -> Result<SoundPlayId, String> {
        let known = self.plays();
        let gaps = self.gaps();
        let new = || -> Vec<SoundPlayId> {
            self.plays()
                .into_iter()
                .filter(|play| !known.contains(play))
                .collect()
        };
        window.click(selector);
        let deadline = std::time::Instant::now() + PATIENCE;
        let mut listed = None;
        while std::time::Instant::now() < deadline {
            window.run_tasks();
            if listed.is_none() && !new().is_empty() {
                listed = Some(std::time::Instant::now());
            }
            match listed {
                Some(at) if at.elapsed() >= CLICK_HOLD => break,
                None if self.gaps() != gaps => break,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let plays = new();
        let skipped = self.gaps() - gaps;
        if skipped > 0 {
            return Err(format!(
                "the event stream of the administrator skipped steps {skipped} times during \
                 the click on {selector}, which gained the plays {plays:?}"
            ));
        }
        match plays[..] {
            [play] => Ok(play),
            [] => panic!("after {PATIENCE:?} the server lists no play of the click on {selector}"),
            _ => panic!(
                "the click on {selector} started {} plays: {plays:?}",
                plays.len()
            ),
        }
    }
}

impl Drop for ListedPlays {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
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

/// Clicks the middle of a control as [`Window::click`] does, and returns once the window has
/// handled the press, without waiting for the answers of the requests that the press started:
/// under load these answers and the work after them can take longer than a short play.
#[track_caller]
fn click_without_waiting(window: &mut Window, selector: &'static str) {
    window.settle();
    let middle = window
        .cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
        .center();
    let refused = gpui::refused_presses();
    window.press_down_at(middle, gpui::MouseButton::Left);
    window.release_at(middle, gpui::MouseButton::Left);
    assert_eq!(gpui::refused_presses(), refused, "the press on {selector}");
    window.settle();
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

/// The length of Fanfare in test 3. The server starts its play no earlier than its click, and
/// ends it by itself no earlier than this after the click.
const FANFARE_MS: u32 = 10_000;

/// Test 3: a click sends the play, the button shows its progress and Stop, Stop ends it, and
/// a second click replaces the first.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_click_plays_a_sound_with_progress_and_stop_and_a_second_click_replaces_it(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let fanfare = add_server_sound(
        &scene.world,
        &scene.admin,
        "Fanfare",
        Some("🎺"),
        FANFARE_MS,
    );
    let member_id = own_account(&mut scene.window);
    let applause = add_user_sound(&mut scene.window, "Applause", Some("👏"), 4_000);
    open_panel(&mut scene.window);
    scene.window.until("the server sound is listed", |window| {
        window.shows(server_key(&fanfare))
    });

    let pressed = std::time::Instant::now();
    click_without_waiting(&mut scene.window, server_key(&fanfare));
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
    let Some(fanfare_play) =
        listed_sound(&scene.caller, &scene.target, member_id).map(|sound| sound.play_id)
    else {
        panic!("the server lists no play just after it listed Fanfare");
    };
    scene
        .window
        .until("the button shows progress and Stop", |window| {
            window.shows(progress_of(server_key(&fanfare))) && window.shows("soundboard-stop")
        });
    let width = |window: &mut Window| {
        window.settle();
        window
            .cx
            .debug_bounds(progress_of(server_key(&fanfare)))
            .map(|bounds| bounds.size.width)
    };
    let early = width(&mut scene.window).unwrap();
    scene.window.pass(Duration::from_millis(600));
    scene.window.until("the progress grows", |window| {
        width(window).is_some_and(|later| later > early)
    });

    assert_eq!(
        listed_sound(&scene.caller, &scene.target, member_id).map(|sound| sound.play_id),
        Some(fanfare_play),
        "Fanfare no longer plays before the second click"
    );
    click_without_waiting(&mut scene.window, user_key(&applause));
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
    let replaced = pressed.elapsed();
    assert!(
        replaced < Duration::from_millis(u64::from(FANFARE_MS)),
        "the server lists the sound of the person {replaced:?} after the click on Fanfare, \
         when Fanfare could have ended by itself"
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

/// Test 4a: without "use soundboard" the call controls and the call window have a greyed
/// Soundboard button with its reason (an exception to ADR 0790), and the server's sounds are
/// not requested.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn without_use_soundboard_the_button_is_greyed_and_no_server_sound_is_requested(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, false);
    let fanfare = add_server_sound(&scene.world, &scene.admin, "Fanfare", Some("🎺"), 600);
    let window = &mut scene.window;
    assert!(window.shows("own-microphone"));
    assert!(greyed(window));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    assert!(detached.shows("own-microphone"));
    assert!(greyed(&mut detached));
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

    // No microphone: the system refuses it.
    window.until("the microphone has no permission", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .is_some_and(|call| call.microphone == MicrophoneState::NoPermission)
    });
    let (label, disabled) = reason(window);
    assert!(disabled, "{label}");
    assert_eq!(label, words::button_label(Some(Unusable::NoMicrophone)));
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
    assert!(disabled, "{label}");
    assert_eq!(label, words::button_label(Some(Unusable::Muted)));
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

/// The length of each sound of the refusal test.
const LISTED_PLAY_MS: u32 = 10_000;

/// The setups after which a setup that was not valid fails the test as a setup failure.
const LIMIT_SETUPS: usize = 3;

/// How long a click is watched after the first play that it started, for another one.
const CLICK_HOLD: Duration = Duration::from_secs(2);

/// The wait after a click before it is repeated: the window of the limit of plays in which
/// the click fell has ended by then.
const LIMIT_WINDOW: Duration = Duration::from_secs(11);

/// Sends plays of 1 ms through the API of the device of the window until the server refuses
/// one by its limit, however many windows of the limit they span, and waits until that window
/// has ended. Then uses the five plays of the limit in a window of their own. Adds each play
/// that the server accepted to `own`. A probe that has no answer within [`PATIENCE`] makes
/// the setup not valid.
fn use_the_play_limit(scene: &mut Scene, own: &mut Vec<SoundPlayId>) -> Result<(), String> {
    let Scene {
        world,
        admin,
        caller,
        window,
        target,
        ..
    } = scene;
    let api = window
        .state
        .read_with(&window.cx, |state, _| state.server(admin.handle.id()))
        .unwrap()
        .api();
    let call_id = caller
        .handle
        .live()
        .view()
        .model
        .and_then(|model| model.call_at(&target.place).map(|call| call.id))
        .unwrap();
    let play = PlaySound {
        call_id,
        kind: SoundKind::User,
        sound_id: None,
        emoji: None,
        duration_ms: Some(1),
    };
    let deadline = std::time::Instant::now() + PATIENCE;
    let left = loop {
        let refusal = match world.run(api.play_sound(&play)) {
            Ok(played) => {
                own.push(played.play_id);
                None
            }
            Err(error) => {
                assert_eq!(error.code(), Some(ErrorCode::RateLimited), "{error:?}");
                Some(error)
            }
        };
        if std::time::Instant::now() >= deadline {
            let answer = if refusal.is_some() {
                "refused"
            } else {
                "accepted"
            };
            return Err(format!(
                "the probe of the limit was {answer} more than {PATIENCE:?} after it started"
            ));
        }
        if let Some(error) = refusal {
            break error
                .retry_after()
                .unwrap_or_else(|| panic!("a refusal without its wait: {error:?}"));
        }
    };
    let refused = std::time::Instant::now();
    window.until("the window of the limit has ended", |_| {
        refused.elapsed() > left + Duration::from_secs(1)
    });
    for _ in 0..5 {
        own.push(world.run(api.play_sound(&play)).unwrap().play_id);
    }
    Ok(())
}

/// Waits until the window states the refusal of the sixth play, or the server lists a play
/// that is not in `own`: a sixth play that reached the server after the window of the limit,
/// which makes the setup not valid.
#[track_caller]
fn sixth_play(
    window: &mut Window,
    listed: &ListedPlays,
    own: &[SoundPlayId],
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        window.settle();
        if window.shows("soundboard-refused") {
            return Ok(());
        }
        if let Some(accepted) = listed.plays().into_iter().find(|play| !own.contains(play)) {
            return Err(format!(
                "the server accepted the sixth play {accepted:?}: its request reached the \
                 server after the window of the limit"
            ));
        }
        assert!(
            std::time::Instant::now() < deadline,
            "after {PATIENCE:?} the window states no refusal and the server lists no sixth play"
        );
        window.pass(Duration::from_millis(20));
    }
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
        .map(|name| add_user_sound(&mut scene.window, name, Some("🔔"), LISTED_PLAY_MS))
        .collect();
    open_panel(&mut scene.window);
    scene.window.until("the sounds are listed", |window| {
        sounds.iter().all(|sound| window.shows(user_key(sound)))
    });
    let listed = ListedPlays::record(&scene.caller, &scene.target, member_id);
    for turn in 1..=5 {
        let sound = user_key(&sounds[(turn - 1) % 2]);
        for setup in 1.. {
            let Err(reason) = listed.click(&mut scene.window, sound) else {
                break;
            };
            eprintln!(
                "setup repeat: click {turn}, setup {setup} of {LIMIT_SETUPS} was not valid: \
                 {reason}"
            );
            assert!(
                setup < LIMIT_SETUPS,
                "setup failure: none of {LIMIT_SETUPS} setups of click {turn} was valid, the \
                 last: {reason}"
            );
            let since = std::time::Instant::now();
            scene
                .window
                .until("a new window of the limit of plays", |_| {
                    since.elapsed() > LIMIT_WINDOW
                });
        }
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
    window.until("the last play ended", |window| {
        !window.shows("soundboard-stop")
    });
    let placed = bounds(window);
    let mut own = listed.plays();
    for setup in 1.. {
        let valid = use_the_play_limit(&mut scene, &mut own).and_then(|()| {
            click_without_waiting(&mut scene.window, user_key(&sounds[1]));
            sixth_play(&mut scene.window, &listed, &own)
        });
        let Err(reason) = valid else {
            break;
        };
        eprintln!("setup repeat: setup {setup} of {LIMIT_SETUPS} was not valid: {reason}");
        assert!(
            setup < LIMIT_SETUPS,
            "setup failure: none of {LIMIT_SETUPS} setups was valid, the last: {reason}"
        );
        scene.window.until("the accepted play ended", |window| {
            !window.shows("soundboard-stop")
        });
        own = listed.plays();
    }
    let window = &mut scene.window;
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
    scene
        .window
        .until("the focus is on the button of the sound", |window| {
            focus_on(window, user_key(&applause))
        });

    // The natural end of a play takes Stop away while it holds the focus: the focus moves
    // to the button of the sound, and Escape still closes the panel.
    let short = add_user_sound(&mut scene.window, "Short", None, 3_000);
    scene.window.press("escape");
    scene.window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    scene.window.tab_to("own-soundboard");
    scene.window.press("enter");
    scene
        .window
        .until("the panel lists the short sound", |window| {
            window.shows(user_key(&short))
        });
    scene.window.tab_to(user_key(&short));
    scene.window.press("space");
    scene
        .window
        .until("Stop is shown", |window| window.shows("soundboard-stop"));
    scene.window.tab_to("soundboard-stop");
    scene.window.until("the play ends by itself", |window| {
        !window.shows("soundboard-stop")
    });
    scene
        .window
        .until("the focus is on the button of the sound", |window| {
            focus_on(window, user_key(&short))
        });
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
    let tile_ring = crate::harness::selector(format!("call-tile-sound-ring:{admin_id}"));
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
                    && window.shows(tile_ring)
                    && window.shows(row_mark)
                    && admin_occupant(window)
                        .and_then(|occupant| occupant.sound)
                        .is_some_and(|mark| mark.emoji.as_deref() == emoji)
            });
        assert_eq!(scene.window.shows(tile_sign), emoji.is_none());
        scene.window.until("the mark ends with the play", |window| {
            !window.shows(tile_badge)
                && !window.shows(tile_ring)
                && !window.shows(row_mark)
                && admin_occupant(window).is_some_and(|occupant| occupant.sound.is_none())
        });
    }

    let own_id = own_account(&mut scene.window);
    let bell = add_user_sound(&mut scene.window, "Bell", Some("🔔"), 10_000);
    open_panel(&mut scene.window);
    click_without_waiting(&mut scene.window, user_key(&bell));
    let own_badge = crate::harness::selector(format!("call-tile-sound:{own_id}"));
    let own_row = crate::harness::selector(format!("occupant-sound:{own_id}"));
    let bell_mark = |frame: &OwnPlayFrame| {
        frame.badge
            && frame.row
            && frame
                .mark
                .as_ref()
                .is_some_and(|emoji| emoji.as_deref() == Some("🔔"))
    };
    scene.window.until_read(
        "one frame shows the open panel and the own tile and row with the sound",
        |window| own_play_frame(window, own_badge, own_row),
        |frame| {
            frame
                .as_ref()
                .is_some_and(|frame| frame.panel && bell_mark(frame))
        },
    );
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        own_id,
        "the own sound plays",
        |sound| sound.is_some_and(|sound| sound.emoji.as_deref() == Some("🔔")),
    );
    let Some(play) = listed_sound(&scene.caller, &scene.target, own_id).map(|sound| sound.play_id)
    else {
        panic!("the server lists no play just after it listed the own sound");
    };
    scene.window.press("escape");
    let closed = scene.window.until_read(
        "one frame shows the panel closed",
        |window| own_play_frame(window, own_badge, own_row),
        |frame| frame.as_ref().is_some_and(|frame| !frame.panel),
    );
    assert!(
        closed.as_ref().is_some_and(bell_mark),
        "the frame with the panel closed shows no own sound: {closed:?}"
    );
    assert_eq!(
        listed_sound(&scene.caller, &scene.target, own_id).map(|sound| sound.play_id),
        Some(play),
        "the play ended before the check after Escape"
    );
    until_listed(
        &scene.world,
        &mut scene.window,
        &scene.caller,
        &scene.target,
        own_id,
        "the own play ends",
        |sound| sound.is_none(),
    );
    scene
        .window
        .until("the own mark ends with the play", |window| {
            !window.shows(own_badge) && !window.shows(own_row)
        });
    scene.leave();
}

/// What one frame of the window shows of the panel and of the own play.
#[derive(Debug)]
struct OwnPlayFrame {
    panel: bool,
    badge: bool,
    row: bool,
    /// The emoji of the mark of the own row in the view of the frame: `Some(None)` for a
    /// sound without an emoji.
    mark: Option<Option<String>>,
}

/// Reads every fact of [`OwnPlayFrame`] from the frame that the window drew last, after
/// one settling: a read of a bound can end with a drawing of a window that changed, so the
/// count of the drawings of the shell before and after the reads tells that they read one
/// frame. `None` when the window drew between them.
fn own_play_frame(
    window: &mut Window,
    badge: &'static str,
    row: &'static str,
) -> Option<OwnPlayFrame> {
    window.settle();
    let draws = |window: &mut Window| {
        window
            .shell
            .read_with(&window.cx, |shell, _| shell.draws().0)
    };
    let before = draws(window);
    let view = window
        .shell
        .read_with(&window.cx, |shell, _| shell.drawn().cloned())?;
    let frame = OwnPlayFrame {
        panel: window.cx.debug_bounds("soundboard-panel").is_some(),
        badge: window.cx.debug_bounds(badge).is_some(),
        row: window.cx.debug_bounds(row).is_some(),
        mark: view
            .workspace()
            .and_then(|workspace| {
                workspace
                    .sections
                    .iter()
                    .flat_map(|section| section.rows.iter())
                    .find(|row| row.kind == ChannelKind::Voice && row.name == ROOM)
                    .cloned()
            })
            .and_then(|row| row.voice)
            .and_then(|voice| {
                voice
                    .occupants
                    .into_iter()
                    .find(|occupant| occupant.is_self)
            })
            .and_then(|occupant| occupant.sound)
            .map(|sound| sound.emoji),
    };
    (draws(window) == before).then_some(frame)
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

/// The most that the microphone of the window, as the other person hears it, may lose in a
/// slice of [`SLICE`] during Listen against its level before Listen.
const LISTEN_ALLOWED_DROP_DB: f32 = 6.0;

/// A slice of what the other person hears, measured one [`SLICE_STEP`] after the one before.
const SLICE: Duration = Duration::from_millis(200);
const SLICE_STEP: Duration = Duration::from_millis(50);

/// The most that the sink of the other person may play less than the time that passed since
/// it started to keep everything: its own buffer and the steps of its thread.
const PLAYED_SHORTFALL: Duration = Duration::from_millis(250);

/// The level of the tone `hz` in each slice of everything that `sound` played since
/// [`SyntheticHost::record_played`], the last slice ending at the last sample, after it
/// checked that the sink played the time `passed` since then less at most
/// [`PLAYED_SHORTFALL`].
///
/// [`SyntheticHost::record_played`]: junto_media::audio::synthetic::SyntheticHost::record_played
#[track_caller]
fn slice_levels(
    sound: &junto_media::audio::synthetic::SyntheticHost,
    passed: Duration,
    hz: f32,
) -> Vec<f32> {
    let (played, rate) = sound.played_since_clear();
    let per_second = rate as f32;
    let length = (SLICE.as_secs_f32() * per_second) as usize;
    let step = (SLICE_STEP.as_secs_f32() * per_second) as usize;
    let covered = Duration::from_secs_f32(played.len() as f32 / per_second.max(1.0));
    assert!(
        step > 0 && played.len() >= length && covered + PLAYED_SHORTFALL >= passed,
        "the other person played {covered:?} of the {passed:?} since the start of the \
         observation"
    );
    let mut starts: Vec<usize> = (0..=(played.len() - length) / step)
        .map(|index| index * step)
        .collect();
    if starts.last() != Some(&(played.len() - length)) {
        starts.push(played.len() - length);
    }
    starts
        .into_iter()
        .map(|start| {
            junto_media::audio::synthetic::tone_level(&played[start..start + length], rate, hz)
        })
        .collect()
}

/// The length of the sound that the person listens to in the settings.
const LISTENED_MS: u32 = 4_000;

/// The time after the end of Listen in the own playout in which a sound that reached the
/// call would still arrive at the other person.
const LISTEN_MARGIN: Duration = Duration::from_secs(1);

/// Listen in the settings during the call of `scene`: checks that the own playout plays the
/// sound, that the other person hears nothing of it and that the server lists no sound of the
/// person, from before the click until [`LISTEN_MARGIN`] after the own playout played the
/// whole sound. Returns the level of the microphone that the other person heard just before
/// the click, and its level in each slice of the same time.
fn listen_in_the_settings(scene: &mut Scene) -> (f32, Vec<f32>) {
    let member_id = own_account(&mut scene.window);
    let sound = UserSoundboard::new(data_dir(&mut scene.window))
        .add(&pitched(LISTENED_MS, LISTENED_HZ), "Chime", None)
        .unwrap();
    let window = &mut scene.window;
    window.until("the other person hears the microphone", |_| {
        heard(&scene.caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let listen = crate::harness::selector(format!("soundboard-listen:{}", sound.id));
    window.until("the sound is listed", |window| window.shows(listen));
    let mut setup = 0;
    loop {
        setup += 1;
        match listen_once(scene, member_id, listen) {
            Ok(measured) => {
                scene.window.press("escape");
                return measured;
            }
            Err(reason) => {
                eprintln!("setup repeat: Listen {setup} of {LIMIT_SETUPS} was not valid: {reason}");
                assert!(
                    setup < LIMIT_SETUPS,
                    "setup failure: none of {LIMIT_SETUPS} Listens was valid, the last: {reason}"
                );
            }
        }
    }
}

/// One click on Listen of [`listen_in_the_settings`]. `Err` when the event stream of the
/// administrator skipped steps during the observation, so that a play of the person could
/// be missing from the record.
fn listen_once(
    scene: &mut Scene,
    member_id: AccountId,
    listen: &'static str,
) -> Result<(f32, Vec<f32>), String> {
    let listed = ListedPlays::record(&scene.caller, &scene.target, member_id);
    let window = &mut scene.window;
    assert!(heard(&window.sound, LISTENED_HZ) < ABSENT_DBFS);
    scene.caller.sound.record_played();
    let observed = std::time::Instant::now();
    window.until("the other person played half a second since then", |_| {
        !scene
            .caller
            .sound
            .played(Duration::from_millis(500))
            .0
            .is_empty()
    });
    let before = heard(&scene.caller.sound, WINDOW_TONE_HZ);
    assert!(
        before >= HEARD_DBFS,
        "the other person hears the microphone at {before:.1} dBFS just before Listen"
    );
    window.click(listen);
    let clicked = std::time::Instant::now();
    window.until("the own playout plays the sound", |window| {
        heard(&window.sound, LISTENED_HZ) > -40.0
    });
    window.until("the own playout played the whole sound", |window| {
        clicked.elapsed() >= Duration::from_millis(u64::from(LISTENED_MS))
            && heard(&window.sound, LISTENED_HZ) < ABSENT_DBFS
    });
    let ended = std::time::Instant::now();
    window.until("the margin after the sound passed", |_| {
        ended.elapsed() >= LISTEN_MARGIN
    });
    let passed = observed.elapsed();
    let leaked = slice_levels(&scene.caller.sound, passed, LISTENED_HZ);
    let loudest = leaked.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        loudest < ABSENT_DBFS,
        "the other person hears the listened sound at {loudest:.1} dBFS in its loudest slice \
         of {SLICE:?} since before the click: {leaked:?}"
    );
    let plays = listed.plays();
    assert!(
        plays.is_empty(),
        "the server lists plays of the person during Listen: {plays:?}"
    );
    let skipped = listed.gaps();
    if skipped > 0 {
        return Err(format!(
            "the event stream of the administrator skipped steps {skipped} times during Listen"
        ));
    }
    Ok((
        before,
        slice_levels(&scene.caller.sound, passed, WINDOW_TONE_HZ),
    ))
}

/// Step 7b, test 6: Listen in the settings during a call plays the sound in the playout of
/// the call of this device, and sends nothing: the other person hears nothing of it, and
/// the server lists no sound of the person. The other person hears the microphone during
/// Listen as before it. The processing of a voice is off, so that the level of the steady
/// tone of the microphone does not change by itself.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn listen_during_a_call_reaches_the_own_playout_and_nothing_reaches_the_call(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    super::turn_processing_off(&mut scene.window);
    let (before, levels) = listen_in_the_settings(&mut scene);
    let quietest = levels.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(
        quietest >= before - LISTEN_ALLOWED_DROP_DB,
        "the other person heard the microphone at {before:.1} dBFS before Listen, and at \
         {quietest:.1} dBFS in its quietest slice of {SLICE:?} since the click: {levels:?}"
    );
    scene.leave();
}

/// Step 7b, test 6 with the default processing of a voice, whose echo canceller has the
/// playout with the listened sound as its reference: the other person hears nothing of the
/// sound, the server lists no sound of the person, and the other person hears the
/// microphone in each slice. The processing changes the level of the steady tone by itself
/// (it settles at about -13 dBFS), so the level is compared with the level of a tone that
/// arrives, not with the level before Listen.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn listen_during_a_call_with_the_default_processing_keeps_the_microphone_in_the_call(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx, true);
    let (_, levels) = listen_in_the_settings(&mut scene);
    let quietest = levels.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(
        quietest >= HEARD_DBFS,
        "the other person heard the microphone at {quietest:.1} dBFS in its quietest slice \
         of {SLICE:?} since the click: {levels:?}"
    );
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

/// Step 7a fix 8: a sound that the server removed before the window heard of it is refused
/// with its own reason.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_play_of_a_removed_sound_states_that_the_sound_is_gone(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let gong = add_server_sound(&scene.world, &scene.admin, "Gong", None, 600);
    open_panel(&mut scene.window);
    scene.window.until("the sound is listed", |window| {
        window.shows(server_key(&gong))
    });
    let cache = SoundCache::new(data_dir(&mut scene.window));
    let server_id = scene.admin.handle.id();
    scene.window.until("the file is in the cache", |_| {
        cache.samples(server_id, &gong).unwrap().is_some()
    });
    scene.proxy().hold_events();
    scene
        .world
        .run(scene.admin.handle.api().remove_server_sound(gong.id))
        .unwrap();
    scene.window.click(server_key(&gong));
    scene.window.until("the refusal is stated", |window| {
        window.shows("soundboard-refused")
    });
    assert!(draws(
        &mut scene.window,
        "This sound is not on the server any more."
    ));
    scene.proxy().release();
    scene.window.press("escape");
    scene.leave();
}

/// Step 7a fix 8: a play that the server refuses because a moderator blocked the microphone
/// before the window heard of it is refused with the reason of the block.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_play_refused_for_a_blocked_microphone_states_the_block(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    let member_id = own_account(&mut scene.window);
    let bell = add_user_sound(&mut scene.window, "Bell", None, 600);
    open_panel(&mut scene.window);
    scene.window.until("the sound is listed", |window| {
        window.shows(user_key(&bell))
    });
    scene.window.settle();
    scene.proxy().hold_events();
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
    scene.window.press_as_drawn(user_key(&bell));
    scene.window.until("the refusal is stated", |window| {
        window.shows("soundboard-refused")
    });
    assert!(draws(
        &mut scene.window,
        junto_client::text::soundboard::BLOCKED
    ));
    scene.proxy().release();
    scene.window.press("escape");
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
    assert!(greyed(window));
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
    assert!(greyed(&mut detached));
    detached.press_as_drawn("own-soundboard");
    detached.pass(Duration::from_millis(300));
    assert!(!detached.shows("soundboard-panel"));
    assert!(greyed(&mut detached));
    drop(detached);
    window.click("return-call");
    window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), 0);
    assert_eq!(file_requests(scene.proxy()), 0);
    scene.leave();
}

/// Step 7a fix 13: an open panel is put away when "use soundboard" is taken, in the main
/// window and in the call window.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn a_revoked_use_soundboard_puts_the_open_panel_away_in_both_windows(cx: &mut TestAppContext) {
    let mut scene = proxied_scene(cx, &[ServerPermission::UseSoundboard]);
    open_panel(&mut scene.window);
    scene.revoke(ServerPermission::UseSoundboard);
    scene.window.until("the panel is put away", |window| {
        !window.shows("soundboard-panel") && greyed(window)
    });
    let lists = list_requests(scene.proxy());
    let files = file_requests(scene.proxy());
    scene.window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), lists);

    scene.grant(ServerPermission::UseSoundboard);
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
    drop(detached);
    scene.revoke(ServerPermission::UseSoundboard);
    let mut detached = scene.window.call_window();
    detached.until("the panel of the call window is put away", |window| {
        !window.shows("soundboard-panel") && greyed(window)
    });
    drop(detached);
    let lists = list_requests(scene.proxy());
    scene.window.pass(Duration::from_secs(1));
    assert_eq!(list_requests(scene.proxy()), lists);
    assert_eq!(file_requests(scene.proxy()), files);
    scene.window.click("return-call");
    scene.leave();
}

/// The pitch of a sound whose play the other person hears.
const PLAYED_HZ: f32 = 1_500.0;

/// Step 7a fix 14: Stop ends the sound that the other person hears long before its natural
/// end.
#[gpui::test]
#[ignore = "needs PostgreSQL and LiveKit"]
fn stop_ends_the_sound_that_the_others_hear_before_its_end(cx: &mut TestAppContext) {
    let mut scene = scene(cx, true);
    let long = UserSoundboard::new(data_dir(&mut scene.window))
        .add(&pitched(8_000, PLAYED_HZ), "Long", None)
        .unwrap();
    open_panel(&mut scene.window);
    scene.window.until("the sound is listed", |window| {
        window.shows(user_key(&long))
    });
    let started = std::time::Instant::now();
    click_without_waiting(&mut scene.window, user_key(&long));
    let caller_sound = &scene.caller.sound;
    scene.window.until("the other person hears the sound", |_| {
        heard(caller_sound, PLAYED_HZ) > HEARD_DBFS
    });
    click_without_waiting(&mut scene.window, "soundboard-stop");
    scene
        .window
        .until("the other person hears the sound no more", |_| {
            heard(caller_sound, PLAYED_HZ) < ABSENT_DBFS
        });
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "the sound ended at {:?}, not by the stop",
        started.elapsed()
    );
    scene.window.press("escape");
    scene.leave();
}
