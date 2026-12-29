//! A server whose recordings are on another host, while that host is away (ADR 0617).

use junto_protocol::error::ErrorCode;
use junto_protocol::events::Event;
use junto_protocol::recording::{Recording, RecordingService, RecordingState, RecordingStopReason};
use junto_protocol::server::Health;
use junto_protocol::snapshot::Snapshot;
#[cfg(unix)]
use junto_protocol::transcript::TranscriptState;
use junto_server::recordings::reach::{self, MARKER};
use reqwest::StatusCode;
use time::Duration;

use crate::recordings_support::{FakeWorker, Studio, parts};
#[cfg(unix)]
use crate::recordings_support::{Said, transcript_of};
#[cfg(unix)]
use crate::support::Scratch;
use crate::support::{Member, TestServer};

/// A server with its recordings on another host that is reached.
async fn remote(worker: Option<&FakeWorker>) -> TestServer {
    remote_with(worker, |_| {}).await
}

async fn remote_with(
    worker: Option<&FakeWorker>,
    configure: impl FnOnce(&mut junto_server::config::Config),
) -> TestServer {
    let transcriber = worker.map(FakeWorker::settings);
    let server = TestServer::start_for_calls_with(|config| {
        let recorder = config.recorder.as_mut().unwrap();
        recorder.remote = true;
        recorder.transcriber = transcriber;
        config.limits.recordings.reach_time_limit = Duration::milliseconds(300);
        config.limits.recordings.away_stop_after = Duration::milliseconds(200);
        configure(config);
    })
    .await;
    std::fs::write(server.recordings_dir().join(MARKER), b"").unwrap();
    assert!(server.state.recordings.look().await);
    server
}

/// Takes the file system away: an empty directory is in its place.
fn unmount(server: &TestServer) {
    let directory = server.recordings_dir();
    std::fs::rename(&directory, directory.with_extension("host")).unwrap();
    std::fs::create_dir(&directory).unwrap();
}

/// Puts the file system back. Nothing may have been written into the empty directory.
fn mount(server: &TestServer) {
    let directory = server.recordings_dir();
    std::fs::remove_dir(&directory).unwrap();
    std::fs::rename(directory.with_extension("host"), &directory).unwrap();
}

/// The recorder of the tests writes into the directory of the server. A real one writes on
/// its own host: what it wrote during the absence is moved there.
fn recorder_wrote(server: &TestServer) {
    fn carry(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                carry(&entry.path(), &target);
                std::fs::remove_dir(entry.path()).unwrap();
            } else {
                std::fs::rename(entry.path(), target).unwrap();
            }
        }
    }
    let directory = server.recordings_dir();
    carry(&directory, &directory.with_extension("host"));
}

async fn health(server: &TestServer) -> Health {
    server
        .send::<serde_json::Value>(reqwest::Method::GET, "/api/v1/health", None, None, None)
        .await
        .ok(StatusCode::OK)
}

async fn service(server: &TestServer, member: &Member) -> Option<RecordingService> {
    server
        .get(member, "/api/v1/snapshot")
        .await
        .ok::<Snapshot>(StatusCode::OK)
        .recording_service
}

fn file_of(done: &junto_protocol::recording::RecordingDetail) -> String {
    let (composite, _) = parts(done);
    format!(
        "/api/v1/recordings/{}/segments/{}/file",
        done.recording.id, composite.id
    )
}

#[tokio::test]
async fn an_absent_host_keeps_the_list_readable_and_loses_no_recording() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    let done = studio.finished().await;
    assert_eq!(done.recording.state, RecordingState::Ready);
    assert_eq!(
        service(server, ann).await,
        Some(RecordingService::Available)
    );
    assert_eq!(health(server).await.recordings_reachable, Some(true));

    // The server has not noticed yet: the missing file is no lost file.
    unmount(server);
    server
        .get(ann, &file_of(&done))
        .await
        .error(ErrorCode::RecordingsUnavailable);
    assert_eq!(
        service(server, ann).await,
        Some(RecordingService::Unavailable)
    );
    let state = health(server).await;
    assert_eq!(state.recordings_reachable, Some(false));
    assert!(state.database);
    assert_eq!(state.storage_low, None);
    let page = server.recordings(ann, scene.workspace_id).await;
    assert_eq!(page.recordings, std::slice::from_ref(&done.recording));
    server
        .record_reply(ann, scene.voice.id)
        .await
        .error(ErrorCode::RecordingsUnavailable);

    mount(server);
    assert!(server.state.recordings.look().await);
    assert_eq!(
        server.get(ann, &file_of(&done)).await.status,
        StatusCode::OK
    );
    server
        .record_reply(ann, scene.voice.id)
        .await
        .ok::<Recording>(StatusCode::OK);
}

