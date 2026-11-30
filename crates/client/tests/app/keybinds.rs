//! The key bindings of the person (ADR 0777): the Keybinds section of the settings records
//! the keys of an action, shows a conflict, resets one action and all of them, and keeps
//! them over a restart; a binding does its action in the window; a call binding that may
//! work outside the window works from the keyboard of the system.

use std::time::Duration;

use gpui::TestAppContext;
use junto_client::shell::{Open, SettingsSection};
use junto_client::state::KeybindChange;
use junto_client_core::global_keys::{HeldKeys, Key, KeyCombo};
use junto_client_core::keybinds::{KeyAction, Keybinds};
use junto_client_core::voice::InputMode;

use crate::calls::{connected_call, voice_channel};
use crate::harness::{Window, World, member, open};

fn combo(text: &str) -> KeyCombo {
    text.parse().unwrap()
}

/// The keystroke of gpui for these keys, as `Window::press` takes it.
fn keystroke(keys: &KeyCombo) -> String {
    keys.keys()
        .iter()
        .map(|key| match key {
            Key::Control => "ctrl".to_owned(),
            Key::Alt => "alt".to_owned(),
            Key::Shift => "shift".to_owned(),
            Key::Meta => "cmd".to_owned(),
            Key::Letter(letter) => letter.to_ascii_lowercase().to_string(),
            Key::Digit(digit) => digit.to_string(),
            Key::Function(number) => format!("f{number}"),
            Key::Up => "up".to_owned(),
            Key::Down => "down".to_owned(),
            Key::Left => "left".to_owned(),
            Key::Right => "right".to_owned(),
            Key::Enter => "enter".to_owned(),
            Key::Escape => "escape".to_owned(),
            Key::Backspace => "backspace".to_owned(),
            Key::PageUp => "pageup".to_owned(),
            Key::PageDown => "pagedown".to_owned(),
            Key::Comma => ",".to_owned(),
            Key::Slash => "/".to_owned(),
            Key::Equal => "=".to_owned(),
            Key::Minus => "-".to_owned(),
            Key::BracketLeft => "[".to_owned(),
            Key::BracketRight => "]".to_owned(),
            Key::Mouse(button) => panic!("a button of the mouse is no keystroke: {button:?}"),
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// Presses the default keys of an action on the system of the test.
fn press_default(window: &mut Window, action: KeyAction) {
    let keys = Keybinds::default_binding(action).keys.unwrap();
    window.press(&keystroke(&keys));
}

fn keybinds(window: &mut Window) -> Keybinds {
    window
        .state
        .read_with(&window.cx, |state, _| state.keybinds().clone())
}

fn open_keybinds(window: &mut Window) {
    window.in_shell(|shell, window, cx| {
        shell.open(Open::Settings, window, cx);
        shell.open_settings_section(SettingsSection::Keybinds, window, cx);
    });
    assert!(window.shows("settings-page-settings-section-keybinds"));
}

#[gpui::test]
fn push_to_talk_outside_switch_preserves_the_inherited_key(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let mut window = open(cx, directory.path());
    let inherited = window
        .state
        .read_with(&window.cx, |state, _| state.talk_keys());
    for outside in [false, true] {
        window.state.update(&mut window.cx, |state, cx| {
            state
                .change_keybinds(KeybindChange::Outside(KeyAction::PushToTalk, outside), cx)
                .unwrap();
            assert_eq!(state.talk_keys(), inherited);
        });
    }
}

#[gpui::test]
fn removing_push_to_talk_survives_restart_and_reset_restores_inheritance(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let mut window = open(cx, directory.path());
    let inherited = window
        .state
        .read_with(&window.cx, |state, _| state.talk_keys());
    window.state.update(&mut window.cx, |state, cx| {
        state
            .change_keybinds(KeybindChange::Set(KeyAction::PushToTalk, None), cx)
            .unwrap();
        assert_eq!(state.talk_keys(), None);
    });
    let store = window
        .state
        .read_with(&window.cx, |state, _| state.client().settings());
    window.until("the removed binding is written", |_| {
        store
            .load_keybinds()
            .unwrap()
            .is_changed(KeyAction::PushToTalk)
    });
    window.close();
    let mut again = open(cx, directory.path());
    again.state.update(&mut again.cx, |state, cx| {
        assert_eq!(state.talk_keys(), None);
        state
            .change_keybinds(KeybindChange::Reset(KeyAction::PushToTalk), cx)
            .unwrap();
        assert_eq!(state.talk_keys(), inherited);
        state
            .change_keybinds(KeybindChange::Set(KeyAction::PushToTalk, None), cx)
            .unwrap();
        state.change_keybinds(KeybindChange::ResetAll, cx).unwrap();
        assert_eq!(state.talk_keys(), inherited);
    });
}

#[gpui::test]
fn a_binding_is_recorded_its_conflict_shown_and_reset_and_a_second_start_keeps_it(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    open_keybinds(&mut window);

    // Set waits for the keys; a key without a modifier is refused and the wait goes on.
    window.click_in_settings("keybind-set-search");
    assert!(window.shows("keybind-keys-search"));
    window.press("f");
    assert!(window.shows("keybind-refusal"));
    window.press("ctrl-alt-s");
    assert_eq!(
        keybinds(&mut window).get(KeyAction::Search).keys,
        Some(combo("control+alt+s"))
    );
    assert!(!window.shows("keybind-refusal"));

    // Escape ends a wait without a change.
    let notices = keybinds(&mut window).get(KeyAction::Notices).keys;
    window.click_in_settings("keybind-set-notices");
    window.press("escape");
    assert_eq!(keybinds(&mut window).get(KeyAction::Notices).keys, notices);

    // The same keys for a second action: both rows state the conflict.
    window.click_in_settings("keybind-set-notices");
    window.press("ctrl-alt-s");
    assert!(window.shows("keybind-conflict-search") && window.shows("keybind-conflict-notices"));
    // Reset of one action: its default, and the conflict is gone.
    window.click_in_settings("keybind-reset-notices");
    assert!(!keybinds(&mut window).is_changed(KeyAction::Notices));
    assert!(!window.shows("keybind-conflict-search"));

    // A second start reads the binding from the settings file.
    window.settle();
    std::thread::sleep(Duration::from_millis(100));
    window.settle();
    window.close();
    let mut again = open(cx, directory.path());
    again.until_ready();
    assert_eq!(
        keybinds(&mut again).get(KeyAction::Search).keys,
        Some(combo("control+alt+s"))
    );

    // Reset all: every action has its default.
    open_keybinds(&mut again);
    again.click_in_settings("reset-keybinds");
    assert_eq!(keybinds(&mut again), Keybinds::default());
}

/// Presses and releases a button of the mouse at a point of the window with modifiers held.
fn press_button(
    window: &mut Window,
    position: gpui::Point<gpui::Pixels>,
    button: gpui::MouseButton,
    modifiers: gpui::Modifiers,
) {
    window.dispatch(gpui::MouseDownEvent {
        position,
        modifiers,
        button,
        click_count: 1,
        first_mouse: false,
    });
    window.dispatch(gpui::MouseUpEvent {
        position,
        modifiers,
        button,
        click_count: 1,
    });
}

/// The text that is drawn inside the element with this name.
fn drawn_in(window: &mut Window, selector: &'static str) -> Vec<String> {
    let text = crate::admin_pages::drawn_text(window);
    let bounds = window.cx.debug_bounds(selector).unwrap();
    text.into_iter()
        .filter(|drawn| bounds.contains(&drawn.bounds.center()))
        .map(|drawn| drawn.text.to_string())
        .collect()
}

/// The middle and side buttons of the mouse are recorded as a binding, alone or with
/// modifiers, and shown by name; the left and right buttons are refused and the wait goes on
/// (ADR 0777).
#[gpui::test]
fn a_button_of_the_mouse_is_recorded_and_the_left_and_right_buttons_are_refused(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, NavigationDirection};
    let directory = tempfile::tempdir().unwrap();
    let mut window = open(cx, directory.path());
    open_keybinds(&mut window);
    let mute = Keybinds::default_binding(KeyAction::ToggleMute).keys;
    window.click_in_settings("keybind-set-toggle_mute");
    let row = window
        .cx
        .debug_bounds("keybind-keys-toggle_mute")
        .unwrap()
        .center();
    for button in [MouseButton::Left, MouseButton::Right] {
        press_button(&mut window, row, button, Modifiers::none());
        assert!(window.shows("keybind-refusal"), "{button:?}");
        assert!(
            !window.shows("keybind-set-toggle_mute"),
            "the wait goes on after {button:?}"
        );
        assert_eq!(keybinds(&mut window).get(KeyAction::ToggleMute).keys, mute);
    }
    press_button(
        &mut window,
        row,
        MouseButton::Navigate(NavigationDirection::Back),
        Modifiers::control(),
    );
    assert_eq!(
        keybinds(&mut window).get(KeyAction::ToggleMute).keys,
        Some(combo("control+mouse4"))
    );
    assert!(!window.shows("keybind-refusal"));
    assert_eq!(
        drawn_in(&mut window, "keybind-keys-toggle_mute"),
        ["Control+Mouse 4"]
    );

    // A button alone for an action that happens once, and for push to talk.
    window.click_in_settings("keybind-set-search");
    press_button(&mut window, row, MouseButton::Middle, Modifiers::none());
    assert_eq!(
        keybinds(&mut window).get(KeyAction::Search).keys,
        Some(combo("mouse3"))
    );
    window.click_in_settings("keybind-set-push_to_talk");
    press_button(
        &mut window,
        row,
        MouseButton::Navigate(NavigationDirection::Forward),
        Modifiers::none(),
    );
    assert_eq!(
        keybinds(&mut window).get(KeyAction::PushToTalk).keys,
        Some(combo("mouse5"))
    );
    assert_eq!(
        drawn_in(&mut window, "keybind-keys-push_to_talk"),
        ["Mouse 5"]
    );

    // A second start reads the bindings with a button from the settings file.
    let store = window
        .state
        .read_with(&window.cx, |state, _| state.client().settings());
    window.until("the bindings are written", |_| {
        store
            .load_keybinds()
            .unwrap()
            .get(KeyAction::PushToTalk)
            .keys
            == Some(combo("mouse5"))
    });
    window.close();
    let mut again = open(cx, directory.path());
    let read = keybinds(&mut again);
    assert_eq!(
        (
            read.get(KeyAction::ToggleMute).keys,
            read.get(KeyAction::Search).keys,
            read.get(KeyAction::PushToTalk).keys
        ),
        (
            Some(combo("control+mouse4")),
            Some(combo("mouse3")),
            Some(combo("mouse5"))
        )
    );
}

/// A binding with a button of the mouse does its action at a press in the window, before the
/// element under the pointer, and push to mute on a button holds while the button is down,
/// from the window and from the reader of the system (ADR 0777).
#[gpui::test]
fn a_button_of_the_mouse_does_its_action_in_the_window_and_from_the_system(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, NavigationDirection};
    use junto_client_core::global_keys::MouseButton as Button;
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("general");
    window.state.update(&mut window.cx, |state, cx| {
        for (action, keys) in [
            (KeyAction::MembersList, "mouse5"),
            (KeyAction::ToggleServerBook, "control+mouse3"),
            (KeyAction::PushToMute, "mouse4"),
        ] {
            state
                .change_keybinds(KeybindChange::Set(action, Some(combo(keys))), cx)
                .unwrap();
        }
    });
    let feed = window.cx.update(|window, _| {
        let size = window.viewport_size();
        gpui::point(size.width / 2., size.height / 2.)
    });
    let forward = MouseButton::Navigate(NavigationDirection::Forward);
    assert!(!window.in_shell(|shell, _, _| shell.members_are_open()));
    press_button(&mut window, feed, forward, Modifiers::none());
    assert!(window.in_shell(|shell, _, _| shell.members_are_open()));
    press_button(&mut window, feed, forward, Modifiers::none());
    assert!(!window.in_shell(|shell, _, _| shell.members_are_open()));
    // The middle button alone is no binding; with Control it collapses the server book.
    press_button(&mut window, feed, MouseButton::Middle, Modifiers::none());
    assert!(!window.state.read_with(&window.cx, |state, _| {
        state.settings().server_book_collapsed
    }));
    press_button(&mut window, feed, MouseButton::Middle, Modifiers::control());
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.settings().server_book_collapsed
    }));

    // Push to mute in a call: held while the back button is down in the window.
    window.click_channel("Daily");
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let call = connected_call(&mut window, "Daily");
    calls.show_view_for_test(CallsView {
        call: Some(call),
        ..CallsView::default()
    });
    window.settle();
    let holds = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.holds_mute())
    };
    let back = MouseButton::Navigate(NavigationDirection::Back);
    window.press_down_at(feed, back);
    assert!(holds(&mut window));
    window.release_at(feed, back);
    assert!(!holds(&mut window));

    // The reader of the system gives the button while another application is in front.
    let held = HeldKeys::default();
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx);
    });
    window.settle();
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.system_gives(KeyAction::PushToMute)
    }));
    held.hold(Ok(vec![Key::Mouse(Button::Back)]));
    window.until("the held button of push to mute holds", |window| {
        holds(window)
    });
    held.hold(Ok(Vec::new()));
    window.until("the release of the button ended the hold", |window| {
        !holds(window)
    });
}

