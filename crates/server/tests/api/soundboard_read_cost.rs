//! The duration of a room check of a call of eight people of whom nobody holds
//! `use_soundboard` (ADR 0524). It measures and checks nothing; run it on the server with the
//! read of the soundboard and on one without it, and compare.

use std::time::{Duration, Instant};

use crate::calls_support::Scene;

const PEOPLE: usize = 8;
const WARM_UP: usize = 20;
const MEASURED: usize = 300;

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[tokio::test]
#[ignore = "a measurement: run it with --ignored --nocapture"]
async fn the_duration_of_a_room_check_of_eight_people() {
    let scene = Scene::start().await;
    let (server, owner) = (&scene.server, &scene.owner);
    let mut people = vec![scene.ann, scene.ben];
    for index in people.len()..PEOPLE {
        people.push(server.join(owner, &format!("Person {index}")).await);
    }
    for person in &people {
        server.connect(server.join_call(person, scene.voice.id).await);
    }
    server.check().await;
    assert_eq!(server.occupants(owner, scene.voice.id).await.len(), PEOPLE);
    for _ in 0..WARM_UP {
        server.check().await;
    }
    let mut durations = Vec::with_capacity(MEASURED);
    for _ in 0..MEASURED {
        let started = Instant::now();
        server.check().await;
        durations.push(started.elapsed());
    }
    durations.sort();
    let percentile = |share: f64| {
        let rank = (share * MEASURED as f64).ceil() as usize;
        milliseconds(durations[rank.clamp(1, MEASURED) - 1])
    };
    println!(
        "room check of {PEOPLE} people, {MEASURED} checks: median {:.3} ms, 95th percentile \
         {:.3} ms, maximum {:.3} ms",
        percentile(0.5),
        percentile(0.95),
        milliseconds(durations[MEASURED - 1]),
    );
}
