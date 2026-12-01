//! The sound that a new share starts with: the setting, the last choice of the person and
//! what the system offers (ADR 0502, ADR 0738).

use gpui::TestAppContext;
use junto_client::shell::share::{ShareTab, SoundKind};
use junto_client_core::voice::{
    ChosenShareSound, ShareStartSound, SharedApplication, VoiceSettings, VoiceStore,
};
use junto_media::share::synthetic::{PLAYER, SyntheticCapture};
use junto_media::share::{ApplicationId, ApplicationSource, PictureSource, SoundChoice};

use crate::calls::{connected_call, voice_channel, voice_file};
use crate::harness::{Window, World, member};

const SCREEN: PictureSource = PictureSource::Display(1);

fn player() -> ChosenShareSound {
    ChosenShareSound::Application(SharedApplication {
        // The process of an earlier start of the application.
        process_id: PLAYER + 1_000,
        identity: "example.player".to_owned(),
        name: "Player".to_owned(),
    })
}

/// Opens the dialog of a share in a call, with the settings of the person.
pub(crate) fn open_dialog(window: &mut Window, voice: VoiceSettings) {
    let call = connected_call(window, "Daily");
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
        voice,
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_media_fixture(media, cx));
    });
    window.settle();
    window.click("call-share");
    window.until("the dialog lists the sources", |window| {
        window.shows("share-sources")
    });
}

fn choice(window: &mut Window) -> Option<(PictureSource, SoundChoice)> {
    window.in_shell(|shell, _, _| shell.share_picker_choice())
}

fn close_dialog(window: &mut Window) {
    window.click("share-cancel");
    assert!(!window.shows("share-picker"));
}

/// Waits until every write of the sound settings before this call is in the file: the window
/// writes them in order.
fn writes_done(window: &mut Window, store: &VoiceStore) {
    let rate = if store.load().unwrap().share_frame_rate == 60 {
        15
    } else {
        60
    };
    window.state.update(&mut window.cx, |state, cx| {
        state.set_share_frame_rate(rate, cx)
    });
    window.until("the writes are done", |_| {
        store.load().unwrap().share_frame_rate == rate
    });
}

fn store(directory: &std::path::Path) -> VoiceStore {
    VoiceStore::new(junto_client_core::paths::DataDir::open(directory.join("junto")).unwrap())
}

fn starts_with(
    window: &mut Window,
    setting: ShareStartSound,
    last: Option<ChosenShareSound>,
    expected: SoundChoice,
) {
    open_dialog(
        window,
        VoiceSettings {
            share_start_sound: setting,
            last_share_sound: last.clone(),
            ..VoiceSettings::default()
        },
    );
    // The only screen and the sound are chosen: "Share" is the second click.
    assert_eq!(
        choice(window),
        Some((SCREEN, expected)),
        "{setting:?} {last:?}"
    );
    close_dialog(window);
}

#[gpui::test]
fn the_share_dialog_starts_with_the_sound_of_the_setting_or_of_the_last_choice(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");

    let of_player = || SoundChoice::Application(SyntheticCapture::player());
    let last = ShareStartSound::LastChoice;
    starts_with(&mut window, last, None, SoundChoice::None);
    starts_with(
        &mut window,
        last,
        Some(ChosenShareSound::None),
        SoundChoice::None,
    );
    starts_with(
        &mut window,
        last,
        Some(ChosenShareSound::System),
        SoundChoice::System,
    );
    starts_with(&mut window, last, Some(player()), of_player());
    for stored in [None, Some(ChosenShareSound::System), Some(player())] {
        starts_with(
            &mut window,
            ShareStartSound::NoSound,
            stored.clone(),
            SoundChoice::None,
        );
        starts_with(
            &mut window,
            ShareStartSound::SystemSound,
            stored,
            SoundChoice::System,
        );
    }

    // The application has no window any more, or is another program with its name.
    let listed = window.capture.listed();
    let mut gone = listed.clone();
    gone.applications.clear();
    window.capture.set_sources(gone);
    starts_with(&mut window, last, Some(player()), SoundChoice::None);
    let mut other = listed.clone();
    other.applications[0].id.bundle_id = "example.other".to_owned();
    window.capture.set_sources(other);
    starts_with(&mut window, last, Some(player()), SoundChoice::None);

    // Two starts of the program, of which neither is the stored process: none is chosen.
    let mut two = listed.clone();
    two.applications.push(ApplicationSource {
        id: ApplicationId {
            process_id: PLAYER + 1,
            bundle_id: "example.player".to_owned(),
        },
        name: "Player".to_owned(),
    });
    window.capture.set_sources(two);
    starts_with(&mut window, last, Some(player()), SoundChoice::None);

    // The system cannot capture all system sound: the choice is not offered, and the dialog
    // states why.
    let mut silent = listed;
    silent.system_sound = false;
    window.capture.set_sources(silent);
    for (setting, stored) in [
        (last, Some(ChosenShareSound::System)),
        (ShareStartSound::SystemSound, None),
    ] {
        open_dialog(
            &mut window,
            VoiceSettings {
                share_start_sound: setting,
                last_share_sound: stored,
                ..VoiceSettings::default()
            },
        );
        assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::None)));
        assert!(window.shows("share-system-sound-missing"));
        // "No sound" and "One application".
        assert!(window.shows("share-sound-1") && !window.shows("share-sound-2"));
        // Nor does a shared application bring its sound in the place of the missing one.
        window.in_shell(|shell, _, cx| {
            shell.pick_share_tab(ShareTab::Application, cx);
            shell.pick_share_picture(PictureSource::Application(PLAYER), cx);
        });
        assert_eq!(
            choice(&mut window),
            Some((PictureSource::Application(PLAYER), SoundChoice::None))
        );
        close_dialog(&mut window);
    }
}

