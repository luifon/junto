//! The controls of calls that need no media server: the person's own microphone and sound
//! settings, the sound settings of the application, and a join that the server refuses.

use std::time::Duration;

use gpui::TestAppContext;
use junto_client::state::view::{CallNotice, MicrophoneButton, Relation};
use junto_client_core::flow::FlowError;
use junto_client_core::protocol::call::CallPlace;
use junto_client_core::protocol::error::ErrorCode;
use junto_client_core::protocol::ids::CallInvitationId;
use junto_client_core::protocol::structure::{ChannelKind, CreateChannel};
use junto_client_core::voice::{InputMode, TalkKey, VoiceSettings};

use junto_media::calls::{CallTarget, JoinError};

use crate::harness::{Admin, Window, World, member, open};

pub fn voice_channel(world: &World, admin: &Admin, window: &mut Window, name: &str) {
    let workspace_id = window.view().workspace().unwrap().id;
    world
        .run(admin.handle.api().create_channel(
            workspace_id,
            &CreateChannel {
                topic: String::new(),
                name: name.to_owned(),
                kind: ChannelKind::Voice,
                category_id: None,
                position: None,
            },
        ))
        .unwrap();
    let name = name.to_owned();
    window.until("the voice channel is listed", move |window| {
        window.shows_channel(&name)
    });
}

fn relation(window: &mut Window, name: &str) -> Relation {
    window
        .channels()
        .into_iter()
        .find(|row| row.name == name)
        .and_then(|row| row.voice)
        .map(|voice| voice.relation)
        .unwrap()
}

/// The window polls the futures of its calls on the executor of gpui, which has no Tokio
/// runtime (ADR 0733). The test devices of the application fail outside a runtime, as the
/// devices of the systems do. The server has no media server: each join takes its turn on
/// the runtime of the client, asks the server, and its future waits for the refusal.
#[gpui::test]
fn the_futures_of_the_calls_end_on_the_executor_of_the_window(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    let workspace_id = window.view().workspace().unwrap().id;
    let channel_id = window
        .channels()
        .into_iter()
        .find(|row| row.name == "Daily")
        .unwrap()
        .id;
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let target = CallTarget {
        server_id: admin.handle.id(),
        place: CallPlace::Channel {
            workspace_id,
            channel_id,
        },
    };
    let ended = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = ended.clone();
    window
        .cx
        .foreground_executor()
        .spawn(async move {
            assert!(tokio::runtime::Handle::try_current().is_err());
            let sources = calls.share_sources().await.unwrap();
            assert!(!sources.displays.is_empty());
            let joined = calls.join(target).await;
            assert!(matches!(joined, Err(JoinError::Refused(_))), "{joined:?}");
            let joined = calls
                .join_invited(target, CallInvitationId::generate())
                .await;
            assert!(matches!(joined, Err(JoinError::Refused(_))), "{joined:?}");
            calls.leave().await;
            done.set(true);
        })
        .detach();
    window.until("every future of the calls has ended", |_| ended.get());
}

/// A double click on a voice channel enters its call through the path of the join button
/// (round 2 item 15): here the server has no media server, so the request is refused and told
/// as at the button. A single click only shows the channel, and a double click on a text
/// channel enters nothing.
#[gpui::test]
fn a_double_click_on_a_voice_channel_asks_for_a_place_and_a_single_click_only_shows_it(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");

    window.click_channel("Daily");
    window.settle();
    assert!(window.shows("join-call") && !window.shows("call-notice"));
    assert_eq!(relation(&mut window, "Daily"), Relation::Outside);

    window.double_click_channel("general");
    window.settle();
    assert!(!window.shows("call-notice"));
    assert!(window.view().call.is_none());

    window.double_click_channel("Daily");
    window.until(
        "the request for a place is told as at the button",
        |window| window.shows("call-notice"),
    );
    assert!(
        matches!(
            &window.view().call_notice,
            Some(CallNotice::JoinFailed { channel, error: FlowError::Refused { code, .. } })
                if channel.as_deref() == Some("Daily") && *code == ErrorCode::MediaUnavailable
        ),
        "{:?}",
        window.view().call_notice
    );
    assert_eq!(relation(&mut window, "Daily"), Relation::Outside);
}

#[gpui::test]
fn a_join_that_the_server_refuses_is_told_and_leaves_the_person_outside(cx: &mut TestAppContext) {
    let world = World::new();
    // The server has no media server: it gives no place in a call.
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");

    // A click on a voice channel shows it and joins nothing.
    window.click_channel("Daily");
    assert!(window.shows("join-call") && window.shows("feed") && window.shows("composer"));
    assert_eq!(relation(&mut window, "Daily"), Relation::Outside);
    assert!(!window.shows("call-strip") && !window.shows("call-stage"));

    window.click("join-call");
    window.until("the refusal is told", |window| window.shows("call-notice"));
    let view = window.view();
    assert!(
        matches!(
            &view.call_notice,
            Some(CallNotice::JoinFailed { channel, error: FlowError::Refused { code, .. } })
                if channel.as_deref() == Some("Daily") && *code == ErrorCode::MediaUnavailable
        ),
        "{:?}",
        view.call_notice
    );
    assert!(view.call.is_none());
    assert_eq!(relation(&mut window, "Daily"), Relation::Outside);
    assert!(window.shows("join-call") && !window.shows("call-strip"));
    // No microphone was opened for a call that did not begin.
    assert!(window.sound.opened_inputs().is_empty());
    assert!(window.sound.opened_outputs().is_empty());

    // The notice stays while another channel is shown, and goes with its button.
    window.click_channel("general");
    assert!(window.shows("call-notice"));
    window.click("dismiss-call-notice");
    window.until("the notice is gone", |window| !window.shows("call-notice"));
    assert_eq!(window.view().call_notice, None);
}

#[gpui::test]
fn the_microphone_and_the_sound_button_hold_the_setting_of_the_person_outside_a_call(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let controls = window.view().controls;
    assert_eq!(controls.microphone, MicrophoneButton::Open);
    assert!(!controls.sound_off && controls.warning.is_none());

    window.click("microphone");
    window.until("the microphone is closed", |window| {
        window.view().controls.microphone == MicrophoneButton::Muted
    });
    window.click("sound-output");
    window.until("the sound is off", |window| {
        window.view().controls.sound_off
    });
    // Unmuting while the sound is off turns the sound on (ADR 0739).
    window.click("microphone");
    window.until("the microphone is open and the sound on", |window| {
        let controls = window.view().controls;
        controls.microphone == MicrophoneButton::Open && !controls.sound_off
    });
    // The sound off mutes the open microphone, and the sound on opens it again.
    window.click("sound-output");
    window.until("the sound off muted the microphone", |window| {
        let controls = window.view().controls;
        controls.sound_off && controls.microphone == MicrophoneButton::Muted
    });
    window.click("sound-output");
    window.until("the microphone is open again", |window| {
        let controls = window.view().controls;
        !controls.sound_off && controls.microphone == MicrophoneButton::Open
    });
    // With the setting off the two are apart.
    window.state.update(&mut window.cx, |state, cx| {
        state.set_sound_off_mutes(false, cx)
    });
    window.click("sound-output");
    window.until("the sound is off", |window| {
        window.view().controls.sound_off
    });
    assert_eq!(window.view().controls.microphone, MicrophoneButton::Open);
    window.click("microphone");
    window.until("the microphone is closed", |window| {
        window.view().controls.microphone == MicrophoneButton::Muted
    });
    window.click("microphone");
    window.until("the microphone is open", |window| {
        window.view().controls.microphone == MicrophoneButton::Open
    });
    assert!(window.view().controls.sound_off);
    assert!(window.sound.opened_inputs().is_empty());
}

pub fn voice_file(directory: &std::path::Path) -> std::path::PathBuf {
    directory.join("junto").join("voice.json")
}

#[gpui::test]
fn the_sound_settings_of_the_application_are_kept_over_a_restart(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let voice = |window: &mut Window| -> VoiceSettings {
        window
            .state
            .read_with(&window.cx, |state, _| state.voice().clone())
    };
    assert_eq!(voice(&mut window), VoiceSettings::default());
    assert!(!voice_file(directory.path()).exists());

    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    assert!(window.shows("settings-dialog"));
    // Voice activation has no key to choose, and offers the sensitivity, off at first.
    assert!(window.shows("input-mode-0") && !window.shows("talk-key"));
    assert!(!window.shows("voice-threshold-slider"));
    window.click_in_settings("voice-threshold");
    window.until("the sensitivity is on at its first level", |window| {
        window.shows("voice-threshold-slider") && voice(window).voice_threshold == Some(-45)
    });
    // Outside a call the settings open the microphone for its level.
    let testing = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().input_test_runs())
    };
    window.until("the level of the microphone is shown", |window| {
        testing(window)
            && window
                .state
                .read_with(&window.cx, |state, _| state.shown_levels().input > 0)
    });
    // One click on push to talk asks first, and states the key.
    window.click_in_settings("input-mode-1");
    window.until("the switch is asked", |window| {
        window.shows("push-to-talk-question")
    });
    assert!(!window.shows("talk-key"));
    assert_eq!(voice(&mut window).input_mode, InputMode::VoiceActivation);
    window.click_in_settings("keep-voice-activation");
    window.until("the question closes", |window| {
        !window.shows("push-to-talk-question")
    });
    assert_eq!(voice(&mut window).input_mode, InputMode::VoiceActivation);
    window.click_in_settings("input-mode-1");
    window.click_in_settings("confirm-push-to-talk");
    window.until("the key of push-to-talk is shown", |window| {
        window.shows("talk-key") && window.shows("talk-key-change")
    });
    // The key is set in Keyboard shortcuts: "Change" opens that section and records the
    // keys of push to talk.
    window.click_in_settings("talk-key-change");
    assert!(
        window
            .state
            .read_with(&window.cx, |state, _| state.recording_keybind())
    );
    window.press("escape");
    window.state.update(&mut window.cx, |state, cx| {
        state.set_talk_keys(TalkKey::Control.combo(), cx);
    });
    window.click("settings-section-voice-and-video");
    window.click_in_settings("noise-suppression");
    window.click_in_settings("echo-cancellation");
    window.click_in_settings("echo-cancellation");
    assert!(
        voice(&mut window).sound_off_mutes,
        "the sound off mutes by default"
    );
    window.click_in_settings("sound-off-mutes");
    window.until("the settings are used", |window| {
        let voice = voice(window);
        !voice.sound_off_mutes
            && voice.input_mode == InputMode::PushToTalk
            && !voice.noise_suppression
            && voice.echo_cancellation
            && voice.automatic_gain
            && voice.voice_threshold == Some(-45)
    });
    // Push to talk sends while the key is held: the sensitivity is not offered.
    assert!(!window.shows("voice-threshold"));
    assert!(!window.shows("voice-settings-error"));
    window.press("escape");
    window.until("the microphone of the settings closes", |window| {
        !testing(window)
    });
    let chosen = voice(&mut window);
    window.close();

    // The file holds what was chosen, and a new start reads it.
    let text = std::fs::read_to_string(voice_file(directory.path())).unwrap();
    assert!(text.contains("\"input_mode\": \"push_to_talk\""), "{text}");
    assert!(text.contains("\"voice_threshold\": -45"), "{text}");
    assert!(text.contains("\"sound_off_mutes\": false"), "{text}");
    let mut window = open(cx, directory.path());
    assert_eq!(voice(&mut window), chosen);
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    assert!(window.shows("talk-key"));
    let keys = window
        .state
        .read_with(&window.cx, |state, _| state.talk_keys());
    assert_eq!(keys, Some(TalkKey::Control.combo()));
}