#[tokio::test]
async fn a_removal_waits_for_the_host_and_its_files_are_deleted_afterwards() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, owner) = (&scene.server, &scene.owner);
    let done = studio.finished().await;
    unmount(server);
    let path = format!("/api/v1/recordings/{}", done.recording.id);
    assert_eq!(
        server.delete(owner, &path).await.status,
        StatusCode::NO_CONTENT
    );
    // The first pass does not know yet that the host is away, and the second does.
    server.process().await;
    server.process().await;
    assert_eq!(server.count("file_removals").await, 1);

    mount(server);
    assert!(server.state.recordings.look().await);
    let directory = server.recordings_dir().join(done.recording.id.to_string());
    assert!(directory.is_dir());
    server.process().await;
    assert!(!directory.exists());
    assert_eq!(server.count("file_removals").await, 0);
}

#[tokio::test]
async fn the_processing_waits_for_the_host_without_a_counted_attempt() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    let started = studio.record().await;
    server.clock.advance(Duration::seconds(2));
    studio.stop(started.id).await;
    unmount(server);
    for _ in 0..5 {
        server.process().await;
        server.clock.advance(Duration::minutes(5));
    }
    assert_eq!(
        server.recording(ann, started.id).await.recording.state,
        RecordingState::Processing
    );
    let attempts: i32 = sqlx::query_scalar("select processing_attempts from recordings")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(attempts, 0);

    mount(server);
    assert!(server.state.recordings.look().await);
    assert_eq!(server.process().await, 1);
    assert_eq!(
        server.recording(ann, started.id).await.recording.state,
        RecordingState::Ready
    );
}

