//! The second tier of the tests of calls: against a real LiveKit server, with real
//! participants (ADR 0902). The tests are ignored in the plain run and run with:
//!
//! ```sh
//! (cd spikes/test-participant && ../../tools/serial.sh cargo build --release)
//! tools/with-test-postgres.sh tools/with-test-livekit.sh tools/serial.sh \
//!     cargo test -p junto-server --test api live:: -- --ignored
//! ```

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration as Wait, Instant};

use junto_protocol::call::{BlockReason, CallJoin, LeaveReason};
use junto_protocol::error::ErrorCode;
use junto_protocol::events::Event;
use junto_protocol::secret::CallToken;
use junto_server::config::{Config, MediaSecret, MediaSettings};
use junto_server::media::{Participant, Publishing, TrackSource};
use reqwest::StatusCode;
use serde_json::Value;
use time::Duration;

use crate::calls_support::{Scene, names};
use crate::limit::limited;
use crate::support::{TestServer, package_directory};

const PATIENCE: Wait = Wait::from_secs(30);
const REASON: &str = "needs a LiveKit server: run through tools/with-test-livekit.sh";

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} is not set. Run the tests of this tier through tools/with-test-livekit.sh, \
             as crates/server/README.md describes."
        )
    })
}

fn media(config: &mut Config) {
    config.media = Some(MediaSettings {
        api_url: setting("JUNTO_TEST_LIVEKIT_API_URL"),
        client_url: setting("JUNTO_TEST_LIVEKIT_URL"),
        api_key: setting("JUNTO_TEST_LIVEKIT_API_KEY"),
        api_secret: MediaSecret::new(setting("JUNTO_TEST_LIVEKIT_API_SECRET")),
        request_timeout: Duration::seconds(2),
    });
    config.limits.calls.check_interval = Duration::milliseconds(500);
    config.limits.calls.absence_grace = Duration::seconds(3);
}

async fn scene() -> Scene {
    Scene::on(TestServer::start_live(media, None).await).await
}

async fn until(what: &str, mut holds: impl AsyncFnMut() -> bool) {
    crate::limit::step(what);
    let started = Instant::now();
    while !holds().await {
        assert!(
            started.elapsed() < PATIENCE,
            "after {PATIENCE:?} this did not hold: {what}"
        );
        tokio::time::sleep(Wait::from_millis(100)).await;
    }
}

#[tokio::test]
async fn the_waits_of_the_live_tests_note_their_steps() {
    until("a condition that holds", async || true).await;
    assert!(
        crate::limit::last_steps().contains("a condition that holds"),
        "{}",
        crate::limit::last_steps()
    );
}

/// A process of the test participant of `spikes/test-participant`.
struct Client {
    child: Child,
    lines: Arc<Mutex<Vec<Value>>>,
    _adopted: crate::limit::Adopted,
}

impl Client {
    fn start(command: &str, url: &str, token: &CallToken, arguments: &[&str]) -> Self {
        let tool = std::env::var("JUNTO_TEST_PARTICIPANT").unwrap_or_else(|_| {
            package_directory()
                .join("../../spikes/test-participant/target/release/test-participant")
                .display()
                .to_string()
        });
        assert!(
            std::path::Path::new(&tool).exists(),
            "{tool} is missing. Build it once: (cd spikes/test-participant && \
             ../../tools/serial.sh cargo build --release)"
        );
        let mut child = Command::new(&tool)
            .arg(command)
            .args(["--url", url, "--token", token.expose()])
            .args(arguments)
            .env("JUNTO_STOP_WITH_PROCESS", std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let adopted = crate::limit::adopt(child.id());
        let output = child.stdout.take().unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(line) = serde_json::from_str::<Value>(&line) {
                    kept.lock().unwrap().push(line);
                }
            }
        });
        Self {
            child,
            lines,
            _adopted: adopted,
        }
    }

    fn publisher(join: &CallJoin, arguments: &[&str]) -> Self {
        Self::start("publish", &join.media_url, &join.token, arguments)
    }

    fn lines(&self) -> Vec<Value> {
        self.lines.lock().unwrap().clone()
    }

    fn saw(&self, event: &str) -> bool {
        self.lines().iter().any(|line| line["event"] == event)
    }

    /// Waits until the process printed `event`.
    async fn until(&self, event: &str) {
        crate::limit::step(format!("the participant reports {event:?}"));
        let started = Instant::now();
        while !self.saw(event) {
            assert!(
                started.elapsed() < PATIENCE,
                "the participant did not report {event:?}; it reported {:?}",
                self.lines()
            );
            tokio::time::sleep(Wait::from_millis(100)).await;
        }
    }

    /// Waits until the process has ended.
    async fn ended(&mut self) -> ExitStatus {
        crate::limit::step("the participant ends");
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "the participant did not end; it reported {:?}",
                self.lines()
            );
            tokio::time::sleep(Wait::from_millis(100)).await;
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn listed(server: &TestServer, room: &str) -> Vec<Participant> {
    let media = server.state.calls.media().unwrap();
    media.list_participants(room).await.unwrap()
}