#[gpui::test]
fn strong_noise_suppression_is_chosen_under_its_switch_and_kept(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    let voice = |window: &mut Window| -> VoiceSettings {
        window
            .state
            .read_with(&window.cx, |state, _| state.voice().clone())
    };
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    // The choice is under the switch of noise suppression, with the cost of the strong
    // suppressor; the standard suppressor at first.
    assert!(window.shows("noise-strength-0") && window.shows("noise-strong-cost"));
    assert!(!voice(&mut window).strong_noise_suppression);
    window.click_in_settings("noise-strength-1");
    window.until("the strong suppressor is chosen", |window| {
        voice(window).strong_noise_suppression
    });
    // The program of the tests has no model file beside it unless JUNTO_NOISE_MODEL names one:
    // the settings state that the standard suppressor is used then.
    let model = junto_media::audio::denoise::model_file().is_some();
    assert_eq!(window.shows("noise-strong-missing"), !model);
    // Without noise suppression there is no choice; the choice is kept for the next time.
    window.click_in_settings("noise-suppression");
    window.until("noise suppression is off", |window| {
        !voice(window).noise_suppression && !window.shows("noise-strength-0")
    });
    assert!(voice(&mut window).strong_noise_suppression);
    window.click_in_settings("noise-suppression");
    window.until("the choice is shown again", |window| {
        voice(window).noise_suppression && window.shows("noise-strength-1")
    });
    assert!(!window.shows("voice-settings-error"));
    window.press("escape");
    window.close();
    let text = std::fs::read_to_string(voice_file(directory.path())).unwrap();
    assert!(
        text.contains("\"strong_noise_suppression\": true"),
        "{text}"
    );
    let mut window = open(cx, directory.path());
    assert!(voice(&mut window).strong_noise_suppression);
}

/// A pause of strong noise suppression is a line in the sound settings and in the menu of the
/// own person in the call, while it lasts (ADR 0733).
#[gpui::test]
fn a_pause_of_strong_noise_suppression_is_stated_in_the_settings_and_in_the_call(
    cx: &mut TestAppContext,
) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let call = connected_call(&mut window, "Daily");
    show_call_with_people(&mut window, &world, call.clone(), &[own]);
    let show = |window: &mut Window, strong: bool, paused: bool| {
        let calls = junto_media::calls::CallsView {
            call: Some(call.clone()),
            strong_paused: paused,
            ..Default::default()
        };
        // The menu also reads the call of the calls themselves.
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().clone())
            .show_view_for_test(calls.clone());
        let media = junto_client::state::view::MediaSnapshot {
            calls,
            voice: VoiceSettings {
                strong_noise_suppression: strong,
                ..Default::default()
            },
            strong_noise_model: true,
            ..Default::default()
        };
        let state = window.state.clone();
        window.cx.update(|_, cx| {
            state.update(cx, |state, cx| state.show_media_fixture(media, cx));
        });
        window.settle();
    };
    for paused in [false, true, false] {
        show(&mut window, true, paused);
        window.right_click_named(format!("call-tile:{own}"));
        assert!(window.shows("call-menu-microphone"));
        assert_eq!(window.shows("call-menu-microphone-detail"), paused);
        window.press("escape");
    }
    window.click("app-settings");
    window.click("settings-section-voice-and-video");
    for (strong, paused) in [(true, false), (true, true), (false, true), (true, false)] {
        show(&mut window, strong, paused);
        window.until("the settings state the pause", |window| {
            window.shows("noise-strong-paused") == (strong && paused)
        });
    }
}

#[gpui::test]
fn drawing_camera_choices_does_not_enumerate_hardware(cx: &mut gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let window = crate::harness::open(cx, &directory.path().join("client"));
    let before = window.camera.device_reads();
    for _ in 0..4 {
        window.state.read_with(&window.cx, |state, _| {
            let _ = state.camera_choices();
        });
    }
    assert_eq!(window.camera.device_reads(), before);
}

#[gpui::test]
fn each_unsuccessful_move_outcome_is_shown_and_dismissible(cx: &mut gpui::TestAppContext) {
    use junto_client_core::protocol::{
        call::MoveOutcome,
        events::Event,
        ids::{CallMoveId, ServerId},
    };
    let directory = tempfile::tempdir().unwrap();
    let mut window = crate::harness::open(cx, &directory.path().join("client"));
    for (outcome, expected) in [
        (MoveOutcome::Completed, None),
        (
            MoveOutcome::TimedOut,
            Some("The move timed out. The person remains in the original call."),
        ),
        (
            MoveOutcome::Refused,
            Some(
                "The device could not join the destination. The person remains in the original call.",
            ),
        ),
        (
            MoveOutcome::Abandoned,
            Some("The move was cancelled because the call or its permissions changed."),
        ),
    ] {
        let notice = junto_client_core::live::Notice::Event {
            epoch: junto_client_core::protocol::ids::StreamEpoch::generate(),
            id: 1,
            at: time::OffsetDateTime::now_utc(),
            event: std::sync::Arc::new(Event::CallMoveResolved {
                move_id: CallMoveId::generate(),
                outcome,
            }),
        };
        window.state.update(&mut window.cx, |state, cx| {
            state.notice_fixture(ServerId::generate(), &notice, cx)
        });
        assert_eq!(
            window
                .state
                .read_with(&window.cx, |state, _| state.pending().call_told.clone())
                .as_deref(),
            expected
        );
        assert!(
            window
                .state
                .read_with(&window.cx, |state, _| state.calls().view().call.is_none())
        );
        window
            .state
            .update(&mut window.cx, |state, cx| state.dismiss_call_told(cx));
        assert!(
            window
                .state
                .read_with(&window.cx, |state, _| state.pending().call_told.is_none())
        );
    }
}

/// A connected call of this device in the voice channel with this name, as the media
/// engine states it, without a media server.
pub(crate) fn connected_call(window: &mut Window, channel: &str) -> junto_media::calls::ActiveCall {
    use junto_media::calls::{ActiveCall, Phase};
    use junto_media::engine::{MicrophoneState, OutputState};

    let view = window.view();
    let row = (window.channels().into_iter())
        .find(|row| row.name == channel)
        .unwrap();
    ActiveCall {
        camera: junto_media::camera::CameraState::Off,
        cameras: Vec::new(),
        target: CallTarget {
            server_id: view.selected.as_ref().unwrap().id,
            place: CallPlace::Channel {
                workspace_id: view.workspace().unwrap().id,
                channel_id: row.id,
            },
        },
        identity: "seat".to_owned(),
        phase: Phase::Connected,
        interrupted_at: None,
        microphone: MicrophoneState::Running,
        access: junto_media::permission::MicrophoneAccess::Allowed,
        input_device: None,
        output: OutputState::Running,
        output_device: None,
        microphone_block: None,
        sound_block: None,
        share_limit: junto_client_core::protocol::call::MAX_SHARES,
        own_shares: std::collections::BTreeMap::new(),
        share_ended: None,
        shares: Vec::new(),
        share_sounds: Default::default(),
        watched: None,
        withheld: Default::default(),
    }
}

/// The window draws this call of this device, without a media server.
pub(crate) fn show_call(window: &mut Window, call: junto_media::calls::ActiveCall) {
    use junto_client::state::view::MediaSnapshot;
    use junto_media::calls::CallsView;

    let media = MediaSnapshot {
        calls: CallsView {
            call: Some(call),
            ..CallsView::default()
        },
        ..MediaSnapshot::default()
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_media_fixture(media, cx));
    });
    window.settle();
}

