//! The soundboard of a call whose state the test gives to the window without a media
//! server (ADR 0524): it can be used while the call is admitted and connected, also muted and
//! without an open microphone, every other state disables it with its reason, and a press
//! in a call that the server does not list plays nothing.

use std::time::{Duration, Instant};

use gpui::TestAppContext;
use junto_client::state::soundboard::{BoardCommand, OwnPlay, SoundKey, SoundboardTick};
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use junto_client_core::protocol::soundboard::encode;
use junto_client_core::protocol::structure::{RuleSubject, SetChannelOverride};
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use junto_media::calls::{ActiveCall, CallsView, Phase};
use junto_media::engine::{Levels, MicrophoneState, PersonLevel};

use crate::harness::{Admin, Window, World, member, selector};
use crate::play_role::TestRole;

/// The drawn control with this name: its accessible label and whether it is disabled.
pub(crate) fn control(window: &mut Window, name: &str) -> Option<(String, bool)> {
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

/// The description that the drawn control `name` gives the accessibility interface: the
/// reason of a disabled button of a sound.
pub(crate) fn description(window: &mut Window, name: &str) -> Option<String> {
    let (label, _) = control(window, name)?;
    assert!(window.activate_accessibility());
    window.cx.update(|window, _| window.refresh());
    window.settle();
    let json = window
        .cx
        .update(|window, _| window.debug_a11y_tree_json())?;
    let tree: serde_json::Value = serde_json::from_str(&json).ok()?;
    tree["nodes"].as_object()?.values().find_map(|node| {
        (node["aria"]["label"].as_str() == Some(label.as_str()))
            .then(|| node["aria"]["description"].as_str().map(str::to_owned))
            .flatten()
    })
}

fn tone(millis: u32) -> Vec<u8> {
    let samples: Vec<i16> = (0..48 * millis)
        .map(|index| ((index % 48) as i16 - 24) * 200)
        .collect();
    encode(&samples)
}

/// Gives the member of the window "play sounds" by a role of the workspace.
fn players(world: &World, admin: &Admin, window: &mut Window) -> TestRole {
    let member_id = window.view().person.account_id.unwrap();
    let role = TestRole::new(world, admin, "Players", ServerPermission::UseSoundboard);
    world.run(role.set(admin, member_id, true)).unwrap();
    window.until("the member plays sounds", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state
                .server(admin.handle.id())
                .and_then(|server| server.live().view().model)
                .is_some_and(|model| {
                    model
                        .account
                        .server_permissions
                        .contains(&ServerPermission::UseSoundboard)
                })
        })
    });
    role
}

/// The world, the server and the data directory of the window live as long as `keep`.
struct Scene {
    keep: (World, crate::support::TestServer, tempfile::TempDir),
    admin: Admin,
    window: Window,
    call: ActiveCall,
    sound: UserSound,
    sounds: Vec<UserSound>,
    /// The proxy in front of the server, in a scene without "play sounds" or one that asks
    /// for it.
    proxy: Option<crate::support::FaultProxy>,
}

fn scene(cx: &mut TestAppContext) -> Scene {
    scene_with(cx, 1)
}

/// A scene whose person has `count` sounds.
fn scene_with(cx: &mut TestAppContext, count: usize) -> Scene {
    scene_of(cx, count, true)
}

/// A scene whose person has `count` sounds, and holds "play sounds" when `playing`.
fn scene_of(cx: &mut TestAppContext, count: usize, playing: bool) -> Scene {
    scene_through(cx, count, playing, !playing)
}

/// A scene whose person holds "play sounds" and reaches the server through a proxy.
fn proxied_scene(cx: &mut TestAppContext) -> Scene {
    scene_through(cx, 1, true, true)
}

fn scene_through(cx: &mut TestAppContext, count: usize, playing: bool, proxied: bool) -> Scene {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let proxy = proxied.then(|| world.run(crate::support::FaultProxy::start(&server)));
    let address = proxy
        .as_ref()
        .map_or_else(|| server.address(), |proxy| proxy.address());
    let (directory, mut window) = member(cx, &world, &address, &admin, "Reader");
    if playing {
        players(&world, &admin, &mut window);
    }
    crate::calls::voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let data_dir = window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone());
    let board = UserSoundboard::new(data_dir);
    let sounds: Vec<UserSound> = (1..=count)
        .map(|index| {
            board
                .add(&tone(2_000), &format!("Gong {index:02}"), Some("🔔"))
                .unwrap()
        })
        .collect();
    let sound = sounds[0].clone();
    let call = crate::calls::connected_call(&mut window, "Daily");
    Scene {
        keep: (world, server, directory),
        admin,
        window,
        call,
        sound,
        sounds,
        proxy,
    }
}

fn show(window: &mut Window, call: &ActiveCall) {
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView {
        call: Some(call.clone()),
        ..Default::default()
    });
    window.run_tasks();
}

fn sound_key(sound: &UserSound) -> &'static str {
    selector(format!("soundboard-sound:user:{}", sound.id))
}

/// The Soundboard button and the button of the sound are disabled with `reason`, and the open
/// panel states it.
#[track_caller]
fn refuses(window: &mut Window, sound: &UserSound, reason: &str) {
    window.until("the soundboard states the reason", |window| {
        control(window, "own-soundboard")
            .is_some_and(|(label, disabled)| disabled && label.contains(reason))
    });
    if !window.shows("soundboard-panel") {
        return;
    }
    let (_, disabled) = control(window, sound_key(sound)).unwrap();
    assert!(disabled, "the button of the sound is enabled: {reason}");
    assert!(
        crate::admin_pages::drawn_text(window)
            .iter()
            .any(|painted| painted.text == reason),
        "the panel does not state: {reason}"
    );
}

#[track_caller]
fn usable(window: &mut Window, sound: &UserSound) {
    window.until("the soundboard can be used", |window| {
        control(window, "own-soundboard").is_some_and(|(_, disabled)| !disabled)
    });
    if window.shows("soundboard-panel") {
        let (_, disabled) = control(window, sound_key(sound)).unwrap();
        assert!(!disabled);
        assert!(!window.shows("soundboard-reason"));
    }
}