/// A window in the voice channel "Daily" with a call that has no media connection, in push to
/// talk, without a source of the system.
fn window_in_a_call(cx: &mut TestAppContext, world: &World) -> (tempfile::TempDir, Window) {
    use junto_media::calls::CallsView;
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, world, &server.address(), &admin, "Luca");
    voice_channel(world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    window.state.update(&mut window.cx, |state, cx| {
        state.set_input_mode(InputMode::PushToTalk, cx);
    });
    let call = connected_call(&mut window, "Daily");
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView {
        call: Some(call),
        ..CallsView::default()
    });
    window.settle();
    (directory, window)
}

fn bind(window: &mut Window, bindings: &[(KeyAction, &str)]) {
    window.state.update(&mut window.cx, |state, cx| {
        for (action, keys) in bindings {
            state
                .change_keybinds(KeybindChange::Set(*action, Some(combo(keys))), cx)
                .unwrap();
        }
    });
    window.settle();
}

/// Whether the window sends the microphone, and whether it holds push to mute.
fn holds(window: &mut Window) -> (bool, bool) {
    window.state.read_with(&window.cx, |state, _| {
        (state.calls().talking(), state.holds_mute())
    })
}

fn middle_of(window: &mut Window) -> gpui::Point<gpui::Pixels> {
    window.cx.update(|window, _| {
        let size = window.viewport_size();
        gpui::point(size.width / 2., size.height / 2.)
    })
}