fn room_of(join: &CallJoin) -> String {
    let payload = join.token.expose().split('.').nth(1).unwrap();
    let decoded =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, payload).unwrap();
    let claims: Value = serde_json::from_slice(&decoded).unwrap();
    claims["video"]["room"].as_str().unwrap().to_owned()
}

/// Set for a run of this test binary by the test below, which runs one test in a process of
/// its own.
const FORCED_END_CHILD: &str = "JUNTO_LIVE_FORCED_END_CHILD";

#[tokio::test]
#[ignore = "run in its own process by a_forced_end_of_a_test_process_also_ends_its_call_participants"]
async fn child_with_a_call_participant_that_does_not_end() {
    if std::env::var_os(FORCED_END_CHILD).is_none() {
        return;
    }
    let scene = scene().await;
    let join = scene.server.join_call(&scene.ann, scene.voice.id).await;
    let client = Client::publisher(&join, &["--mic-hz", "440"]);
    client.until("joined").await;
    eprintln!("participant process {}", client.child.id());
    let _limit = crate::limit::watch(Wait::from_millis(300));
    std::thread::sleep(Wait::from_secs(60));
}

/// ADR 0904: a forced end of a test process by its limit also ends the call participants
/// that its tests started, which would otherwise stay in the call and keep what the test
/// process inherited, such as the lock of the machine.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_forced_end_of_a_test_process_also_ends_its_call_participants() {
    limited(async {
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "live::child_with_a_call_participant_that_does_not_end",
                "--ignored",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(FORCED_END_CHILD, "1")
            .stdout(Stdio::null())
            .output()
            .await
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(crate::limit::LIMIT_EXIT_CODE),
            "{errors}"
        );
        let participant: u32 = errors
            .lines()
            .find_map(|line| line.strip_prefix("participant process "))
            .expect("the child started a participant")
            .trim()
            .parse()
            .unwrap();
        let runs = || {
            std::process::Command::new("kill")
                .args(["-0", &participant.to_string()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        let started = Instant::now();
        while runs() && started.elapsed() < Wait::from_secs(2) {
            tokio::time::sleep(Wait::from_millis(20)).await;
        }
        if runs() {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &participant.to_string()])
                .status();
            panic!("the participant {participant} still runs: {errors}");
        }
    })
    .await;
}

/// Set for a run of this test binary by the test below, which kills that process.
const KILLED_CHILD: &str = "JUNTO_LIVE_KILLED_CHILD";

#[tokio::test]
#[ignore = "run in its own process by a_killed_test_process_also_ends_its_call_participants"]
async fn child_with_a_call_participant_that_is_killed() {
    if std::env::var_os(KILLED_CHILD).is_none() {
        return;
    }
    let scene = scene().await;
    let join = scene.server.join_call(&scene.ann, scene.voice.id).await;
    let client = Client::publisher(&join, &["--mic-hz", "440"]);
    client.until("joined").await;
    println!("participant process {}", client.child.id());
    std::thread::sleep(Wait::from_secs(120));
}

