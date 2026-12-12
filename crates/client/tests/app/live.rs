//! A call in the window, with a real media server (ADR 0902). The microphone of each side
//! is a tone and its output a sink that measures: no test opens a real device. The tests
//! are ignored in the plain run and run with:
//!
//! ```sh
//! tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh \
//!     cargo test -p junto-client --test app live:: -- --ignored
//! ```

use std::time::Duration;

use gpui::{Modifiers, TestAppContext};
use junto_client::shell::call::CallTab;
use junto_client::state::view::{
    ChannelRow, Microphone, MicrophoneButton, MicrophoneLine, Occupant, OwnShare, Presence,
    Relation, ShareStage, SoundWarning,
};
use junto_client_core::protocol::WorkspacePermission;
use junto_client_core::protocol::call::{BlockReason, CallPlace, ShareAudio};
use junto_client_core::protocol::ids::ChannelId;
use junto_client_core::protocol::roles::UpdateWorkspaceRole;
use junto_client_core::protocol::structure::ChannelKind;
use junto_media::calls::{CallTarget, Phase};
use junto_media::engine::ShareId;
use junto_media::share::synthetic::SyntheticCapture;
use junto_media::share::{
    CaptureError, CaptureRequest, PictureSource, Resolution, ScreenAccess, ShareKind, ShareQuality,
    SoundChoice,
};

use crate::calls::{voice_channel, voice_file};
use crate::harness::{
    ABSENT_DBFS, ADMIN_TONE_HZ, Admin, Caller, HEARD_DBFS, PATIENCE, WINDOW_TONE_HZ, Window, World,
    heard, member,
};

mod camera_view;
mod cameras;
mod channels;
mod detached;
mod device_checks;
mod direct;
mod groups;
mod lines;
mod muted_speech;
#[cfg(all(target_os = "macos", feature = "native-device-tests"))]
mod native_share;
mod permissions;
mod pinning;
mod profile_cards;
mod received;
mod rules;
mod share_controls;
mod sound_help;
mod soundboard;
mod stopping;
mod tones;
mod tray;
mod voice_status;
#[cfg(target_os = "windows")]
mod windows_own_share;
#[cfg(target_os = "windows")]
mod windows_share;

/// The voice channel of the tests. A new server has a voice channel of its own beside it.
const ROOM: &str = "Daily";

fn room(window: &mut Window) -> ChannelRow {
    window
        .channels()
        .into_iter()
        .find(|row| row.kind == ChannelKind::Voice && row.name == ROOM)
        .unwrap()
}

/// Which side of the call hears: the window hears the tone of the administrator, and the
/// administrator the tone of the window.
#[derive(Debug, Clone, Copy)]
enum Hears {
    Window,
    Administrator,
}

/// What a sink was given in the last 600 ms: one character for each 10 ms, the oldest
/// first, a number sign for sound and a point for silence.
fn sink_line(sound: &junto_media::audio::synthetic::SyntheticHost) -> String {
    let (played, _) = sound.played(Duration::from_millis(600));
    played
        .as_chunks::<480>()
        .0
        .iter()
        .map(|part| {
            if junto_media::audio::synthetic::level(part) > -40.0 {
                '#'
            } else {
                '.'
            }
        })
        .collect()
}

/// What both engines know of the sound at this moment, for an assertion that failed.
fn sound_report(world: &World, window: &mut Window, caller: &Caller) -> String {
    let sinks = (sink_line(&window.sound), sink_line(&caller.sound));
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let line = |check: Option<_>| match check {
        Some(check) => format!("{check}"),
        None => "  no call".to_owned(),
    };
    let checks = (
        line(world.run(calls.sound_check())),
        line(world.run(caller.calls.sound_check())),
    );
    format!(
        "each character is 10 ms of the last 600 ms, the oldest first\n\
         the sink of the window:        {}\nthe window:\n{}\n\
         the sink of the administrator: {}\nthe administrator:\n{}",
        sinks.0, checks.0, sinks.1, checks.1
    )
}