/// Each button that is down is held until its own release, whichever other button goes down or
/// up in the meantime, with a binding or without one (ADR 0777).
#[gpui::test]
fn each_held_button_of_the_mouse_is_held_until_its_own_release(cx: &mut TestAppContext) {
    use gpui::{MouseButton, NavigationDirection};
    let world = World::new();
    let (_directory, mut window) = window_in_a_call(cx, &world);
    bind(
        &mut window,
        &[
            (KeyAction::PushToTalk, "mouse4"),
            (KeyAction::PushToMute, "mouse5"),
        ],
    );
    let at = middle_of(&mut window);
    let back = MouseButton::Navigate(NavigationDirection::Back);
    let forward = MouseButton::Navigate(NavigationDirection::Forward);
    let middle = MouseButton::Middle;

    // A button without a binding, released before and after the one that talks.
    window.press_down_at(at, back);
    window.press_down_at(at, middle);
    assert_eq!(holds(&mut window), (true, false));
    window.release_at(at, middle);
    assert_eq!(holds(&mut window), (true, false));
    window.press_down_at(at, middle);
    window.release_at(at, back);
    assert_eq!(holds(&mut window), (false, false));
    window.release_at(at, middle);

    // Two bindings at the same time, in both orders of the releases.
    for (first, left) in [(back, (false, true)), (forward, (true, false))] {
        window.press_down_at(at, back);
        window.press_down_at(at, forward);
        assert_eq!(holds(&mut window), (true, true));
        window.release_at(at, first);
        assert_eq!(holds(&mut window), left, "after the release of {first:?}");
        window.release_at(at, if first == back { forward } else { back });
        assert_eq!(holds(&mut window), (false, false));
    }
}