/// ADR 0915: a test process that a signal ends runs no `Drop`, and its call participants
/// end by themselves, because they were started with the number of that process.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_killed_test_process_also_ends_its_call_participants() {
    limited(async {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "live::child_with_a_call_participant_that_is_killed",
                "--ignored",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(KILLED_CHILD, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _adopted = crate::limit::adopt(child.id());
        let output = child.stdout.take().unwrap();
        let (participant, read) = tokio::task::spawn_blocking(move || {
            let mut read = Vec::new();
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                // The line can follow the name of the test that libtest wrote before it.
                if let Some((_, number)) = line.split_once("participant process ") {
                    return (number.trim().parse::<u32>().ok(), read);
                }
                read.push(line);
            }
            (None, read)
        })
        .await
        .unwrap();
        let participant =
            participant.unwrap_or_else(|| panic!("the child started no participant: {read:?}"));
        let runs = || {
            std::process::Command::new("kill")
                .args(["-0", &participant.to_string()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        assert!(runs(), "the participant ended before its test process");
        child.kill().unwrap();
        child.wait().unwrap();
        let started = Instant::now();
        while runs() && started.elapsed() < Wait::from_secs(5) {
            tokio::time::sleep(Wait::from_millis(20)).await;
        }
        if runs() {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &participant.to_string()])
                .status();
            panic!("the participant {participant} still runs after its test process was killed");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn livekit_accepts_the_join_token_and_its_participant_list_drives_who_is_in_the_call() {
    limited(async {
        let _ = REASON;
        let scene = scene().await;
        let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
        let voice = scene.voice.id;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;
        let mut to_ben = server.full_stream(ben).await;

        let join = server.join_call(ann, voice).await;
        let room = room_of(&join);
        assert!(server.occupants(ben, voice).await.is_empty());

        let token = join.token.expose();
        let signature = token.rfind('.').unwrap() + 1;
        let first = if token[signature..].starts_with('A') {
            "B"
        } else {
            "A"
        };
        let forged = format!("{}{first}{}", &token[..signature], &token[signature + 1..]);
        let mut refused = Client::start(
            "publish",
            &join.media_url,
            &CallToken::new(forged),
            &["--leave-after", "5"],
        );
        assert!(!refused.ended().await.success());
        assert!(!refused.saw("joined"), "{:?}", refused.lines());

        let client = Client::publisher(&join, &["--mic-hz", "440"]);
        client.until("joined").await;
        client.until("published").await;
        until("the person is in the call", async || {
            server.occupants(ben, voice).await == [ann.account_id]
        })
        .await;
        let seen = server.call_events(ben, &mut to_ben).await;
        assert_eq!(names(&seen), ["call_started", "call_participant_joined"]);
        let Event::CallParticipantJoined { participant, .. } = &seen[1] else {
            panic!("{seen:?}");
        };
        assert_eq!(participant.identity, join.identity);

        let participants = listed(server, &room).await;
        assert_eq!(participants.len(), 1);
        assert_eq!(participants[0].identity, join.identity);
        assert_eq!(participants[0].publishing, Some(Publishing::open()));
        assert!(participants[0].publishes(TrackSource::Microphone));
        let microphone = participants[0]
            .tracks
            .iter()
            .find(|track| track.source == TrackSource::Microphone)
            .unwrap();
        assert!(microphone.id.starts_with("TR_"), "{:?}", microphone.id);

        drop(client);
        until("the person who lost the connection has left", async || {
            !server.channel_call(ben, voice).await.in_use
        })
        .await;
        let after = server.call_events(ben, &mut to_ben).await;
        assert!(matches!(
            after.as_slice(),
            [
                Event::CallParticipantLeft {
                    reason: LeaveReason::ConnectionLost,
                    ..
                },
                Event::CallEnded { .. }
            ]
        ));
    })
    .await;
}

#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_removed_person_is_thrown_out_by_the_repeated_check_each_time_they_return() {
    limited(async {
        let scene = scene().await;
        let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
        let voice = scene.voice.id;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;

        let anchor_join = server.join_call(ben, voice).await;
        let anchor = Client::publisher(&anchor_join, &["--no-mic"]);
        anchor.until("joined").await;
        let join = server.join_call(ann, voice).await;
        let room = room_of(&join);
        let client = Client::publisher(&join, &["--mic-hz", "440"]);
        client.until("joined").await;
        until("both are in the call", async || {
            server.occupants(owner, voice).await.len() == 2
        })
        .await;

        server
            .delete(
                owner,
                &format!(
                    "/api/v1/channels/{voice}/call/participants/{}",
                    ann.account_id
                ),
            )
            .await
            .empty(StatusCode::NO_CONTENT);
        client.until("disconnected").await;
        assert_eq!(server.occupants(owner, voice).await, [ben.account_id]);

        for attempt in 1..=2 {
            let back = Client::publisher(&join, &["--mic-hz", "440"]);
            back.until("joined").await;
            back.until("disconnected").await;
            assert_eq!(
                server.occupants(owner, voice).await,
                [ben.account_id],
                "return {attempt}"
            );
        }
        until("only the allowed person is left in the room", async || {
            let identities: Vec<String> = listed(server, &room)
                .await
                .into_iter()
                .map(|participant| participant.identity)
                .collect();
            identities == std::slice::from_ref(&anchor_join.identity)
        })
        .await;
        assert!(!anchor.saw("disconnected"));
        assert_eq!(server.own_call(ann).await.call, None);
    })
    .await;
}

#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_microphone_block_stops_the_participant_from_publishing() {
    limited(async {
        let scene = scene().await;
        let (server, owner, ann, ben) = (&scene.server, &scene.owner, &scene.ann, &scene.ben);
        let voice = scene.voice.id;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;

        let join = server.join_call(ann, voice).await;
        let room = room_of(&join);
        let speaker = Client::publisher(&join, &["--mic-hz", "440", "--camera"]);
        speaker.until("joined").await;
        let expected = format!("{}/microphone=440", join.identity);
        let listen = |listener: CallJoin| {
            Client::start(
                "subscribe",
                &listener.media_url,
                &listener.token,
                &["--duration", "6", "--expect", &expected],
            )
        };
        until("the speaker publishes the microphone", async || {
            listed(server, &room)
                .await
                .iter()
                .any(|participant| participant.publishes(TrackSource::Microphone))
        })
        .await;
        let mut heard = listen(server.join_call(ben, voice).await);
        assert!(heard.ended().await.success(), "{:?}", heard.lines());

        let block = format!(
            "/api/v1/channels/{voice}/call/participants/{}/microphone-block",
            ann.account_id
        );
        server
            .put_empty(owner, &block)
            .await
            .empty(StatusCode::NO_CONTENT);
        until(
            "LiveKit lists no microphone track of the blocked person",
            async || {
                let participants = listed(server, &room).await;
                participants
                    .iter()
                    .find(|participant| participant.identity == join.identity)
                    .is_some_and(|participant| {
                        participant.publishing == Some(Publishing::pictures_only())
                            && !participant.publishes(TrackSource::Microphone)
                            && participant.publishes(TrackSource::Camera)
                    })
            },
        )
        .await;
        let mut silent = listen(server.join_call(ben, voice).await);
        assert!(!silent.ended().await.success(), "{:?}", silent.lines());
        let summary = silent.lines().pop().unwrap();
        assert!(
            !summary["failures"].as_array().unwrap().is_empty(),
            "{summary}"
        );

        let shown = server
            .channel_call(owner, voice)
            .await
            .call
            .unwrap()
            .participants
            .into_iter()
            .find(|participant| participant.account_id == ann.account_id)
            .unwrap();
        assert_eq!(
            shown.microphone_block.unwrap().reason,
            BlockReason::Moderator
        );
        assert!(!speaker.saw("disconnected"));

        server.leave_call(ann).await;
        speaker.until("disconnected").await;
        let again = server.join_call(ann, voice).await;
        let blocked = Client::publisher(&again, &["--no-mic", "--camera"]);
        blocked.until("joined").await;
        until(
            "the new connection of the blocked person has no sound source",
            async || {
                listed(server, &room)
                    .await
                    .iter()
                    .find(|participant| participant.identity == again.identity)
                    .is_some_and(|participant| {
                        participant.publishing == Some(Publishing::pictures_only())
                    })
            },
        )
        .await;
        server
            .call_join_reply(owner, voice)
            .await
            .ok::<Value>(StatusCode::OK);
        let _ = ErrorCode::NotInCall;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_notification_of_livekit_is_verified_and_starts_a_check() {
    limited(async {
        let listen = setting("JUNTO_TEST_WEBHOOK_ADDRESS");
        let configure = |config: &mut Config| {
            media(config);
            config.limits.calls.check_interval = Duration::hours(1);
        };
        let scene = Scene::on(TestServer::start_live(configure, Some(listen)).await).await;
        let (server, ann, ben) = (&scene.server, &scene.ann, &scene.ben);
        let voice = scene.voice.id;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;

        let join = server.join_call(ann, voice).await;
        tokio::time::sleep(Wait::from_secs(1)).await;
        assert!(server.occupants(ben, voice).await.is_empty());
        let client = Client::publisher(&join, &["--no-mic"]);
        client.until("joined").await;
        until(
            "a notification of LiveKit made the check see the person",
            async || server.occupants(ben, voice).await == [ann.account_id],
        )
        .await;
    })
    .await;
}

/// A forwarding proxy between the server and the API of LiveKit. It counts every request
/// that sets what a participant may publish, also one that fails.
struct UpdateCounter {
    address: String,
    updates: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl UpdateCounter {
    async fn start(target: String) -> Self {
        use axum::response::IntoResponse;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let updates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = updates.clone();
        let client = reqwest::Client::new();
        let forward = move |request: axum::extract::Request| {
            let (client, target, counted) = (client.clone(), target.clone(), counted.clone());
            async move {
                let (parts, body) = request.into_parts();
                if parts.uri.path().ends_with("/UpdateParticipant") {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let body = axum::body::to_bytes(body, usize::MAX)
                    .await
                    .unwrap_or_default();
                let path = parts.uri.path_and_query().map_or("/", |path| path.as_str());
                let mut sent = client.request(parts.method.clone(), format!("{target}{path}"));
                for (name, value) in &parts.headers {
                    if name != reqwest::header::HOST {
                        sent = sent.header(name, value);
                    }
                }
                match sent.body(body).send().await {
                    Ok(answer) => {
                        let status = answer.status();
                        let kind = answer.headers().get(reqwest::header::CONTENT_TYPE).cloned();
                        let bytes = answer.bytes().await.unwrap_or_default();
                        let mut response = (status, bytes).into_response();
                        if let Some(kind) = kind {
                            response
                                .headers_mut()
                                .insert(reqwest::header::CONTENT_TYPE, kind);
                        }
                        response
                    }
                    Err(_) => StatusCode::BAD_GATEWAY.into_response(),
                }
            }
        };
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, axum::Router::new().fallback(forward)).await;
        });
        Self {
            address,
            updates,
            task,
        }
    }

    fn updates(&self) -> usize {
        self.updates.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for UpdateCounter {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A holder of `play_sounds` may publish the source `unknown` (ADR 0524): the join token is
/// the one of a server without the soundboard, the first room check after the real join
/// orders one update that adds `unknown`, LiveKit lists the permission with it, and the
/// checks after it order none. Every update request that the server sends to LiveKit from
/// its start passes a counter. Taking the permission away then orders one more.
#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn the_source_unknown_of_a_holder_of_the_soundboard_comes_with_one_update() {
    limited(async {
        let counter = UpdateCounter::start(setting("JUNTO_TEST_LIVEKIT_API_URL")).await;
        let proxy = counter.address.clone();
        let server = TestServer::start_live(
            move |config| {
                media(config);
                if let Some(settings) = config.media.as_mut() {
                    settings.api_url = proxy;
                }
            },
            None,
        )
        .await;
        let scene = Scene::on(server).await;
        let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
        let voice = scene.voice.id;
        let role = server
            .grant_workspace(
                owner,
                ann,
                scene.workspace_id,
                &[junto_protocol::WorkspacePermission::PlaySounds],
            )
            .await;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;
        assert_eq!(counter.updates(), 0);

        let join = server.join_call(ann, voice).await;
        let payload = join.token.expose().split('.').nth(1).unwrap();
        let claims: Value = serde_json::from_slice(
            &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, payload)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            claims["video"]["canPublishSources"],
            serde_json::json!(["camera", "microphone", "screen_share", "screen_share_audio"])
        );
        let room = room_of(&join);
        let client = Client::publisher(&join, &["--mic-hz", "440"]);
        client.until("joined").await;
        until("the person is in the call", async || {
            server.occupants(owner, voice).await == [ann.account_id]
        })
        .await;

        let mut granted = Publishing::open();
        granted.sources.insert(TrackSource::Unknown);
        until("the room check has given unknown", async || {
            listed(server, &room).await[0].publishing == Some(granted.clone())
        })
        .await;
        assert_eq!(listed(server, &room).await.len(), 1);
        assert_eq!(counter.updates(), 1);
        for _ in 0..3 {
            assert_eq!(
                server.check().await,
                junto_server::calls::admission::Outcome::Checked {
                    removed: 0,
                    updated: 0
                }
            );
        }
        assert_eq!(
            counter.updates(),
            1,
            "a second update was sent after the join"
        );
        assert_eq!(listed(server, &room).await[0].publishing, Some(granted));
        assert!(!client.saw("disconnected"), "{:?}", client.lines());

        server
            .delete(
                owner,
                &format!(
                    "/api/v1/workspaces/{}/members/{}/roles/{role}",
                    scene.workspace_id, ann.account_id
                ),
            )
            .await
            .empty(StatusCode::NO_CONTENT);
        until("the room check has taken unknown away", async || {
            listed(server, &room).await[0].publishing == Some(Publishing::open())
        })
        .await;
        assert_eq!(counter.updates(), 2);
        assert!(!client.saw("disconnected"), "{:?}", client.lines());
    })
    .await;
}

/// A process of the test participant that reads lines from the test on its standard input.
struct FedClient {
    client: Client,
    input: std::process::ChildStdin,
}

impl FedClient {
    fn publisher(join: &CallJoin, arguments: &[&str]) -> Self {
        let tool = std::env::var("JUNTO_TEST_PARTICIPANT").unwrap_or_else(|_| {
            package_directory()
                .join("../../spikes/test-participant/target/release/test-participant")
                .display()
                .to_string()
        });
        let mut child = Command::new(&tool)
            .arg("publish")
            .args(["--url", &join.media_url, "--token", join.token.expose()])
            .args(arguments)
            .env("JUNTO_STOP_WITH_PROCESS", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let adopted = crate::limit::adopt(child.id());
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(line) = serde_json::from_str::<Value>(&line) {
                    kept.lock().unwrap().push(line);
                }
            }
        });
        let client = Client {
            child,
            lines,
            _adopted: adopted,
        };
        Self { client, input }
    }

    fn send(&mut self, line: &str) {
        use std::io::Write;
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
    }

    fn saw_source(&self, event: &str, source: &str) -> bool {
        self.client
            .lines()
            .iter()
            .any(|line| line["event"] == event && line["source"] == source)
    }
}

/// A holder of `play_sounds` publishes the track of the soundboard on
/// LiveKit and loses the permission. The room check orders the update without `unknown`,
/// LiveKit ends the track by itself, and the holder stays in the call, with the microphone,
/// across the room checks after it.
#[tokio::test]
#[ignore = "needs a LiveKit server: run through tools/with-test-livekit.sh"]
async fn a_holder_who_loses_the_soundboard_loses_its_track_and_stays_in_the_call() {
    limited(async {
        let scene = scene().await;
        let (server, owner, ann) = (&scene.server, &scene.owner, &scene.ann);
        let voice = scene.voice.id;
        let role = server
            .grant_workspace(
                owner,
                ann,
                scene.workspace_id,
                &[junto_protocol::WorkspacePermission::PlaySounds],
            )
            .await;
        until("the first check has reached LiveKit", async || {
            server.state.calls.reachable() == Some(true)
        })
        .await;

        let join = server.join_call(ann, voice).await;
        let room = room_of(&join);
        let mut holder =
            FedClient::publisher(&join, &["--mic-hz", "440", "--soundboard-hz", "660"]);
        holder.client.until("joined").await;
        let mut granted = Publishing::open();
        granted.sources.insert(TrackSource::Unknown);
        until("the room check has given unknown", async || {
            listed(server, &room)
                .await
                .first()
                .is_some_and(|participant| participant.publishing == Some(granted.clone()))
        })
        .await;

        holder.send("soundboard");
        until("LiveKit lists the track of the soundboard", async || {
            listed(server, &room)
                .await
                .first()
                .is_some_and(|participant| {
                    participant.publishes(TrackSource::Unknown)
                        && participant.publishes(TrackSource::Microphone)
                })
        })
        .await;
        until(
            "the holder reports the track of the soundboard published",
            async || holder.saw_source("published", "unknown"),
        )
        .await;
        assert!(!holder.client.saw("publish_refused"));

        server
            .delete(
                owner,
                &format!(
                    "/api/v1/workspaces/{}/members/{}/roles/{role}",
                    scene.workspace_id, ann.account_id
                ),
            )
            .await
            .empty(StatusCode::NO_CONTENT);
        until("LiveKit ends the track of the soundboard", async || {
            listed(server, &room)
                .await
                .first()
                .is_some_and(|participant| {
                    participant.publishing == Some(Publishing::open())
                        && !participant.publishes(TrackSource::Unknown)
                })
        })
        .await;

        for _ in 0..3 {
            assert_eq!(
                server.check().await,
                junto_server::calls::admission::Outcome::Checked {
                    removed: 0,
                    updated: 0
                }
            );
        }
        tokio::time::sleep(Wait::from_secs(2)).await;
        let participants = listed(server, &room).await;
        assert_eq!(participants.len(), 1);
        assert_eq!(participants[0].identity, join.identity);
        assert!(participants[0].publishes(TrackSource::Microphone));
        assert_eq!(server.occupants(owner, voice).await, [ann.account_id]);
        assert!(
            !holder.client.saw("disconnected"),
            "{:?}",
            holder.client.lines()
        );
    })
    .await;
}