/// ADR 0793: received pictures cause at most one drawing per frame of the display, whatever
/// their number and their source: the watched share, the small pictures of the shares and
/// the cameras. The follower converts the newest pictures on a thread of the runtime before
/// it asks for a frame. After a burst of pictures a frame draws the pictures whose conversion
/// started first, which can already be the newest ones, and the next frame the newest ones:
/// one or two drawings. The test counts every drawing of the window. A change of the state of
/// the application, such as a late event of the server, can also draw this window, once for
/// each change at most: in each step the drawings that no picture asked for may not be more
/// than the changes of the state counted in that step.
#[gpui::test]
fn received_pictures_cause_one_drawing_per_frame_of_the_display(cx: &mut TestAppContext) {
    use junto_client_core::protocol::ids::AccountId;
    use junto_media::engine::{MainPicture, Person, ShareId};
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::sync::Arc;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    // A picture `width` pixels wide.
    let frame = |width: u32| {
        let pixels = two_colours(width, 2, (255, 255, 255), (255, 255, 255));
        Arc::new(VideoPicture::new(&pixels, false, (width, 2)).unwrap())
    };
    let (share, camera) = (
        ShareId::of(AccountId::generate(), 0),
        Person::Of(AccountId::generate()),
    );
    // The three sources, and all of them at once.
    let main = |width: u32| {
        calls.show_main_picture_for_test(Some(MainPicture {
            share: ShareId::own(0),
            frame: frame(width),
        }));
    };
    let small = |width: u32| {
        calls.show_small_pictures_for_test(HashMap::from([(share, frame(width))]));
    };
    let cameras = |width: u32| {
        calls.show_camera_pictures_for_test(HashMap::from([(camera, frame(width))]));
    };
    let every = |width: u32| {
        main(width);
        small(width);
        cameras(width);
    };
    // The width of the picture that the window holds of each source.
    let held = |window: &Window| {
        window.shell.read_with(&window.cx, |shell, _| {
            (
                shell.draws().2,
                shell.small_widths().get(&share).copied(),
                shell.camera_widths().get(&camera).copied(),
            )
        })
    };
    // (every drawing of the window, the drawings that pictures asked for)
    let draws = |window: &Window| {
        let (all, asked, _) = window.shell.read_with(&window.cx, |shell, _| shell.draws());
        (all, asked)
    };
    let changes = Rc::new(Cell::new(0usize));
    let counted = changes.clone();
    let state = window.state.clone();
    let _changes = window
        .cx
        .update(|_, cx| cx.observe(&state, move |_, _| counted.set(counted.get() + 1)));
    // The drawings of a step that no picture asked for, from the counts before and after it,
    // are at most the changes of the state in that step.
    let unasked_within_changes = |step: &str,
                                  (all, asked): (usize, usize),
                                  (all_now, asked_now): (usize, usize),
                                  changed| {
        let unasked = (all_now - all) - (asked_now - asked);
        let state_changes = changes.get() - changed;
        assert!(
            unasked <= state_changes,
            "{step}: {unasked} drawings that no picture asked for, with {state_changes} \
             changes of the state of the application"
        );
    };
    // The window can hold work for a frame from what it loaded before: it is given frames
    // until it holds none.
    window.until("the window has no work for a frame", |window| {
        window.frame() == 0
    });

    let sources: [(&str, &dyn Fn(u32)); 4] = [
        ("the watched share", &main),
        ("the small pictures", &small),
        ("the cameras", &cameras),
        ("all three", &every),
    ];
    let mut width = 0;
    for (source, show) in sources {
        // Fifty pictures arrive, and the application does its work after each one. No frame
        // of the display passes: nothing is drawn.
        let (all, asked) = draws(&window);
        let changed = changes.get();
        for _ in 0..50 {
            width += 1;
            show(width);
            window.park();
        }
        assert_eq!(
            draws(&window).1,
            asked,
            "{source}: the pictures asked for a drawing without a frame"
        );
        unasked_within_changes(source, (all, asked), draws(&window), changed);
        // The pictures whose conversion started first, and then the newest ones.
        window.until_pictures_taken();
        let (all_after, asked_after) = draws(&window);
        assert!(
            (1..=2).contains(&(asked_after - asked)),
            "{source}: {} drawings for a burst of fifty pictures",
            asked_after - asked
        );
        unasked_within_changes(source, (all, asked), (all_after, asked_after), changed);
        let newest = Some(width);
        match source {
            "the watched share" => assert_eq!(held(&window).0, newest),
            "the small pictures" => assert_eq!(held(&window).1, newest),
            "the cameras" => assert_eq!(held(&window).2, newest),
            _ => assert_eq!(held(&window), (newest, newest, newest)),
        }
        // Without a newer picture a frame draws nothing.
        let changed = changes.get();
        window.frame();
        window.park();
        assert_eq!(
            draws(&window).1,
            asked_after,
            "{source}: a frame without a picture"
        );
        unasked_within_changes(source, (all_after, asked_after), draws(&window), changed);
        // Five pictures between two waits for frames: at most two drawings each time, all
        // of them asked for by the pictures, and the last picture is held.
        for round in 0..2 {
            let (all, asked) = draws(&window);
            let changed = changes.get();
            for _ in 0..5 {
                width += 1;
                show(width);
                window.park();
            }
            window.until_pictures_taken();
            let (all_now, asked_now) = draws(&window);
            assert!(
                (1..=2).contains(&(asked_now - asked)),
                "{source}, round {round}: {} drawings for five pictures",
                asked_now - asked
            );
            unasked_within_changes(
                &format!("{source}, round {round}"),
                (all, asked),
                (all_now, asked_now),
                changed,
            );
        }
    }
}

/// ADR 0774: a picture of a call that a newer one replaced is removed from the GPU images of
/// every window and is freed. Many pictures of the watched share, of the small pictures of
/// the shares and of the cameras are drawn in the window and then in the separate call
/// window; each window then holds GPU images only for the pictures that it draws now,
/// whatever their number. The pictures that were replaced are freed, and on macOS so are
/// their pixel buffers of Core Video, which the atlas does not show.
#[gpui::test]
fn a_window_holds_gpu_images_only_for_the_pictures_that_it_draws_now(cx: &mut TestAppContext) {
    use std::collections::HashMap;
    use std::sync::Arc;

    use gpui::{AppContext as _, RenderImage, VisualTestContext};
    use gpui_base::Root;
    use junto_client::shell::Shell;
    use junto_client_core::protocol::call::ShareAudio;
    use junto_client_core::protocol::ids::AccountId;
    use junto_media::camera::CameraState;
    use junto_media::engine::{MainPicture, Person, SeenShare, ShareId, ShareInfo, ShareState};
    use junto_media::share::ShareKind;
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;

    const PICTURES: u8 = 40;
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let other: AccountId = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e5f".parse().unwrap();
    // The person shares and watches the share of another person; both cameras run.
    let mut call = connected_call(&mut window, "Daily");
    call.camera = CameraState::Running;
    call.cameras = vec![other];
    call.own_shares = std::collections::BTreeMap::from([(
        0,
        ShareState::Running(ShareInfo {
            id: uuid::Uuid::from_u128(1),
            kind: ShareKind::Window,
            sound: ShareAudio::None,
            sound_held: false,
            size: (64, 36),
            frame_rate: 30,
            shows_the_client: false,
        }),
    )]);
    call.shares = vec![SeenShare {
        account_id: other,
        slot: 0,
        kind: Some(ShareKind::Screen),
        frame_rate: Some(30),
        size: Some((64, 36)),
    }];
    call.watched = Some(ShareId::of(other, 0));
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());

    // Each source gives a new picture, the window gets a frame of the display, and the test
    // keeps every image that a window held for a picture, a weak reference of each picture,
    // and on macOS their pixel buffers.
    let mut seen: Vec<Arc<RenderImage>> = Vec::new();
    let given: std::cell::RefCell<Vec<Vec<std::sync::Weak<VideoPicture>>>> = Default::default();
    #[cfg(target_os = "macos")]
    let buffers: std::cell::RefCell<Vec<Vec<core_video::pixel_buffer::CVPixelBuffer>>> =
        Default::default();
    let mut give = |window: &mut Window, shells: &[&gpui::Entity<Shell>], shade: u8| {
        let camera = |own: bool| {
            let pixels = two_colours(64, 36, (shade, 0, 0), (0, 0, shade));
            Arc::new(VideoPicture::new(&pixels, own, (64, 36)).unwrap())
        };
        let small = || {
            let pixels = two_colours(64, 36, (shade, shade, 0), (0, shade, shade));
            Arc::new(VideoPicture::new(&pixels, false, (64, 36)).unwrap())
        };
        let watched = two_colours(64, 36, (0, shade, 0), (0, 0, shade));
        let pictures = [
            Arc::new(VideoPicture::new(&watched, false, (64, 36)).unwrap()),
            camera(true),
            camera(false),
            small(),
            small(),
        ];
        given
            .borrow_mut()
            .push(pictures.iter().map(Arc::downgrade).collect());
        calls.show_main_picture_for_test(Some(MainPicture {
            share: ShareId::of(other, 0),
            frame: pictures[0].clone(),
        }));
        calls.show_small_pictures_for_test(HashMap::from([
            (ShareId::own(0), pictures[3].clone()),
            (ShareId::of(other, 0), pictures[4].clone()),
        ]));
        calls.show_camera_pictures_for_test(HashMap::from([
            (Person::Own, pictures[1].clone()),
            (Person::Of(other), pictures[2].clone()),
        ]));
        window.until_pictures_taken();
        // The window made each pixel buffer when it took the picture; the test holds one
        // reference of each.
        #[cfg(target_os = "macos")]
        buffers.borrow_mut().push(
            pictures
                .iter()
                .filter_map(|picture| picture.surface())
                .collect(),
        );
        drop(pictures);
        for shell in shells {
            for image in shell.read_with(&window.cx, |shell, _| shell.picture_images()) {
                if !seen.iter().any(|known| Arc::ptr_eq(known, &image)) {
                    seen.push(image);
                }
            }
        }
        seen.clone()
    };
    // How many of these images have a GPU image in the window.
    let in_gpu = |cx: &mut VisualTestContext, images: &[Arc<RenderImage>]| {
        cx.update(|window, _| {
            (images.iter())
                .filter(|image| window.has_image_atlas_entry(image))
                .count()
        })
    };
    let held = |window: &Window, shell: &gpui::Entity<Shell>| {
        shell.read_with(&window.cx, |shell, _| shell.picture_images())
    };
    // The pictures that are not freed, and on macOS their pixel buffers that something other
    // than the test holds, among the pictures
    // given before the last `newest` ones. A frame of the display draws first, so that the
    // scene of the window holds only what the window draws now.
    let not_freed = |window: &mut Window, newest: usize| {
        window.settle();
        let given = given.borrow();
        let earlier = &given[..given.len().saturating_sub(newest)];
        let pictures = (earlier.iter().flatten())
            .filter(|picture| picture.strong_count() > 0)
            .count();
        #[cfg(target_os = "macos")]
        let buffers = {
            use core_foundation::base::TCFType;
            let buffers = buffers.borrow();
            let earlier = &buffers[..buffers.len().saturating_sub(newest)];
            (earlier.iter().flatten())
                .filter(|buffer| buffer.retain_count() > 1)
                .count()
        };
        #[cfg(not(target_os = "macos"))]
        let buffers = 0;
        (pictures, buffers)
    };
    // The images of earlier pictures that still have a GPU image in the window: every
    // image with an atlas entry must be one that the window holds now (ADR 0774).
    let kept =
        |cx: &mut VisualTestContext, images: &[Arc<RenderImage>], now: &[Arc<RenderImage>]| {
            cx.update(|window, _| {
                (images.iter())
                    .filter(|image| window.has_image_atlas_entry(image))
                    .filter(|image| !now.iter().any(|held| Arc::ptr_eq(held, image)))
                    .count()
            })
        };

    let main_shell = window.shell.clone();
    let mut images = Vec::new();
    for shade in 1..=PICTURES {
        images = give(&mut window, &[&main_shell], shade);
    }
    let shown = held(&window, &main_shell);
    // On other systems than macOS every picture is an image. A camera whose tile is not in
    // view is held and not drawn; the two small pictures of the shares are drawn.
    #[cfg(not(target_os = "macos"))]
    {
        assert!(
            images.len() >= usize::from(PICTURES),
            "{} images for {PICTURES} pictures of each source",
            images.len()
        );
        assert!(
            in_gpu(&mut window.cx, &shown) >= 2,
            "the window did not draw the small pictures of the shares"
        );
    }
    assert_eq!(
        kept(&mut window.cx, &images, &shown),
        0,
        "the window holds GPU images of {} pictures that it no longer draws",
        images.len()
    );
    assert_eq!(
        not_freed(&mut window, 1),
        (0, 0),
        "(pictures, pixel buffers) that were replaced and not freed"
    );

    // The call moves to its own window, which draws the pictures from then on.
    let main = window.cx.update(|window, _| window.window_handle());
    window.click("detach-call");
    window.settle();
    let handle = (cx.windows().into_iter())
        .find(|handle| *handle != main)
        .unwrap();
    let detached_shell = cx
        .update_window(handle, |root, _, cx| {
            let root = root.downcast::<Root>().unwrap();
            root.read(cx).view().clone().downcast::<Shell>().unwrap()
        })
        .unwrap();
    let mut detached = window.window_of(handle);
    for shade in 1..=PICTURES {
        images = give(&mut window, &[&main_shell, &detached_shell], shade);
    }
    let shown = held(&window, &detached_shell);
    #[cfg(not(target_os = "macos"))]
    assert!(
        in_gpu(&mut detached.cx, &shown) >= 2,
        "the call window did not draw the small pictures of the shares"
    );
    assert_eq!(
        kept(&mut detached.cx, &images, &shown),
        0,
        "the call window holds GPU images of {} pictures that it no longer draws",
        images.len()
    );
    let main_shown = held(&window, &main_shell);
    assert_eq!(
        kept(&mut window.cx, &images, &main_shown),
        0,
        "the main window holds GPU images of {} pictures that it no longer draws",
        images.len()
    );
    assert_eq!(
        not_freed(&mut window, 1),
        (0, 0),
        "(pictures, pixel buffers) not freed after the call moved to its own window"
    );

    // The shares and the cameras end: no window holds a GPU image of their pictures, and
    // every picture and pixel buffer is freed.
    calls.show_main_picture_for_test(None);
    calls.show_small_pictures_for_test(HashMap::new());
    calls.show_camera_pictures_for_test(HashMap::new());
    window.until_pictures_taken();
    assert_eq!(
        (
            in_gpu(&mut window.cx, &images),
            in_gpu(&mut detached.cx, &images)
        ),
        (0, 0),
        "GPU images of the main window and of the call window after the end of the shares"
    );
    assert_eq!(
        not_freed(&mut window, 0),
        (0, 0),
        "(pictures, pixel buffers) not freed after the end of the shares and the cameras"
    );
}