/// The sound that the person picked is kept for the next share at "Share", and in the file.
/// A sound that the dialog gave is not a choice of the person: it replaces none.
#[gpui::test]
fn the_sound_that_the_person_chose_is_kept_at_the_start_of_the_share(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let store = store(directory.path());

    // A sound that is chosen and cancelled is not kept.
    open_dialog(&mut window, VoiceSettings::default());
    window.click("share-sound-1");
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::System)));
    close_dialog(&mut window);
    open_dialog(&mut window, VoiceSettings::default());
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::None)));
    assert!(!voice_file(directory.path()).exists());

    window.click("share-sound-1");
    window.click("start-share");
    window.until("the choice is stored", |_| {
        store.load().unwrap().last_share_sound == Some(ChosenShareSound::System)
    });
    open_dialog(&mut window, store.load().unwrap());
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::System)));
    close_dialog(&mut window);

    // System sound is missing for one share: its "No sound" does not replace the choice.
    let listed = window.capture.listed();
    let mut silent = listed.clone();
    silent.system_sound = false;
    window.capture.set_sources(silent);
    open_dialog(&mut window, store.load().unwrap());
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::None)));
    window.click("start-share");
    writes_done(&mut window, &store);
    window.capture.set_sources(listed);
    open_dialog(&mut window, store.load().unwrap());
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::System)));

    // The application that the person picks with a screen.
    window.click("share-sound-2");
    window.in_shell(|shell, _, cx| shell.pick_share_application(SyntheticCapture::player(), cx));
    window.click("start-share");
    window.until("the application is stored", |_| {
        store.load().unwrap().last_share_sound
            == Some(ChosenShareSound::Application(SharedApplication {
                process_id: PLAYER,
                identity: "example.player".to_owned(),
                name: "Player".to_owned(),
            }))
    });
    open_dialog(&mut window, store.load().unwrap());
    assert_eq!(
        choice(&mut window),
        Some((SCREEN, SoundChoice::Application(SyntheticCapture::player())))
    );
    // "No sound" is a choice of the person too.
    window.in_shell(|shell, _, cx| shell.pick_share_sound(SoundKind::None, cx));
    window.click("start-share");
    window.until("no sound is stored", |_| {
        store.load().unwrap().last_share_sound == Some(ChosenShareSound::None)
    });

    // The sound that the dialog gives a shared application is not kept.
    open_dialog(&mut window, store.load().unwrap());
    window.in_shell(|shell, _, cx| {
        shell.pick_share_tab(ShareTab::Application, cx);
        shell.pick_share_picture(PictureSource::Application(PLAYER), cx);
    });
    assert_eq!(
        choice(&mut window),
        Some((
            PictureSource::Application(PLAYER),
            SoundChoice::Application(SyntheticCapture::player())
        ))
    );
    window.click("start-share");
    writes_done(&mut window, &store);
    open_dialog(&mut window, store.load().unwrap());
    assert_eq!(choice(&mut window), Some((SCREEN, SoundChoice::None)));
    close_dialog(&mut window);
}

/// The setting of the start sound in "Voice and video" is stored, and offers system sound
/// when the system can capture it.
#[gpui::test]
fn the_settings_choose_the_sound_that_a_new_share_starts_with(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Harbor");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Reader");
    let store = store(directory.path());
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    window.until("system sound is offered", |window| {
        window.shows("share-start-sound-2")
    });
    assert!(!window.shows("share-start-sound-missing"));
    for (selector, sound) in [
        ("share-start-sound-2", ShareStartSound::SystemSound),
        ("share-start-sound-1", ShareStartSound::NoSound),
        ("share-start-sound-0", ShareStartSound::LastChoice),
        ("share-start-sound-2", ShareStartSound::SystemSound),
    ] {
        window.click_in_settings(selector);
        window.until("the setting is stored", |_| {
            store.load().unwrap().share_start_sound == sound
        });
    }

    // Without system sound the choice is not offered, the section states why, and the
    // stored setting stays.
    let mut silent = window.capture.listed();
    silent.system_sound = false;
    window.capture.set_sources(silent);
    window.click("settings-section-sounds");
    window.click("settings-section-voice-and-video");
    window.until("system sound is not offered", |window| {
        !window.shows("share-start-sound-2") && window.shows("share-start-sound-missing")
    });
    assert!(window.shows("share-start-sound-1"));
    assert_eq!(
        store.load().unwrap().share_start_sound,
        ShareStartSound::SystemSound
    );
}
