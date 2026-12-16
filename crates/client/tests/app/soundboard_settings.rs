//! The section "Soundboard" of the settings (ADR 0709): it works without a server and
//! without a call, adds a WAV and an MP3 file, states each refusal under the control that
//! caused it, changes a name and an emoji in the row of the sound, removes a sound, disables
//! Listen outside a call, and takes every action from the keyboard.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{Bounds, Pixels, TestAppContext};
use junto_client::state::AppState;
use junto_client::state::admin::{AdminOpen, AdminPage};
use junto_client_core::paths::DataDir;
use junto_client_core::protocol::soundboard::encode;
use junto_client_core::soundboard::{UserSound, UserSoundboard};
use junto_client_core::soundboard_settings::SoundboardSettingsStore;

use crate::harness::{ABSENT_DBFS, Window, World, heard, member, named, open, selector};

/// The pitch of the sounds that the tests make.
const PITCH: f32 = 1_000.0;

/// A tone of `millis` milliseconds as a WAV file of the canonical form.
fn wav(millis: u32) -> Vec<u8> {
    let samples: Vec<i16> = (0..48 * millis)
        .map(|index| {
            let phase = index as f32 * std::f32::consts::TAU * PITCH / 48_000.0;
            (phase.sin() * 12_000.0) as i16
        })
        .collect();
    encode(&samples)
}

/// Silent MPEG-1 layer III frames, mono at 44.1 kHz and 128 kbit/s: about one second.
fn mp3() -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..40 {
        bytes.extend_from_slice(&[0xff, 0xfb, 0x90, 0xc0]);
        bytes.extend(std::iter::repeat_n(0u8, 413));
    }
    bytes
}

fn write(folder: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn data_dir(window: &mut Window) -> DataDir {
    window
        .state
        .read_with(&window.cx, |state, _| state.client().data_dir().clone())
}

fn stored(window: &mut Window) -> Vec<UserSound> {
    UserSoundboard::new(data_dir(window)).list().unwrap()
}

fn sound_named(window: &mut Window, name: &str) -> UserSound {
    stored(window)
        .into_iter()
        .find(|sound| sound.name == name)
        .unwrap_or_else(|| panic!("no sound named {name}"))
}

fn of(kind: &str, sound: &UserSound) -> &'static str {
    selector(format!("soundboard-{kind}:{}", sound.id))
}