/// Waits until one side hears the other, and fails with what both engines know when the
/// tone does not come. A single reading would also fail on a moment in which the threads
/// of the test did not run: the half second that it measures then holds that gap.
#[track_caller]
fn until_hears(world: &World, window: &mut Window, caller: &Caller, side: Hears, after: &str) {
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        window.run_tasks();
        let level = match side {
            Hears::Window => heard(&window.sound, ADMIN_TONE_HZ),
            Hears::Administrator => heard(&caller.sound, WINDOW_TONE_HZ),
        };
        if level > HEARD_DBFS {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "after {PATIENCE:?} {side:?} hears the other tone at {level} dBFS {after}\n{}",
            sound_report(world, window, caller)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn occupants(window: &mut Window) -> Vec<Occupant> {
    room(window)
        .voice
        .map(|voice| voice.occupants)
        .unwrap_or_default()
}

fn own(window: &mut Window) -> Option<Occupant> {
    occupants(window)
        .into_iter()
        .find(|occupant| occupant.is_self)
}

/// A steady tone passes unchanged only without the processing of a voice: the person turns
/// the three parts off in the settings of the application.
fn turn_processing_off(window: &mut Window) {
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    for part in ["echo-cancellation", "noise-suppression", "automatic-gain"] {
        window.click_in_settings(part);
    }
    window.until("the processing is off", |window| {
        let voice = window
            .state
            .read_with(&window.cx, |state, _| state.voice().clone());
        !voice.echo_cancellation && !voice.noise_suppression && !voice.automatic_gain
    });
    window.press("escape");
}

/// The administrator enters a call. The server lists a person when its admission check
/// has seen the device in the room, and the person acts as one inside from then on
/// (ADR 0517): the function returns then.
fn enter(world: &World, caller: &Caller, target: CallTarget) {
    world.run(caller.calls.join(target)).unwrap();
    let listed = || {
        caller.handle.live().view().model.is_some_and(|model| {
            model
                .call_at(&target.place)
                .is_some_and(|call| call.participant(model.account.id).is_some())
        })
    };
    let deadline = std::time::Instant::now() + PATIENCE;
    while !listed() {
        assert!(
            std::time::Instant::now() < deadline,
            "after {PATIENCE:?} the server does not list the administrator in the call"
        );
        world.run(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
}

/// A second voice channel of the server, and its place as the target of a join.
fn second_room(world: &World, admin: &Admin, window: &mut Window, name: &str) -> CallTarget {
    voice_channel(world, admin, window, name);
    let workspace_id = window.view().workspace().unwrap().id;
    let row = window
        .channels()
        .into_iter()
        .find(|row| row.kind == ChannelKind::Voice && row.name == name)
        .unwrap();
    CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: row.id,
        },
    }
}

fn channel_of(target: &CallTarget) -> ChannelId {
    let CallPlace::Channel { channel_id, .. } = target.place else {
        unreachable!("a voice channel");
    };
    channel_id
}

/// The administrator moves the person of the window from one voice channel to another,
/// and the device of the person enters the call of the destination. The window is not
/// drawn meanwhile: it shows the first call, and its controls are the ones that were
/// drawn for the first call.
fn moved_without_a_drawing(
    world: &World,
    admin: &Admin,
    window: &Window,
    from: &CallTarget,
    to: &CallTarget,
) {
    let (calls, member) = window.state.read_with(&window.cx, |state, _| {
        (
            state.calls().clone(),
            state.view().person.account_id.unwrap(),
        )
    });
    world
        .run(
            admin
                .handle
                .api()
                .move_participant(channel_of(from), member, channel_of(to)),
        )
        .unwrap();
    let deadline = std::time::Instant::now() + PATIENCE;
    while !calls
        .view()
        .call
        .is_some_and(|call| call.target.place == to.place && call.phase == Phase::Connected)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "after {PATIENCE:?} the device is not in the call of the destination: {:?}",
            calls.view()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Reads the calls of the window for a time in which a camera or a share would have
/// started, and requires that `holds` the whole time.
#[track_caller]
fn stays(window: &mut Window, what: &str, holds: impl Fn(&junto_media::calls::CallsView) -> bool) {
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let end = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < end {
        window.run_tasks();
        let view = calls.view();
        assert!(
            holds(&view),
            "this did not hold: {what}; the calls: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn a_person_joins_a_call_in_the_window_speaks_hears_mutes_and_leaves(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    turn_processing_off(&mut window);
    let (server_id, workspace_id) = {
        let view = window.view();
        (
            view.selected.as_ref().unwrap().id,
            view.workspace().unwrap().id,
        )
    };
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    assert_eq!(server_id, target.server_id);

    // The administrator is in the call. The window lists the person with the mark of the
    // server, and offers the call.
    enter(&world, &caller, target);
    window.until("the person is listed", |window| {
        occupants(window)
            .first()
            .is_some_and(|occupant| occupant.name.as_deref() == Some("Ada"))
    });
    window.click_channel(ROOM);
    assert!(window.shows("join-call") && !window.shows("call-strip"));
    assert_eq!(occupants(&mut window)[0].level, None);

    // The person joins: the stage, the strip of the call and the panel appear.
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    assert!(window.shows("call-stage") && window.shows("call-strip"));
    assert!(window.shows("call-panel") && window.shows("leave-call"));
    assert!(!window.shows("join-call") && !window.shows("members-button"));
    let view = window.view();
    let strip = view.call.clone().unwrap();
    assert_eq!(strip.name.as_deref(), Some(ROOM));
    assert!(strip.shown);
    assert_eq!(
        view.workspace()
            .unwrap()
            .channel
            .as_ref()
            .unwrap()
            .voice
            .as_ref()
            .unwrap()
            .relation,
        Relation::Inside
    );

    // Each side hears the tone of the other, and the window shows the measured levels.
    window.until("the window hears the administrator", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) > HEARD_DBFS
    });
    window.until("the administrator hears the window", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });
    window.until("the levels are shown", |window| {
        let people = occupants(window);
        people.len() == 2
            && people.iter().all(|occupant| {
                occupant.presence == Presence::Here
                    && occupant.level.is_some_and(|level| level >= 3)
                    && occupant.microphone == Microphone::Open { speaking: true }
            })
    });
    let ada = occupants(&mut window)
        .into_iter()
        .find(|occupant| !occupant.is_self)
        .unwrap();
    window.until("the call time runs", |window| {
        // The clock of the window is the clock of the test platform.
        window.cx.executor().advance_clock(Duration::from_secs(1));
        window
            .view()
            .call
            .is_some_and(|call| call.elapsed.is_some_and(|elapsed| elapsed.as_secs() >= 1))
    });
    assert!(window.shows("call-time"));

    // The microphone button closes the microphone: the other side hears nothing, and the
    // lists show the closed microphone.
    window.click("microphone");
    window.until("the administrator hears nothing", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS
    });
    window.until("the closed microphone is shown", |window| {
        window.view().controls.microphone == MicrophoneButton::Muted
            && own(window).is_some_and(|own| own.microphone == Microphone::Closed)
    });
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Window,
        "after the microphone of the window was closed",
    );
    window.click("microphone");
    window.until("the administrator hears the window again", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });

    // The sound button turns the sound of the call off for this person only, and mutes the
    // microphone of the window with it (the default setting, ADR 0739); the sound on opens
    // the microphone again.
    window.click("sound-output");
    window.until("the window plays nothing", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) < ABSENT_DBFS
    });
    window.until("the administrator hears nothing of the window", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS
    });
    window.click("sound-output");
    window.until("the window plays the call again", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) > HEARD_DBFS
    });
    window.until("the administrator hears the window again", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });
    // With the setting off, the sound off is for this person only: the administrator still
    // hears the window.
    window.state.update(&mut window.cx, |state, cx| {
        state.set_sound_off_mutes(false, cx)
    });
    window.click("sound-output");
    window.until("the window plays nothing", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) < ABSENT_DBFS
    });
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Administrator,
        "after the sound of the window was turned off with the setting off",
    );
    window.click("sound-output");
    window.until("the window plays the call again", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) > HEARD_DBFS
    });
    window.state.update(&mut window.cx, |state, cx| {
        state.set_sound_off_mutes(true, cx)
    });

    // The members of the call, and the volume of one person: the arrow keys change it.
    window.click("call-tab-members");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.call_tab()),
        CallTab::Members
    );
    let row: &'static str = Box::leak(format!("call-member:{}", ada.account_id).into_boxed_str());
    // The volume of a person is in the menu of the person, not on the row (ADR 0735).
    assert!(window.shows(row) && !window.shows_named(format!("volume:{}", ada.account_id)));
    // One menu of a person in a call: the row of the list, the tile and the row of the
    // channel give the same items in the same order (ADR 0735).
    let mut menus = Vec::new();
    for target in [
        format!("call-member:{}", ada.account_id),
        format!("call-tile:{}", ada.account_id),
        format!("occupant:{}", ada.account_id),
    ] {
        window.right_click_named(target.clone());
        assert!(window.shows("account-menu"), "{target}");
        menus.push((target, person_menu_items(&mut window)));
        window.press("escape");
    }
    assert!(menus[0].1.contains(&"call-menu-volume"), "{menus:?}");
    for (target, items) in &menus[1..] {
        assert_eq!(items, &menus[0].1, "{target}");
    }
    let full = heard(&window.sound, ADMIN_TONE_HZ);
    window.right_click_named(format!("call-member:{}", ada.account_id));
    let slider = "call-menu-volume";
    // A click on the track sets the volume of that place, and takes the keyboard focus.
    window.click(slider);
    window.press(&["left"; 20].join(" "));
    window.until("the volume is none", |window| {
        occupants(window)
            .iter()
            .any(|occupant| !occupant.is_self && occupant.volume == 0)
    });
    window.until("the administrator is not played", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) < ABSENT_DBFS
    });
    window.press("right right right right right");
    window.until("the volume is half", |window| {
        occupants(window)
            .iter()
            .any(|occupant| !occupant.is_self && occupant.volume == 50)
    });
    window.until("the administrator is quieter", |window| {
        (full - heard(&window.sound, ADMIN_TONE_HZ) - 6.0).abs() < 2.0
    });
    window.press("escape");

    // The devices during the call: the settings button of the call opens the settings of the
    // application at "Voice and video". Their input level is the level of the call's own
    // microphone, they open no test, and a device chosen there is used by the call at once
    // (ADR 0735).
    window.open_call_devices();
    assert!(window.shows("settings-page-settings-section-voice-and-video"));
    window.until(
        "the settings show the level of the call's microphone",
        |window| {
            window
                .view()
                .lists()
                .and_then(|lists| lists.call.clone())
                .is_some_and(|panel| {
                    panel.audio.microphone == MicrophoneLine::Running
                        && panel.audio.inputs.len() == 2
                })
                && window.shows("device-check-input-level")
                && window
                    .state
                    .read_with(&window.cx, |state, _| state.shown_levels().input > 5)
        },
    );
    assert!(!window.shows("test-microphone") && !window.shows("preview-camera"));
    assert!(window.shows("microphone-access"));
    let chosen = window
        .state
        .read_with(&window.cx, |state, _| {
            state.audio_device_choices(true)[1].id.clone()
        })
        .expect("a listed microphone");
    let opened = window.sound.opened_inputs().len();
    window.click_in_settings("input-device");
    assert!(window.shows("check-device-menu"));
    window.click("check-device-item-1");
    window.until("the call opens the chosen microphone", |window| {
        let inputs = window.sound.opened_inputs();
        inputs.len() > opened
            && inputs.last() == Some(&Some(junto_media::audio::DeviceId(chosen.clone())))
    });
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Administrator,
        "after the microphone was changed in the settings",
    );
    window.press("escape");
    window.until("the settings are closed", |window| {
        !window.shows("settings-dialog")
    });

    // The call goes on while another channel is shown, and the strip leads back to it.
    window.click_channel("general");
    assert!(window.shows("call-strip") && !window.shows("call-stage"));
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Administrator,
        "after another channel was shown",
    );
    window.click("show-call");
    window.until("the call is shown again", |window| {
        window.shows("call-stage")
    });

    // Leave: the strip and the stage go, and the other side hears nothing.
    window.click("leave-call");
    window.until("the call has ended", |window| {
        window.view().call.is_none() && !window.shows("call-strip")
    });
    assert!(window.shows("join-call"));
    assert_eq!(window.view().call_notice, None);
    window.until("the administrator hears nothing", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS
    });
    window.until("the window is listed no more", |window| {
        own(window).is_none() && occupants(window).len() == 1
    });
    world.run(caller.calls.leave());
}