/// A call that the media server has not connected yet, or that the server has not admitted
/// yet, disables the soundboard with its reason, also in the open panel; the admitted call
/// enables it.
#[gpui::test]
fn the_soundboard_waits_until_the_call_is_admitted(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let joining = "You are still joining the call. A sound can be played once you have joined.";
    show(&mut window, &call);
    usable(&mut window, &sound);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    usable(&mut window, &sound);

    for phase in [Phase::Connecting, Phase::Entering] {
        let waiting = ActiveCall {
            phase,
            microphone: MicrophoneState::Closed,
            ..call.clone()
        };
        show(&mut window, &waiting);
        refuses(&mut window, &sound, joining);
    }
    show(&mut window, &call);
    usable(&mut window, &sound);
}

/// A muted person, and a person whose microphone is not open, may play: the soundboard of an
/// admitted, connected call is usable in each of these states, also in the open panel.
#[gpui::test]
fn a_muted_person_and_one_without_an_open_microphone_may_use_the_soundboard(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView {
        call: Some(call.clone()),
        muted: true,
        ..Default::default()
    });
    window.run_tasks();
    window.until("the window knows the mute", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().muted)
    });
    usable(&mut window, &sound);
    for microphone in [
        MicrophoneState::Asking,
        MicrophoneState::NoPermission,
        MicrophoneState::Closed,
    ] {
        let closed = ActiveCall {
            microphone: microphone.clone(),
            ..call.clone()
        };
        show(&mut window, &closed);
        window.until("the window knows the microphone", |window| {
            window
                .state
                .read_with(&window.cx, |state, _| state.calls().view().call)
                .is_some_and(|shown| shown.microphone == microphone)
        });
        usable(&mut window, &sound);
    }
}

/// A press on a sound of a connected call that the server does not list sends no play,
/// plays nothing and moves no control.
#[gpui::test]
fn a_press_in_a_call_that_the_server_does_not_list_plays_nothing(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    let placed = |window: &mut Window| {
        [
            sound_key(&sound),
            "own-soundboard",
            "own-microphone",
            "own-leave",
        ]
        .map(|name| bounds(window, name))
    };
    let before = placed(&mut window);
    window.click(sound_key(&sound));
    window.pass(Duration::from_millis(300));
    assert_eq!(placed(&mut window), before);
    assert!(!window.shows("soundboard-refused"));
    assert!(
        !commands(&mut window)
            .iter()
            .any(|command| matches!(command, BoardCommand::Play(_)))
    );
    assert!(window.shows(sound_key(&sound)));
    assert!(!window.shows("soundboard-stop"));
    let play = window
        .state
        .read_with(&window.cx, |state, _| state.known_soundboard().play.clone());
    assert_eq!(play, None);
}

/// A call whose media connection is interrupted disables the soundboard with the reason of
/// the reconnect until the call is connected again.
#[gpui::test]
fn the_soundboard_is_disabled_while_the_call_reconnects(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    usable(&mut window, &sound);
    let interrupted = ActiveCall {
        phase: Phase::Reconnecting,
        interrupted_at: Some(time::OffsetDateTime::now_utc()),
        microphone: MicrophoneState::Closed,
        ..call.clone()
    };
    show(&mut window, &interrupted);
    refuses(
        &mut window,
        &sound,
        "Your microphone is paused until the call reconnects.",
    );
    show(&mut window, &call);
    usable(&mut window, &sound);
}

const NOT_GRANTED: &str =
    "The call is not ready for your sounds yet. The soundboard turns on by itself.";

/// The call of `call` in which the media server does not allow the soundboard track yet.
fn not_granted(call: &ActiveCall) -> ActiveCall {
    ActiveCall {
        withheld: junto_media::calls::Withheld {
            soundboard: true,
            ..call.withheld
        },
        ..call.clone()
    }
}

/// Until the media server allows the soundboard track, the soundboard is disabled with its
/// own reason: a click on the button opens no panel and sends the engine nothing. Once it is
/// allowed, the first opening of the panel prepares the own track, before any press. A grant
/// taken back while the panel is open disables the sounds with the reason, and a press then
/// plays nothing, until the next grant.
#[gpui::test]
fn the_soundboard_waits_until_the_media_server_allows_its_track(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let waiting = not_granted(&call);
    show(&mut window, &waiting);
    refuses(&mut window, &sound, NOT_GRANTED);
    window.click("own-soundboard");
    window.pass(Duration::from_millis(300));
    assert!(!window.shows("soundboard-panel"));
    let sent = commands(&mut window);
    assert!(sent.is_empty(), "{sent:?}");

    show(&mut window, &call);
    usable(&mut window, &sound);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    let sent = commands(&mut window);
    let prepares = sent
        .iter()
        .filter(|command| **command == BoardCommand::Prepare)
        .count();
    assert_eq!(prepares, 1, "{sent:?}");
    assert!(
        !sent
            .iter()
            .any(|command| matches!(command, BoardCommand::Play(_))),
        "{sent:?}"
    );

    show(&mut window, &waiting);
    refuses(&mut window, &sound, NOT_GRANTED);
    window.click(sound_key(&sound));
    window.pass(Duration::from_millis(300));
    assert!(
        !commands(&mut window)
            .iter()
            .any(|command| matches!(command, BoardCommand::Play(_)))
    );
    let play = window
        .state
        .read_with(&window.cx, |state, _| state.known_soundboard().play.clone());
    assert_eq!(play, None);
    show(&mut window, &call);
    usable(&mut window, &sound);
}

/// A panel that opened while the media server did not allow the soundboard track, as the
/// close of the Quick Switcher opens it again, prepares nothing then, and prepares the own
/// track once when the soundboard can be used, also after the grant is taken and given again.
#[gpui::test]
fn a_panel_open_before_the_grant_prepares_once_when_it_comes(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let prepares = |window: &mut Window| {
        commands(window)
            .iter()
            .filter(|command| **command == BoardCommand::Prepare)
            .count()
    };
    let waiting = not_granted(&call);
    show(&mut window, &waiting);
    refuses(&mut window, &sound, NOT_GRANTED);
    window
        .state
        .update(&mut window.cx, |state, cx| state.open_soundboard(cx));
    window.pass(Duration::from_millis(300));
    assert_eq!(prepares(&mut window), 0);
    show(&mut window, &call);
    usable(&mut window, &sound);
    window.until("the open panel prepares the own track", |window| {
        prepares(window) == 1
    });
    show(&mut window, &waiting);
    refuses(&mut window, &sound, NOT_GRANTED);
    show(&mut window, &call);
    usable(&mut window, &sound);
    window.pass(Duration::from_millis(300));
    assert_eq!(prepares(&mut window), 1);
    let sent = commands(&mut window);
    assert!(
        !sent
            .iter()
            .any(|command| matches!(command, BoardCommand::Play(_))),
        "{sent:?}"
    );
}

