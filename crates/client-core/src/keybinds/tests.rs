use super::*;

fn combo(text: &str) -> KeyCombo {
    text.parse()
        .unwrap_or_else(|error| panic!("{text}: {error}"))
}

#[test]
fn every_action_has_a_name_and_the_defaults_have_no_conflict() {
    for macos in [false, true] {
        let mut seen: Vec<(KeyCombo, KeyAction)> = Vec::new();
        for action in KeyAction::ALL {
            assert!(!action.name().is_empty(), "{action:?}");
            if let Some(keys) = action.default_keys(macos) {
                assert!(keys.is_shortcut(), "{action:?} {keys}");
                if let Some((_, other)) = seen.iter().find(|(held, _)| *held == keys) {
                    panic!("{action:?} and {other:?} share {keys} (macOS {macos})");
                }
                seen.push((keys, action));
            }
        }
    }
    assert_eq!(
        KeyAction::ToggleMute.default_keys(false),
        Some(combo("control+shift+m"))
    );
    assert_eq!(KeyAction::Search.default_keys(true), Some(combo("meta+f")));
    assert_eq!(KeyAction::PushToTalk.default_keys(false), None);
}

#[test]
fn the_switcher_has_the_standard_configurable_shortcut() {
    assert_eq!(
        KeyAction::QuickSwitcher.default_keys(false),
        Some(combo("control+k"))
    );
    assert_eq!(
        KeyAction::QuickSwitcher.default_keys(true),
        Some(combo("meta+k"))
    );
    assert!(KeyAction::reserved(false).is_empty());
    assert!(KeyAction::reserved(true).is_empty());
}

#[test]
fn a_change_a_conflict_and_a_reset_of_a_binding() {
    let mut keybinds = Keybinds::default();
    assert!(keybinds.conflicts(KeyAction::Search).is_empty());
    let search = keybinds.get(KeyAction::Search).keys.unwrap();
    keybinds
        .set(KeyAction::Notices, Some(search.clone()))
        .unwrap();
    assert!(keybinds.is_changed(KeyAction::Notices));
    assert_eq!(keybinds.conflicts(KeyAction::Search), [KeyAction::Notices]);
    assert_eq!(keybinds.conflicts(KeyAction::Notices), [KeyAction::Search]);
    // The first action in the order of the settings takes a shared key.
    assert_eq!(keybinds.action_for(&search), Some(KeyAction::Search));
    keybinds.reset(KeyAction::Notices);
    assert!(!keybinds.is_changed(KeyAction::Notices));
    assert!(keybinds.conflicts(KeyAction::Search).is_empty());
    // No key, then all reset.
    keybinds.set(KeyAction::Search, None).unwrap();
    assert_eq!(keybinds.get(KeyAction::Search).keys, None);
    assert_eq!(keybinds.action_for(&search), None);
    keybinds.reset_all();
    assert_eq!(keybinds, Keybinds::default());
}

#[test]
fn a_key_without_a_modifier_is_only_for_a_held_action_and_outside_only_for_a_call_action() {
    let mut keybinds = Keybinds::default();
    assert_eq!(
        keybinds.set(KeyAction::Search, Some(combo("f"))),
        Err(KeybindError::NeedsModifier)
    );
    keybinds
        .set(KeyAction::PushToTalk, Some(combo("f13")))
        .unwrap();
    keybinds
        .set(KeyAction::PushToMute, Some(combo("alt")))
        .unwrap();
    assert_eq!(
        keybinds.set_outside(KeyAction::Search, true),
        Err(KeybindError::NotOutside)
    );
    keybinds.set_outside(KeyAction::LeaveCall, true).unwrap();
    for action in [KeyAction::ShareScreen, KeyAction::ShowCall] {
        assert!(action.may_work_outside());
    }
    assert!(!KeyAction::ToggleCallPanel.may_work_outside());
    keybinds.set_outside(KeyAction::ToggleMute, false).unwrap();
    let outside: Vec<KeyAction> = keybinds
        .outside()
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert_eq!(
        outside,
        [
            KeyAction::ToggleSoundOff,
            KeyAction::PushToTalk,
            KeyAction::PushToMute,
            KeyAction::LeaveCall
        ]
    );
}