/// ADR 0774: the watched share is drawn as a camera picture is. On macOS the window draws it
/// from a pixel buffer of Core Video and holds no image of gpui for it, so the renderer
/// copies nothing into its atlas; on the other systems it holds one image, which the
/// renderer draws from its atlas.
#[gpui::test]
fn the_watched_share_is_drawn_in_the_form_of_a_camera_picture(cx: &mut TestAppContext) {
    use std::sync::Arc;

    use junto_client_core::protocol::call::ShareAudio;
    use junto_media::engine::{MainPicture, ShareId, ShareInfo, ShareState};
    use junto_media::share::ShareKind;
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    // The person shares and watches the own share.
    let mut call = connected_call(&mut window, "Daily");
    call.own_shares = std::collections::BTreeMap::from([(
        0,
        ShareState::Running(ShareInfo {
            id: uuid::Uuid::from_u128(2),
            kind: ShareKind::Window,
            sound: ShareAudio::None,
            sound_held: false,
            size: (64, 36),
            frame_rate: 30,
            shows_the_client: false,
        }),
    )]);
    call.watched = Some(ShareId::own(0));
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let pixels = two_colours(64, 36, (200, 30, 30), (30, 30, 200));
    calls.show_main_picture_for_test(Some(MainPicture {
        share: ShareId::own(0),
        frame: Arc::new(VideoPicture::new(&pixels, false, (64, 36)).unwrap()),
    }));
    window.until_pictures_taken();
    let (drawn, images) = window.shell.read_with(&window.cx, |shell, _| {
        (shell.draws().2, shell.picture_images())
    });
    assert_eq!(
        drawn,
        Some(64),
        "the window does not hold the watched share"
    );
    #[cfg(target_os = "macos")]
    assert!(
        images.is_empty(),
        "the window holds {} images of gpui for the watched share",
        images.len()
    );
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(images.len(), 1);
        let in_gpu = window
            .cx
            .update(|window, _| window.has_image_atlas_entry(&images[0]));
        assert!(
            in_gpu,
            "the window did not draw the image of the watched share"
        );
    }
    // The window draws again, and paints the picture inside the picture of the share.
    let painted = window.painted_pictures();
    let area = window.cx.debug_bounds("share-picture").unwrap();
    assert_fitted(&painted, (64, 36), area, "the watched share");
}

/// The bounds lie inside the area, with one pixel allowed for rounding.
fn inside(bounds: gpui::Bounds<gpui::Pixels>, area: gpui::Bounds<gpui::Pixels>) -> bool {
    let near = |one: gpui::Pixels, other: gpui::Pixels| f32::from(one - other) >= -1.0;
    near(bounds.left(), area.left())
        && near(bounds.top(), area.top())
        && near(area.right(), bounds.right())
        && near(area.bottom(), bounds.bottom())
}

/// The picture of `size` whose middle lies in `area` was painted inside `area` with its
/// proportions, as large as the area allows: it reaches the two edges of the area in one
/// direction.
#[track_caller]
pub(crate) fn assert_fitted(
    painted: &[junto_client::ui::PaintedPicture],
    size: (u32, u32),
    area: gpui::Bounds<gpui::Pixels>,
    place: &str,
) {
    let Some(picture) = painted
        .iter()
        .find(|picture| picture.size == size && area.contains(&picture.bounds.center()))
    else {
        panic!(
            "no picture of {size:?} of {place} was painted with its middle in {area:?}: {painted:?}"
        );
    };
    let bounds = picture.bounds;
    assert!(
        inside(bounds, area),
        "the picture of {place} was painted at {bounds:?}, outside its area {area:?}"
    );
    let drawn = f32::from(bounds.size.width) / f32::from(bounds.size.height);
    let own = size.0 as f32 / size.1 as f32;
    assert!(
        (drawn / own - 1.0).abs() < 0.01,
        "the picture of {place} was painted at {bounds:?}, not in its proportions {size:?}"
    );
    let full = |one: gpui::Pixels, other: gpui::Pixels| f32::from(one - other).abs() <= 1.0;
    assert!(
        full(bounds.size.width, area.size.width) || full(bounds.size.height, area.size.height),
        "the picture of {place} was painted at {bounds:?}, smaller than its area {area:?} allows"
    );
}

/// Shows the own share, with pictures of `size`, as the watched share of a window of
/// `window_size`, and checks that the window paints the picture inside the picture area of
/// the stage. Returns that area.
fn a_watched_share_is_drawn_inside_its_stage(
    cx: &mut TestAppContext,
    size: (u32, u32),
    window_size: gpui::Size<gpui::Pixels>,
) -> gpui::Bounds<gpui::Pixels> {
    let (_directory, mut window) = watch_own_share(cx, size, window_size);
    watched_share_fits(&mut window, size, "the watched share")
}

/// A window of `window_size` that watches the own share, with pictures of `size`.
fn watch_own_share(
    cx: &mut TestAppContext,
    size: (u32, u32),
    window_size: gpui::Size<gpui::Pixels>,
) -> (tempfile::TempDir, Window) {
    use std::sync::Arc;

    use junto_client_core::protocol::call::ShareAudio;
    use junto_media::engine::{MainPicture, ShareId, ShareInfo, ShareState};
    use junto_media::share::ShareKind;
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    window.simulate(|cx| cx.simulate_resize(window_size));
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let mut call = connected_call(&mut window, "Daily");
    call.own_shares = std::collections::BTreeMap::from([(
        0,
        ShareState::Running(ShareInfo {
            id: uuid::Uuid::from_u128(2),
            kind: ShareKind::Window,
            sound: ShareAudio::None,
            sound_held: false,
            size,
            frame_rate: 30,
            shows_the_client: false,
        }),
    )]);
    call.watched = Some(ShareId::own(0));
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let pixels = two_colours(size.0, size.1, (200, 30, 30), (30, 30, 200));
    calls.show_main_picture_for_test(Some(MainPicture {
        share: ShareId::own(0),
        frame: Arc::new(VideoPicture::new(&pixels, false, size).unwrap()),
    }));
    window.until_pictures_taken();
    (directory, window)
}

/// Draws the window once and checks that it paints the watched share, with pictures of
/// `size`, inside the picture area, and the area inside the stage. Returns the area.
#[track_caller]
fn watched_share_fits(
    window: &mut Window,
    size: (u32, u32),
    place: &str,
) -> gpui::Bounds<gpui::Pixels> {
    let painted = window.painted_pictures();
    let area = window.cx.debug_bounds("share-picture").unwrap();
    let viewport = window.cx.debug_bounds("share-viewport").unwrap();
    assert!(
        inside(area, viewport),
        "{place}: the picture area {area:?} passes the edge of the stage {viewport:?}"
    );
    assert_fitted(&painted, size, area, place);
    area
}