fn bounds(window: &mut Window, name: &'static str) -> gpui::Bounds<gpui::Pixels> {
    window.settle();
    window
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"))
}

/// In the call window at its smallest size the panel and its list lie inside
/// the window, the last of a dozen sounds can be scrolled into view, and a reason line that
/// appears moves no control of the list.
#[gpui::test]
fn the_panel_fits_the_smallest_call_window_and_its_last_sound_can_be_reached(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sounds,
        keep: _keep,
        ..
    } = scene_with(cx, 12);
    show(&mut window, &call);
    window.click("detach-call");
    let mut detached = window.call_window();
    detached.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(480.0), gpui::px(320.0))));
    detached.settle();
    detached.click("own-soundboard");
    let first = sound_key(&sounds[0]);
    let last = sound_key(&sounds[11]);
    detached.until("the panel lists the sounds", |window| window.shows(first));
    let height = detached
        .cx
        .update(|window, _| window.viewport_size().height);
    let panel = bounds(&mut detached, "soundboard-panel");
    assert!(
        panel.top() >= gpui::px(0.0) && panel.bottom() <= height,
        "the panel {panel:?} is not inside the window of height {height:?}"
    );
    detached.wheel_to("soundboard-panel", last);
    let reached = bounds(&mut detached, last);
    assert!(
        reached.top() >= panel.top() && reached.bottom() <= panel.bottom().min(height),
        "the last sound {reached:?} is not inside the panel {panel:?}"
    );

    let placed: Vec<_> = [first, last]
        .into_iter()
        .map(|name| bounds(&mut detached, name))
        .collect();
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView {
        call: Some(ActiveCall {
            withheld: junto_media::calls::Withheld {
                microphone: true,
                ..call.withheld
            },
            ..call.clone()
        }),
        ..Default::default()
    });
    detached.until("the panel states the reason", |window| {
        window.shows("soundboard-reason")
    });
    let moved: Vec<_> = [first, last]
        .into_iter()
        .map(|name| bounds(&mut detached, name))
        .collect();
    assert_eq!(moved, placed, "the reason line moved the sounds");
    assert!(bounds(&mut detached, "soundboard-panel").top() >= gpui::px(0.0));
}

/// The bounds of the control that holds the focus.
fn focused(window: &mut Window) -> Option<gpui::Bounds<gpui::Pixels>> {
    window.settle();
    window.cx.debug_bounds("focus-report")
}

/// Tab through a list that scrolls shows each focused sound inside the
/// panel, and the focus stays inside the open panel.
#[gpui::test]
fn tab_shows_each_sound_of_a_long_list_and_stays_inside_the_panel(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sounds,
        keep: _keep,
        ..
    } = scene_with(cx, 12);
    show(&mut window, &call);
    window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(1024.0), gpui::px(520.0))));
    window.tab_to("own-soundboard");
    window.press("enter");
    let first = sound_key(&sounds[0]);
    window.until("the panel lists the sounds", |window| window.shows(first));
    let panel = bounds(&mut window, "soundboard-panel");
    for turn in 0..sounds.len() + 3 {
        window.press("tab");
        let control = focused(&mut window).unwrap_or_else(|| panic!("no focus at tab {turn}"));
        assert!(
            panel.contains(&control.center()),
            "tab {turn} moved the focus out of the panel {panel:?} to {control:?}"
        );
        let visible = bounds(&mut window, "soundboard-panel");
        assert!(
            control.top() >= visible.top() && control.bottom() <= visible.bottom(),
            "tab {turn}: the focused control {control:?} is not shown in {visible:?}"
        );
    }
    let last = bounds(&mut window, sound_key(&sounds[11]));
    window.press("escape");
    window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    assert!(last.size.height > gpui::px(0.0));
}

/// Without "play sounds" the Soundboard button is greyed, in the main window and in the
/// call window, with the reason in the words of the design, and it opens no panel (an
/// exception to ADR 0790).
#[gpui::test]
fn without_play_sounds_the_button_is_greyed_with_its_reason_in_both_windows(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        proxy,
        ..
    } = scene_of(cx, 1, false);
    let proxy = proxy.expect("the scene has a proxy");
    let reason = "You do not have the permission to play sounds in this call.";
    assert_eq!(junto_client::text::soundboard::NOT_ALLOWED, reason);
    show(&mut window, &call);
    window.until("the button is greyed with its reason", |window| {
        control(window, "own-soundboard")
            .is_some_and(|(label, disabled)| disabled && label.contains(reason))
    });
    window.press_as_drawn("own-soundboard");
    window.pass(std::time::Duration::from_millis(300));
    assert!(!window.shows("soundboard-panel"));
    window.click("detach-call");
    window.until("the call has its own window", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    let mut detached = window.call_window();
    detached.until("the button of the call window is greyed", |window| {
        control(window, "own-soundboard")
            .is_some_and(|(label, disabled)| disabled && label.contains(reason))
    });
    assert!(!detached.shows("soundboard-panel"));
    detached.press_as_drawn("own-soundboard");
    detached.pass(std::time::Duration::from_millis(300));
    assert!(!detached.shows("soundboard-panel"));
    drop(detached);
    window.click("return-call");
    window.pass(std::time::Duration::from_secs(1));
    assert!(!window.shows("soundboard-panel"));
    let lists = proxy.seen("/api/v1/server/sounds").len();
    let files = proxy
        .all()
        .iter()
        .filter(|seen| seen.path.starts_with("/api/v1/server/sounds/"))
        .count();
    assert_eq!((lists, files), (0, 0));
}