#[test]
fn the_bindings_are_written_by_name_and_a_file_is_checked_when_it_is_read() {
    let mut keybinds = Keybinds::default();
    keybinds
        .set(KeyAction::ToggleCamera, Some(combo("control+alt+c")))
        .unwrap();
    keybinds.set(KeyAction::Search, None).unwrap();
    let text = serde_json::to_string(&keybinds).unwrap();
    assert_eq!(
        text,
        r#"{"toggle_camera":{"keys":"control+alt+c","outside":false},"search":{"keys":null,"outside":false}}"#
    );
    let read: Keybinds = serde_json::from_str(&text).unwrap();
    assert_eq!(read, keybinds);
    // A file that a person changed by hand: a key without a modifier for an action that is
    // not held, and an action of the window marked to work outside.
    let edited: Keybinds = serde_json::from_str(
        r#"{"search":{"keys":"f","outside":false},"notices":{"keys":"control+n","outside":true}}"#,
    )
    .unwrap();
    let checked = edited.checked();
    assert_eq!(
        checked.get(KeyAction::Search),
        Keybinds::default_binding(KeyAction::Search)
    );
    assert_eq!(
        checked.get(KeyAction::Notices),
        Binding {
            keys: Some(combo("control+n")),
            outside: false,
            inherited: false,
        }
    );
}

#[test]
fn zoom_defaults_use_the_main_modifier_and_are_window_actions() {
    for (macos, modifier) in [(false, "control"), (true, "meta")] {
        for (action, key) in [
            (KeyAction::ZoomIn, "equal"),
            (KeyAction::ZoomOut, "minus"),
            (KeyAction::ResetZoom, "0"),
        ] {
            assert_eq!(
                action.default_keys(macos),
                Some(combo(&format!("{modifier}+{key}")))
            );
            assert!(!action.may_work_outside());
        }
    }
}

/// A button of the mouse is a binding alone or with modifiers, also for an action that happens
/// once: typing does not press it (ADR 0777).
#[test]
fn a_button_of_the_mouse_is_a_binding_alone_or_with_modifiers() {
    let mut keybinds = Keybinds::default();
    keybinds
        .set(KeyAction::ToggleMute, Some(combo("mouse4")))
        .unwrap();
    keybinds
        .set(KeyAction::Search, Some(combo("control+mouse3")))
        .unwrap();
    keybinds
        .set(KeyAction::PushToTalk, Some(combo("mouse5")))
        .unwrap();
    assert_eq!(
        keybinds.action_for(&combo("mouse4")),
        Some(KeyAction::ToggleMute)
    );
    assert_eq!(
        keybinds.action_for(&combo("control+mouse3")),
        Some(KeyAction::Search)
    );
    assert_eq!(keybinds.action_for(&combo("mouse3")), None);
    assert_eq!(keybinds.clone().checked(), keybinds);
}

/// The settings file keeps a binding with a button of the mouse apart from the bindings of
/// keys, which a client of 0.3.0 reads; there the action has no keys.
#[test]
fn a_binding_with_a_button_of_the_mouse_is_kept_apart() {
    let mut keybinds = Keybinds::default();
    keybinds
        .set(KeyAction::ToggleMute, Some(combo("control+mouse4")))
        .unwrap();
    keybinds
        .set(KeyAction::ToggleCamera, Some(combo("control+alt+c")))
        .unwrap();
    let (keys, mouse) = keybinds.split_mouse();
    assert_eq!(
        serde_json::to_string(&keys).unwrap(),
        r#"{"toggle_mute":{"keys":null,"outside":true},"toggle_camera":{"keys":"control+alt+c","outside":false}}"#
    );
    assert_eq!(
        serde_json::to_string(&mouse).unwrap(),
        r#"{"toggle_mute":{"keys":"control+mouse4","outside":true}}"#
    );
    assert_eq!(keys.clone().with_mouse(mouse), keybinds);
    // The part of the mouse holds only bindings with a button.
    let edited: Keybinds =
        serde_json::from_str(r#"{"toggle_camera":{"keys":"control+m","outside":false}}"#).unwrap();
    assert_eq!(
        keys.with_mouse(edited).get(KeyAction::ToggleCamera).keys,
        Some(combo("control+alt+c"))
    );
}

/// A binding that this client cannot read, such as one of an action or with a key of a later
/// client, is left out, and the other bindings are read.
#[test]
fn a_binding_that_this_client_cannot_read_is_left_out() {
    let read: Keybinds = serde_json::from_str(
        r#"{"later_action":{"keys":"control+q","outside":false},
            "search":{"keys":"control+hyper","outside":false},
            "notices":{"keys":"control+n","outside":false},
            "toggle_camera":{"keys":"control+alt+c","outside":"yes"}}"#,
    )
    .unwrap();
    assert_eq!(read.get(KeyAction::Notices).keys, Some(combo("control+n")));
    assert!(!read.is_changed(KeyAction::Search));
    assert!(!read.is_changed(KeyAction::ToggleCamera));
}