/// A viewer on an ultrawide monitor changes the size of the window while a share of a
/// screen of 3440 × 1440 (21:9) is watched, in the main window and in the call window in full
/// screen. After each change the first drawing paints the picture inside the stage, with its
/// proportions, as large as the stage allows.
#[gpui::test]
fn a_very_wide_share_fits_the_stage_at_each_size_of_the_window(cx: &mut TestAppContext) {
    let size = (3440, 1440);
    let (_directory, mut window) =
        watch_own_share(cx, size, gpui::size(gpui::px(1600.0), gpui::px(900.0)));
    watched_share_fits(&mut window, size, "1600 × 900");
    for (width, height) in [
        (3440.0, 1400.0),
        (1000.0, 800.0),
        (2560.0, 700.0),
        (800.0, 1000.0),
        (5120.0, 1440.0),
        (1280.0, 720.0),
    ] {
        window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height))));
        watched_share_fits(&mut window, size, &format!("{width} × {height}"));
    }
    // The call window in full screen on the ultrawide monitor, then smaller again.
    window.click("detach-call");
    let mut detached = window.call_window();
    watched_share_fits(&mut detached, size, "the call window");
    detached.click("own-more");
    detached.click("more-fullscreen");
    for (width, height) in [
        (3440.0, 1440.0),
        (1200.0, 800.0),
        (3440.0, 1440.0),
        (640.0, 900.0),
    ] {
        detached.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height))));
        watched_share_fits(
            &mut detached,
            size,
            &format!("the call window at {width} × {height}"),
        );
    }
}

/// A 16:9 share in a stage that is much wider than high (a window across an ultrawide
/// monitor) is drawn at the height of the stage, inside it, at each change of the size.
#[gpui::test]
fn a_16_9_share_fits_a_very_wide_stage(cx: &mut TestAppContext) {
    let size = (1920, 1080);
    let (_directory, mut window) =
        watch_own_share(cx, size, gpui::size(gpui::px(3440.0), gpui::px(900.0)));
    let area = watched_share_fits(&mut window, size, "3440 × 900");
    assert!(
        f32::from(area.size.width) > 2.0 * f32::from(area.size.height),
        "the stage {area:?} is not very wide"
    );
    for (width, height) in [
        (5120.0, 900.0),
        (3440.0, 600.0),
        (2560.0, 1080.0),
        (5120.0, 1440.0),
    ] {
        window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height))));
        watched_share_fits(&mut window, size, &format!("{width} × {height}"));
    }
}

/// A portrait share in a stage that is wider than the picture is drawn at the height
/// of the stage, inside it, and is not enlarged to the width of the stage.
#[gpui::test]
fn a_portrait_share_is_drawn_inside_a_wide_stage(cx: &mut TestAppContext) {
    let area = a_watched_share_is_drawn_inside_its_stage(
        cx,
        (820, 1048),
        gpui::size(gpui::px(1600.0), gpui::px(900.0)),
    );
    assert!(
        area.size.width > area.size.height,
        "the stage {area:?} is not wide"
    );
}

/// A landscape share in a stage that is narrow and short, but wider in its proportions
/// than the picture, is drawn at the height of the stage, inside it.
#[gpui::test]
fn a_landscape_share_is_drawn_inside_a_narrow_and_short_stage(cx: &mut TestAppContext) {
    let area = a_watched_share_is_drawn_inside_its_stage(
        cx,
        (1512, 1048),
        gpui::size(gpui::px(860.0), gpui::px(540.0)),
    );
    assert!(
        f32::from(area.size.width) / f32::from(area.size.height) > 1512.0 / 1048.0,
        "the height of the stage {area:?} does not bound the picture"
    );
}

/// The small pictures of the shares are drawn as camera pictures are (ADR 0774): on macOS
/// from a pixel buffer of Core Video without an image of gpui, and on the other systems as an
/// image that holds the converted pixels.
#[gpui::test]
fn the_small_pictures_of_the_shares_are_drawn_in_the_form_of_a_camera_picture(
    cx: &mut TestAppContext,
) {
    use std::collections::HashMap;
    use std::sync::Arc;

    use junto_client_core::protocol::call::ShareAudio;
    use junto_client_core::protocol::ids::AccountId;
    use junto_media::engine::{SeenShare, ShareId, ShareInfo, ShareState};
    use junto_media::share::ShareKind;
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let other: AccountId = "0198f1c2-7d3a-7b1e-9c55-0a1b2c3d4e5f".parse().unwrap();
    // Two shares: the bar of the shares shows a small picture of each.
    let mut call = connected_call(&mut window, "Daily");
    call.own_shares = std::collections::BTreeMap::from([(
        0,
        ShareState::Running(ShareInfo {
            id: uuid::Uuid::from_u128(3),
            kind: ShareKind::Window,
            sound: ShareAudio::None,
            sound_held: false,
            size: (36, 64),
            frame_rate: 30,
            shows_the_client: false,
        }),
    )]);
    call.shares = vec![SeenShare {
        account_id: other,
        slot: 0,
        kind: Some(ShareKind::Screen),
        frame_rate: Some(30),
        size: Some((64, 36)),
    }];
    call.watched = Some(ShareId::of(other, 0));
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    // The own share is a portrait window, the other one a landscape screen.
    let small = |width: u32, height: u32| {
        let pixels = two_colours(width, height, (200, 30, 30), (30, 30, 200));
        Arc::new(VideoPicture::new(&pixels, false, (width, height)).unwrap())
    };
    calls.show_small_pictures_for_test(HashMap::from([
        (ShareId::own(0), small(36, 64)),
        (ShareId::of(other, 0), small(64, 36)),
    ]));
    window.until_pictures_taken();
    let images = window
        .shell
        .read_with(&window.cx, |shell, _| shell.picture_images());
    #[cfg(target_os = "macos")]
    assert!(
        images.is_empty(),
        "the window holds {} images of gpui for the small pictures",
        images.len()
    );
    #[cfg(not(target_os = "macos"))]
    assert_eq!(images.len(), 2);
    let painted = window.painted_pictures();
    // The selectors of gpui live as long as the program.
    let other_thumbnail: &'static str = format!("share-thumbnail:{other}:0").leak();
    for (thumbnail, size) in [
        ("share-thumbnail:own:0", (36, 64)),
        (other_thumbnail, (64, 36)),
    ] {
        // The picture lies inside the border of one pixel of the frame.
        let area = window
            .cx
            .debug_bounds(thumbnail)
            .unwrap()
            .inset(gpui::px(1.0));
        assert_fitted(&painted, size, area, thumbnail);
    }
}

/// Sound settings that cannot be read are not replaced by an open microphone without a
/// statement: the person is told, and the microphone setting is closed.
#[gpui::test]
fn sound_settings_that_cannot_be_read_are_told_and_close_the_microphone(cx: &mut TestAppContext) {
    // A first start makes the data directory. The file of the sound settings is damaged
    // before the second start.
    let directory = tempfile::tempdir().unwrap();
    open(cx, directory.path()).close();
    let file = voice_file(directory.path());
    std::fs::write(&file, "{ this is not the file of the sound settings").unwrap();
    let window = open(cx, directory.path());
    let (failure, muted, told) = window.state.read_with(&window.cx, |state, _| {
        (
            state.voice_error().map(str::to_owned),
            state.calls().view().muted,
            state.pending().call_told.clone(),
        )
    });
    assert!(
        failure.is_some(),
        "nothing tells that the settings were not read"
    );
    assert!(
        muted,
        "the microphone setting is open with settings that were not read"
    );
    // The person reads why the microphone is closed, outside the settings too.
    assert!(
        told.is_some_and(|told| told.contains("sound settings")),
        "no notice tells that the microphone was closed"
    );
}

/// A share dialog belongs to the call that the window showed when the person opened it.
/// When that call ends while the person chooses, the dialog closes, the window tells that
/// nothing is shared, and nothing is captured (ADR 0736).
#[gpui::test]
fn a_share_dialog_closes_and_tells_when_its_call_ends(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_media_fixture(media, cx));
    });
    window.settle();
    window.click("call-share");
    assert!(window.shows("share-picker"));
    assert!(window.in_shell(|shell, _, _| shell.share_picker_is_open()));

    // The call ends while the dialog is open.
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.show_media_fixture(junto_client::state::view::MediaSnapshot::default(), cx)
        });
    });
    window.settle();
    assert!(!window.shows("share-picker"));
    assert!(!window.in_shell(|shell, _, _| shell.share_picker_is_open()));
    assert!(window.shows("call-told"));
    assert_eq!(
        window
            .state
            .read_with(&window.cx, |state, _| state.pending().call_told.clone())
            .as_deref(),
        Some(junto_client::text::SHARE_DIALOG_CLOSED)
    );
    assert!(window.capture.started().is_empty());
    window.click("dismiss-call-told");
    assert!(!window.shows("call-told"));
}

/// The dialog of a share shows a picture of each listed screen and window, which the
/// capture takes when the dialog lists them (ADR 0738). Two screens of one size have two
/// pictures, so that a person tells them apart.
#[gpui::test]
fn the_share_dialog_shows_a_picture_of_each_screen_and_window(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    let mut sources = window.capture.listed();
    sources.displays.push(junto_media::share::DisplaySource {
        id: 2,
        width: 1280,
        height: 720,
    });
    window.capture.set_sources(sources);
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
        can_share: true,
        ..junto_client::state::view::MediaSnapshot::default()
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_media_fixture(media, cx));
    });
    window.settle();
    window.click("call-share");
    window.until("the screens have their pictures", |window| {
        window.shows("share-preview-image:display:1")
            && window.shows("share-preview-image:display:2")
    });
    // Each tab shows the pictures of its sources (ADR 0738).
    window.click("share-tab-window");
    window.until("the window has its picture", |window| {
        window.shows("share-preview-image:window:11")
    });
    window.click("share-tab-application");
    window.until("the application has its picture", |window| {
        window.shows("share-preview-image:application:4001")
    });
    use junto_media::share::PictureSource;
    assert_eq!(
        window.capture.previewed(),
        [
            PictureSource::Display(1),
            PictureSource::Display(2),
            PictureSource::Window(11),
            PictureSource::Application(junto_media::share::synthetic::PLAYER),
        ]
    );
    window.click("share-cancel");
    assert!(!window.shows("share-picker"));
    assert!(window.capture.started().is_empty());
}