/// A sound that cannot be played is faded as a whole in the open panel, its emoji with it,
/// and is drawn plainly again once it can be played.
#[gpui::test]
fn a_sound_that_cannot_be_played_is_faded_in_the_panel(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let faded = selector(format!("{}:faded", sound_key(&sound)));
    show(&mut window, &call);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    usable(&mut window, &sound);
    assert!(!window.shows(faded));
    let interrupted = ActiveCall {
        phase: Phase::Reconnecting,
        interrupted_at: Some(time::OffsetDateTime::now_utc()),
        microphone: MicrophoneState::Closed,
        ..call.clone()
    };
    show(&mut window, &interrupted);
    window.until("the sound is faded", |window| window.shows(faded));
    let (_, disabled) = control(&mut window, sound_key(&sound)).unwrap();
    assert!(disabled);
    show(&mut window, &call);
    usable(&mut window, &sound);
    assert!(!window.shows(faded));
}

/// Which parts of the soundboard the window has made: the section of the settings, its slider
/// of the volume and the panel of the call.
fn made(window: &mut Window) -> [bool; 3] {
    let parts = window.in_shell(|shell, _, _| shell.soundboard_parts());
    [parts.section, parts.volume, parts.panel]
}

/// A whole call in which nobody opens the section "Soundboard" of the settings or the panel,
/// in the main window and in the call window, makes none of the parts of the soundboard.
#[gpui::test]
fn a_call_in_which_nobody_uses_the_soundboard_makes_none_of_its_parts(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    assert_eq!(
        made(&mut window),
        [false; 3],
        "the main window at its start"
    );
    show(&mut window, &call);
    window.click("detach-call");
    let mut detached = window.call_window();
    assert!(detached.shows("own-soundboard"));
    assert_eq!(
        made(&mut detached),
        [false; 3],
        "the call window at its start"
    );
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_levels_for_test(Levels {
        people: [(
            AccountId::generate(),
            PersonLevel {
                level: 1.0,
                speaking: true,
            },
        )]
        .into(),
        ..Default::default()
    });
    window.pass(Duration::from_millis(300));
    detached.settle();
    assert_eq!(
        made(&mut detached),
        [false; 3],
        "the call window in the call"
    );
    assert_eq!(made(&mut window), [false; 3], "the main window in the call");
    drop(detached);
    calls.show_view_for_test(CallsView::default());
    window.run_tasks();
    window.settle();
    assert_eq!(
        made(&mut window),
        [false; 3],
        "the main window after the call"
    );
}

/// How long a seeded play lasts: no pause of a loaded machine lets it end during a test, so
/// its drawn progress grows with the time that passed.
const PLAY: Duration = Duration::from_secs(120);

/// A play of `sound` of this device that started now, as the answer of the server gives it.
/// Returns when it started.
fn play_now(window: &mut Window, call: &ActiveCall, sound: &UserSound) -> Instant {
    let (identity, id) = (call.identity.clone(), sound.id);
    let started = Instant::now();
    window.state.update(&mut window.cx, |state, cx| {
        let mut known = state.known_soundboard().clone();
        known.play = Some(OwnPlay {
            key: SoundKey::User(id),
            play_id: SoundPlayId::generate(),
            identity,
            started,
            duration: PLAY,
            seen: false,
        });
        state.show_soundboard_fixture(known, cx);
    });
    started
}

/// The tick of the progress of a play, as the timer of the state gives it.
fn tick(window: &mut Window) {
    window
        .state
        .update(&mut window.cx, |_, cx| cx.emit(SoundboardTick));
}

/// The width of the progress of `sound` as the window drew it last, after its work and
/// without a frame of the display.
fn progress_width(window: &mut Window, sound: &UserSound) -> Option<gpui::Pixels> {
    window.park();
    window
        .cx
        .debug_bounds(selector(format!("soundboard-progress:user:{}", sound.id)))
        .map(|bounds| bounds.size.width)
}

/// The progress of the play that started at `started` in the open panel of `window` is
/// drawn again only at a tick of the state, and wider then. The clock of the test stays
/// still, so no timer of the application, such as the clock of the call, draws the window;
/// the wait lets real time pass until a drawing would be two pixels wider.
#[track_caller]
fn grows_at_a_tick(window: &mut Window, sound: &UserSound, started: Instant) {
    window.hold_clock();
    window.until("the progress is drawn", |window| {
        window.shows(sound_key(sound)) && progress_width(window, sound).is_some()
    });
    let early = progress_width(window, sound).unwrap();
    let drawn_by = started.elapsed();
    let width = window
        .cx
        .debug_bounds(sound_key(sound))
        .map(|bounds| f32::from(bounds.size.width))
        .unwrap();
    let wider = drawn_by + PLAY.mul_f32(2.0 / width);
    assert!(wider < PLAY / 2, "the play is not long enough");
    window.until("two pixels of the play passed", |_| {
        started.elapsed() >= wider
    });
    assert_eq!(
        progress_width(window, sound).unwrap(),
        early,
        "the progress is drawn again without a tick"
    );
    tick(window);
    let later = progress_width(window, sound).unwrap();
    assert!(later > early, "the progress {early:?} became {later:?}");
}

/// The progress of a play grows at each tick while the panel is open, also when the play
/// started before the panel was opened for the first time; a tick before any opening does
/// nothing.
#[gpui::test]
fn the_progress_of_a_play_grows_at_each_tick_of_the_open_panel(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    let started = play_now(&mut window, &call, &sound);
    tick(&mut window);
    window.settle();
    assert_eq!(made(&mut window), [false; 3], "a tick before any opening");
    assert!(!window.shows("soundboard-panel"));
    window.click("own-soundboard");
    grows_at_a_tick(&mut window, &sound, started);
    window.press("escape");
    window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    let started = play_now(&mut window, &call, &sound);
    grows_at_a_tick(&mut window, &sound, started);
}

/// In the call window, the progress of a play that started in the main window grows at each
/// tick of its open panel.
#[gpui::test]
fn the_progress_of_a_play_from_the_main_window_grows_in_the_call_window(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("detach-call");
    let mut detached = window.call_window();
    let started = play_now(&mut window, &call, &sound);
    detached.click("own-soundboard");
    grows_at_a_tick(&mut detached, &sound, started);
}