/// A swipe that macOS reports for a trackpad or for the side button of some mice is a press
/// without a hold: it does the action of a binding, holds no microphone, is refused for an
/// action that lasts while it is held, and a recording ends with it (ADR 0777).
#[gpui::test]
fn a_swipe_of_macos_does_its_action_and_holds_nothing(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, NavigationDirection, NavigationSwipeEvent};
    let world = World::new();
    let (_directory, mut window) = window_in_a_call(cx, &world);
    let held = HeldKeys::default();
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx);
    });
    bind(
        &mut window,
        &[
            (KeyAction::PushToTalk, "mouse4"),
            (KeyAction::PushToMute, "mouse5"),
            (KeyAction::ToggleSoundOff, "control+mouse4"),
        ],
    );
    let at = middle_of(&mut window);
    // The event that the macOS window makes of the report of AppKit.
    let swipe = |window: &mut Window, delta: f64, modifiers: Modifiers| {
        let event = NavigationSwipeEvent::from_report(true, delta, at, modifiers).unwrap();
        window.dispatch(event);
    };
    for delta in [1.0, -1.0] {
        swipe(&mut window, delta, Modifiers::none());
        assert_eq!(holds(&mut window), (false, false), "{delta}");
    }
    // The reader of the system does not see a swipe, so the window does the action that the
    // reader gives for a button.
    window.until("the reader reads", |_| held.readings() > 0);
    let sound_off = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().deafened)
    };
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.system_gives(KeyAction::ToggleSoundOff)
    }));
    let before = sound_off(&mut window);
    swipe(&mut window, 1.0, Modifiers::control());
    window.until("the swipe turned the sound off", |window| {
        sound_off(window) != before
    });

    // The recording of an action that lasts refuses a swipe, and the wait goes on; a button
    // that is down is recorded.
    open_keybinds(&mut window);
    window.click_in_settings("keybind-set-push_to_talk");
    swipe(&mut window, -1.0, Modifiers::none());
    assert!(window.shows("keybind-refusal"));
    assert!(!window.shows("keybind-set-push_to_talk"));
    assert_eq!(
        keybinds(&mut window).get(KeyAction::PushToTalk).keys,
        Some(combo("mouse4"))
    );
    press_button(&mut window, at, MouseButton::Middle, Modifiers::none());
    assert_eq!(
        keybinds(&mut window).get(KeyAction::PushToTalk).keys,
        Some(combo("mouse3"))
    );
    // Another action records it, and the recording ends with the swipe itself: no release
    // follows, and the bindings work again.
    window.click_in_settings("keybind-set-search");
    swipe(&mut window, 1.0, Modifiers::none());
    assert_eq!(
        keybinds(&mut window).get(KeyAction::Search).keys,
        Some(combo("mouse4"))
    );
    assert!(
        !window
            .state
            .read_with(&window.cx, |state, _| state.recording_keybind())
    );
    let back = MouseButton::Navigate(NavigationDirection::Back);
    window.press_down_at(at, MouseButton::Middle);
    assert_eq!(holds(&mut window), (true, false));
    window.release_at(at, MouseButton::Middle);
    window.press_down_at(at, back);
    window.release_at(at, back);
    assert_eq!(holds(&mut window), (false, false));
}

/// The report of a swipe of macOS: its direction when it ended, and nothing before that or for
/// a vertical swipe.
#[test]
fn the_report_of_a_swipe_gives_its_direction_at_its_end() {
    use gpui::{Modifiers, NavigationDirection, NavigationSwipeEvent, Pixels, Point};
    let read = |ended, delta| {
        NavigationSwipeEvent::from_report(
            ended,
            delta,
            Point::<Pixels>::default(),
            Modifiers::none(),
        )
        .map(|event| event.direction)
    };
    assert_eq!(read(true, 1.0), Some(NavigationDirection::Back));
    assert_eq!(read(true, -1.0), Some(NavigationDirection::Forward));
    assert_eq!(read(true, 0.0), None);
    assert_eq!(read(false, 1.0), None);
    assert_eq!(read(false, -1.0), None);
}

/// While the source reads the keys and not the buttons of the mouse, such as on an X server
/// without XInput 2, the window does a binding with a button, and the source gives the keys
/// (ADR 0776).
#[gpui::test]
fn a_source_without_the_buttons_of_the_mouse_leaves_them_to_the_window(cx: &mut TestAppContext) {
    let world = World::new();
    let (_directory, mut window) = window_in_a_call(cx, &world);
    let held = HeldKeys::default();
    held.lose_mouse(true);
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx);
    });
    bind(
        &mut window,
        &[
            (KeyAction::ToggleSoundOff, "mouse4"),
            (KeyAction::PushToTalk, "mouse5"),
        ],
    );
    let gives = |window: &mut Window, action| {
        window
            .state
            .read_with(&window.cx, |state, _| state.system_gives(action))
    };
    assert!(gives(&mut window, KeyAction::ToggleMute));
    assert!(!gives(&mut window, KeyAction::ToggleSoundOff));
    let view = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view())
    };
    // The mute key is still read while another application is in front.
    assert!(!view(&mut window).muted);
    let mute = Keybinds::default_binding(KeyAction::ToggleMute).keys;
    held.hold(Ok(mute.unwrap().keys().to_vec()));
    window.until("the mute key from the reader", |window| view(window).muted);
    held.hold(Ok(Vec::new()));
    let at = middle_of(&mut window);
    let back = gpui::MouseButton::Navigate(gpui::NavigationDirection::Back);
    let forward = gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward);
    let before = view(&mut window).deafened;
    press_button(&mut window, at, back, gpui::Modifiers::none());
    window.until("the press in the window turned the sound off", |window| {
        view(window).deafened != before
    });
    window.press_down_at(at, forward);
    assert_eq!(holds(&mut window), (true, false));
    window.release_at(at, forward);
    assert_eq!(holds(&mut window), (false, false));
    held.lose_mouse(false);
    window.until("the buttons are read again", |window| {
        gives(window, KeyAction::ToggleSoundOff)
    });
}

