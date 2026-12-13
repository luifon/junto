//! The soundboard of a call whose state the test gives to the window without a media
//! server (ADR 0524): it can be used while the call is admitted and connected, also muted and
//! without an open microphone, every other state disables it with its reason, and a play
//! answers that playing a sound is not available.

use gpui::TestAppContext;
use junto_client_core::protocol::ServerPermission;
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::soundboard::encode;
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use junto_media::calls::{ActiveCall, CallsView, Phase};
use junto_media::engine::MicrophoneState;

use crate::harness::{Admin, Window, World, member, selector};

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

/// Gives the member of the window "use soundboard" by a server role.
fn players(world: &World, admin: &Admin, window: &mut Window) {
    let member_id = window.view().person.account_id.unwrap();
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
}

/// The world, the server and the data directory of the window live as long as `keep`.
struct Scene {
    keep: (World, crate::support::TestServer, tempfile::TempDir),
    window: Window,
    call: ActiveCall,
    sound: UserSound,
    sounds: Vec<UserSound>,
}

fn scene(cx: &mut TestAppContext) -> Scene {
    scene_with(cx, 1)
}

/// A scene whose person has `count` sounds.
fn scene_with(cx: &mut TestAppContext, count: usize) -> Scene {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Reader");
    players(&world, &admin, &mut window);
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
        window,
        call,
        sound,
        sounds,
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

/// A press on a sound of an admitted, connected call answers in the panel that playing a
/// sound is not available, and starts no play.
#[gpui::test]
fn a_play_answers_that_playing_a_sound_is_not_available(cx: &mut TestAppContext) {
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
    window.until("the panel states the answer", |window| {
        window.shows("soundboard-refused")
    });
    assert_eq!(placed(&mut window), before);
    assert!(
        crate::admin_pages::drawn_text(&mut window)
            .iter()
            .any(|painted| painted.text == junto_client::state::soundboard::NOT_AVAILABLE)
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

fn bounds(window: &mut Window, name: &'static str) -> gpui::Bounds<gpui::Pixels> {
    window.settle();
    window
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"))
}

/// Step 7a fix 3: in the call window at its smallest size the panel and its list lie inside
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

/// Step 7a fix 4: Tab through a list that scrolls shows each focused sound inside the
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