/// With the panel closed, a change of the size of the call window asks for no frame from the
/// Soundboard button, and the panel opened after it has its height for that size in its first
/// frame.
#[gpui::test]
fn a_resize_with_the_panel_closed_asks_for_no_frame_and_the_panel_opens_at_its_height(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sounds,
        keep: _keep,
        ..
    } = scene_with(cx, 12);
    show(&mut window, &call);
    window.click("detach-call");
    let mut detached = window.call_window();
    detached.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(1024.0), gpui::px(900.0))));
    detached.settle();
    detached.click("own-soundboard");
    let first = sound_key(&sounds[0]);
    detached.until("the panel lists the sounds", |window| window.shows(first));
    let tall = bounds(&mut detached, "soundboard-panel");
    assert!(tall.size.height > gpui::px(320.0), "{tall:?}");
    detached.press("escape");
    detached.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    detached.settle();
    detached.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(480.0), gpui::px(320.0))));
    detached.park();
    assert_eq!(
        detached.frame(),
        0,
        "the windows that asked for a frame after the resize"
    );
    detached.park();
    // The panel is drawn at the press, before any other work of the window.
    detached.press_as_drawn("own-soundboard");
    let height = detached
        .cx
        .update(|window, _| window.viewport_size().height);
    let panel = detached
        .cx
        .debug_bounds("soundboard-panel")
        .expect("the panel is drawn");
    assert!(
        panel.top() >= gpui::px(0.0) && panel.bottom() <= height,
        "the first frame of the panel {panel:?} is not inside the window of height {height:?}"
    );
}

fn commands(window: &mut Window) -> Vec<BoardCommand> {
    window
        .state
        .read_with(&window.cx, |state, _| state.soundboard_commands_for_test())
}

/// The panel opened in a call in which the person may play publishes the own track
/// once for that call; a new call publishes it again at its first opening.
#[gpui::test]
fn opening_the_panel_prepares_the_own_track_once_for_each_call(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let prepares = |window: &mut Window| {
        commands(window)
            .iter()
            .filter(|command| **command == BoardCommand::Prepare)
            .count()
    };
    show(&mut window, &call);
    usable(&mut window, &sound);
    assert_eq!(prepares(&mut window), 0);
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    assert_eq!(prepares(&mut window), 1);
    window.press("escape");
    window.until("the panel is closed", |window| {
        !window.shows("soundboard-panel")
    });
    window.click("own-soundboard");
    window.until("the panel is open again", |window| {
        window.shows("soundboard-panel")
    });
    assert_eq!(prepares(&mut window), 1);
    window.press("escape");
    let next = ActiveCall {
        identity: "seat-2".to_owned(),
        ..call.clone()
    };
    show(&mut window, &next);
    window.click("own-soundboard");
    window.until("the panel is open in the new call", |window| {
        window.shows("soundboard-panel")
    });
    assert_eq!(prepares(&mut window), 2);
}

/// A call in which the panel is never opened and nobody plays
/// sends no command to the soundboard of the engine, also with a stored Soundboard volume and
/// a stored muted person.
#[gpui::test]
fn a_call_whose_panel_is_never_opened_sends_no_soundboard_command(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let server_id = call.target.server_id;
    window.state.update(&mut window.cx, |state, cx| {
        state.set_soundboard_volume(40, false, cx);
        state.set_person_sounds_muted(server_id, AccountId::generate(), true, cx);
    });
    show(&mut window, &call);
    usable(&mut window, &sound);
    window.pass(Duration::from_millis(500));
    window.state.update(&mut window.cx, |state, cx| {
        state.set_soundboard_volume(70, false, cx);
        state.set_person_sounds_muted(server_id, AccountId::generate(), true, cx);
    });
    window.pass(Duration::from_millis(300));
    let sent = commands(&mut window);
    assert!(sent.is_empty(), "{sent:?}");
}

/// The engine of a call takes the stored Soundboard volume
/// right before the first command of the soundboard in that call, and each later change of
/// the slider.
#[gpui::test]
fn the_soundboard_volume_reaches_the_engine_before_the_first_command_and_at_each_change(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    window.state.update(&mut window.cx, |state, cx| {
        state.set_soundboard_volume(40, false, cx);
    });
    show(&mut window, &call);
    usable(&mut window, &sound);
    assert!(commands(&mut window).is_empty());
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    assert_eq!(
        commands(&mut window),
        vec![BoardCommand::Volume(0.4), BoardCommand::Prepare]
    );
    window.state.update(&mut window.cx, |state, cx| {
        state.set_soundboard_volume(70, false, cx);
    });
    assert_eq!(
        commands(&mut window),
        vec![
            BoardCommand::Volume(0.4),
            BoardCommand::Prepare,
            BoardCommand::Volume(0.7)
        ]
    );
}

/// The people whose sounds the person muted on the server of a
/// call reach the engine after the Soundboard volume, right before the first command of the
/// soundboard in that call; a later change reaches it at once.
#[gpui::test]
fn the_stored_muted_people_reach_the_engine_before_the_first_command_of_a_call(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let server_id = call.target.server_id;
    let (muted, other, later) = (
        AccountId::generate(),
        AccountId::generate(),
        AccountId::generate(),
    );
    window.state.update(&mut window.cx, |state, cx| {
        state.set_person_sounds_muted(server_id, muted, true, cx);
        state.set_person_sounds_muted(server_id, other, true, cx);
        state.set_person_sounds_muted(server_id, other, false, cx);
    });
    show(&mut window, &call);
    usable(&mut window, &sound);
    assert!(commands(&mut window).is_empty());
    window.click("own-soundboard");
    window.until("the panel lists the sound", |window| {
        window.shows(sound_key(&sound))
    });
    window.state.update(&mut window.cx, |state, cx| {
        state.set_person_sounds_muted(server_id, later, true, cx);
    });
    assert_eq!(
        commands(&mut window),
        [
            BoardCommand::Volume(1.0),
            BoardCommand::MutePerson(server_id, muted, true),
            BoardCommand::Prepare,
            BoardCommand::MutePerson(server_id, later, true),
        ]
    );
    let data_dir = window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone());
    window.until("the muted people are stored", |_| {
        junto_client_core::soundboard_settings::SoundboardSettingsStore::new(data_dir.clone())
            .load()
            .is_ok_and(|stored| {
                stored.sounds_muted(server_id, muted)
                    && stored.sounds_muted(server_id, later)
                    && !stored.sounds_muted(server_id, other)
            })
    });
}