#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn the_chat_of_a_call_is_read_when_its_tab_is_shown(cx: &mut TestAppContext) {
    use junto_client_core::model::PlaceId;
    use junto_client_core::protocol::message::{Block, Document, Inline, SendMessage};

    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    turn_processing_off(&mut window);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    // The person looks at the window: what it shows at the end of a list is read.
    window.cx.update(|window, _| window.activate_window());
    window.until("the chat is drawn and read", |window| {
        window.shows("feed") && !room(window).unread.any()
    });

    // The panel shows the members. A message that arrives now is not shown.
    window.click("call-tab-members");
    assert!(!window.shows("feed"));
    let message = SendMessage {
        document: Document {
            blocks: vec![Block::Paragraph {
                content: vec![Inline::Text {
                    text: "during the call".to_owned(),
                    marks: Vec::new(),
                }],
            }],
        },
        reply_to: None,
        attachments: Vec::new(),
        comment: None,
    };
    let place = PlaceId::Channel(room(&mut window).id);
    world
        .run(admin.handle.api().send_message(place, &message))
        .unwrap();
    window.until("the message is counted", |window| {
        room(window).unread.messages == 1
    });
    // A list that is shown sends its read position within a second. This one is not
    // shown, and the message stays unread.
    let later = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < later {
        assert_eq!(
            room(&mut window).unread.messages,
            1,
            "a message that was not shown was read"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The chat tab shows the message: it is read.
    window.click("call-tab-chat");
    window.until("the message is read", |window| {
        window.shows("feed") && !room(window).unread.any()
    });
}

#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn push_to_talk_and_a_block_of_a_moderator_in_the_window(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    turn_processing_off(&mut window);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    enter(
        &world,
        &caller,
        CallTarget {
            server_id: admin.handle.id(),
            place: CallPlace::Channel {
                workspace_id,
                channel_id: voice.id,
            },
        },
    );

    // Push-to-talk with the Control key, chosen in the settings.
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    window.click_in_settings("input-mode-1");
    window.click_in_settings("confirm-push-to-talk");
    window.until("the key is shown", |window| window.shows("talk-key"));
    window.state.update(&mut window.cx, |state, cx| {
        state.set_talk_keys(junto_client_core::voice::TalkKey::Control.combo(), cx);
    });
    window.press("escape");
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    window.until("the window hears the administrator", |window| {
        heard(&window.sound, ADMIN_TONE_HZ) > HEARD_DBFS
    });
    assert!(heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS);
    // The call strip states the mode and its key.
    assert!(window.shows("input-mode-mark"));

    let held = Modifiers {
        control: true,
        ..Modifiers::none()
    };
    window.simulate(|cx| cx.simulate_modifiers_change(held));
    window.until("the key sends the microphone", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });
    // The other modifier key is not the key.
    window.simulate(|cx| {
        cx.simulate_modifiers_change(Modifiers {
            alt: true,
            ..Modifiers::none()
        })
    });
    window.until("the release ends it", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS
    });
    window.simulate(|cx| cx.simulate_modifiers_change(held));
    window.until("the key sends again", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });

    // A moderator closes the microphone: the button is held, a line says who did it, and
    // the key sends nothing.
    let own_id = own(&mut window).unwrap().account_id;
    world
        .run(admin.handle.api().block_microphone(voice.id, own_id))
        .unwrap();
    window.until("the block is shown", |window| {
        window.view().controls.microphone == MicrophoneButton::Held
    });
    assert_eq!(
        window.view().controls.warning,
        Some(SoundWarning::MicrophoneHeld {
            reason: BlockReason::Moderator,
            by: Some("Ada".to_owned()),
        })
    );
    assert!(window.shows("sound-warning"));
    assert_eq!(
        own(&mut window).unwrap().microphone,
        Microphone::Held(BlockReason::Moderator)
    );
    window.until("the administrator hears nothing", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) < ABSENT_DBFS
    });
    // A click on the held button changes nothing.
    window.click("microphone");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(window.view().controls.microphone, MicrophoneButton::Held);

    world
        .run(admin.handle.api().unblock_microphone(voice.id, own_id))
        .unwrap();
    window.until("the block is gone", |window| {
        window.view().controls.microphone == MicrophoneButton::Open
            && !window.shows("sound-warning")
    });
    window.until("the key sends again", |_| {
        heard(&caller.sound, WINDOW_TONE_HZ) > HEARD_DBFS
    });
    window.click("leave-call");
    window.until("the call has ended", |window| window.view().call.is_none());
    world.run(caller.calls.leave());
}

/// A tone of a share that arrives is above this: the call library sends the sound of a
/// share with one channel, so each of its two tones arrives at half its level.
const SHARE_HEARD_DBFS: f32 = -26.0;
/// The left tones of all system sound and of the application "Player" of the capture of a
/// test.
const SYSTEM_TONE_HZ: f32 = 700.0;
const PLAYER_TONE_HZ: f32 = 1_100.0;

fn own_share(window: &mut Window) -> OwnShare {
    window.view().call.map_or(OwnShare::Off, |call| call.share)
}