#[gpui::test]
fn the_buttons_of_a_binding_hold_their_labels(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let mut window = open(cx, directory.path());
    open_keybinds(&mut window);
    let text = crate::admin_pages::drawn_text(&mut window);
    let keys = window.cx.debug_bounds("keybind-keys-toggle_mute").unwrap();
    let mut left = keys.right();
    for (selector, label) in [
        ("keybind-set-toggle_mute", "Change"),
        ("keybind-remove-toggle_mute", "Remove"),
    ] {
        let button = window.cx.debug_bounds(selector).unwrap();
        let drawn = text
            .iter()
            .find(|drawn| drawn.text == label && drawn.bounds.intersects(&button))
            .unwrap_or_else(|| panic!("{label} is not drawn on {selector}"));
        assert!(
            drawn.bounds.left() >= button.left()
                && drawn.bounds.right() <= button.right()
                && drawn.bounds.left() >= left,
            "{label} at {:?} leaves {selector} at {button:?}",
            drawn.bounds
        );
        left = drawn.bounds.right();
    }
}

#[gpui::test]
fn a_binding_does_its_action_while_the_window_is_in_front(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    admin.text_channel(&world, &mut window, "plans");
    window.click_channel("general");

    // The members list opens and closes.
    assert!(!window.in_shell(|shell, _, _| shell.members_are_open()));
    press_default(&mut window, KeyAction::MembersList);
    assert!(window.in_shell(|shell, _, _| shell.members_are_open()));
    press_default(&mut window, KeyAction::MembersList);
    assert!(!window.in_shell(|shell, _, _| shell.members_are_open()));

    // The next channel of the list, and back.
    let first = window.selected_channel();
    press_default(&mut window, KeyAction::NextChannel);
    window.until("another channel is shown", |window| {
        window.selected_channel() != first
    });
    press_default(&mut window, KeyAction::PreviousChannel);
    window.until("the first channel is shown again", |window| {
        window.selected_channel() == first
    });

    // The server book collapses, and a changed binding does the action with its new keys.
    window.state.update(&mut window.cx, |state, cx| {
        state
            .change_keybinds(
                KeybindChange::Set(KeyAction::ToggleServerBook, Some(combo("control+alt+b"))),
                cx,
            )
            .unwrap();
    });
    window.press("ctrl-alt-b");
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.settings().server_book_collapsed
    }));

    // The settings open at their keys.
    press_default(&mut window, KeyAction::OpenSettings);
    assert!(window.in_shell(|shell, _, _| shell.is_settings_open()));
}

/// The keyboard of the system reads the call bindings that may work while another
/// application is in front, in a call: push to mute closes the microphone while it is held,
/// the sound goes off at its key, and a binding that the person did not let work outside is
/// not read.
#[gpui::test]
fn a_call_binding_works_from_the_keyboard_of_the_system_when_it_may_work_outside(
    cx: &mut TestAppContext,
) {
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let held = HeldKeys::default();
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx);
        state
            .change_keybinds(
                KeybindChange::Set(KeyAction::PushToMute, Some(combo("f13"))),
                cx,
            )
            .unwrap();
    });
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let call = connected_call(&mut window, "Daily");
    calls.show_view_for_test(CallsView {
        call: Some(call),
        ..CallsView::default()
    });
    window.settle();
    let view = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view())
    };

    // Push to mute: closed while held; the release ends the hold, which opens the microphone
    // again at the seat of the call (the call of this test has no media connection to open
    // it in).
    let holds = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.holds_mute())
    };
    held.hold(Ok(vec![Key::Function(13)]));
    window.until(
        "the held key of push to mute closed the microphone",
        |window| view(window).muted && holds(window),
    );
    held.hold(Ok(Vec::new()));
    window.until("the release ended the hold", |window| !holds(window));
    calls.set_muted(false);

    // The sound goes off at its default keys.
    let sound_off = Keybinds::default_binding(KeyAction::ToggleSoundOff)
        .keys
        .unwrap();
    held.hold(Ok(sound_off.keys().to_vec()));
    window.until("the key of the sound turned it off", |window| {
        view(window).deafened
    });
    held.hold(Ok(Vec::new()));

    // The camera key works only in the window: its keys held on the keyboard of the system
    // change nothing until the person lets it work outside.
    let camera = Keybinds::default_binding(KeyAction::ToggleCamera)
        .keys
        .unwrap();
    let readings = held.readings();
    held.hold(Ok(camera.keys().to_vec()));
    window.until("the keys were read", |_| held.readings() > readings + 3);
    assert!(!window.state.read_with(&window.cx, |state, _| {
        state.system_gives(KeyAction::ToggleCamera)
    }));
    held.hold(Ok(Vec::new()));
    window.state.update(&mut window.cx, |state, cx| {
        state
            .change_keybinds(KeybindChange::Outside(KeyAction::ToggleCamera, true), cx)
            .unwrap();
    });
    window.settle();
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.system_gives(KeyAction::ToggleCamera)
    }));
}