/// In a call Listen of the settings plays the sound of the person through the call,
/// and leaving the call disables it again.
#[gpui::test]
fn in_a_call_listen_plays_the_sound_through_the_call(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let listen = crate::harness::selector(format!("soundboard-listen:{}", sound.id));
    window.until("the sound is listed", |window| window.shows(listen));
    window.click(listen);
    window.until("the sound plays through the call", |window| {
        commands(window)
            .iter()
            .any(|command| matches!(command, BoardCommand::Listen(samples) if samples.len() == 48 * 2_000))
    });
    assert!(
        window
            .state
            .read_with(&window.cx, |state, _| state.may_listen())
    );
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView::default());
    window.run_tasks();
    assert!(
        !window
            .state
            .read_with(&window.cx, |state, _| state.may_listen())
    );
}

/// The Listen button of a sound of the person, in the open section "Soundboard" of the
/// settings.
fn open_listen(window: &mut Window, sound: &UserSound) -> &'static str {
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
    let listen = selector(format!("soundboard-listen:{}", sound.id));
    window.until("the sound is listed", |window| window.shows(listen));
    listen
}

/// The lengths of the samples that Listen sent to the engine, in their order.
fn listened(window: &mut Window) -> Vec<usize> {
    commands(window)
        .into_iter()
        .filter_map(|command| match command {
            BoardCommand::Listen(samples) => Some(samples.len()),
            _ => None,
        })
        .collect()
}

/// Waits until the window has dropped this many results of Listen reads at its last guard.
fn dropped(window: &mut Window, count: usize) {
    window.until("the window dropped the read", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.listen_reads_dropped_for_test())
            == count
    });
}

/// Holds the result of the next read of Listen until the returned sender is used.
fn hold_listen(window: &mut Window) -> futures_channel::oneshot::Sender<()> {
    window.state.update(&mut window.cx, |state, _| {
        state.hold_next_listen_read_for_test()
    })
}

/// The read of a Listen ends after the
/// person moved to another call, and the read of an unreadable file ends after the person left
/// the call. The window drops each result at its last guard: neither plays in the next call
/// nor states a refusal there.
#[gpui::test]
fn a_listen_read_that_ends_in_another_call_or_after_the_call_does_nothing(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sounds,
        keep: _keep,
        ..
    } = scene_with(cx, 2);
    show(&mut window, &call);
    let listen = open_listen(&mut window, &sounds[0]);
    let hold = hold_listen(&mut window);
    window.click(listen);
    let next = ActiveCall {
        identity: "seat-2".to_owned(),
        ..call.clone()
    };
    show(&mut window, &next);
    window.until("the window is in the next call", |window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .is_some_and(|shown| shown.identity == "seat-2")
    });
    let _ = hold.send(());
    dropped(&mut window, 1);
    assert_eq!(listened(&mut window), Vec::<usize>::new());

    let data_dir = window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone());
    std::fs::remove_file(
        data_dir
            .root()
            .join("soundboard")
            .join(format!("{}.wav", sounds[1].id)),
    )
    .unwrap();
    let broken = selector(format!("soundboard-listen:{}", sounds[1].id));
    let hold = hold_listen(&mut window);
    window.click(broken);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView::default());
    window.run_tasks();
    let _ = hold.send(());
    dropped(&mut window, 2);
    let refused = window.state.read_with(&window.cx, |state, _| {
        state.known_soundboard().board.refused.clone()
    });
    assert_eq!(refused, None);
    assert_eq!(listened(&mut window), Vec::<usize>::new());
}

/// Two Listen presses whose reads end in
/// the other order: only the newest press plays, and the window drops the older read at its
/// last guard.
#[gpui::test]
fn of_two_listen_reads_that_end_out_of_order_only_the_newest_plays(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let data_dir = window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone());
    let short = UserSoundboard::new(data_dir)
        .add(&tone(500), "Click", None)
        .unwrap();
    show(&mut window, &call);
    let first = open_listen(&mut window, &sound);
    let second = selector(format!("soundboard-listen:{}", short.id));
    window.until("both sounds are listed", |window| window.shows(second));
    let older = hold_listen(&mut window);
    window.click(first);
    let newer = hold_listen(&mut window);
    window.click(second);
    let _ = newer.send(());
    window.until("the newest press plays", |window| {
        listened(window) == [48 * 500]
    });
    let _ = older.send(());
    dropped(&mut window, 1);
    assert_eq!(listened(&mut window), [48 * 500]);
}

/// On a server without a soundboard, Listen still plays through
/// the call, and the stored Soundboard volume reaches the engine before it; the muted people
/// of the server do not.
#[gpui::test]
fn on_a_server_without_a_soundboard_the_volume_reaches_the_engine_before_listen(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        sound,
        keep: _keep,
        ..
    } = scene(cx);
    let server_id = call.target.server_id;
    window.state.update(&mut window.cx, |state, cx| {
        state.forget_soundboard_support_for_test(server_id, cx);
        state.set_soundboard_volume(40, false, cx);
        state.set_person_sounds_muted(server_id, AccountId::generate(), true, cx);
    });
    show(&mut window, &call);
    let listen = open_listen(&mut window, &sound);
    window.click(listen);
    window.until("the sound plays through the call", |window| {
        !listened(window).is_empty()
    });
    let sent = commands(&mut window);
    assert_eq!(sent.first(), Some(&BoardCommand::Volume(0.4)), "{sent:?}");
    assert!(
        matches!(&sent[1..], [BoardCommand::Listen(samples)] if samples.len() == 48 * 2_000),
        "{sent:?}"
    );
}

/// The fetches of the server sounds that the window started.
fn fetches(window: &mut Window) -> u64 {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_fetches_started_for_test()
    })
}

/// A notice of a changed list of sounds of the server of the call, as the event stream gives
/// it.
fn sound_notice(window: &mut Window, call: &ActiveCall) {
    let server_id = call.target.server_id;
    window.state.update(&mut window.cx, |state, cx| {
        state.soundboard_notice_for_test(
            server_id,
            junto_client_core::protocol::events::Event::ServerSoundRemoved {
                sound_id: junto_client_core::protocol::ids::SoundId::generate(),
            },
            cx,
        );
    });
    window.pass(Duration::from_millis(300));
}