fn stage(window: &mut Window) -> Option<ShareStage> {
    window
        .view()
        .lists()
        .and_then(|lists| lists.call.clone())
        .and_then(|panel| panel.stage)
}

#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn a_person_shares_a_screen_in_the_window_watches_a_share_and_asks_for_a_recording(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    enter(&world, &caller, target);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    assert_eq!(own_share(&mut window), OwnShare::Off);
    assert!(window.view().call.unwrap().can_share);

    // The system does not allow the capture yet: the dialog tells how the person allows
    // it, and reads nothing. The button makes the system ask and opens its settings.
    window.capture.set_access(ScreenAccess::NotAllowed);
    window.click("call-share");
    assert!(window.shows("share-picker") && window.shows("screen-access"));
    assert!(!window.shows("share-sources") && !window.shows("start-share"));
    assert_eq!(window.capture.asked(), 0);
    window.click("open-system-settings");
    assert_eq!(
        (window.capture.asked(), window.capture.settings_opened()),
        (1, 1)
    );
    window.capture.set_access(ScreenAccess::Allowed);
    window.click("check-screen-access");
    window.until("the screens and windows are listed", |window| {
        window.shows("share-sources")
    });

    // "No sound" is chosen at the start, and the screen when it is the only one; the
    // person chooses another sound before the share starts (ADR 0738).
    window.click("share-display:1");
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        Some((PictureSource::Display(1), SoundChoice::None))
    );
    assert!(window.capture.started().is_empty());
    // The screen with all system sound.
    window.click("share-sound-1");
    window.click("start-share");
    assert!(!window.in_shell(|shell, _, _| shell.share_picker_is_open()));
    window.until("the share of the window runs", |window| {
        own_share(window) == OwnShare::Running
    });
    assert_eq!(
        window.capture.started(),
        [CaptureRequest {
            picture: PictureSource::Display(1),
            sound: SoundChoice::System,
            quality: ShareQuality::default(),
            dialog_parent: None,
        }]
    );
    window.until("the own share is shown", |window| {
        window.shows("share-header") && window.shows("share-picture")
    });
    let shown = stage(&mut window).unwrap();
    assert_eq!(shown.shares.len(), 1);
    assert_eq!(
        (
            shown.shares[0].id,
            shown.shares[0].sound,
            shown.shares[0].watched
        ),
        (ShareId::own(0), Some(ShareAudio::System), true)
    );
    assert!(!window.shows("shares-bar"));
    // The administrator gets the picture and the sound of the share.
    window.until("the administrator watches the share", |_| {
        caller.calls.main_picture().borrow().is_some()
    });
    window.until("the administrator hears the share", |_| {
        heard(&caller.sound, SYSTEM_TONE_HZ) > SHARE_HEARD_DBFS
    });
    // The device of the administrator tells the server that it watches the share: the
    // window states the viewer on its share and plays the sound of a viewer (ADR 0502).
    window.until("the window states the viewer of its share", |window| {
        window.shows("share-viewers")
            && stage(window).is_some_and(|stage| {
                stage.shares[0]
                    .viewers
                    .iter()
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>()
                    == [admin.handle.account().unwrap()]
            })
    });
    window.until("the sound of a viewer", |window| {
        let (played, rate) = window.tones.played_since_clear();
        junto_media::audio::sounds::heard::recognise(&played, rate)
            == Some(junto_media::audio::sounds::Sound::ViewerJoined)
    });

    window.tones.clear_played();
    caller.calls.stop_watching();
    window.until("the stopped viewer is no longer counted", |window| {
        stage(window).is_some_and(|stage| stage.shares[0].viewers.is_empty())
    });
    window.until("the sound of a viewer leaving", |window| {
        let (played, rate) = window.tones.played_since_clear();
        junto_media::audio::sounds::heard::recognise(&played, rate)
            == Some(junto_media::audio::sounds::Sound::ViewerLeft)
    });
    caller
        .calls
        .watch_share(ShareId::of(window.own_account(), 0));
    window.until("the viewer watches again", |window| {
        stage(window).is_some_and(|stage| stage.shares[0].viewers.len() == 1)
    });

    // The administrator shares a window with the sound of its application. The window
    // shows the bar of the two shares, watches the share of the administrator and plays
    // its sound.
    caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Window(11),
        sound: SoundChoice::Application(SyntheticCapture::player()),
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    window.until("two shares are shown", |window| {
        window.shows("shares-bar")
            && stage(window).is_some_and(|stage| {
                stage.shares.len() == 2
                    && stage.shares[0].watched
                    && stage.shares[0].sound == Some(ShareAudio::Application)
                    && stage.shares[0].kind == Some(ShareKind::Window)
            })
    });
    window.until(
        "the window plays the share of the administrator",
        |window| heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS,
    );
    // The speaker of the watched share opens its mute and its volume (ADR 0738).
    window.click("share-sound-control");
    assert!(window.shows("share-sound-menu") && window.shows("share-volume"));
    window.click("share-sound-mute");
    window.until(
        "the received share is muted without losing its picture",
        |window| {
            window.shows("share-picture")
                && stage(window).is_some_and(|stage| stage.shares[0].sound_setting.muted)
                && heard(&window.sound, PLAYER_TONE_HZ) < ABSENT_DBFS
        },
    );
    window.tab_to("share-sound-control");
    window.press("enter");
    assert!(window.shows("share-sound-menu"));
    window.tab_to("share-sound-mute");
    window.press("enter");
    window.until("the share is audible again", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    share_controls::share_sound_keyboard_paths(&mut window);
    window.click("detach-call");
    let mut detached = window.call_window();
    detached.click("share-sound-control");
    detached.click("share-sound-mute");
    detached.until("the detached share is muted", |window| {
        window.shows("share-picture") && heard(&window.sound, PLAYER_TONE_HZ) < ABSENT_DBFS
    });
    detached.tab_to("share-sound-control");
    detached.press("space");
    assert!(detached.shows("share-sound-menu"));
    detached.tab_to("share-sound-mute");
    detached.press("enter");
    detached.until("the detached share is audible again", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    share_controls::share_sound_keyboard_paths(&mut detached);
    detached.click("return-call");
    drop(detached);
    window.until("the call returns", |window| window.shows("share-header"));

    // The person picks the own share: the sound of the other share stops.
    window.click("share-thumbnail:own:0");
    window.until("the own share is watched", |window| {
        stage(window).is_some_and(|stage| stage.shares[1].watched && !stage.shares[0].watched)
    });
    window.until("the sound of the other share has stopped", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) < ABSENT_DBFS
    });

    // The settings of a share and of the view are stored, and the strip hides the people.
    window.open_call_devices();
    window.click_in_settings("share-resolution-0");
    window.click_in_settings("share-frame-rate-0");
    window.click_in_settings("hide-without-video");
    window.press("escape");
    // Nobody has a camera: the strip leaves out both people and says so. A camera that
    // starts brings its tile back.
    let own_tile = format!("call-tile:{}", window.view().person.account_id.unwrap());
    window.until("the people without video are hidden", |window| {
        window.shows_named("people-hidden-text:2 people without video are hidden.".to_owned())
            && !window.shows_named(own_tile.clone())
    });
    window.click("call-camera");
    window.until(
        "the people without video are hidden beside the camera",
        |window| {
            window.shows_named("people-hidden-text:1 person without video is hidden.".to_owned())
                && window.shows_named(own_tile.clone())
        },
    );
    // The preview of the settings is the picture that the call sends: no capture of its own
    // opens the camera that the call holds (ADR 0735).
    let (started, active) = (window.camera.started(), window.camera.active());
    assert_eq!(active, 1, "the call holds one capture");
    window.open_call_devices();
    window.until("the settings show the picture of the call", |window| {
        window.shows("camera-preview-picture")
    });
    assert!(!window.shows("preview-camera"));
    assert_eq!(
        (window.camera.started(), window.camera.active()),
        (started, active),
        "the settings opened no capture"
    );
    window.press("escape");
    window.until("the settings are stored", |_| {
        std::fs::read_to_string(voice_file(directory.path())).is_ok_and(|stored| {
            stored.contains("\"share_resolution\": \"p720\"")
                && stored.contains("\"share_frame_rate\": 15")
                && stored.contains("\"hide_people_without_video\": true")
        })
    });

    // The button of the strip opens the menu of the shares, which ends the share.
    window.click("call-share");
    assert!(window.shows("share-menu"));
    window.click("share-stop:0");
    window.until("the share of the window has ended", |window| {
        own_share(window) == OwnShare::Off && window.capture.running() == 0
    });
    window.until("one share is left", |window| {
        stage(window).is_some_and(|stage| stage.shares.len() == 1) && !window.shows("shares-bar")
    });
    // The next share starts with the sound of the last one and uses the stored quality.
    window.click("call-share");
    window.until("the screens and windows are listed", |window| {
        window.shows("share-sources")
    });
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        Some((PictureSource::Display(1), SoundChoice::System))
    );
    window.click("share-tab-window");
    window.click("share-window:11");
    window.click("share-sound-0");
    window.click("start-share");
    window.until("the window is shared", |window| {
        own_share(window) == OwnShare::Running
    });
    let second = window.capture.started().pop().unwrap();
    assert_eq!(
        (second.picture, second.sound),
        (PictureSource::Window(11), SoundChoice::None)
    );
    assert_eq!(
        (second.quality.resolution, second.quality.frame_rate),
        (Resolution::P720, 15)
    );
    // The window that is shared is closed: the share ends, and the person is told.
    window.capture.end_all(&CaptureError::SourceGone);
    window.until("the end of the share is told", |window| {
        window.shows("share-notice") && own_share(window) == OwnShare::Off
    });
    window.click("dismiss-share-notice");
    assert!(!window.shows("share-notice"));

    // The recording: the roles of the person do not allow it, until an administrator
    // gives "record calls" to every member. This server has no recorder, and the refusal
    // of the request is told.
    assert!(window.shows("start-recording") && !window.may_record());
    let roles = world
        .run(admin.handle.api().workspace_roles(workspace_id))
        .unwrap();
    let everyone = roles.iter().find(|role| role.is_everyone).unwrap();
    let mut permissions = everyone.permissions.clone();
    permissions.push(WorkspacePermission::RecordCalls);
    world
        .run(admin.handle.api().update_workspace_role(
            workspace_id,
            everyone.id,
            &UpdateWorkspaceRole {
                color: None,
                hoist: None,
                name: None,
                permissions: Some(permissions),
            },
        ))
        .unwrap();
    window.until("the person may record", |window| window.may_record());
    // "Record" opens the languages of the speech; a choice sends the request (ADR 0616).
    window.click("start-recording");
    window.until("the refusal is told", |window| {
        window.shows("recording-error")
    });
    assert!(!window.shows("recording-indicator"));
    window.click("dismiss-recording-error");
    assert!(!window.shows("recording-error") && window.shows("start-recording"));
}

