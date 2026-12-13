//! The duration of a room check of a call of people of whom nobody holds `use_soundboard`
//! (ADR 0524). It measures and checks nothing; run it on the server with the read of the
//! soundboard and on one without it, and compare.
//!
//! `JUNTO_TEST_COST_PEOPLE` (default 8), `JUNTO_TEST_COST_WARM_UP` (default 20) and
//! `JUNTO_TEST_COST_MEASURED` (default 300) set the call size and the counts of room checks;
//! with `JUNTO_TEST_COST_OUT`, each measured duration is written to that file in
//! microseconds, one per line.

use std::time::{Duration, Instant};

use crate::calls_support::Scene;
use crate::support::TestServer;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .map(|value| value.parse().expect("a count"))
        .unwrap_or(default)
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[tokio::test]
#[ignore = "a measurement: run it with --ignored --nocapture"]
async fn the_duration_of_a_room_check() {
    let people_count = setting("JUNTO_TEST_COST_PEOPLE", 8);
    let warm_up = setting("JUNTO_TEST_COST_WARM_UP", 20);
    let measured = setting("JUNTO_TEST_COST_MEASURED", 300);
    let scene = Scene::on(
        TestServer::start_for_calls_with(|config| {
            config.limits.join_attempts.attempts = 1_000;
            config.limits.redemptions.attempts = 1_000;
        })
        .await,
    )
    .await;
    let (server, owner) = (&scene.server, &scene.owner);
    let mut people = vec![scene.ann, scene.ben];
    for index in people.len()..people_count {
        people.push(server.join(owner, &format!("Person {index}")).await);
    }
    for person in &people {
        server.connect(server.join_call(person, scene.voice.id).await);
    }
    server.check().await;
    assert_eq!(
        server.occupants(owner, scene.voice.id).await.len(),
        people_count
    );
    for _ in 0..warm_up {
        server.check().await;
    }
    let mut durations = Vec::with_capacity(measured);
    for _ in 0..measured {
        let started = Instant::now();
        server.check().await;
        durations.push(started.elapsed());
    }
    if let Ok(path) = std::env::var("JUNTO_TEST_COST_OUT") {
        let lines: Vec<String> = durations
            .iter()
            .map(|duration| duration.as_micros().to_string())
            .collect();
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    }
    durations.sort();
    let percentile = |share: f64| {
        let rank = (share * measured as f64).ceil() as usize;
        milliseconds(durations[rank.clamp(1, measured) - 1])
    };
    println!(
        "room check of {people_count} people, {measured} checks: median {:.3} ms, 95th \
         percentile {:.3} ms, maximum {:.3} ms",
        percentile(0.5),
        percentile(0.95),
        milliseconds(durations[measured - 1]),
    );
}