/// The dialog of a share lists its sources in the tabs Screen, Window and Application, and
/// has the tab Browser tab (ADR 0738). The Tab key reaches the open tab, the arrow keys move the focus between the
/// tabs and round the row, and Enter or Space opens the focused tab; a press opens a tab
/// too. An application that is shared has its own sound unless the person chose another.
#[gpui::test]
fn the_tabs_of_the_share_dialog_are_opened_by_the_keyboard_and_the_pointer(
    cx: &mut TestAppContext,
) {
    use junto_media::share::synthetic::{PLAYER, SyntheticCapture};
    use junto_media::share::{PictureSource, SoundChoice};
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    let media = junto_client::state::view::MediaSnapshot {
        calls: junto_media::calls::CallsView {
            call: Some(call),
            ..junto_media::calls::CallsView::default()
        },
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
        window.shows("share-display:1")
    });
    let focused_on = |window: &mut Window, selector: &'static str| {
        let wanted = window
            .cx
            .debug_bounds(selector)
            .map(|bounds| bounds.center());
        wanted.is_some()
            && window
                .cx
                .debug_bounds("focus-report")
                .map(|bounds| bounds.center())
                == wanted
    };
    let tab_of = |window: &mut Window| {
        window.in_shell(|shell, _, _| shell.share_picker_tabs().map(|(open, _)| open))
    };
    use junto_client::shell::share::ShareTab;
    assert_eq!(tab_of(&mut window), Some(ShareTab::Screen));
    assert!(!window.shows("share-window:11"));

    // The keyboard: the arrow keys move the focus, Enter and Space open the focused tab.
    window.tab_to("share-tab-screen");
    window.press("right");
    assert!(focused_on(&mut window, "share-tab-window"));
    assert_eq!(tab_of(&mut window), Some(ShareTab::Screen));
    window.press("enter");
    assert_eq!(tab_of(&mut window), Some(ShareTab::Window));
    assert!(window.shows("share-window:11"));
    assert!(!window.shows("share-display:1"));
    window.press("right");
    assert!(focused_on(&mut window, "share-tab-application"));
    window.press("space");
    assert_eq!(tab_of(&mut window), Some(ShareTab::Application));
    assert!(window.shows("share-application-picture:4001"));
    window.press("right");
    assert!(focused_on(&mut window, "share-tab-browser"));
    window.press("right");
    assert!(focused_on(&mut window, "share-tab-screen"));
    window.press("left");
    assert!(focused_on(&mut window, "share-tab-browser"));
    window.press("home");
    assert!(focused_on(&mut window, "share-tab-screen"));
    window.press("end");
    assert!(focused_on(&mut window, "share-tab-browser"));
    // The closed tabs are not in the order of the Tab key: from the first tab, which is
    // closed, Tab leaves the row past the other closed tab and the open one, and Shift+Tab
    // from the list returns to the open tab.
    window.press("home");
    assert!(focused_on(&mut window, "share-tab-screen"));
    window.press("tab");
    assert!(!focused_on(&mut window, "share-tab-screen"));
    assert!(!focused_on(&mut window, "share-tab-window"));
    assert!(!focused_on(&mut window, "share-tab-application"));
    assert!(!focused_on(&mut window, "share-tab-browser"));
    window.press("shift-tab");
    assert!(focused_on(&mut window, "share-tab-application"));
    window.press("tab");
    assert!(!focused_on(&mut window, "share-tab-application"));

    // The pointer, and a choice that another tab ends. The rows of a fixture call are
    // chosen through the shell; the window live tests press them.
    window.click("share-tab-window");
    assert_eq!(tab_of(&mut window), Some(ShareTab::Window));
    window.in_shell(|shell, _, cx| shell.pick_share_picture(PictureSource::Window(11), cx));
    window.click("share-tab-screen");
    assert_eq!(tab_of(&mut window), Some(ShareTab::Screen));
    assert!(window.shows("share-display:1"));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        None
    );
    window.click("share-tab-application");
    window
        .in_shell(|shell, _, cx| shell.pick_share_picture(PictureSource::Application(PLAYER), cx));
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_sound_help()),
        Some(junto_client::text::sound_of_shared_application("Player").into())
    );
    assert_eq!(
        window.in_shell(|shell, _, _| shell.share_picker_choice()),
        Some((
            PictureSource::Application(PLAYER),
            SoundChoice::Application(SyntheticCapture::player())
        ))
    );
    window.click("share-cancel");
}

/// ADR 0793: without a graphics processor the window takes the pictures of the cameras at
/// most once in 200 ms, and the pictures of the shares as they arrive. With one it takes
/// each newer picture of a camera.
#[gpui::test]
fn without_a_graphics_processor_the_cameras_are_taken_at_most_once_in_200_ms(
    cx: &mut TestAppContext,
) {
    use junto_client_core::protocol::ids::AccountId;
    use junto_media::engine::{MainPicture, Person, ShareId};
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;
    use std::collections::HashMap;
    use std::sync::Arc;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    show_call(&mut window, call);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let frame = |width: u32| {
        let pixels = two_colours(width, 2, (255, 255, 255), (255, 255, 255));
        Arc::new(VideoPicture::new(&pixels, false, (width, 2)).unwrap())
    };
    let camera = Person::Of(AccountId::generate());
    let show_camera = |width: u32| {
        calls.show_camera_pictures_for_test(HashMap::from([(camera, frame(width))]));
    };
    let held = |window: &mut Window| {
        window.until_pictures_taken();
        let (_, _, main) = window.shell.read_with(&window.cx, |shell, _| shell.draws());
        let cameras = window
            .shell
            .read_with(&window.cx, |shell, _| shell.camera_widths());
        (main, cameras.get(&camera).copied())
    };

    // With a graphics processor each newer picture of a camera is taken.
    show_camera(10);
    assert_eq!(held(&mut window).1, Some(10));
    show_camera(11);
    assert_eq!(held(&mut window).1, Some(11));

    // Without one, a picture of a camera is taken, and the cameras rest for 200 ms. The test
    // moves the clock itself to measure the rest.
    window.hold_clock();
    window.in_shell(|shell, window, cx| shell.set_software_video(true, window, cx));
    // The follower starts again and can take the picture that the window holds: a rest that
    // this begins ends first.
    window.until_pictures_taken();
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.park();
    show_camera(20);
    assert_eq!(held(&mut window).1, Some(20));
    // A picture of a camera that arrives in the rest waits; one of the share is taken.
    show_camera(21);
    calls.show_main_picture_for_test(Some(MainPicture {
        share: ShareId::own(0),
        frame: frame(30),
    }));
    assert_eq!(held(&mut window), (Some(30), Some(20)));
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(199));
    window.park();
    assert_eq!(held(&mut window), (Some(30), Some(20)));
    // At the end of the rest the picture that waited is taken, and the next rest begins.
    window.cx.executor().advance_clock(Duration::from_millis(1));
    window.park();
    assert_eq!(held(&mut window).1, Some(21));
    show_camera(22);
    assert_eq!(held(&mut window).1, Some(21));
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    window.park();
    assert_eq!(held(&mut window).1, Some(22));
}

/// Shows the call `call` of the window with these people in it, as the server states them.
pub(crate) fn show_call_with_people(
    window: &mut Window,
    world: &World,
    call: junto_media::calls::ActiveCall,
    people: &[junto_client_core::protocol::ids::AccountId],
) {
    let CallPlace::Channel { channel_id, .. } = call.target.place else {
        unreachable!("a call of a voice channel")
    };
    show_calls_with_people(window, world, call, &[(channel_id, people)]);
}

/// The window draws these people in the calls of these channels of one workspace, and this
/// call of this device.
fn show_calls_with_people(
    window: &mut Window,
    world: &World,
    call: junto_media::calls::ActiveCall,
    calls: &[(
        junto_client_core::protocol::ids::ChannelId,
        &[junto_client_core::protocol::ids::AccountId],
    )],
) {
    use std::sync::Arc;

    use junto_client::state::view::ServerSnapshot;
    use junto_client_core::model::ServerModel;
    use junto_client_core::protocol::call::{Call, CallParticipant, ChannelCall};
    use junto_client_core::protocol::ids::CallId;

    let CallPlace::Channel { workspace_id, .. } = call.target.place else {
        unreachable!("a call of a voice channel")
    };
    let handle = window
        .state
        .read_with(&window.cx, |state, _| state.client().servers()[0].clone());
    let mut snapshot = world.run(handle.api().snapshot()).unwrap().snapshot;
    show_call(window, call);
    let workspace = (snapshot.workspaces.iter_mut())
        .find(|state| state.workspace.id == workspace_id)
        .unwrap();
    for &(channel_id, people) in calls {
        workspace.calls.retain(|call| call.channel_id != channel_id);
        workspace.calls.push(ChannelCall {
            workspace_id,
            channel_id,
            in_use: true,
            call: Some(Call {
                id: CallId::generate(),
                place: CallPlace::Channel {
                    workspace_id,
                    channel_id,
                },
                started_at: Some(time::OffsetDateTime::now_utc()),
                lock: None,
                meeting: None,
                hides_occupants: false,
                participants: people
                    .iter()
                    .map(|account_id| CallParticipant {
                        avatar: None,
                        account_id: *account_id,
                        identity: format!("seat-{account_id}"),
                        joined_at: time::OffsetDateTime::now_utc(),
                        muted: false,
                        deafened: false,
                        microphone_block: None,
                        sound_block: None,
                        hand_raised: false,
                        watching: None,
                        screen_share: None,
                        screen_shares: Vec::new(),
                    })
                    .collect(),
                recording: None,
            }),
        });
    }
    let fixture = ServerSnapshot {
        model: Some(Arc::new(ServerModel::from_snapshot(snapshot))),
        ..ServerSnapshot::of(&handle)
    };
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| state.show_fixture(vec![fixture], cx));
    });
    window.settle();
}