/// Share, marked to work while another application is in front, opens the share dialog of
/// the main window from the keyboard of the system (ADR 0777).
#[gpui::test]
fn share_from_the_keyboard_of_the_system_opens_the_share_dialog(cx: &mut TestAppContext) {
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let held = HeldKeys::default();
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx);
        state
            .change_keybinds(KeybindChange::Outside(KeyAction::ShareScreen, true), cx)
            .unwrap();
    });
    let call = connected_call(&mut window, "Daily");
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    calls.show_view_for_test(CallsView {
        call: Some(call.clone()),
        ..CallsView::default()
    });
    let media = junto_client::state::view::MediaSnapshot {
        calls: CallsView {
            call: Some(call),
            ..CallsView::default()
        },
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    window.state.update(&mut window.cx, |state, cx| {
        state.show_media_fixture(media, cx)
    });
    window.settle();
    assert!(window.state.read_with(&window.cx, |state, _| {
        state.system_gives(KeyAction::ShareScreen)
    }));
    let share = Keybinds::default_binding(KeyAction::ShareScreen)
        .keys
        .unwrap();
    held.hold(Ok(share.keys().to_vec()));
    window.until("the share dialog is open", |window| {
        window.shows("share-picker")
    });
    held.hold(Ok(Vec::new()));
}

/// Back and Forward go through the places that the window showed, and the keys of the direct
/// messages show the newest conversation and open the dialog of a new one.
#[gpui::test]
fn back_forward_and_the_direct_messages_at_their_keys(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let plans = admin.text_channel(&world, &mut window, "plans");
    window.click_channel("general");
    let general = window.selected_channel();
    window.click_channel("plans");
    assert_eq!(window.selected_channel(), plans);

    press_default(&mut window, KeyAction::Back);
    window.until("Back shows general", |window| {
        window.selected_channel() == general
    });
    press_default(&mut window, KeyAction::Forward);
    window.until("Forward shows plans", |window| {
        window.selected_channel() == plans
    });
    // A new visit forgets what Forward held.
    window.click_channel("general");
    press_default(&mut window, KeyAction::Forward);
    window.settle();
    assert_eq!(window.selected_channel(), general);

    let luca = window.own_account();
    let conversation = admin.write_to(&world, luca, "Hello from the administrator");
    window.until("the conversation is listed", |window| {
        window
            .view()
            .lists()
            .is_some_and(|lists| lists.directs.iter().any(|row| row.id == conversation))
    });
    press_default(&mut window, KeyAction::OpenDirectMessages);
    window.until("the newest conversation is shown", |window| {
        window
            .view()
            .lists()
            .and_then(|lists| lists.conversation.as_ref())
            .is_some_and(|shown| shown.id == conversation)
    });
    // Back returns to the channel.
    press_default(&mut window, KeyAction::Back);
    window.until("Back shows general again", |window| {
        window
            .view()
            .lists()
            .is_some_and(|lists| lists.conversation.is_none())
            && window.selected_channel() == general
    });
    press_default(&mut window, KeyAction::NewDirectMessage);
    assert!(window.shows("new-direct-dialog"));
}

/// The navigation and message actions that no other test presses do their action at their
/// default keys: the previous and next workspace and server, the next unread channel, the
/// pinned messages, mark the server as read, reply to the newest message, edit the last own
/// message (a draft in the composer is kept), the administration and the Keybinds section.
#[gpui::test]
fn the_navigation_and_message_actions_at_their_keys(cx: &mut TestAppContext) {
    use junto_client::shell::Pane;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let luca = window.own_account();
    let api = admin.handle.api();
    let lab = world.run(api.create_workspace("Lab".to_owned())).unwrap();
    world.run(api.add_workspace_member(lab.id, luca)).unwrap();
    window.until("the server lists two workspaces", |window| {
        window.view().servers[0].workspaces.len() == 2
    });
    let workspace = |window: &mut Window| window.view().workspace().map(|shown| shown.id);
    let first = workspace(&mut window);
    press_default(&mut window, KeyAction::NextWorkspace);
    window.until("the next workspace is shown", |window| {
        workspace(window) != first
    });
    press_default(&mut window, KeyAction::PreviousWorkspace);
    window.until("the first workspace is shown again", |window| {
        workspace(window) == first
    });

    let birch = world.server("Birch Works");
    let birch_admin = world.owner(&birch);
    window.join_further(&world, &birch, &birch_admin);
    let selected = |window: &mut Window| window.view().selected.as_ref().map(|shown| shown.id);
    let on_birch = selected(&mut window);
    press_default(&mut window, KeyAction::PreviousServer);
    window.until("the previous server is shown", |window| {
        selected(window) != on_birch
    });
    press_default(&mut window, KeyAction::NextServer);
    window.until("the next server is shown", |window| {
        selected(window) == on_birch
    });
    press_default(&mut window, KeyAction::PreviousServer);
    window.until("the first server is shown again", |window| {
        selected(window) != on_birch && window.view().workspace().is_some()
    });

    let plans = admin.text_channel(&world, &mut window, "plans");
    window.click_channel("general");
    let general = window.selected_channel();
    admin.mention(&world, plans, "Plans for the week, ", luca);
    window.until("plans holds the unread mention", |window| {
        window.view().servers[0].unread.any()
    });
    press_default(&mut window, KeyAction::NextUnreadChannel);
    window.until("the unread channel is shown", |window| {
        window.selected_channel() == plans
    });
    press_default(&mut window, KeyAction::PinnedMessages);
    assert!(window.shows("pins-panel"));
    press_default(&mut window, KeyAction::PinnedMessages);
    assert!(!window.shows("pins-panel"));

    window.click_channel("general");
    assert_eq!(window.selected_channel(), general);
    admin.mention(&world, plans, "And the agenda, ", luca);
    // The test window is not the active window, so a shown channel is not read: both
    // mentions are unread before the key.
    window.until("the server holds both mentions", |window| {
        window.view().servers[0].unread.mentions == 2
    });
    press_default(&mut window, KeyAction::MarkServerRead);
    window.until_read(
        "the server holds nothing unread",
        |window| {
            let view = window.view();
            (
                view.servers[0].unread,
                view.workspace().map(|shown| shown.sections.clone()),
            )
        },
        |(unread, _)| !unread.any(),
    );

    window.write("Hello from Luca");
    let own = window.until_message("Hello from Luca").message.id;
    press_default(&mut window, KeyAction::ReplyToNewest);
    assert_eq!(
        window.in_shell(|shell, _, _| shell.compose_state(Pane::Main)),
        (Some(own), None)
    );
    window.press("escape");
    press_default(&mut window, KeyAction::EditLastMessage);
    assert_eq!(
        window.in_shell(|shell, _, _| shell.compose_state(Pane::Main)),
        (None, Some(own))
    );
    window.press("escape");
    window.in_shell(|shell, window, cx| shell.type_message(Pane::Main, "draft", window, cx));
    press_default(&mut window, KeyAction::EditLastMessage);
    assert_eq!(
        window.in_shell(|shell, _, _| shell.compose_state(Pane::Main)),
        (None, None)
    );
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.composer_text(Pane::Main, cx)),
        "draft"
    );

    press_default(&mut window, KeyAction::OpenAdministration);
    assert!(window.shows("admin"));
    window.press("escape");
    press_default(&mut window, KeyAction::OpenKeybinds);
    assert!(window.shows("settings-page-settings-section-keybinds"));
}