/// Several shares of one person (ADR 0502, ADR 0738): the person of the window starts a
/// screen and then a window from the menu of the share button, and ends them there. The
/// administrator shares a screen and a window too; the window shows a card for each, the
/// person switches between them and hears only the sound of the one watched.
#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn a_person_shares_two_things_in_the_window_and_switches_between_the_shares_of_another(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    enter(&world, &caller, target);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    turn_processing_off(&mut window);
    let admin_id = admin.handle.account().unwrap();
    let shares_of_admin = |window: &mut Window| -> Vec<(ShareId, Option<ShareKind>)> {
        stage(window).map_or_else(Vec::new, |stage| {
            stage
                .shares
                .iter()
                .filter(|share| share.account_id == admin_id)
                .map(|share| (share.id, share.kind))
                .collect()
        })
    };

    // The screen with all system sound, from the dialog.
    window.click("call-share");
    window.until("the screens and windows are listed", |window| {
        window.shows("share-sources")
    });
    window.right_click_named("share-display:1".to_owned());
    window.click("context-action:Select source");
    window.click("share-sound-1");
    window.click("start-share");
    window.until("the share of the screen runs", |window| {
        own_share(window) == OwnShare::Running
    });
    // The button opens the menu of the shares; "Share another" opens the dialog again,
    // and the window with no sound starts beside the screen.
    window.click("call-share");
    assert!(window.shows("share-menu") && window.shows("share-stop:0"));
    window.click("share-another");
    window.until("the dialog lists the sources again", |window| {
        window.shows("share-sources")
    });
    window.click("share-tab-window");
    window.click("share-window:11");
    window.click("share-sound-0");
    window.click("start-share");
    window.until("two own shares run", |window| {
        window.view().call.is_some_and(|call| {
            call.own_shares
                .iter()
                .map(|share| (share.slot, share.kind))
                .eq([(0, Some(ShareKind::Screen)), (1, Some(ShareKind::Window))])
        })
    });
    assert_eq!(window.capture.running(), 2);
    window.until("the administrator sees the two shares", |_| {
        caller.calls.view().call.is_some_and(|call| {
            let mut slots: Vec<u8> = call.shares.iter().map(|share| share.slot).collect();
            slots.sort_unstable();
            slots == [0, 1]
        })
    });
    // The picture menu ends only its screen; the window goes on.
    window.click("share-card:own:0");
    window.right_click_named("share-viewport".to_owned());
    window.click("call-menu-stop-share");
    window.until("the screen has ended", |window| {
        window.capture.running() == 1
            && window
                .view()
                .call
                .is_some_and(|call| call.own_shares.iter().map(|share| share.slot).eq([1]))
    });
    window.until("the administrator sees the window alone", |_| {
        caller.calls.view().call.is_some_and(|call| {
            call.shares
                .iter()
                .map(|share| (share.slot, share.kind))
                .eq([(1, Some(ShareKind::Window))])
        })
    });
    window.click("call-share");
    stop_the_one_share(&mut window);
    window.until("no own share is left", |window| {
        own_share(window) == OwnShare::Off && window.capture.running() == 0
    });

    // The administrator shares a screen with all system sound and a window with the sound
    // of its application. The window shows a card for each, and watches the first one.
    let (screen, shared_window) = (ShareId::of(admin_id, 0), ShareId::of(admin_id, 1));
    caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Display(1),
        sound: SoundChoice::System,
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    // The window receives the screen before the window starts: the shares are kept in the
    // order in which their tracks arrive.
    window.until("the screen of the administrator is shown", |window| {
        shares_of_admin(window) == [(screen, Some(ShareKind::Screen))]
    });
    caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Window(11),
        sound: SoundChoice::Application(SyntheticCapture::player()),
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    window.until("the two shares of the administrator are shown", |window| {
        window.shows("shares-bar")
            && shares_of_admin(window)
                == [
                    (screen, Some(ShareKind::Screen)),
                    (shared_window, Some(ShareKind::Window)),
                ]
    });
    window.until("the screen is watched with its sound", |window| {
        stage(window).is_some_and(|stage| stage.watched().is_some_and(|share| share.id == screen))
            && heard(&window.sound, SYSTEM_TONE_HZ) > SHARE_HEARD_DBFS
    });
    window.until("the sound of the window is not played", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) < ABSENT_DBFS
    });

    let volume = stage(&mut window).unwrap().volume;
    // The menu of the watched share has no sound control: the volume is in the menu of
    // its speaker (ADR 0738).
    window.right_click_named("share-viewport".to_owned());
    assert!(!window.shows("call-menu-volume") && !window.shows("call-menu-mute-share"));
    window.press("escape");
    window.click("share-sound-control");
    window.tab_to("share-volume");
    window.press("right");
    window.until("the speaker menu changes shared sound volume", |window| {
        stage(window).is_some_and(|stage| stage.volume == volume + 10)
    });
    window.press("escape");

    // The person picks the window: its picture and its sound, and not the sound of the
    // screen.
    window.right_click_named(format!("share-card:{admin_id}:1"));
    window.click("call-menu-watch-share");
    window.until("the window of the administrator is watched", |window| {
        stage(window).is_some_and(|stage| {
            stage
                .watched()
                .is_some_and(|share| share.id == shared_window)
        }) && window
            .state
            .read_with(&window.cx, |state, _| state.calls().main_picture())
            .borrow()
            .as_ref()
            .is_some_and(|picture| {
                picture.share == shared_window && picture.frame.source == (800, 600)
            })
    });
    window.until("the window plays the sound of the window", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    window.until("the sound of the screen has stopped", |window| {
        heard(&window.sound, SYSTEM_TONE_HZ) < ABSENT_DBFS
    });
    // And back to the screen.
    window.click_named(format!("share-thumbnail:{admin_id}:0"));
    window.until("the screen is watched again", |window| {
        heard(&window.sound, SYSTEM_TONE_HZ) > SHARE_HEARD_DBFS
            && heard(&window.sound, PLAYER_TONE_HZ) < ABSENT_DBFS
    });

    // The administrator ends the screen: the window watches the share that is left.
    window.right_click_named("share-viewport".to_owned());
    caller.calls.stop_share(Some(0));
    window.until(
        "the window of the administrator is left and watched",
        |window| {
            shares_of_admin(window) == [(shared_window, Some(ShareKind::Window))]
                && stage(window).is_some_and(|stage| {
                    stage
                        .watched()
                        .is_some_and(|share| share.id == shared_window)
                })
                && !window.shows("shares-bar")
                && !window.shows("account-menu")
        },
    );
    window.until("the window plays its sound", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    caller.calls.stop_share(None);
    window.until("no share is left", |window| stage(window).is_none());
}

/// A person shares every window of one application from the Application tab of the dialog,
/// with the sound of that application, which the dialog chose because the person chose no
/// sound. The picture track has the name of a window share, which a client of 0.1.0 reads,
/// and the server states the application. The other way, the window names a share of an
/// application of the other person from the state of the server (ADR 0737, ADR 0738).
#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn a_person_shares_an_application_and_each_side_names_it_an_application(cx: &mut TestAppContext) {
    use junto_client_core::protocol::call::{ShareKind as ReportedKind, ShareShows};
    use junto_media::share::synthetic::PLAYER;
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    enter(&world, &caller, target);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    turn_processing_off(&mut window);
    let own_id = window.own_account();
    let admin_id = admin.handle.account().unwrap();
    let reported = |account_id| -> Vec<(u8, Option<ReportedKind>, Option<ShareShows>)> {
        caller
            .handle
            .live()
            .view()
            .model
            .and_then(|model| {
                model.call_at(&target.place).and_then(|call| {
                    call.participant(account_id).map(|participant| {
                        participant
                            .shares()
                            .iter()
                            .map(|share| (share.slot, share.kind, share.shows))
                            .collect()
                    })
                })
            })
            .unwrap_or_default()
    };

    window.click("call-share");
    window.until("the sources are listed", |window| {
        window.shows("share-sources")
    });
    window.click("share-tab-application");
    window.click_named(format!("share-application-picture:{PLAYER}"));
    window.click("start-share");
    window.until("the share of the application runs", |window| {
        own_share(window) == OwnShare::Running
    });
    assert_eq!(
        window.capture.started(),
        [CaptureRequest {
            picture: PictureSource::Application(PLAYER),
            sound: SoundChoice::Application(SyntheticCapture::player()),
            quality: ShareQuality::default(),
            dialog_parent: None,
        }]
    );
    assert!(window.view().call.is_some_and(|call| {
        call.own_shares
            .iter()
            .map(|share| (share.slot, share.kind))
            .eq([(0, Some(ShareKind::Application))])
    }));
    // The other person reads the track as a window share of slot 0, and the server states
    // the application.
    window.until(
        "the administrator receives the share as a window track",
        |_| {
            caller.calls.view().call.is_some_and(|call| {
                call.shares
                    .iter()
                    .map(|share| (share.account_id, share.slot, share.kind))
                    .eq([(own_id, 0, Some(ShareKind::Window))])
            })
        },
    );
    window.until("the server states the application", |_| {
        reported(own_id) == [(0, Some(ReportedKind::Window), Some(ShareShows::Application))]
    });
    window.until("the administrator hears the application", |_| {
        heard(&caller.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    window.click("call-share");
    stop_the_one_share(&mut window);
    window.until("no own share is left", |window| {
        own_share(window) == OwnShare::Off && window.capture.running() == 0
    });

    // The administrator shares an application: the window names it from the server.
    caller.calls.start_share(CaptureRequest {
        picture: PictureSource::Application(PLAYER),
        sound: SoundChoice::Application(SyntheticCapture::player()),
        quality: ShareQuality::default(),
        dialog_parent: None,
    });
    window.until("the window names the share an application", |window| {
        stage(window).is_some_and(|stage| {
            stage
                .shares
                .iter()
                .map(|share| (share.account_id, share.kind))
                .eq([(admin_id, Some(ShareKind::Application))])
        })
    });
    window.until("the window plays the sound of the application", |window| {
        heard(&window.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
    });
    caller.calls.stop_share(None);
    window.until("no share is left", |window| stage(window).is_none());
}

/// A person shares one tab of Chrome from the Browser tab of the dialog, through a stand-in
/// of the browser extension on the link of the window (ADR 0737, ADR 0738). A window chosen
/// in the picker of Chrome is stated in the dialog; the tab chosen next is published as the
/// share of the person: its track has the name of a window share, the server states a tab,
/// the other person hears its sound, and a stop in Junto stops it in the extension.
#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn a_person_shares_a_chrome_tab_from_the_dialog_and_the_server_states_a_tab(
    cx: &mut TestAppContext,
) {
    use junto_client_core::browser::messages::{Refusal, ToExtension};
    use junto_client_core::protocol::call::{ShareKind as ReportedKind, ShareShows};
    use junto_media::share::tab::stand_in::{Answer, Played};
    const TAB_TONE_HZ: f32 = 660.0;
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    enter(&world, &caller, target);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    turn_processing_off(&mut window);
    let own_id = window.own_account();
    let reported = |account_id| -> Vec<(u8, Option<ReportedKind>, Option<ShareShows>)> {
        caller
            .handle
            .live()
            .view()
            .model
            .and_then(|model| {
                model.call_at(&target.place).and_then(|call| {
                    call.participant(account_id).map(|participant| {
                        participant
                            .shares()
                            .iter()
                            .map(|share| (share.slot, share.kind, share.shows))
                            .collect()
                    })
                })
            })
            .unwrap_or_default()
    };
    let root = window.state.read_with(&window.cx, |state, _| {
        state.client().data_dir().root().to_path_buf()
    });
    let extension = Played::start(
        root,
        vec![
            Answer::Refuse(Refusal::NotATab),
            Answer::Offer {
                tone: Some(TAB_TONE_HZ),
            },
        ],
    );
    let browser = |window: &mut Window| {
        window
            .in_shell(|shell, _, _| shell.share_picker_browser())
            .unwrap()
    };

    window.click("call-share");
    window.until("the sources are listed", |window| {
        window.shows("share-sources")
    });
    window.click("share-tab-browser");
    window.until("Chrome is ready", |window| {
        browser(window).link == junto_client_core::browser::link::LinkState::Ready
    });
    window.click("start-share");
    window.until("the dialog states the window", |window| {
        browser(window).error.is_some()
    });
    assert_eq!(
        browser(&mut window).error.as_deref(),
        Some(junto_client::text::NOT_A_TAB)
    );
    assert!(window.shows("share-picker"));
    assert!(!window.shows("share-notice"));

    window.click("start-share");
    window.until("the share of the tab runs", |window| {
        own_share(window) == OwnShare::Running
    });
    assert!(!window.shows("share-picker"));
    assert!(window.capture.started().is_empty());
    assert!(window.view().call.is_some_and(|call| {
        call.own_shares
            .iter()
            .map(|share| (share.slot, share.kind))
            .eq([(0, Some(ShareKind::Tab))])
    }));
    window.until(
        "the administrator receives the share as a window track",
        |_| {
            caller.calls.view().call.is_some_and(|call| {
                call.shares
                    .iter()
                    .map(|share| (share.account_id, share.slot, share.kind))
                    .eq([(own_id, 0, Some(ShareKind::Window))])
            })
        },
    );
    window.until("the server states a tab", |_| {
        reported(own_id) == [(0, Some(ReportedKind::Window), Some(ShareShows::Tab))]
    });
    window.until("the administrator hears the tab", |_| {
        heard(&caller.sound, TAB_TONE_HZ) > SHARE_HEARD_DBFS
    });

    window.click("call-share");
    stop_the_one_share(&mut window);
    window.until("no own share is left", |window| {
        own_share(window) == OwnShare::Off
    });
    let received = extension
        .finish()
        .unwrap_or_else(|error| panic!("the extension: {error}"));
    assert!(
        matches!(
            received.as_slice(),
            [
                ToExtension::Choose { frame_rate: 30, .. },
                ToExtension::Choose { frame_rate: 30, .. },
                ToExtension::Stop { share },
            ] if share == "share-1"
        ),
        "{received:?}"
    );
}

/// One of two shares of the person ends by itself, as when the shared screen is gone: the
/// window tells it, and the close of that notice leaves the other share running, with its
/// capture, its tracks, its picture and sound at the other person, and its record at the
/// server. A third share that the system refuses also leaves the two that run (ADR 0737).
#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn one_of_two_shares_ends_by_itself_and_its_notice_leaves_the_other_running(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    let workspace_id = window.view().workspace().unwrap().id;
    let voice = room(&mut window);
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id: voice.id,
        },
    };
    enter(&world, &caller, target);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    turn_processing_off(&mut window);
    let own_id = window.own_account();
    let own_slots = |window: &mut Window| -> Vec<u8> {
        window.view().call.map_or_else(Vec::new, |call| {
            call.own_shares.iter().map(|share| share.slot).collect()
        })
    };
    let recorded_slots = || -> Vec<u8> {
        caller
            .handle
            .live()
            .view()
            .model
            .and_then(|model| {
                model.call_at(&target.place).and_then(|call| {
                    call.participant(own_id)
                        .map(|own| own.shares().iter().map(|share| share.slot).collect())
                })
            })
            .unwrap_or_default()
    };

    // The screen with all system sound, and the window with the sound of its application.
    window.click("call-share");
    window.until("the screens and windows are listed", |window| {
        window.shows("share-sources")
    });
    window.click("share-display:1");
    window.click("share-sound-1");
    window.click("start-share");
    window.until("the share of the screen runs", |window| {
        own_share(window) == OwnShare::Running
    });
    window.click("call-share");
    window.click("share-another");
    window.until("the dialog lists the sources again", |window| {
        window.shows("share-sources")
    });
    window.click("share-tab-window");
    window.click("share-window:11");
    window.click("share-sound-2");
    window.click("start-share");
    window.until("two own shares run", |window| own_slots(window) == [0, 1]);
    window.until("the server records the two shares", |_| {
        recorded_slots() == [0, 1]
    });

    // The system refuses a third share: the two go on.
    window.capture.fail_next(CaptureError::SourceGone);
    window.click("call-share");
    window.click("share-another");
    window.until("the dialog lists the sources again", |window| {
        window.shows("share-sources")
    });
    window.click("share-display:1");
    window.click("share-sound-0");
    window.click("start-share");
    window.until("the refusal is told", |window| window.shows("share-notice"));
    window.click("dismiss-share-notice");
    assert!(!window.shows("share-notice"));
    assert_eq!(own_slots(&mut window), [0, 1]);
    assert_eq!(window.capture.running(), 2);

    // The shared screen is gone: its share ends by itself, and the window tells it.
    window
        .capture
        .end_source(PictureSource::Display(1), &CaptureError::SourceGone);
    window.until("the end of the screen is told", |window| {
        window.shows("share-notice") && own_slots(window) == [1]
    });
    window.click("dismiss-share-notice");
    window.until("the notice is closed", |window| {
        !window.shows("share-notice")
    });

    // The window goes on: its capture, its share at this device, at the other person with
    // its picture and its sound, and at the server.
    let shared_window = ShareId::of(own_id, 1);
    window.until("the share of the window goes on everywhere", |window| {
        own_slots(window) == [1]
            && window.capture.running() == 1
            && recorded_slots() == [1]
            && caller.calls.view().call.is_some_and(|call| {
                call.shares
                    .iter()
                    .map(|share| (share.account_id, share.slot))
                    .eq([(own_id, 1)])
            })
            && caller
                .calls
                .main_picture()
                .borrow()
                .as_ref()
                .is_some_and(|picture| picture.share == shared_window)
    });
    window.until("the other person hears the sound of the window", |_| {
        heard(&caller.sound, PLAYER_TONE_HZ) > SHARE_HEARD_DBFS
            && heard(&caller.sound, SYSTEM_TONE_HZ) < ABSENT_DBFS
    });
    window.click("call-share");
    stop_the_one_share(&mut window);
    window.until("no own share is left", |window| {
        own_share(window) == OwnShare::Off && window.capture.running() == 0
    });
}

