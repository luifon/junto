//! The window while the host of the recordings is away, and the question before a time limit
//! that deletes recordings at once (ADR 0617).

use gpui::TestAppContext;
use junto_client::state::recorded::JobShown;
use junto_client::text;
use junto_client_core::protocol::recording::RecordingService;
use junto_client_core::protocol::roles::CreateServerRole;
use junto_client_core::protocol::{ServerPermission, WorkspacePermission};

use crate::admin_pages::{awaited, click_in_page, open_page};
use crate::recording_server::Spoken;
use crate::transcripts::{Scene, give_everyone, scene, show_own_call};

#[gpui::test]
fn an_absent_host_leaves_the_transcript_and_offers_no_file_and_no_recording(
    cx: &mut TestAppContext,
) {
    let Scene {
        world,
        server,
        admin,
        mut window,
        luca,
        ada,
        voice,
        workspace_id,
        _directory,
        ..
    } = scene(cx);
    give_everyone(
        &world,
        &admin,
        workspace_id,
        WorkspacePermission::RecordCalls,
    );
    let recording_id = world.run(server.record(voice, &[&admin.handle, &luca]));
    let said = Spoken {
        account_id: ada,
        speaker: None,
        start_ms: 100,
        end_ms: 200,
        text: "The quartz review is next.".to_owned(),
    };
    world.run(server.transcribe(recording_id, &[said]));
    window.click_channel("Daily");
    let detail = awaited(&mut window, "the card with its transcript", |window| {
        window
            .card_detail(recording_id)
            .filter(|detail| detail.job == JobShown::Ready && detail.transcript.held == 1)
    });
    assert!(!detail.away && window.shows("open-recording"));
    assert!(!window.shows("recording-files-away"));

    world.run(server.tell_service(RecordingService::Unavailable));
    window.until("the card states that its files are away", |window| {
        window.shows("recording-files-away")
    });
    assert!(!window.shows("open-recording"));
    window.click("download-recording");
    window.click_named("recorded-file-0".to_owned());
    let after = window.card_detail(recording_id).unwrap();
    assert!(after.files.iter().all(|file| file.download.is_none()));
    window.press("escape");
    // The transcript is in the database: it stays readable.
    window.click_named(format!("show-transcript:{recording_id}"));
    window.until("the transcript is read", |window| {
        window.shows("transcript-lines")
    });
    window.click("close-transcript");
    world.run(server.tell_service(RecordingService::Available));
    window.until("the files are offered again", |window| {
        window.shows("open-recording") && !window.shows("recording-files-away")
    });

    world.run(server.tell_service(RecordingService::Unavailable));
    let seat = world.run(server.enter(voice, &luca, false));
    show_own_call(&mut window, &seat, workspace_id, voice);
    window.until("the control of the recording is shown", |window| {
        window.shows("start-recording") && !window.shows("record-language")
    });
    window.click("start-recording");
    assert!(!window.shows("cancel-recording"));

    world.run(server.tell_service(RecordingService::NoRecorder));
    window.until("a server without a recorder offers none", |window| {
        !window.shows("start-recording")
    });

    world.run(server.tell_service(RecordingService::Available));
    window.until("the recordings are offered again", |window| {
        window.shows("record-language")
    });
    // The server refuses the start: the reason is told, and "Record" is offered again.
    server.set_disk_full(true);
    window.click("start-recording");
    window.until("the refusal is told", |window| {
        window.shows("recording-error")
    });
    assert!(!window.shows("recording-indicator"));
    window.click("dismiss-recording-error");
    assert!(!window.shows("recording-error") && window.may_record());
    server.set_disk_full(false);
    window.click("start-recording");
    window.until("the recording starts", |window| {
        window.shows("cancel-recording")
    });
}

#[gpui::test]
fn a_recording_time_limit_asks_before_it_deletes_recordings(cx: &mut TestAppContext) {
    let Scene {
        world,
        server,
        admin,
        mut window,
        luca,
        own,
        voice,
        workspace_id,
        _directory,
        ..
    } = scene(cx);
    let api = admin.handle.api();
    let operators = CreateServerRole {
        color: None,
        hoist: false,
        name: "Operators".to_owned(),
        permissions: vec![ServerPermission::Administrator],
    };
    let operators = world.run(api.create_server_role(&operators)).unwrap();
    world
        .run(api.assign_server_role(own, operators.id))
        .unwrap();
    world.run(server.record(voice, &[&admin.handle, &luca]));
    server.advance(2 * 24 * 60 * 60);
    let stored = |world: &crate::harness::World| {
        world
            .run(admin.handle.api().recording_retention(workspace_id))
            .unwrap()
            .days
    };
    window.open_administration();
    open_page(&mut window, "admin-nav-archive", |window| {
        window.shows("days-recording-retention")
    });
    let limit = |window: &mut crate::harness::Window, days: &str| {
        click_in_page(window, "days-recording-retention");
        window.click("days-field");
        window.press("secondary-a backspace");
        crate::rehearsal::type_into(window, "days-field", days);
        click_in_page(window, "admin-form-send");
    };

    limit(&mut window, "1");
    window.until("the page asks first", |window| {
        window.shows("retention-delete-confirm")
    });
    assert_eq!(
        text::admin::recordings_to_delete(1, Some(1)),
        "1 recording is older than 1 day. It is deleted at once, and nobody can restore it."
    );
    assert_eq!(stored(&world), None);
    click_in_page(&mut window, "retention-delete-cancel");
    window.until("the question is put away", |window| {
        !window.shows("retention-delete-confirm") && !window.shows("days-field")
    });
    assert_eq!(stored(&world), None);

    // A limit that deletes nothing now is saved without a question.
    limit(&mut window, "30");
    window.until("the limit is saved", |window| {
        !window.shows("days-field") && !window.shows("retention-delete-confirm")
    });
    window.until("the server has the limit", |_| stored(&world) == Some(30));

    limit(&mut window, "1");
    window.until("the page asks again", |window| {
        window.shows("retention-delete-confirm")
    });
    click_in_page(&mut window, "retention-delete-confirm");
    window.until("the confirmed limit is saved", |_| {
        stored(&world) == Some(1)
    });
    window.until("the form is closed", |window| {
        !window.shows("retention-delete-confirm") && !window.shows("days-field")
    });
}