/// The whole area of a call in the channel list takes a dragged person: its name and the
/// rows of the people in it. A drop on the own call of the person asks for nothing.
#[gpui::test]
fn a_person_is_dropped_on_any_part_of_a_call(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseUpEvent, Pixels, PlatformInput, Point, point, px};
    use junto_client_core::protocol::WorkspacePermission;
    use junto_client_core::protocol::ids::AccountId;
    use junto_client_core::protocol::roles::UpdateWorkspaceRole;

    use crate::harness::selector;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    for name in ["Daily", "Focus"] {
        voice_channel(&world, &admin, &mut window, name);
    }
    // The person may move members.
    let workspace_id = window.view().workspace().unwrap().id;
    let api = admin.handle.api();
    let roles = world.run(api.workspace_roles(workspace_id)).unwrap();
    let everyone = roles.iter().find(|role| role.is_everyone).unwrap();
    let mut permissions = everyone.permissions.clone();
    permissions.push(WorkspacePermission::MoveMembers);
    let change = UpdateWorkspaceRole {
        color: None,
        hoist: None,
        name: None,
        permissions: Some(permissions),
    };
    world
        .run(api.update_workspace_role(workspace_id, everyone.id, &change))
        .unwrap();
    window.until("the move permission arrived", |window| {
        window.view().workspace().unwrap().allowed.move_members
    });
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let (ben, carla, diego) = (
        AccountId::generate(),
        AccountId::generate(),
        AccountId::generate(),
    );
    let call = connected_call(&mut window, "Daily");
    let channel = |window: &mut Window, name: &str| {
        let mut channels = window.channels().into_iter();
        channels.find(|row| row.name == name).unwrap().id
    };
    let (daily, focus) = (channel(&mut window, "Daily"), channel(&mut window, "Focus"));
    show_calls_with_people(
        &mut window,
        &world,
        call,
        &[(daily, &[own, ben]), (focus, &[carla, diego])],
    );
    let bounds = |window: &mut Window, name: String| {
        window.settle();
        let shown = window.cx.debug_bounds(selector(name.clone()));
        shown.unwrap_or_else(|| panic!("{name} is not drawn"))
    };
    let area = bounds(&mut window, format!("person-drop:{daily}"));
    let name = bounds(&mut window, format!("channel-row:{daily}"));
    let last = bounds(&mut window, format!("occupant:{ben}"));
    assert_eq!(
        (area.top(), area.bottom()),
        (name.top(), last.bottom()),
        "the area of a call reaches from its name to its last person"
    );
    let start = bounds(&mut window, format!("occupant:{carla}")).center();
    // Drops Carla there, and tells whether the drop made a request: a request clears the
    // refusal of the one before it in the same event.
    let asks = |window: &mut Window, end: Point<Pixels>| {
        window.simulate(|cx| cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none()));
        for to in [start + point(px(12.0), px(0.0)), end] {
            window.simulate(|cx| {
                cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            });
            assert!(window.cx.update(|_, cx| cx.has_active_drag()));
        }
        let state = window.state.clone();
        let release = MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            modifiers: Modifiers::none(),
            click_count: 1,
        };
        window.cx.update(|window, cx| {
            window.dispatch_event(PlatformInput::MouseUp(release), cx);
            assert!(!cx.has_active_drag());
            state.read(cx).pending().call_refused.is_none()
        })
    };
    // The server knows no Carla, so it refuses each request.
    let is_refused = |window: &mut Window| {
        window.until("the server refused the request", |window| {
            window.state.read_with(&window.cx, |state, _| {
                state.pending().call_refused.is_some()
            })
        });
    };
    asks(&mut window, name.center());
    is_refused(&mut window);
    let own_row = bounds(&mut window, format!("occupant:{own}"));
    for (part, end) in [
        ("the name", name.center()),
        ("the first person", own_row.center()),
        ("between two people", point(area.center().x, last.top())),
        ("the last person", last.center()),
        (
            "the lower left corner",
            point(area.left() + px(1.0), area.bottom() - px(1.0)),
        ),
    ] {
        assert!(asks(&mut window, end), "a drop on {part} asks for nothing");
        is_refused(&mut window);
    }
    for own_part in [
        format!("channel-row:{focus}"),
        format!("occupant:{carla}"),
        format!("occupant:{diego}"),
    ] {
        let end = bounds(&mut window, own_part.clone()).center() + point(px(20.0), px(0.0));
        assert!(
            !asks(&mut window, end),
            "a drop on {own_part}, in the present call of the person, asks the server"
        );
    }
}

/// A portrait camera picture in a tile that is wider than high is drawn inside the
/// tile, at its height, with its proportions.
#[gpui::test]
fn a_portrait_camera_is_drawn_inside_a_wide_tile(cx: &mut TestAppContext) {
    use std::collections::HashMap;
    use std::sync::Arc;

    use junto_media::camera::CameraState;
    use junto_media::engine::Person;
    use junto_media::share::picture::VideoPicture;
    use junto_media::share::synthetic::two_colours;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let mut call = connected_call(&mut window, "Daily");
    call.camera = CameraState::Running;
    show_call_with_people(&mut window, &world, call, &[own]);
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let pixels = two_colours(36, 64, (200, 30, 30), (30, 30, 200));
    calls.show_camera_pictures_for_test(HashMap::from([(
        Person::Own,
        Arc::new(VideoPicture::new(&pixels, true, (36, 64)).unwrap()),
    )]));
    window.until_pictures_taken();
    let painted = window.painted_pictures();
    let tile = window
        .cx
        .debug_bounds(crate::harness::selector(format!("call-tile:{own}")))
        .unwrap();
    assert!(
        tile.size.width > tile.size.height,
        "the tile {tile:?} is not wide"
    );
    // The picture lies inside the border of one pixel of the tile.
    assert_fitted(
        &painted,
        (36, 64),
        tile.inset(gpui::px(1.0)),
        "the camera tile",
    );
}

/// An avatar of a picture that is higher than wide, set through the API, is drawn as a square
/// inside its call tile: the window holds the middle square of the picture, and the avatar
/// element is a square whatever image it draws.
#[gpui::test]
fn a_portrait_avatar_is_drawn_in_its_square_in_a_tile(cx: &mut TestAppContext) {
    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let handle = window
        .state
        .read_with(&window.cx, |state, _| state.client().servers()[0].clone());
    world
        .run(handle.api().set_avatar(crate::pictures::png(48, 200)))
        .unwrap();
    let call = connected_call(&mut window, "Daily");
    show_call_with_people(&mut window, &world, call, &[own]);
    let avatar = crate::harness::selector(format!("avatar-image:{}", own.as_uuid().as_u128()));
    window.until("the avatar picture is drawn in the tile", |window| {
        window.shows(avatar)
    });
    let drawn = window.cx.debug_bounds(avatar).unwrap();
    let tile = window
        .cx
        .debug_bounds(crate::harness::selector(format!("call-tile:{own}")))
        .unwrap();
    assert!(
        (f32::from(drawn.size.width) - f32::from(drawn.size.height)).abs() <= 1.0,
        "the avatar was laid out at {drawn:?}, not as a square"
    );
    assert!(
        inside(drawn, tile),
        "the avatar {drawn:?} passes the edge of the tile {tile:?}"
    );
}

/// A person in a voice channel of the channel list shows a status text as a second line
/// inside a row that is that much taller (ADR 0401).
#[gpui::test]
fn the_row_of_a_person_in_a_voice_channel_shows_the_status_text(cx: &mut TestAppContext) {
    use junto_client_core::protocol::presence::StatusText;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let server_id = window.view().selected.unwrap().id;
    let call = connected_call(&mut window, "Daily");
    show_call_with_people(&mut window, &world, call, &[own]);
    let row = crate::harness::selector(format!("occupant:{own}"));
    window.until("the own row is drawn", |window| window.shows(row));
    let plain = window.cx.debug_bounds(row).unwrap();

    window.state.update(&mut window.cx, |state, cx| {
        let status = StatusText {
            text: "Out of office".to_owned(),
            until: None,
        };
        state.set_status_text(server_id, Some(status), cx);
    });
    let line = crate::harness::selector(format!("occupant-status-text:{own}"));
    window.until("the status text is under the name", |window| {
        window.state.read_with(&window.cx, |state, _| {
            state.status_text(server_id, own).is_some()
        }) && window.shows(line)
    });
    window.settle();
    let (row, line) = (
        window.cx.debug_bounds(row).unwrap(),
        window.cx.debug_bounds(line).unwrap(),
    );
    assert!(
        inside(line, row),
        "the status line {line:?} passes the edge of its row {row:?}"
    );
    assert!(
        row.size.height > plain.size.height,
        "the row with a status text is not taller: {row:?}, {plain:?}"
    );
}