/// A microphone that the call cannot use is opened again by "Try again": in the warning of
/// the call after the system refused the permission, and in the settings of the call after
/// the device failed.
#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn try_again_opens_a_microphone_that_was_refused_or_that_failed(cx: &mut TestAppContext) {
    use junto_media::audio::AudioError;
    use junto_media::engine::MicrophoneState;
    use junto_media::permission::MicrophoneAccess;

    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let caller = admin.caller(&world);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    // The Voice section of the settings opens the microphone for its level (ADR 0733), and
    // closes it with the settings.
    turn_processing_off(&mut window);
    window.until("the microphone of the settings is closed", |window| {
        !window
            .state
            .read_with(&window.cx, |state, _| state.calls().input_test_runs())
    });
    let opened_before = window.sound.opened_inputs().len();
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id: window.view().workspace().unwrap().id,
            channel_id: room(&mut window).id,
        },
    };
    enter(&world, &caller, target);
    let microphone = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().call)
            .map(|call| call.microphone)
    };

    // The system refuses the microphone to the application: the call opens no device, and
    // the warning of the call states it with "Try again".
    window.permission.set(MicrophoneAccess::Refused);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the microphone has no permission", |window| {
        microphone(window) == Some(MicrophoneState::NoPermission)
            && window.shows("warning-retry-microphone")
    });
    assert_eq!(window.sound.opened_inputs().len(), opened_before);
    // The person allows the microphone in the settings of the system, and tries again.
    window.permission.set(MicrophoneAccess::Allowed);
    window.click("warning-retry-microphone");
    window.until("the microphone runs", |window| {
        microphone(window) == Some(MicrophoneState::Running)
    });
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Administrator,
        "after the retry in the warning",
    );
    assert!(!window.shows("warning-retry-microphone"));

    // The device stops, and it cannot be opened again by itself: the settings at "Voice and
    // video" state it with "Try again".
    window.open_call_devices();
    assert!(!window.shows("retry-microphone"));
    let opened = window.sound.opened_inputs().len();
    let unplugged = AudioError::Failed("the device was disconnected".to_owned());
    window.sound.fail_next_input(unplugged.clone());
    window.sound.break_input(unplugged);
    window.until("the microphone has failed", |window| {
        matches!(microphone(window), Some(MicrophoneState::Failed(_)))
            && window.shows("retry-microphone")
    });
    window.click("retry-microphone");
    window.until("the microphone runs again", |window| {
        microphone(window) == Some(MicrophoneState::Running)
    });
    assert!(window.sound.opened_inputs().len() > opened);
    caller.sound.clear_played();
    until_hears(
        &world,
        &mut window,
        &caller,
        Hears::Administrator,
        "after the retry in the settings",
    );
    assert!(!window.shows("retry-microphone"));
    window.click("leave-call");
    world.run(caller.calls.leave());
}