/// Opens the panel and waits until it read the list of the server.
fn open_and_read(window: &mut Window, call: &ActiveCall) {
    let server_id = call.target.server_id;
    window.click("own-soundboard");
    window.until("the panel read the list of the server", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state.soundboard_fetch_ends_for_test(server_id).read == 1
        })
    });
}

/// Another layer replaces the open panel. A later notice of the
/// sounds of the server reads no list.
#[gpui::test]
fn a_layer_that_replaces_the_panel_puts_it_away(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    open_and_read(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
    window.in_shell(|shell, window, cx| {
        shell.open(junto_client::shell::Open::Settings, window, cx);
    });
    window.until("the settings replace the panel", |window| {
        !window.shows("soundboard-panel") && window.shows("settings-dialog")
    });
    sound_notice(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
}

/// The call window is closed by the system with the panel open in
/// it. A later notice of the sounds of the server reads no list.
#[gpui::test]
fn closing_the_call_window_with_the_panel_open_puts_it_away(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.click("detach-call");
    let mut detached = window.call_window();
    open_and_read(&mut detached, &call);
    assert_eq!(fetches(&mut window), 1);
    assert!(detached.simulate(|cx| cx.simulate_close()));
    drop(detached);
    window.until("the call window is closed", |window| {
        !window
            .state
            .read_with(&window.cx, |state, _| state.is_call_detached())
    });
    sound_notice(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
}

/// The default keys of the Quick Switcher.
const SWITCHER_KEYS: &str = "secondary-k";

/// The Quick Switcher opened by its keys over the open panel puts
/// the panel away: a notice of the sounds of the server reads no list. Closing the switcher
/// returns to the panel, which reads the list again as when it opens.
#[gpui::test]
fn the_quick_switcher_over_the_panel_puts_it_away_and_its_close_opens_it_again(
    cx: &mut TestAppContext,
) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    open_and_read(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
    window.press(SWITCHER_KEYS);
    window.until("the switcher replaces the panel", |window| {
        !window.shows("soundboard-panel") && window.shows("switcher-results")
    });
    sound_notice(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
    let before = reads(&mut window);
    window.press("escape");
    window.until("the panel is shown again", |window| {
        window.shows("soundboard-panel") && !window.shows("switcher-results")
    });
    let server_id = call.target.server_id;
    window.until("the panel read the list again", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state.soundboard_fetch_ends_for_test(server_id).read == 2
        })
    });
    window.pass(Duration::from_millis(300));
    assert_eq!(
        reads(&mut window),
        (before.0 + 1, before.1 + 1),
        "one read of each list"
    );
    assert_eq!(fetches(&mut window), 2);
    sound_notice(&mut window, &call);
    assert_eq!(fetches(&mut window), 3);
}

/// The reads that the window started: of the sounds of the server and of the sounds of the
/// person.
fn reads(window: &mut Window) -> (u64, u64) {
    window.state.read_with(&window.cx, |state, _| {
        (
            state.soundboard_fetches_started_for_test(),
            state.user_sound_reads_for_test(),
        )
    })
}

/// Opens the panel, reads it, and opens the Quick Switcher over it. Returns the reads that
/// the window started until then.
fn switcher_over_the_panel(window: &mut Window, call: &ActiveCall) -> (u64, u64) {
    show(window, call);
    open_and_read(window, call);
    window.press(SWITCHER_KEYS);
    window.until("the switcher replaces the panel", |window| {
        !window.shows("soundboard-panel") && window.shows("switcher-results")
    });
    reads(window)
}

/// The panel stays away and the window starts no read.
#[track_caller]
fn nothing_read(window: &mut Window, before: (u64, u64)) {
    window.pass(Duration::from_millis(300));
    assert!(!window.shows("soundboard-panel"), "the panel is shown");
    assert!(
        !window.shows("switcher-results"),
        "the switcher is still shown"
    );
    assert_eq!(reads(window), before, "a read of the panel was started");
}

/// A place chosen in the Quick Switcher over the panel leaves it
/// closed: no read of the sounds of the person and no fetch of the sounds of the server.
#[gpui::test]
fn a_place_chosen_in_the_switcher_over_the_panel_starts_no_read(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    let before = switcher_over_the_panel(&mut window, &call);
    window.simulate(|cx| cx.simulate_input("Daily"));
    window.until("the switcher offers the channel", |window| {
        window.shows("switcher-row:0")
    });
    window.press("enter");
    nothing_read(&mut window, before);
}

/// Another layer that replaces the Quick Switcher over the panel
/// starts no read of the panel.
#[gpui::test]
fn a_layer_that_replaces_the_switcher_over_the_panel_starts_no_read(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    let before = switcher_over_the_panel(&mut window, &call);
    window.in_shell(|shell, window, cx| {
        shell.open(junto_client::shell::Open::Settings, window, cx);
    });
    window.until("the settings replace the switcher", |window| {
        window.shows("settings-dialog")
    });
    nothing_read(&mut window, before);
}

/// The call of the window changes while the Quick Switcher is over
/// the panel. Escape shows no panel and starts no read.
#[gpui::test]
fn escape_after_the_call_changed_under_the_switcher_shows_no_panel(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    switcher_over_the_panel(&mut window, &call);
    let other = ActiveCall {
        identity: format!("{}-again", call.identity),
        ..call.clone()
    };
    show(&mut window, &other);
    window.pass(Duration::from_millis(300));
    let before = reads(&mut window);
    window.press("escape");
    nothing_read(&mut window, before);
}

/// The administration, opened by the event of the state that a
/// notification of the system sends, replaces the open panel and puts it away: a notice of the
/// sounds of the server reads no list.
#[gpui::test]
fn the_administration_that_replaces_the_panel_puts_it_away(cx: &mut TestAppContext) {
    use junto_client::state::admin::{AdminOpen, AdminPage};
    let Scene {
        mut window,
        call,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    open_and_read(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
    let server_id = call.target.server_id;
    window.state.update(&mut window.cx, |_, cx| {
        cx.emit(junto_client::state::OpenAdmin(AdminOpen::Server {
            server_id,
            page: AdminPage::Server,
        }));
    });
    window.until("the administration replaces the panel", |window| {
        !window.shows("soundboard-panel") && window.shows("admin")
    });
    sound_notice(&mut window, &call);
    assert_eq!(fetches(&mut window), 1);
}

/// The requests of the window for the list of the sounds of the server.
const LIST_PATH: &str = "/api/v1/server/sounds";

/// The panel is put away while its read of the list of the server
/// waits for its answer. The read asks for no file after that, and a later notice of the
/// sounds of the server reads no list.
#[gpui::test]
fn a_read_that_waits_when_the_panel_is_put_away_asks_for_nothing_more(cx: &mut TestAppContext) {
    let Scene {
        mut window,
        call,
        admin,
        keep,
        proxy,
        ..
    } = proxied_scene(cx);
    let proxy = proxy.expect("the scene has a proxy");
    let server_id = call.target.server_id;
    keep.0
        .run(
            admin
                .handle
                .api()
                .add_server_sound(tone(500), "Chime", None),
        )
        .unwrap();
    window.until("the window handled the added sound", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state.soundboard_notices_for_test(server_id).sounds >= 1
        })
    });
    show(&mut window, &call);
    proxy.hold_request("GET", LIST_PATH);
    window.click("own-soundboard");
    window.until("the read of the list waits", |_| {
        proxy.seen(LIST_PATH).len() == 1
    });
    window.press("escape");
    window.until("the panel is put away", |window| {
        !window.shows("soundboard-panel")
    });
    proxy.release();
    window.pass(Duration::from_secs(1));
    sound_notice(&mut window, &call);
    let files = proxy
        .all()
        .iter()
        .filter(|seen| {
            let path = seen.path.split('?').next().unwrap_or_default();
            path.starts_with(LIST_PATH) && path.ends_with("/file")
        })
        .count();
    assert_eq!((proxy.seen(LIST_PATH).len(), files), (1, 0));
    assert_eq!(fetches(&mut window), 1);
}