/// The link is cut while a file is examined and is back before the end of the attempt. What
/// the program then says about the file is no statement about it.
#[cfg(unix)]
#[tokio::test]
async fn a_cut_that_ends_before_the_attempt_leaves_no_problem_at_a_file() {
    let scratch = Scratch::new();
    let program = scratch.0.join("ffprobe");
    let cut = scratch.0.join("cut");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\nif [ -e '{cut}' ]; then\n  d=$(cat '{cut}'); rm '{cut}'\n  \
             mv \"$d\" \"$d.cut\"; mkdir \"$d\"; sleep 1; rmdir \"$d\"; mv \"$d.cut\" \"$d\"\n  \
             echo 'Input/output error' >&2; exit 1\nfi\nexec ffprobe \"$@\"\n",
            cut = cut.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let server = remote_with(None, |config| {
        config.recorder.as_mut().unwrap().ffprobe = program;
    })
    .await;
    let studio = Studio::on(server).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    let started = studio.record().await;
    server.clock.advance(Duration::seconds(2));
    studio.stop(started.id).await;
    std::fs::write(&cut, server.recordings_dir().display().to_string()).unwrap();

    let app = server.state.clone();
    let looks = tokio::spawn(async move {
        loop {
            app.recordings.look().await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
    server.process().await;
    assert!(!cut.exists());
    assert_eq!(
        server.recording(ann, started.id).await.recording.state,
        RecordingState::Processing
    );
    let attempts: i32 = sqlx::query_scalar("select processing_attempts from recordings")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(attempts, 0);
    looks.abort();
    assert!(server.state.recordings.look().await);
    server.process().await;
    let done = server.recording(ann, started.id).await;
    assert_eq!(done.recording.state, RecordingState::Ready);
}

/// The audio of a lost job can arrive after the server reached the files again: a track
/// without a file is looked for in every attempt before it counts as missing.
#[tokio::test]
async fn a_track_without_a_file_is_looked_for_again() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    server.recorder().lose_files(true);
    let started = studio.record().await;
    server.clock.advance(Duration::seconds(2));
    studio.stop(started.id).await;
    for expected in [
        RecordingState::Processing,
        RecordingState::Processing,
        RecordingState::Failed,
    ] {
        server.process().await;
        let state = server.recording(ann, started.id).await.recording.state;
        assert_eq!(state, expected);
        server.clock.advance(Duration::minutes(5));
    }
}

/// The host goes away while the worker runs, and the worker fails for that reason.
#[cfg(unix)]
#[tokio::test]
async fn a_transcription_that_loses_the_host_waits_without_a_counted_attempt() {
    let worker = FakeWorker::new();
    let studio = Studio::on(remote(Some(&worker)).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    let done = studio.finished().await;
    let directory = server.recordings_dir();
    let (here, aside) = (
        directory.display().to_string(),
        directory.with_extension("host").display().to_string(),
    );
    worker.behave(&format!("mv '{here}' '{aside}'; mkdir '{here}'; exit 1"));
    assert!(server.transcribe().await);
    let state = server.recording(ann, done.recording.id).await;
    assert_eq!(state.recording.transcript, TranscriptState::Waiting);
    assert!(!server.transcribe().await);
    assert_eq!(worker.runs().len(), 1);
    let attempts: i32 = sqlx::query_scalar("select attempts from transcripts")
        .fetch_one(&server.db)
        .await
        .unwrap();
    assert_eq!(attempts, 0);

    mount(server);
    assert!(server.state.recordings.look().await);
    worker.behave("");
    worker.give(&transcript_of(
        &done,
        (&[], &[]),
        &[Said(0, 0, 900, "Good morning.", None)],
    ));
    assert!(server.transcribe().await);
    let state = server.recording(ann, done.recording.id).await;
    assert_eq!(state.recording.transcript, TranscriptState::Ready);
}

/// A network file system whose host is gone does not answer: nothing waits for it.
#[tokio::test]
async fn a_file_system_that_does_not_answer_delays_no_request() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    studio.finished().await;
    server.disk().set_hangs(true);
    // More looks than threads that may wait: each ends at the time limit.
    for _ in 0..6 {
        assert!(!server.state.recordings.look().await);
    }
    let answered = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert_eq!(health(server).await.recordings_reachable, Some(false));
        server.recordings(ann, scene.workspace_id).await;
        server
            .record_reply(ann, scene.voice.id)
            .await
            .error(ErrorCode::RecordingsUnavailable);
        server.tend().await;
        server.process().await;
        junto_server::maintenance::run_once(&server.state)
            .await
            .unwrap();
        let seat = server.enter_call(&scene.owner, scene.voice.id).await;
        assert_eq!(seat.room, studio.ann_seat.room);
    })
    .await;
    server.disk().set_hangs(false);
    answered.expect("a request waited for the file system");
    let mut reached = false;
    for _ in 0..50 {
        reached = server.state.recordings.look().await;
        if reached {
            break;
        }
    }
    assert!(reached);
}

#[tokio::test]
async fn a_recording_that_runs_ends_with_the_reason_when_the_host_stays_away() {
    let studio = Studio::on(remote(None).await).await;
    let scene = &studio.scene;
    let (server, ann) = (&scene.server, &scene.ann);
    let started = studio.record().await;
    unmount(server);
    assert!(!server.state.recordings.look().await);
    // A short absence does not end it: the recorder writes on its own host.
    server.tend().await;
    assert_eq!(server.recording(ann, started.id).await.recording.stop, None);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    server.tend().await;
    let stop = server.recording(ann, started.id).await.recording.stop;
    assert_eq!(stop.unwrap().reason, RecordingStopReason::HostUnreachable);
    server.tend().await;
    server.tend().await;
    recorder_wrote(server);
    mount(server);
    assert!(server.state.recordings.look().await);
    server.process().await;
    let ended = server.recording(ann, started.id).await.recording.state;
    assert!(
        matches!(ended, RecordingState::Ready | RecordingState::PartlyFailed),
        "{ended:?}"
    );
}