#[gpui::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
fn afk_inactivity_moves_the_window_and_the_notice_rejoins_the_previous_channel(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server_with_media("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, ROOM);
    window.click_channel(ROOM);
    window.click("join-call");
    window.until("the source call is connected", |window| {
        window
            .view()
            .call
            .is_some_and(|call| call.phase == Phase::Connected)
    });
    window.until("the source seat is listed", |window| own(window).is_some());
    let handle = window.handle();
    let workspace = window.view().workspace().unwrap().id;
    let afk = world.run(handle.api().afk_settings(workspace)).unwrap();
    let source = room(&mut window).id;
    for (input, speech) in [(900, 899), (899, 900)] {
        window.in_shell(|shell, _, cx| {
            shell.state().update(cx, |state, cx| {
                state.afk_test_activity(Duration::from_secs(input), Duration::from_secs(speech), cx)
            });
        });
        window.until(
            "one missing idle condition leaves the call in place",
            |window| {
                !window
                    .state
                    .read_with(&window.cx, |state, _| state.afk_test_pending())
            },
        );
        assert_eq!(window.view().call.unwrap().name.as_deref(), Some(ROOM));
        assert!(!window.shows("afk-notice"));
    }
    window.in_shell(|shell, _, cx| {
        shell.state().update(cx, |state, cx| {
            state.calls().mute();
            state.afk_test_activity(Duration::from_secs(900), Duration::from_secs(900), cx);
        });
    });
    window.until("the AFK move and notice are shown", |window| {
        window.shows("afk-notice")
            && window.view().call.is_some_and(|call| {
                call.phase == Phase::Connected && call.channel_id == Some(afk.channel_id)
            })
    });
    window.until("the AFK move sound is played", |window| {
        let (played, rate) = window.tones.played_since_clear();
        junto_media::audio::sounds::heard::recognise(&played, rate)
            == Some(junto_media::audio::sounds::Sound::Moved)
    });
    window.in_shell(|shell, _, cx| {
        shell.state().update(cx, |state, cx| {
            state.afk_test_activity(Duration::ZERO, Duration::ZERO, cx)
        });
    });
    world
        .run(admin.handle.api().archive_channel(source))
        .unwrap();
    window.click("afk-return");
    window.until("the refused return keeps the AFK control", |window| {
        matches!(
            window.view().call_notice,
            Some(junto_client::state::view::CallNotice::JoinFailed { .. })
        )
    });
    assert!(window.shows("afk-notice"));
    assert_eq!(window.view().call.unwrap().channel_id, Some(afk.channel_id));
    world
        .run(admin.handle.api().restore_channel(source))
        .unwrap();
    window.click("afk-return");
    window.until("one press rejoins the source", |window| {
        !window.shows("afk-notice")
            && window.view().call.is_some_and(|call| {
                call.phase == Phase::Connected && call.name.as_deref() == Some(ROOM)
            })
    });
    window.click("leave-call");
    window.until("the call ends", |window| window.view().call.is_none());
}

/// Stops the one own share from the menu of the share button: "Stop all shares" is only
/// offered with two or more shares (ADR 0738).
fn stop_the_one_share(window: &mut Window) {
    let slot = window
        .view()
        .call
        .and_then(|call| call.own_shares.first().map(|share| share.slot))
        .expect("an own share");
    assert!(!window.shows("share-stop-all"));
    window.click_named(format!("share-stop:{slot}"));
}

/// The items of the open menu of a person in a call, in their order on the screen.
fn person_menu_items(window: &mut Window) -> Vec<&'static str> {
    let names = [
        "call-menu-volume",
        "call-person-pin",
        "call-person-unpin",
        "call-menu-allow-speak",
        "call-menu-block-microphone",
        "call-menu-lower-hand",
        "call-menu-block-sound",
        "call-menu-move",
        "call-menu-disconnect",
        "call-menu-invite",
    ];
    window.settle();
    let mut shown: Vec<(f32, &'static str)> = names
        .into_iter()
        .filter_map(|name| {
            window
                .cx
                .debug_bounds(name)
                .map(|bounds| (f32::from(bounds.top()), name))
        })
        .collect();
    shown.sort_by(|first, second| first.0.total_cmp(&second.0));
    shown.into_iter().map(|(_, name)| name).collect()
}