fn bounds(window: &mut Window, selector: &'static str) -> Bounds<Pixels> {
    window
        .cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn open_section(window: &mut Window) {
    window.click("app-settings");
    window.click_in_settings("settings-section-soundboard");
}

/// Chooses a file, as the file dialog does, and waits for its import.
fn choose(window: &mut Window, file: PathBuf) {
    window.in_shell(move |shell, _, cx| shell.use_soundboard_file(file, cx));
    window.until("the file is read", |window| {
        !window.shows("soundboard-reading-file")
    });
}

fn type_new_name(window: &mut Window, name: &str) {
    let name = name.to_owned();
    window.in_shell(move |shell, w, cx| shell.type_new_sound_name(&name, w, cx));
}

/// Adds a file with a name, and waits until the list holds it.
fn add(window: &mut Window, file: PathBuf, name: &str) {
    choose(window, file);
    assert!(window.shows("soundboard-new"), "the form of the new sound");
    type_new_name(window, name);
    window.click("soundboard-new-add");
    let wanted = name.to_owned();
    window.until("the sound is listed", move |window| {
        stored(window).iter().any(|sound| sound.name == wanted) && !window.shows("soundboard-new")
    });
}

#[gpui::test]
fn the_section_opens_without_a_server_and_a_call_with_its_line_and_no_sound(
    cx: &mut TestAppContext,
) {
    let (_directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    window.until("the list is read", |window| {
        window.shows("soundboard-settings-empty")
    });
    assert!(window.shows("soundboard-settings-help"));
    assert!(window.shows("soundboard-add-file"));
    assert_eq!(
        junto_client::text::soundboard::SETTINGS_HELP,
        "Your sounds play in calls on servers where you may use the soundboard."
    );
    assert_eq!(
        junto_client::text::soundboard::SETTINGS_EMPTY,
        "You have no sounds yet."
    );
    assert!(window.view().servers.is_empty());
}

#[gpui::test]
fn a_wav_and_an_mp3_are_listed_with_name_emoji_and_length_and_stay_after_a_restart(
    cx: &mut TestAppContext,
) {
    let files = tempfile::tempdir().unwrap();
    let (directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    choose(
        &mut window,
        write(files.path(), "Door bell.wav", &wav(1_500)),
    );
    let suggested = window.in_shell(|shell, _, cx| shell.board_new_name(cx));
    assert_eq!(suggested, "Door bell");
    window.click("soundboard-new-emoji");
    assert!(window.shows("soundboard-emoji-form"));
    window.type_into("find-emoji", "bell");
    window.click("emoji:🔔");
    assert!(!window.shows("soundboard-emoji-form"));
    window.click("soundboard-new-add");
    window.until("the WAV is listed", |window| stored(window).len() == 1);
    add(&mut window, write(files.path(), "rain.mp3", &mp3()), "Rain");
    let sounds = stored(&mut window);
    assert_eq!(sounds.len(), 2);
    let bell = sound_named(&mut window, "Door bell");
    let rain = sound_named(&mut window, "Rain");
    assert_eq!(bell.emoji.as_deref(), Some("🔔"));
    assert_eq!(rain.emoji, None);
    assert!((1_450..=1_550).contains(&bell.duration_ms), "{bell:?}");
    assert!((950..=1_150).contains(&rain.duration_ms), "{rain:?}");
    let texts = texts(&mut window);
    for wanted in ["Door bell", "Rain"] {
        assert!(texts.contains(wanted), "{wanted} in {texts}");
    }
    assert!(window.shows(of("row-emoji", &bell)));
    assert_eq!(
        junto_client::text::soundboard::duration(bell.duration_ms),
        "1.5 s"
    );
    window.close();
    let mut window = open(cx, directory.path());
    open_section(&mut window);
    window.until("the sounds are listed again", |window| {
        window.shows(of("row", &bell)) && window.shows(of("row", &rain))
    });
}

#[gpui::test]
fn each_refusal_is_stated_where_it_belongs_and_moves_no_control(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let (_directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    window.until("the list is read", |window| {
        window.shows("soundboard-settings-empty")
    });
    let refused = |window: &mut Window, file: PathBuf, text: &str| {
        let add = bounds(window, "soundboard-add-file");
        choose(window, file);
        assert!(window.shows("soundboard-import-refused"));
        assert_eq!(refusal(window).as_deref(), Some(text));
        assert_eq!(bounds(window, "soundboard-add-file"), add);
        assert!(!window.shows("soundboard-new"));
    };
    let mut large = wav(1_000);
    large.resize(10 * 1024 * 1024 + 1, 0);
    refused(
        &mut window,
        write(files.path(), "large.wav", &large),
        "This file is larger than 10 MB.",
    );
    refused(
        &mut window,
        write(files.path(), "notes.txt", b"not a sound"),
        "Only .wav and .mp3 files can be added.",
    );
    refused(
        &mut window,
        write(files.path(), "long.wav", &wav(10_500)),
        "This sound is longer than 10 seconds.",
    );
    add(
        &mut window,
        write(files.path(), "gong.wav", &wav(400)),
        "Gong",
    );
    let named_refusal = |window: &mut Window, name: &str, text: &str| {
        choose(window, write(files.path(), "next.wav", &wav(400)));
        type_new_name(window, name);
        let button = bounds(window, "soundboard-new-add");
        let field = bounds(window, "soundboard-new-name");
        window.click("soundboard-new-add");
        window.until("the refusal", |window| {
            window.shows("soundboard-new-refused")
        });
        assert_eq!(refusal(window).as_deref(), Some(text));
        assert_eq!(bounds(window, "soundboard-new-add"), button);
        assert_eq!(bounds(window, "soundboard-new-name"), field);
        window.click("soundboard-new-cancel");
    };
    named_refusal(&mut window, "   ", "A name has 1 to 32 characters.");
    named_refusal(
        &mut window,
        &"x".repeat(33),
        "A name has 1 to 32 characters.",
    );
    named_refusal(
        &mut window,
        "GONG",
        "You have a sound with this name already.",
    );
    let board = UserSoundboard::new(data_dir(&mut window));
    for index in 1..50 {
        board
            .add(&wav(100), &format!("Sound {index}"), None)
            .unwrap();
    }
    window.click("app-settings");
    open_section(&mut window);
    window.until("50 sounds", |window| {
        window.state.read_with(&window.cx, |state, _| {
            matches!(&state.known_soundboard().user, Some(Ok(sounds)) if sounds.len() == 50)
        })
    });
    named_refusal(
        &mut window,
        "One more",
        "You have 50 sounds, which is the most. Remove one first.",
    );
    assert_eq!(stored(&mut window).len(), 50);
}

#[gpui::test]
fn a_name_and_an_emoji_change_in_the_row_and_a_sound_is_removed(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    let board = UserSoundboard::new(data_dir(&mut window));
    board.add(&wav(300), "Applause", Some("👏")).unwrap();
    board.add(&wav(300), "Drum roll", None).unwrap();
    open_section(&mut window);
    let applause = sound_named(&mut window, "Applause");
    let drum = sound_named(&mut window, "Drum roll");
    window.until("listed", |window| window.shows(of("row", &drum)));
    window.click(of("rename", &applause));
    assert!(window.shows("soundboard-rename-name"));
    window.in_shell(|shell, w, cx| shell.type_sound_rename("Cheers", w, cx));
    window.click("soundboard-rename-save");
    window.until("renamed", |window| {
        stored(window).iter().any(|sound| sound.name == "Cheers")
    });
    window.until("the form closes", |window| {
        !window.shows("soundboard-rename-name")
    });
    window.click(of("emoji", &drum));
    assert!(window.shows("soundboard-emoji-form"));
    let drum_row = bounds(&mut window, of("row", &drum));
    let applause_row = bounds(&mut window, of("row", &applause));
    window.type_into("find-emoji", "drum");
    window.click("emoji:🥁");
    window.until("the emoji is stored", |window| {
        sound_named(window, "Drum roll").emoji.as_deref() == Some("🥁")
    });
    assert!(!window.shows("soundboard-emoji-form"));
    assert_eq!(bounds(&mut window, of("row", &drum)), drum_row);
    assert_eq!(bounds(&mut window, of("row", &applause)), applause_row);
    window.click(of("emoji", &applause));
    window.click("soundboard-no-emoji");
    window.until("the emoji is removed", |window| {
        sound_named(window, "Cheers").emoji.is_none()
    });
    window.click(of("remove", &applause));
    window.click("soundboard-remove-confirm");
    window.until("removed", |window| stored(window).len() == 1);
    assert!(!window.shows(of("row", &applause)));
    assert!(window.shows(of("row", &drum)));
}

#[gpui::test]
fn escape_puts_away_the_emoji_form_of_a_row_and_keeps_the_settings(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    let board = UserSoundboard::new(data_dir(&mut window));
    board.add(&wav(300), "Applause", None).unwrap();
    open_section(&mut window);
    let applause = sound_named(&mut window, "Applause");
    window.until("listed", |window| window.shows(of("row", &applause)));
    window.click(of("emoji", &applause));
    assert!(window.shows("soundboard-emoji-form"));
    window.press("escape");
    assert!(!window.shows("soundboard-emoji-form"));
    assert!(window.shows("settings-dialog"));
    assert!(window.shows(of("row", &applause)));
    assert_eq!(sound_named(&mut window, "Applause").emoji, None);
}

/// Outside a call Listen is disabled and a press plays nothing (ADR 0524).
#[gpui::test]
fn outside_a_call_listen_is_disabled_and_plays_nothing(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    let board = UserSoundboard::new(data_dir(&mut window));
    board.add(&wav(2_000), "Tone", None).unwrap();
    open_section(&mut window);
    let tone = sound_named(&mut window, "Tone");
    window.until("listed", |window| window.shows(of("listen", &tone)));
    assert_eq!(listen_disabled(&mut window, &tone), Some(true));
    window.click(of("listen", &tone));
    window.pass(std::time::Duration::from_millis(500));
    assert_eq!(refusal(&mut window), None);
    assert!(!window.shows("soundboard-row-refused"));
    assert!(
        window
            .state
            .read_with(&window.cx, |state, _| state.soundboard_commands_for_test())
            .is_empty()
    );
    assert!(heard(&window.sound, PITCH) < ABSENT_DBFS);
    assert!(window.view().servers.is_empty());
}

#[gpui::test]
fn every_action_of_the_section_is_taken_from_the_keyboard(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let (_directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    window.until("read", |window| window.shows("soundboard-settings-empty"));
    window.tab_to("soundboard-add-file");
    choose(&mut window, write(files.path(), "bell.wav", &wav(300)));
    window.press("secondary-a");
    window.simulate(|cx| cx.simulate_input("Bell"));
    window.tab_to("soundboard-new-emoji");
    window.press("enter");
    assert!(window.shows("soundboard-emoji-form"));
    window.simulate(|cx| cx.simulate_input("bell"));
    window.tab_to("soundboard-emoji-cancel");
    window.press("shift-tab enter");
    assert!(!window.shows("soundboard-emoji-form"));
    window.tab_to("soundboard-new-add");
    window.press("enter");
    window.until("added", |window| stored(window).len() == 1);
    let bell = sound_named(&mut window, "Bell");
    assert!(bell.emoji.is_some(), "{bell:?}");
    window.until("listed", |window| window.shows(of("rename", &bell)));
    window.tab_to(of("rename", &bell));
    window.press("enter");
    window.press("secondary-a");
    window.simulate(|cx| cx.simulate_input("Chime"));
    window.press("enter");
    window.until("renamed", |window| sound_named_opt(window, "Chime"));
    window.until("the form closes", |window| window.shows(of("emoji", &bell)));
    window.tab_to(of("emoji", &bell));
    window.press("enter");
    window.tab_to("soundboard-no-emoji");
    window.press("enter");
    window.until("no emoji", |window| {
        sound_named(window, "Chime").emoji.is_none()
    });
    window.until("the row is back", |window| {
        window.shows(of("listen", &bell))
    });
    window.tab_to(of("remove", &bell));
    window.press("enter");
    window.tab_to("soundboard-remove-confirm");
    window.press("enter");
    window.until("removed", |window| stored(window).is_empty());
}

/// Whether the drawn Listen of a sound is disabled.
fn listen_disabled(window: &mut Window, sound: &UserSound) -> Option<bool> {
    window.settle();
    junto_client::ui::record_controls();
    window.in_shell(|_, window, _| window.refresh());
    window.settle();
    let name = format!("board-listen-{}", sound.id);
    junto_client::ui::take_controls()
        .into_iter()
        .find(|control| control.name.as_ref() == name)
        .map(|control| control.disabled)
}

fn sound_named_opt(window: &mut Window, name: &str) -> bool {
    stored(window).iter().any(|sound| sound.name == name)
}

/// The texts that the window draws, in one string.
fn texts(window: &mut Window) -> String {
    crate::admin_pages::drawn_text(window)
        .into_iter()
        .map(|text| text.text.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The refusal that the section states, as the window holds it.
fn refusal(window: &mut Window) -> Option<String> {
    window.state.read_with(&window.cx, |state, _| {
        state
            .known_soundboard()
            .board
            .refused
            .as_ref()
            .map(|(_, reason)| reason.clone())
    })
}

/// Step 7b picture finding 2: a sound without an emoji shows the general sign of a sound in
/// its row, as the panel of a call does; a sound with an emoji shows its emoji.
#[gpui::test]
fn a_sound_without_an_emoji_shows_the_sign_of_a_sound_in_its_row(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    let board = UserSoundboard::new(data_dir(&mut window));
    let plain = board.add(&wav(400), "Plain", None).unwrap();
    let bell = board.add(&wav(400), "Bell", Some("🔔")).unwrap();
    open_section(&mut window);
    window.until("the sounds are listed", |window| {
        window.shows(of("row-emoji", &plain)) && window.shows(of("row-emoji", &bell))
    });
    assert!(window.shows(of("row-sign", &plain)));
    assert!(!window.shows(of("row-sign", &bell)));
}

/// The Soundboard volume that the window shows.
fn shown_volume(window: &mut Window) -> u8 {
    window.state.read_with(&window.cx, |state, _| {
        state.soundboard_listening().volume_percent
    })
}

/// The Soundboard volume of the file of the data directory.
fn stored_volume(window: &mut Window) -> u8 {
    SoundboardSettingsStore::new(data_dir(window))
        .load()
        .unwrap()
        .volume_percent
}

/// The section has the Soundboard volume with its line: full by default, moved from the
/// keyboard between none and full and never past them, written to its file and read again
/// after a restart.
#[gpui::test]
fn the_soundboard_volume_is_full_at_first_stays_between_none_and_full_and_after_a_restart(
    cx: &mut TestAppContext,
) {
    let (directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    window.until("the volume is drawn", |window| {
        window.shows("soundboard-volume-slider")
    });
    assert!(window.shows("soundboard-volume-help"));
    assert_eq!(junto_client::text::soundboard::VOLUME, "Soundboard volume");
    assert_eq!(
        junto_client::text::soundboard::VOLUME_HELP,
        "How loud other people's sounds play for you."
    );
    assert_eq!(shown_volume(&mut window), 100);
    assert_eq!(stored_volume(&mut window), 100);

    window.tab_to("soundboard-volume-slider");
    window.press("right right right");
    assert_eq!(shown_volume(&mut window), 100);
    window.press(&["left"; 110].join(" "));
    window.until("the volume is none, also in its file", |window| {
        shown_volume(window) == 0 && stored_volume(window) == 0
    });
    window.press(&["right"; 35].join(" "));
    window.until("the volume is 35 %, also in its file", |window| {
        shown_volume(window) == 35 && stored_volume(window) == 35
    });
    window.close();

    let mut window = open(cx, directory.path());
    assert_eq!(shown_volume(&mut window), 35);
    open_section(&mut window);
    window.until("the volume is drawn", |window| {
        window.shows("soundboard-volume-slider")
    });
    assert_eq!(shown_volume(&mut window), 35);
}

/// Presses the track of the Soundboard volume at `share` of its length and keeps the button
/// of the pointer pressed. Returns the point of the press.
fn press_volume_at(window: &mut Window, share: f32) -> gpui::Point<Pixels> {
    let point = volume_point(window, share);
    window.press_down_at(point, gpui::MouseButton::Left);
    point
}

/// The point of the track of the Soundboard volume at `share` of its length.
fn volume_point(window: &mut Window, share: f32) -> gpui::Point<Pixels> {
    let slider = bounds(window, "soundboard-volume-slider");
    // The value is written right of the track, in 52 pixels after a gap of 8.
    let track = slider.size.width - gpui::px(60.0);
    gpui::point(slider.left() + track * share, slider.center().y)
}

/// Moves the pointer with its button held to `share` of the track of the Soundboard volume,
/// and returns the volume that the window then shows. The first move starts the drag of
/// gpui, the second moves it.
fn drag_volume_to(window: &mut Window, share: f32) -> u8 {
    let point = volume_point(window, share);
    for x in [point.x - gpui::px(4.0), point.x] {
        window.move_pointer_pressed(gpui::point(x, point.y), gpui::MouseButton::Left);
    }
    shown_volume(window)
}

/// Moves the slider one step as its accessibility actions Increment and Decrement do: the
/// value changes without an event of the slider (`gpui_base::slider`). The test platform has
/// no way to send the action of a screen reader itself.
fn step_as_accessibility(window: &mut Window, by: f32) {
    let slider = window
        .in_shell(|shell, _, _| shell.soundboard_volume_slider())
        .expect("the slider is drawn");
    window.in_shell(move |_, w, cx| {
        slider.update(cx, |slider, cx| {
            let value = (slider.value().end() + by * slider.step_value())
                .clamp(slider.min_value(), slider.max_value());
            slider.set_value(value, w, cx);
        });
    });
}

/// Decrement and Increment of the accessibility change the volume of the window and of its
/// file by one step each, and a later drawing keeps the value.
#[gpui::test]
fn the_accessibility_actions_of_the_slider_change_and_store_the_volume(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    open_section(&mut window);
    window.tab_to("soundboard-volume-slider");
    step_as_accessibility(&mut window, -1.0);
    window.until_read(
        "the volume of the window and of its file",
        |window| (shown_volume(window), stored_volume(window)),
        |volumes| *volumes == (99, 99),
    );
    window.in_shell(|_, w, _| w.refresh());
    let slider = window
        .in_shell(|shell, _, _| shell.soundboard_volume_slider())
        .expect("the slider is drawn");
    assert_eq!(
        window.cx.read(|cx| slider.read(cx).value().end()),
        99.0,
        "a drawing keeps the value"
    );
    step_as_accessibility(&mut window, 1.0);
    window.until_read(
        "the volume of the window and of its file",
        |window| (shown_volume(window), stored_volume(window)),
        |volumes| *volumes == (100, 100),
    );
}

/// Tab brings the Soundboard volume into view below a list of sounds longer than the page of
/// a small window.
#[gpui::test]
fn tab_brings_the_soundboard_volume_into_view(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(720.0), gpui::px(600.0))));
    let board = UserSoundboard::new(data_dir(&mut window));
    for index in 1..=14 {
        board
            .add(&wav(100), &format!("Sound {index}"), None)
            .unwrap();
    }
    open_section(&mut window);
    window.until("the sounds are listed", |window| {
        window.state.read_with(&window.cx, |state, _| {
            matches!(&state.known_soundboard().user, Some(Ok(sounds)) if sounds.len() == 14)
        })
    });
    let scroll = window.in_shell(|shell, _, _| shell.settings_scroll_handle());
    let inside = |window: &mut Window| {
        let view = scroll.bounds();
        let slider = bounds(window, "soundboard-volume-slider");
        (
            view,
            slider,
            slider.top() >= view.top() && slider.bottom() <= view.bottom(),
        )
    };
    let (view, slider, shown) = inside(&mut window);
    assert!(
        !shown,
        "the slider starts below the view: {slider:?} {view:?}"
    );
    window.tab_to("soundboard-volume-slider");
    window.until_read(
        "the slider is in the view",
        |window| inside(window),
        |(_, _, shown)| *shown,
    );
}

/// A settings file that cannot be read stays as it is at quit when the person did not change
/// the volume: the window shows the defaults and writes nothing.
#[gpui::test]
fn a_settings_file_that_cannot_be_read_is_not_written_at_quit_without_a_change(
    cx: &mut TestAppContext,
) {
    let (directory, mut window) = named(cx, "Luca");
    let data = data_dir(&mut window);
    window.close();
    let file = data
        .root()
        .join(junto_client_core::soundboard_settings::SOUNDBOARD_SETTINGS_FILE);
    std::fs::write(&file, b"not the settings").unwrap();
    assert!(SoundboardSettingsStore::new(data).load().is_err());

    let mut window = open(cx, directory.path());
    window.cx.update(|window, _| window.activate_window());
    assert_eq!(shown_volume(&mut window), 100);
    window
        .cx
        .update(|_, cx| junto_client::app::save_drafts_at_quit(cx));
    assert_eq!(std::fs::read(&file).unwrap(), b"not the settings");

    open_section(&mut window);
    window.tab_to("soundboard-volume-slider");
    window.press("right");
    window.press("escape");
    assert!(!window.shows("settings-dialog"));
    window
        .cx
        .update(|_, cx| junto_client::app::save_drafts_at_quit(cx));
    assert_eq!(shown_volume(&mut window), 100);
    assert_eq!(std::fs::read(&file).unwrap(), b"not the settings");

    open_section(&mut window);
    window.tab_to("soundboard-volume-slider");
    window.press("left");
    window.until("a change is written", |window| {
        SoundboardSettingsStore::new(data_dir(window))
            .load()
            .is_ok_and(|stored| stored.volume_percent == 99)
    });
}

/// Drags a finger on the track of the Soundboard volume from `from` to `to` of its length,
/// without its end: gpui gives the slider the change without the keyboard focus.
fn touch_volume(window: &mut Window, from: f32, to: f32) {
    let slider = bounds(window, "soundboard-volume-slider");
    let track = slider.size.width - gpui::px(60.0);
    let at = |share: f32| gpui::point(slider.left() + track * share, slider.center().y);
    window.move_pointer(at(from));
    for (phase, share) in [
        (gpui::TouchPhase::Started, from),
        (gpui::TouchPhase::Moved, to),
    ] {
        window.dispatch(gpui::TouchDragEvent {
            phase,
            start_position: at(from),
            position: at(share),
        });
    }
}

/// The volumes that the writes of the Soundboard volume took, in their order.
fn record_writes(window: &mut Window) -> Arc<Mutex<Vec<u8>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    window.state.update(&mut window.cx, |state, _| {
        state.before_soundboard_volume_write(move |percent| {
            kept.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(percent);
        });
    });
    seen
}

fn writes(seen: &Mutex<Vec<u8>>) -> Vec<u8> {
    seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Holds the writes of the ordered background queue that are queued after this call, until
/// the returned value is dropped.
fn hold_writes(window: &mut Window) -> impl Sized + use<> {
    window.cx.update(|_, cx| AppState::hold_writes(cx))
}

/// Opens the section and waits for its Soundboard volume.
fn open_volume(window: &mut Window) {
    open_section(window);
    window.until("the volume is drawn", |window| {
        window.shows("soundboard-volume-slider")
    });
}

/// A drag of many moves while the first write of the volume waits on the queue: no other
/// write is queued, and that write takes the last volume of the drag, before its release.
#[gpui::test]
fn a_drag_while_the_first_write_waits_queues_no_other_and_ends_at_its_last_volume(
    cx: &mut TestAppContext,
) {
    let (_directory, mut window) = named(cx, "Luca");
    window.cx.update(|window, _| window.activate_window());
    open_volume(&mut window);
    let seen = record_writes(&mut window);
    let hold = hold_writes(&mut window);
    let pressed = press_volume_at(&mut window, 0.2);
    let mut shown = Vec::new();
    for step in 0..14 {
        shown.push(drag_volume_to(&mut window, 0.25 + 0.05 * step as f32));
    }
    let last = shown_volume(&mut window);
    assert!(last > 60 && last < 100, "{shown:?}");
    assert_eq!(stored_volume(&mut window), 100, "the write is held");
    drop(hold);
    window.run_tasks();
    assert_eq!(
        writes(&seen),
        vec![last],
        "the writes of a drag of {shown:?}"
    );
    assert_eq!(stored_volume(&mut window), last);
    window.release_at(pressed, gpui::MouseButton::Left);
    window.run_tasks();
    assert_eq!(stored_volume(&mut window), shown_volume(&mut window));
}

/// Stored 100, a change to 30 whose write waits on the queue, and a change back to 100: that
/// one write takes 100, and the file is made with 100.
#[gpui::test]
fn a_volume_changed_back_to_the_stored_one_while_a_write_waits_is_written(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    open_volume(&mut window);
    let file = data_dir(&mut window)
        .root()
        .join(junto_client_core::soundboard_settings::SOUNDBOARD_SETTINGS_FILE);
    assert!(!file.exists());
    assert_eq!(stored_volume(&mut window), 100);
    let seen = record_writes(&mut window);
    window.tab_to("soundboard-volume-slider");
    let hold = hold_writes(&mut window);
    window.press(&["left"; 70].join(" "));
    assert_eq!(shown_volume(&mut window), 30);
    window.press(&["right"; 70].join(" "));
    assert_eq!(shown_volume(&mut window), 100);
    assert!(writes(&seen).is_empty(), "the write is held");
    drop(hold);
    window.run_tasks();
    assert_eq!(writes(&seen), vec![100]);
    assert!(file.exists());
    assert_eq!(stored_volume(&mut window), 100);
}

/// Closes every layer that a case of the test left open.
fn close_layers(window: &mut Window) {
    for _ in 0..3 {
        if window.shows("settings-dialog")
            || window.shows("quick-switcher")
            || window.shows("admin")
        {
            window.press("escape");
        }
    }
    assert!(!window.shows("settings-dialog"));
}

/// A volume changed by a touch drag, which does not focus the slider, is written however the
/// settings go away while its write waits on the queue: Escape, the administration that
/// takes the place of the settings, the Quick Switcher and another section.
#[gpui::test]
fn a_volume_changed_without_the_focus_is_written_however_the_section_goes_away(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    window.cx.update(|window, _| window.activate_window());
    let server_id = window.view().selected.as_ref().unwrap().id;
    let mut results = Vec::new();
    for leave in [
        "escape",
        "administration",
        "quick switcher",
        "another section",
    ] {
        open_volume(&mut window);
        let before = stored_volume(&mut window);
        let (from, to) = if before > 50 { (0.9, 0.2) } else { (0.2, 0.9) };
        let hold = hold_writes(&mut window);
        touch_volume(&mut window, from, to);
        let moved = shown_volume(&mut window);
        assert!(moved.abs_diff(before) > 30, "{leave}: {before} to {moved}");
        let focused =
            window.in_shell(|shell, window, cx| shell.soundboard_volume_slider_focused(window, cx));
        assert!(!focused, "{leave}: the slider is not focused");
        match leave {
            "escape" => window.press("escape"),
            "administration" => window.in_shell(|shell, window, cx| {
                shell.open_admin(
                    AdminOpen::Server {
                        server_id,
                        page: AdminPage::JoinRequests,
                    },
                    window,
                    cx,
                )
            }),
            "quick switcher" => {
                window.press("secondary-k");
                assert!(window.shows("quick-switcher"), "{leave}");
            }
            _ => window.click_in_settings("settings-section-appearance"),
        }
        if leave != "another section" {
            assert!(!window.shows("settings-dialog"), "{leave}");
        }
        assert_eq!(
            stored_volume(&mut window),
            before,
            "{leave}: the write is held"
        );
        drop(hold);
        window.run_tasks();
        results.push((leave, moved, stored_volume(&mut window)));
        close_layers(&mut window);
    }
    for (leave, moved, stored) in &results {
        assert_eq!(stored, moved, "{leave}: {results:?}");
    }
}

/// A changed volume whose write waits on the queue is in its file after a quit at once, and
/// after the main window closes with "Keep running after close" off.
#[gpui::test]
fn a_changed_volume_is_written_at_a_quit_at_once_and_when_the_last_window_closes(
    cx: &mut TestAppContext,
) {
    let (_directory, mut window) = named(cx, "Luca");
    window.cx.update(|window, _| window.activate_window());
    let data = data_dir(&mut window);
    let stored = || {
        SoundboardSettingsStore::new(data.clone())
            .load()
            .unwrap()
            .volume_percent
    };
    open_volume(&mut window);
    let hold = hold_writes(&mut window);
    touch_volume(&mut window, 0.9, 0.3);
    let moved = shown_volume(&mut window);
    assert!(moved < 60, "{moved}");
    assert_eq!(stored(), 100);
    drop(hold);
    window
        .cx
        .update(|_, cx| junto_client::app::save_drafts_at_quit(cx));
    assert_eq!(stored(), moved, "after a quit at once");

    window.state.update(&mut window.cx, |state, cx| {
        state.set_keep_running_after_close(false, cx)
    });
    window.run_tasks();
    let hold = hold_writes(&mut window);
    touch_volume(&mut window, 0.3, 0.8);
    let again = shown_volume(&mut window);
    assert!(again > 60, "{again}");
    let state = window.state.downgrade();
    window.simulate(|cx| cx.simulate_keystrokes("secondary-w"));
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    drop(window);
    // The entities of a removed window are released when the application has handled the
    // removal, as `Window::close` waits for it.
    for _ in 0..3 {
        cx.update(|_| {});
    }
    assert!(state.upgrade().is_none(), "the state ends with its window");
    assert_eq!(stored(), moved, "the write is held");
    drop(hold);
    cx.update(junto_client::app::save_drafts_at_quit);
    assert_eq!(stored(), again, "after the last window closed");
}

/// A single click on the track and a single key press each write the volume once.
#[gpui::test]
fn a_single_click_and_a_single_key_each_write_the_volume_once(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    window.cx.update(|window, _| window.activate_window());
    open_volume(&mut window);
    let seen = record_writes(&mut window);
    let pressed = press_volume_at(&mut window, 0.5);
    window.release_at(pressed, gpui::MouseButton::Left);
    window.run_tasks();
    let clicked = shown_volume(&mut window);
    assert_ne!(clicked, 100);
    assert_eq!(writes(&seen), vec![clicked]);
    assert_eq!(stored_volume(&mut window), clicked);
    window.tab_to("soundboard-volume-slider");
    window.press("left");
    window.run_tasks();
    assert_eq!(writes(&seen), vec![clicked, clicked - 1]);
    assert_eq!(stored_volume(&mut window), clicked - 1);
}

/// After a settings file that could not be read, a change away from 100 and back to 100
/// writes 100.
#[gpui::test]
fn after_a_settings_file_that_cannot_be_read_a_change_back_to_full_is_written(
    cx: &mut TestAppContext,
) {
    let (directory, mut window) = named(cx, "Luca");
    let data = data_dir(&mut window);
    window.close();
    let file = data
        .root()
        .join(junto_client_core::soundboard_settings::SOUNDBOARD_SETTINGS_FILE);
    std::fs::write(&file, b"not the settings").unwrap();

    let mut window = open(cx, directory.path());
    assert_eq!(shown_volume(&mut window), 100);
    open_volume(&mut window);
    window.tab_to("soundboard-volume-slider");
    let hold = hold_writes(&mut window);
    window.press("left right");
    assert_eq!(shown_volume(&mut window), 100);
    drop(hold);
    window.run_tasks();
    assert_eq!(
        SoundboardSettingsStore::new(data)
            .load()
            .unwrap()
            .volume_percent,
        100
    );
}

/// The field of the name of the new sound, once the window made the section.
fn name_field(window: &mut Window) -> Option<gpui::EntityId> {
    window.in_shell(|shell, _, _| shell.board_name_field())
}

/// The first drawing of the section makes its parts, and the section opened again keeps them.
#[gpui::test]
fn the_first_drawing_of_the_section_makes_its_parts_once(cx: &mut TestAppContext) {
    let (_directory, mut window) = named(cx, "Luca");
    window.settle();
    assert_eq!(name_field(&mut window), None);
    open_volume(&mut window);
    let first = name_field(&mut window);
    assert!(first.is_some());
    window.until("the settings are closed", |window| {
        if window.shows("settings-dialog") {
            window.press("escape");
        }
        !window.shows("settings-dialog")
    });
    open_volume(&mut window);
    assert_eq!(name_field(&mut window), first);
}

/// Before any drawing of the section the name of the new sound is empty, and a chosen file
/// with a typed name holds that name.
#[gpui::test]
fn the_name_of_a_new_sound_is_kept_before_the_section_is_drawn(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let (_directory, mut window) = named(cx, "Luca");
    assert_eq!(window.in_shell(|shell, _, cx| shell.board_new_name(cx)), "");
    assert_eq!(name_field(&mut window), None);
    let file = write(files.path(), "Gong.wav", &wav(400));
    window.in_shell(move |shell, _, cx| shell.use_soundboard_file(file, cx));
    type_new_name(&mut window, "Bell");
    window.run_tasks();
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.board_new_name(cx)),
        "Bell"
    );
}

fn file_ready(window: &mut Window) -> bool {
    window.state.read_with(&window.cx, |state, _| {
        matches!(
            state.known_soundboard().board.import,
            Some(junto_client::state::board::Import::Ready(_))
        )
    })
}

/// Chooses Gong.wav, types Bell before the section is drawn, while the file is read or after
/// it was read, and draws the section with the file read; then chooses Horn.wav.
fn type_before_the_first_drawing(cx: &mut TestAppContext, typed_when_read: bool) {
    let files = tempfile::tempdir().unwrap();
    let (_directory, mut window) = named(cx, "Luca");
    let gong = write(files.path(), "Gong.wav", &wav(400));
    window.in_shell(move |shell, _, cx| shell.use_soundboard_file(gong, cx));
    if typed_when_read {
        window.until("the file is read", file_ready);
    }
    type_new_name(&mut window, "Bell");
    window.until("the file is read", file_ready);
    assert!(!window.shows("soundboard-new"));
    open_section(&mut window);
    window.until("the form of the new sound", |window| {
        window.shows("soundboard-new")
    });
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.board_new_name(cx)),
        "Bell"
    );
    choose(&mut window, write(files.path(), "Horn.wav", &wav(400)));
    window.until("the form of the new file", |window| {
        window.shows("soundboard-new")
    });
    assert_eq!(
        window.in_shell(|shell, _, cx| shell.board_new_name(cx)),
        "Horn"
    );
}

/// A name typed while the chosen file is read, before any drawing of the section, stays in
/// the field when the section draws the file; a file chosen after it brings its own name.
#[gpui::test]
fn a_name_typed_while_the_file_is_read_stays_at_the_first_drawing(cx: &mut TestAppContext) {
    type_before_the_first_drawing(cx, false);
}

/// A name typed after the chosen file was read, before any drawing of the section, stays in
/// the field when the section draws the file; a file chosen after it brings its own name.
#[gpui::test]
fn a_name_typed_after_the_file_was_read_stays_at_the_first_drawing(cx: &mut TestAppContext) {
    type_before_the_first_drawing(cx, true);
}

/// The page "Soundboard" of the administration, used alone to add a sound with an emoji and
/// to rename it, makes no part of the section "Soundboard" of the settings.
#[gpui::test]
fn the_sounds_page_of_the_administration_makes_no_part_of_the_section(cx: &mut TestAppContext) {
    use junto_client_core::protocol::ServerPermission;

    use crate::admin_pages::{click_in_page, grant_server, open_page};

    let files = tempfile::tempdir().unwrap();
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let account = window.view().person.account_id.unwrap();
    grant_server(
        &world,
        &admin.handle,
        account,
        ServerPermission::ManageSoundboard,
    );
    let server_id = admin.handle.id();
    window.until("the member holds the permission", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state
                .server(server_id)
                .and_then(|server| server.live().view().model)
                .is_some_and(|model| {
                    model
                        .account
                        .server_permissions
                        .contains(&ServerPermission::ManageSoundboard)
                })
        })
    });
    window.open_administration();
    open_page(&mut window, "admin-nav-soundboard", |window| {
        window.shows("admin-sounds-empty")
    });
    let file = write(files.path(), "Fanfare.wav", &wav(800));
    window.in_shell(move |shell, _, cx| shell.use_server_sound_file(file, cx));
    window.until("the form of the new sound", |window| {
        window.shows("admin-sound-name")
    });
    click_in_page(&mut window, "admin-sound-new-emoji");
    window.type_into("find-emoji", "trumpet");
    click_in_page(&mut window, "emoji:🎺");
    window.until("the form is back", |window| {
        window.shows("admin-sound-name")
    });
    click_in_page(&mut window, "admin-form-send");
    let listed = || world.run(admin.handle.api().server_sounds()).unwrap();
    window.until("the server holds the sound", |_| listed().len() == 1);
    let fanfare = listed().remove(0);
    assert_eq!(fanfare.emoji.as_deref(), Some("🎺"));
    click_in_page(
        &mut window,
        selector(format!("admin-sound-rename:{}", fanfare.id)),
    );
    window.in_shell(|shell, w, cx| shell.type_admin_name("Trumpet", w, cx));
    click_in_page(&mut window, "admin-form-send");
    window.until("renamed on the server", |_| listed()[0].name == "Trumpet");
    let parts = window.in_shell(|shell, _, _| shell.soundboard_parts());
    assert!(!parts.section && !parts.volume, "{parts:?}");
}