#[gpui::test]
fn recording_a_binding_suppresses_global_actions_until_the_recording_press_is_released(
    cx: &mut TestAppContext,
) {
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let held = HeldKeys::default();
    window.state.update(&mut window.cx, |state, cx| {
        state.install_held_keys(held.clone(), cx)
    });
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let call = connected_call(&mut window, "Daily");
    calls.show_view_for_test(CallsView {
        call: Some(call.clone()),
        ..CallsView::default()
    });
    window.settle();
    open_keybinds(&mut window);
    window.click_in_settings("keybind-set-toggle_mute");
    let mute = Keybinds::default_binding(KeyAction::ToggleMute)
        .keys
        .unwrap();
    let readings = held.readings();
    held.hold(Ok(mute.keys().to_vec()));
    window.until("the old shortcut was sampled during recording", |_| {
        held.readings() > readings + 3
    });
    assert!(!calls.view().muted, "recording executed the old binding");
    window.press("ctrl-shift-m");
    window.dispatch(gpui::ModifiersChangedEvent::default());
    let readings = held.readings();
    window.until("the recording keys are still held", |_| {
        held.readings() > readings + 3
    });
    assert!(
        !calls.view().muted,
        "the recorded press executed its binding"
    );
    held.hold(Ok(Vec::new()));
    let readings = held.readings();
    window.until("the recording keys were released", |_| {
        held.readings() > readings + 3
    });
    assert!(!calls.view().muted);
    held.hold(Ok(mute.keys().to_vec()));
    window.until("a fresh press executes the binding", |_| calls.view().muted);
    held.hold(Ok(Vec::new()));
    // Another section or closing the settings ends the recording and its pause. The call of
    // this test has no media connection to open the microphone in, so each case starts
    // with an open microphone and the press closes it.
    for close in [false, true] {
        calls.show_view_for_test(CallsView {
            call: Some(call.clone()),
            ..CallsView::default()
        });
        window.settle();
        window.click_in_settings("keybind-set-toggle_mute");
        if close {
            window.click("dialog-close");
        } else {
            window.in_shell(|shell, window, cx| {
                shell.open_settings_section(SettingsSection::VoiceAndVideo, window, cx)
            });
        }
        let readings = held.readings();
        window.until("the keyboard was read with no key held", |_| {
            held.readings() > readings + 3
        });
        assert!(
            !window
                .state
                .read_with(&window.cx, |state, _| { state.recording_keybind() })
        );
        assert!(!calls.view().muted);
        held.hold(Ok(mute.keys().to_vec()));
        window.until(
            &format!("a press after the recording ended executes the binding (close: {close})"),
            |_| calls.view().muted,
        );
        held.hold(Ok(Vec::new()));
        open_keybinds(&mut window);
    }
}

#[gpui::test]
fn a_window_releases_push_to_mute_on_deactivation_and_destruction(cx: &mut TestAppContext) {
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut main) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut main, "Daily");
    main.click_channel("Daily");
    let call = connected_call(&mut main, "Daily");
    main.state.update(&mut main.cx, |state, cx| {
        state
            .change_keybinds(
                KeybindChange::Set(KeyAction::PushToMute, Some(combo("f13"))),
                cx,
            )
            .unwrap();
        state.calls().show_view_for_test(CallsView {
            call: Some(call),
            ..CallsView::default()
        });
    });
    main.settle();
    main.click("detach-call");
    let mut detached = main.call_window();
    let hold = |window: &mut Window| {
        window.cx.update(|window, _| window.activate_window());
        window.dispatch(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("f13").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        assert!(
            window
                .state
                .read_with(&window.cx, |state, _| state.holds_mute())
        );
    };
    hold(&mut detached);
    main.cx.update(|window, _| window.activate_window());
    main.settle();
    assert!(
        !main
            .state
            .read_with(&main.cx, |state, _| state.holds_mute()),
        "deactivation kept the mute hold"
    );
    hold(&mut detached);
    detached.cx.update(|window, _| window.remove_window());
    drop(detached);
    main.settle();
    assert!(
        !main
            .state
            .read_with(&main.cx, |state, _| state.holds_mute()),
        "destruction kept the mute hold"
    );
}