#[tokio::test]
async fn a_start_without_the_host_serves_and_tells_the_clients_when_it_arrives() {
    let mut server = TestServer::start_with_tasks(|config| {
        config.recorder.as_mut().unwrap().remote = true;
        config.limits.recordings.reach_interval = Duration::milliseconds(50);
    })
    .await;
    let owner = server.owner().await;
    let mut stream = server.full_stream(&owner).await;
    assert_eq!(
        service(&server, &owner).await,
        Some(RecordingService::Unavailable)
    );
    std::fs::write(server.recordings_dir().join(MARKER), b"").unwrap();
    let told = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Event::RecordingServiceChanged { service } = stream.event().await.1
                && service == RecordingService::Available
            {
                break;
            }
        }
    })
    .await;
    assert!(told.is_ok());
    server.stop().await;
}

/// A client can take its state while another task has seen a loss that the next look of the
/// task that tells the clients does not see any more.
#[tokio::test]
async fn a_loss_that_only_another_task_saw_is_followed_by_an_event() {
    let mut server = TestServer::start_with_tasks(|config| {
        config.recorder.as_mut().unwrap().remote = true;
        config.limits.recordings.reach_interval = Duration::seconds(1);
    })
    .await;
    std::fs::write(server.recordings_dir().join(MARKER), b"").unwrap();
    let owner = server.owner().await;
    while service(&server, &owner).await != Some(RecordingService::Available) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // The first event is written right after the look that found the files. The stream of
    // this test begins after it.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut stream = server.full_stream(&owner).await;
    let mut available = async || {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Event::RecordingServiceChanged { service } = stream.event().await.1
                    && service == RecordingService::Available
                {
                    break;
                }
            }
        })
        .await
        .is_ok()
    };
    unmount(&server);
    assert!(!server.state.recordings.look().await);
    assert_eq!(
        service(&server, &owner).await,
        Some(RecordingService::Unavailable)
    );
    mount(&server);
    assert!(available().await);
    server.stop().await;
}

/// The files are on the host of the server: there is no other host to reach.
#[tokio::test]
async fn a_server_with_its_own_files_states_no_other_host() {
    let server = TestServer::start_for_calls_with(|_| {}).await;
    assert_eq!(health(&server).await.recordings_reachable, None);
}

#[tokio::test]
async fn a_server_without_a_recorder_states_it() {
    let server = TestServer::start_for_calls_with(|config| config.recorder = None).await;
    let owner = server.owner().await;
    assert_eq!(
        service(&server, &owner).await,
        Some(RecordingService::NoRecorder)
    );
    assert_eq!(health(&server).await.recordings_reachable, None);
    let mut stream = server.full_stream(&owner).await;
    reach::tell(&server.state, RecordingService::NoRecorder)
        .await
        .unwrap();
    assert!(matches!(
        stream.event().await.1,
        Event::RecordingServiceChanged {
            service: RecordingService::NoRecorder
        }
    ));
}

#[tokio::test]
async fn the_effect_of_a_time_limit_is_counted_before_it_is_set() {
    let studio = Studio::open().await;
    let scene = &studio.scene;
    let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
    studio.finished().await;
    server.clock.advance(Duration::days(3));
    let count = async |days: u32| {
        let path = format!(
            "/api/v1/workspaces/{}/recording-retention/effect/{days}",
            scene.workspace_id
        );
        server
            .get(owner, &path)
            .await
            .ok::<junto_protocol::discovery::RetentionEffect>(StatusCode::OK)
            .recordings
    };
    assert_eq!(count(2).await, 1);
    assert_eq!(count(4).await, 0);
    let path = |days: &str| {
        format!(
            "/api/v1/workspaces/{}/recording-retention/effect/{days}",
            scene.workspace_id
        )
    };
    server
        .get(ann, &path("2"))
        .await
        .error(ErrorCode::Forbidden);
    server
        .get(owner, &path("0"))
        .await
        .error(ErrorCode::InvalidRequest);
    assert_eq!(server.count("recordings").await, 1);
}