/// The stage and the channel list of a call of 601 people build the tiles and the rows
/// in view only, and a scroll of each brings the last people into view (ADR 0735). The window
/// holds the profiles of the people, so it reads none: each answer of a read costs a frame,
/// and 601 reads took longer than the limit of a wait on two processors.
#[gpui::test]
fn a_call_of_many_people_draws_the_tiles_and_the_rows_in_view(cx: &mut TestAppContext) {
    use junto_client_core::protocol::ids::AccountId;

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(1600.0), gpui::px(900.0))));
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let own = window.view().person.account_id.unwrap();
    let people: Vec<AccountId> = std::iter::once(own)
        .chain((1..601).map(|_| AccountId::generate()))
        .collect();
    let call = connected_call(&mut window, "Daily");
    let server_id = admin.handle.id();
    let profiles = people
        .iter()
        .enumerate()
        .map(|(seat, account)| (*account, format!("Person {seat}"), None))
        .collect();
    let state = window.state.clone();
    window.cx.update(|_, cx| {
        state.update(cx, |state, cx| {
            state.show_people_fixture(server_id, profiles, cx)
        })
    });
    show_call_with_people(&mut window, &world, call, &people);
    let tile = |account: &AccountId| crate::harness::selector(format!("call-tile:{account}"));
    let drawn = |window: &mut Window| {
        window.settle();
        people
            .iter()
            .filter(|account| window.cx.debug_bounds(tile(account)).is_some())
            .count()
    };
    let at_start = drawn(&mut window);
    assert!(
        (1..150).contains(&at_start),
        "the stage draws {at_start} tiles of 601 people"
    );
    let last = people.last().unwrap();
    assert!(
        window.cx.debug_bounds(tile(last)).is_none(),
        "the tile of the last person is drawn before a scroll"
    );
    // One turn of the wheel to the end of the stage.
    window.wheel_by("call-area", -20_000.0);
    let area = window.cx.debug_bounds("call-area").unwrap();
    let shown = window.cx.debug_bounds(tile(last));
    assert!(
        shown.is_some_and(|shown| shown.top() >= area.top() && shown.bottom() <= area.bottom()),
        "the tile of the last person is not in view at the end of the stage: {shown:?} in {area:?}"
    );
    assert!(
        window.cx.debug_bounds(tile(&people[0])).is_none(),
        "the tile of the first person is still drawn at the end of the stage"
    );
    let at_end = drawn(&mut window);
    assert!(
        (1..150).contains(&at_end),
        "the stage draws {at_end} tiles of 601 people at its end"
    );

    // The people under the voice channel in the channel list.
    let row = |account: &AccountId| crate::harness::selector(format!("occupant:{account}"));
    let rows = |window: &mut Window| {
        window.settle();
        people
            .iter()
            .filter(|account| window.cx.debug_bounds(row(account)).is_some())
            .count()
    };
    let at_start = rows(&mut window);
    assert!(
        (1..150).contains(&at_start),
        "the channel list draws {at_start} rows of 601 people"
    );
    assert!(
        window.cx.debug_bounds(row(last)).is_none(),
        "the row of the last person is drawn before a scroll"
    );
    window.wheel_by("channel-list", -40_000.0);
    let list = window.cx.debug_bounds("channel-list").unwrap();
    let shown = window.cx.debug_bounds(row(last));
    assert!(
        shown.is_some_and(|shown| shown.top() >= list.top() && shown.bottom() <= list.bottom()),
        "the row of the last person is not in view at the end of the list: {shown:?} in {list:?}"
    );
    assert!(
        window.cx.debug_bounds(row(&people[0])).is_none(),
        "the row of the first person is still drawn at the end of the list"
    );
    let at_end = rows(&mut window);
    assert!(
        (1..150).contains(&at_end),
        "the channel list draws {at_end} rows of 601 people at its end"
    );
}

/// ADR 0735: the tiles of the people fill the free area of the stage, with the largest 16:9
/// size at which all of them fit: 1, 2, 4 and 9 people, at two sizes of the window. Before
/// the change every tile had 222 by 126 design pixels in the middle of the stage.
#[gpui::test]
fn the_tiles_of_the_people_fill_the_stage(cx: &mut TestAppContext) {
    use std::sync::Arc;

    use junto_client::state::view::ServerSnapshot;
    use junto_client_core::model::ServerModel;
    use junto_client_core::protocol::call::{Call, CallParticipant, ChannelCall};
    use junto_client_core::protocol::ids::{AccountId, CallId};

    let world = World::new();
    let server = world.server("Acme Studio");
    let admin = world.owner(&server);
    let (_directory, mut window) = member(cx, &world, &server.address(), &admin, "Luca");
    voice_channel(&world, &admin, &mut window, "Daily");
    window.click_channel("Daily");
    let call = connected_call(&mut window, "Daily");
    let CallPlace::Channel {
        workspace_id,
        channel_id,
    } = call.target.place
    else {
        unreachable!("a call of a voice channel")
    };
    let own = window.view().person.account_id.unwrap();
    let handle = window
        .state
        .read_with(&window.cx, |state, _| state.client().servers()[0].clone());
    let snapshot = world.run(handle.api().snapshot()).unwrap().snapshot;
    show_call(&mut window, call);
    let participant = |account_id: AccountId| CallParticipant {
        avatar: None,
        account_id,
        identity: format!("seat-{account_id}"),
        joined_at: time::OffsetDateTime::now_utc(),
        muted: false,
        deafened: false,
        microphone_block: None,
        sound_block: None,
        hand_raised: false,
        watching: None,
        screen_share: None,
        screen_shares: Vec::new(),
    };
    // Two windows whose stages are wider than high, so two people are side by side.
    for (width, height) in [(1800.0, 900.0), (1500.0, 640.0)] {
        window.simulate(|cx| cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height))));
        for (count, columns) in [(1usize, 1usize), (2, 2), (4, 2), (9, 3)] {
            let people: Vec<AccountId> = std::iter::once(own)
                .chain((1..count).map(|_| AccountId::generate()))
                .collect();
            let mut snapshot = snapshot.clone();
            let workspace = (snapshot.workspaces.iter_mut())
                .find(|state| state.workspace.id == workspace_id)
                .unwrap();
            workspace.calls.retain(|call| call.channel_id != channel_id);
            workspace.calls.push(ChannelCall {
                workspace_id,
                channel_id,
                in_use: true,
                call: Some(Call {
                    id: CallId::generate(),
                    place: CallPlace::Channel {
                        workspace_id,
                        channel_id,
                    },
                    started_at: Some(time::OffsetDateTime::now_utc()),
                    lock: None,
                    meeting: None,
                    hides_occupants: false,
                    participants: people.iter().map(|account| participant(*account)).collect(),
                    recording: None,
                }),
            });
            let fixture = ServerSnapshot {
                model: Some(Arc::new(ServerModel::from_snapshot(snapshot))),
                ..ServerSnapshot::of(&handle)
            };
            let state = window.state.clone();
            window.cx.update(|_, cx| {
                state.update(cx, |state, cx| state.show_fixture(vec![fixture], cx));
            });
            let tiles = |window: &mut Window| -> Option<Vec<gpui::Bounds<gpui::Pixels>>> {
                window.settle();
                people
                    .iter()
                    .map(|account| {
                        window
                            .cx
                            .debug_bounds(crate::harness::selector(format!("call-tile:{account}")))
                    })
                    .collect()
            };
            // The span of the tiles across or down the area of the stage, from 0 to 1.
            let fill = |window: &mut Window| -> f32 {
                let (Some(tiles), Some(area)) =
                    (tiles(window), window.cx.debug_bounds("call-area"))
                else {
                    return 0.0;
                };
                let left = tiles
                    .iter()
                    .map(|tile| f32::from(tile.left()))
                    .fold(f32::MAX, f32::min);
                let right = tiles
                    .iter()
                    .map(|tile| f32::from(tile.right()))
                    .fold(0.0, f32::max);
                let top = tiles
                    .iter()
                    .map(|tile| f32::from(tile.top()))
                    .fold(f32::MAX, f32::min);
                let bottom = tiles
                    .iter()
                    .map(|tile| f32::from(tile.bottom()))
                    .fold(0.0, f32::max);
                ((right - left) / f32::from(area.size.width))
                    .max((bottom - top) / f32::from(area.size.height))
            };
            window.until("the tiles fill the stage", |window| fill(window) > 0.97);
            let tiles = tiles(&mut window).unwrap();
            let area = window.cx.debug_bounds("call-area").unwrap();
            let first = tiles[0].size;
            let mut lefts: Vec<i32> = Vec::new();
            for tile in &tiles {
                assert_eq!(tile.size, first, "{count} people: tiles of one size");
                assert!(
                    tile.left() >= area.left() - gpui::px(1.0)
                        && tile.right() <= area.right() + gpui::px(1.0)
                        && tile.top() >= area.top() - gpui::px(1.0)
                        && tile.bottom() <= area.bottom() + gpui::px(1.0),
                    "{count} people: a tile {tile:?} outside the stage {area:?}"
                );
                let left = f32::from(tile.left()).round() as i32;
                if !lefts.contains(&left) {
                    lefts.push(left);
                }
            }
            let ratio = f32::from(first.width) / f32::from(first.height);
            assert!(
                (ratio - 16.0 / 9.0).abs() < 0.05,
                "{count} people: {first:?}"
            );
            assert!(area.size.width > area.size.height, "a wide stage: {area:?}");
            assert_eq!(
                lefts.len(),
                columns,
                "{count} people in a window of {width}, stage {area:?}"
            );
        }
    }
}

/// The keys of a call (ADR 0776, ADR 0777): the source of the system reads them only in a call;
/// its key of push to talk sends the microphone, the default key that mutes (Control+Shift+M)
/// closes it; a window gives the key that mutes only while no source gives it.
#[gpui::test]
fn the_keys_of_a_call_reach_the_call_from_the_source_and_from_the_window(cx: &mut TestAppContext) {
    use junto_client_core::global_keys::{HeldKeys, Key};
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
        state.set_input_mode(InputMode::PushToTalk, cx);
    });
    window.settle();
    let calls = window
        .state
        .read_with(&window.cx, |state, _| state.calls().clone());
    let talking = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().talking())
    };
    let muted = |window: &mut Window| {
        window
            .state
            .read_with(&window.cx, |state, _| state.calls().view().muted)
    };

    // Outside a call nothing is read.
    held.hold(Ok(vec![Key::Alt]));
    std::thread::sleep(Duration::from_millis(150));
    window.settle();
    assert_eq!(held.readings(), 0);
    assert!(!talking(&mut window));

    // In a call the key of push to talk that the source holds sends the microphone.
    let call = connected_call(&mut window, "Daily");
    calls.show_view_for_test(CallsView {
        call: Some(call.clone()),
        ..CallsView::default()
    });
    window.until("the held key of push to talk sends the microphone", talking);
    held.hold(Ok(Vec::new()));
    window.until("the release ends it", |window| !talking(window));

    // The key that mutes, from the source, closes the microphone.
    assert!(!muted(&mut window));
    held.hold(Ok(vec![Key::Control, Key::Shift, Key::Letter('M')]));
    window.until("the key that mutes closed the microphone", muted);
    held.hold(Ok(Vec::new()));
    // While the source gives the key, a press of it in the window is not a second press.
    calls.set_muted(false);
    window.settle();
    window.press("ctrl-shift-m");
    std::thread::sleep(Duration::from_millis(100));
    window.settle();
    assert!(!muted(&mut window));

    // The call ends: the readings stop.
    calls.show_view_for_test(CallsView::default());
    window.settle();
    std::thread::sleep(Duration::from_millis(100));
    let readings = held.readings();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(held.readings(), readings);
    window.close();

    // A start without a source: the window that is in front gives the key that mutes.
    let (_other_directory, mut window) = member(cx, &world, &server.address(), &admin, "Ana");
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
    assert!(!muted(&mut window));
    window.press("ctrl-shift-m");
    window.until(
        "the key that mutes in the window closed the microphone",
        muted,
    );
}