/// A binding goes before the keys that the focused text field of the composer binds to its
/// own actions (ADR 0777): Alt+Shift+Down adds a cursor in a text field on Linux and goes to
/// the next unread channel here; Command+Up moves to the start of a text field on macOS and
/// edits the last own message here.
#[gpui::test]
fn a_binding_goes_before_the_keys_of_the_focused_composer(cx: &mut TestAppContext) {
    use junto_client::shell::Pane;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let luca = window.own_account();
    let plans = admin.text_channel(&world, &mut window, "plans");
    window.click_channel("general");
    admin.mention(&world, plans, "Plans for the week, ", luca);
    window.until("plans holds the unread mention", |window| {
        window.view().servers[0].unread.any()
    });
    window.in_shell(|shell, window, cx| shell.focus_composer(Pane::Main, window, cx));
    press_default(&mut window, KeyAction::NextUnreadChannel);
    window.until("the unread channel is shown", |window| {
        window.selected_channel() == plans
    });

    window.write("Hello from Luca");
    let own = window.until_message("Hello from Luca").message.id;
    window.in_shell(|shell, window, cx| shell.focus_composer(Pane::Main, window, cx));
    press_default(&mut window, KeyAction::EditLastMessage);
    assert_eq!(
        window.in_shell(|shell, _, _| shell.compose_state(Pane::Main)),
        (None, Some(own))
    );
}

/// The key of the call panel closes and opens the panel of the call as the button of the
/// header does: one state, which the settings keep for the panel beside the stage
/// (ADR 0730, ADR 0777).
#[gpui::test]
fn the_key_of_the_call_panel_closes_and_opens_it_as_its_button_does(cx: &mut TestAppContext) {
    use junto_media::calls::CallsView;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let call = connected_call(&mut window, "Daily");
    calls.show_view_for_test(CallsView {
        call: Some(call),
        ..CallsView::default()
    });
    window.until("the panel of the call is drawn", |window| {
        window.shows("call-panel")
    });
    let closed = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.call_panel_closed(false))
    };
    press_default(&mut window, KeyAction::ToggleCallPanel);
    window.until("the key closed the panel", |window| {
        !window.shows("call-panel")
    });
    assert!(closed(&mut window));
    press_default(&mut window, KeyAction::ToggleCallPanel);
    window.until("the key opened the panel", |window| {
        window.shows("call-panel")
    });
    assert!(!closed(&mut window));
}

/// The unread count of a channel in the channel list: messages and mentions.
fn unread_in_list(
    window: &mut Window,
    channel_id: junto_client_core::protocol::ids::ChannelId,
) -> u64 {
    window
        .channels()
        .into_iter()
        .find(|row| row.id == channel_id)
        .map(|row| row.unread.messages)
        .unwrap()
}

/// The keys of the shown channel (ADR 0777): Shift+Escape marks it as read, Shift+PageDown
/// brings its list to the newest message, and the main modifier with Shift+U opens the file
/// dialog for the next message.
#[gpui::test]
fn the_keys_of_the_shown_channel_mark_it_read_jump_to_the_newest_and_upload(
    cx: &mut TestAppContext,
) {
    use junto_client::shell::Pane;
    use junto_client_core::model::PlaceId;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    window.until("the messages are read", |window| {
        window.feed().is_some_and(|feed| feed.loaded)
    });
    let plans = admin.text_channel(&world, &mut window, "plans");
    let first = admin.send(&world, plans, crate::messages::document("filler 0"));
    for number in 1..60 {
        admin.send(
            &world,
            plans,
            crate::messages::document(&format!("filler {number}")),
        );
    }
    window.click_channel("plans");
    window.until_message("filler 59");
    let own = window.handle();
    let stored = |world: &World| {
        world
            .run(own.api().message_state(PlaceId::Channel(plans)))
            .unwrap()
            .unread
    };

    // The test window is not the active window: the shown channel stays unread until the
    // key marks it as read, here and on the server.
    window.until("the channel is unread", |window| {
        unread_in_list(window, plans) > 0
    });
    press_default(&mut window, KeyAction::MarkChannelRead);
    window.until("the channel is read", |window| {
        unread_in_list(window, plans) == 0
    });
    window.until("the server holds the read position", |_| {
        stored(&world) == 0
    });

    // The list is away from its end: the key brings it to the newest message.
    let at_end =
        |window: &mut Window| window.in_shell(|shell, _, _| shell.feed_is_at_end(Pane::Main));
    window.wheel_up_to(
        "message-list",
        crate::harness::selector(format!("message:{}", first.id)),
    );
    assert!(!at_end(&mut window));
    press_default(&mut window, KeyAction::JumpToNewest);
    window.until("the list is at the newest message", at_end);

    // The key of an upload opens the file dialog of the composer: the chosen file is in the
    // draft of the channel.
    let files = tempfile::tempdir().unwrap();
    let path = files.path().join("agenda.txt");
    std::fs::write(&path, b"the agenda").unwrap();
    press_default(&mut window, KeyAction::UploadFile);
    let chosen = path.clone();
    window.simulate(|cx| cx.simulate_path_prompt_response(move |_| Some(vec![chosen])));
    window.until("the file is in the draft", |window| {
        window
            .view()
            .lists()
            .is_some_and(|lists| lists.draft.iter().any(|file| file.name == "agenda.txt"))
    });
}