/// The own controls that stay in view on a narrow stage, with the soundboard button and "⋮".
const NARROW_ROW: [&str; 7] = [
    "own-microphone",
    "own-sound",
    "own-camera",
    "own-share",
    "own-soundboard",
    "own-more",
    "own-leave",
];

/// The row of own controls with the soundboard button is narrow, and each of its controls
/// lies inside the window.
#[track_caller]
fn the_narrow_row_fits(window: &mut Window, place: &str) {
    window.settle();
    window.settle();
    let width = window.cx.update(|window, _| window.viewport_size().width);
    for control in NARROW_ROW {
        let placed = bounds(window, control);
        assert!(
            placed.left() >= gpui::px(0.0) && placed.right() <= width,
            "{place}: {control} at {placed:?} lies past an edge of the window of width {width:?}"
        );
    }
    for control in ["own-view", "own-devices"] {
        assert!(
            !window.shows(control),
            "{place}: {control} in the narrow row"
        );
    }
}

/// With the soundboard button in the row, the row turns narrow at the least size of the main
/// window, also on the stage of a watched share that the window entered at its first size, and
/// in the call window at its least size: Leave and the soundboard button stay inside the
/// window (ADR 0735).
#[gpui::test]
fn the_row_with_the_soundboard_fits_the_least_size_of_each_window(cx: &mut TestAppContext) {
    use junto_client_core::protocol::call::ShareAudio;
    use junto_media::engine::{ShareId, ShareInfo, ShareState};
    use junto_media::share::ShareKind;

    let Scene {
        mut window,
        mut call,
        keep: _keep,
        ..
    } = scene(cx);
    show(&mut window, &call);
    window.until("the soundboard button in the row", |window| {
        window.shows("own-soundboard")
    });
    window.settle();
    assert!(window.shows("own-view") && !window.shows("own-more"));
    call.own_shares = std::collections::BTreeMap::from([(
        0,
        ShareState::Running(ShareInfo {
            id: uuid::Uuid::from_u128(2),
            kind: ShareKind::Window,
            sound: ShareAudio::None,
            sound_held: false,
            size: (1280, 720),
            frame_rate: 30,
            shows_the_client: false,
        }),
    )]);
    call.watched = Some(ShareId::own(0));
    show(&mut window, &call);
    window.until("the stage of the watched share", |window| {
        window.shows("share-viewport")
    });
    window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(720.0), gpui::px(480.0))));
    the_narrow_row_fits(&mut window, "the main window at 720 × 480");

    window.click("detach-call");
    let mut detached = window.call_window();
    detached.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(480.0), gpui::px(320.0))));
    the_narrow_row_fits(&mut detached, "the call window at 480 × 320");
}

/// The rules of the channel decide for the call in it, and the window follows each change
/// while the call runs: the workspace role gives "play sounds", a rule of the channel for the
/// person denies it, and the rule taken back gives it again. The server still states that the
/// person plays sounds, in another place.
#[gpui::test]
fn a_rule_of_the_channel_greys_the_button_of_its_call_until_it_is_taken_back(
    cx: &mut TestAppContext,
) {
    let mut scene = scene(cx);
    let usable = |window: &mut Window| {
        control(window, "own-soundboard").is_some_and(|(_, disabled)| !disabled)
    };
    show(&mut scene.window, &scene.call);
    scene.window.until("the button is enabled", usable);
    let CallPlace::Channel { channel_id, .. } = scene.call.target.place else {
        panic!("the call is in a channel");
    };
    let member_id = scene.window.view().person.account_id.unwrap();
    let rule = |deny: Vec<WorkspacePermission>| {
        let body = SetChannelOverride {
            allow: Vec::new(),
            deny,
        };
        let api = scene.admin.handle.api();
        let subject = RuleSubject::Person {
            account_id: member_id,
        };
        scene
            .keep
            .0
            .run(async move { api.set_channel_rule(channel_id, subject, &body).await })
            .unwrap();
    };
    rule(vec![WorkspacePermission::PlaySounds]);
    refuses(
        &mut scene.window,
        &scene.sound,
        junto_client::text::soundboard::NOT_ALLOWED,
    );
    rule(Vec::new());
    scene.window.until("the button is enabled again", usable);
}
