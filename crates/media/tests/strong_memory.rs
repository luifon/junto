//! The memory of strong noise suppression over its changes on and off (ADR 0733), in a test
//! program of its own, so that no other test allocates in the process while it measures. On
//! Linux with glibc only: the anonymous memory of the process (`RssAnon`) is read from
//! `/proc/self/status`, and `audio::denoise::release` returns freed memory there. The cycles
//! run in a process with one arena of the allocator, with a small bound, and in a process
//! with the arenas of the client, with a larger one. Beside complete changes on and off, they
//! turn Strong off after the load and before a frame takes the network, turn it off during the
//! load, and change the strength repeatedly during it.

#![cfg(all(target_os = "linux", target_env = "gnu"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use junto_media::audio::FRAME_SAMPLES;
use junto_media::audio::denoise::MODEL_FILE;
use junto_media::audio::processing::{NoiseSuppression, Processing, Processor};

/// The changes on and off.
const CYCLES: usize = 20;

/// How much more anonymous memory than before the first load the process may hold after a
/// drop, in KiB, in a process with one arena of the allocator. Measured: 0.8 to 1.3 MB more. A
/// network that stays would add about 41 MB.
const BOUND_KIB: u64 = 8 * 1024;

/// How much the memory after a drop may grow from the first cycle to the last one, in KiB, in
/// such a process.
const GROWTH_KIB: u64 = 2 * 1024;

/// The same bound with the arenas of the client. The thread that loads the model has an arena
/// of its own, whose free memory at the top `malloc_trim` does not return. A later free returns it
/// only above the trim threshold of glibc, which is twice the largest block with a mapping of its
/// own that was freed, at most twice 32 MiB: the load frees such blocks. Measured: 0 to 33 MB more
/// after a drop, without growth, and 1 MB with a fixed threshold. A network that stays in each
/// cycle would add 41 MB in each; one that stays once is found with one arena.
const ARENAS_BOUND_KIB: u64 = 64 * 1024;

/// Set in the processes that measure: `one` arena, or the arenas of the `client`.
const ARENAS: &str = "JUNTO_STRONG_MEMORY_ARENAS";

fn anonymous_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("RssAnon:"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Frames of noise through the processor.
fn process(processor: &Processor, frames: usize, state: &mut u32) {
    for _ in 0..frames {
        let mut frame = [0i16; FRAME_SAMPLES];
        for sample in &mut frame {
            *state ^= *state << 13;
            *state ^= *state >> 17;
            *state ^= *state << 5;
            *sample = ((*state >> 20) as i16) - 2048;
        }
        processor.capture(&mut frame);
    }
}

fn model() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/deep_filter-0.5.7-pre/models")
        .join(MODEL_FILE)
}

fn settings(noise_suppression: NoiseSuppression) -> Processing {
    Processing {
        noise_suppression,
        ..Processing::default()
    }
}

/// The anonymous memory before the first load and after each drop of the network, in KiB, over
/// the changes on and off.
fn cycles() -> (u64, Vec<u64>) {
    let processor = Processor::with_model_file(settings(NoiseSuppression::Standard), model());
    let mut state = 0x2545_f491_u32;
    process(&processor, 100, &mut state);
    let before = anonymous_kib();
    let mut after = Vec::with_capacity(CYCLES);
    for cycle in 0..CYCLES {
        processor.set(settings(NoiseSuppression::Strong));
        let started = Instant::now();
        while !processor.strong_noise_suppression_runs() {
            process(&processor, 1, &mut state);
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "cycle {cycle}: the network was not loaded"
            );
        }
        process(&processor, 100, &mut state);
        let loaded = anonymous_kib();
        processor.set(settings(NoiseSuppression::Standard));
        process(&processor, 10, &mut state);
        let dropped = anonymous_kib();
        println!(
            "cycle {cycle}: before {before} KiB, loaded {loaded} KiB, after the drop {dropped} KiB"
        );
        assert!(
            loaded > before + 20 * 1024,
            "cycle {cycle}: the network holds only {} KiB",
            loaded.saturating_sub(before)
        );
        after.push(dropped);
    }
    (before, after)
}

/// The threads that load the model (the system keeps 15 bytes of a name).
fn loading_threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .filter(|task| {
            std::fs::read_to_string(task.path().join("comm"))
                .is_ok_and(|name| name.trim_end() == "junto-noise-mod")
        })
        .count()
}

fn wait_until(what: &str, mut holds: impl FnMut() -> bool) {
    let started = Instant::now();
    while !holds() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::yield_now();
    }
}

/// How a load of the model is left in `interrupted_cycles`.
#[derive(Clone, Copy, Debug)]
enum Interrupted {
    /// Strong is turned off after the load and before the next frame.
    Loaded,
    /// Strong is turned off while the model is loaded.
    Loading,
    /// The person changes the strength repeatedly while the model is loaded.
    Toggled,
}

/// The anonymous memory before the first load and after each load that was left before a frame
/// took its network, in KiB.
fn interrupted_cycles(interrupted: Interrupted) -> (u64, Vec<u64>) {
    let processor = Processor::with_model_file(settings(NoiseSuppression::Standard), model());
    let mut state = 0x2545_f491_u32;
    process(&processor, 100, &mut state);
    let before = anonymous_kib();
    let mut after = Vec::with_capacity(CYCLES);
    for cycle in 0..CYCLES {
        processor.set(settings(NoiseSuppression::Strong));
        match interrupted {
            Interrupted::Loaded => wait_until("the model was not loaded", || {
                processor.strong_noise_suppression_waits()
            }),
            Interrupted::Loading => wait_until("the model was not read", || {
                anonymous_kib() > before + 10 * 1024
            }),
            Interrupted::Toggled => {
                for _ in 0..10 {
                    processor.set(settings(NoiseSuppression::Standard));
                    processor.set(settings(NoiseSuppression::Strong));
                    process(&processor, 1, &mut state);
                    let threads = loading_threads();
                    assert!(
                        threads <= 1,
                        "{threads} threads load the model at the same time"
                    );
                }
            }
        }
        assert!(!processor.strong_noise_suppression_runs());
        processor.set(settings(NoiseSuppression::Standard));
        wait_until("a thread still loads the model", || {
            !processor.strong_noise_suppression_loads() && loading_threads() == 0
        });
        process(&processor, 10, &mut state);
        let dropped = anonymous_kib();
        println!("cycle {cycle}, {interrupted:?}: before {before} KiB, after {dropped} KiB");
        after.push(dropped);
    }
    (before, after)
}

/// The memory after each drop stays within `bound` of the memory before the first load.
fn check_bound(before: u64, after: &[u64], bound: u64) {
    for (cycle, dropped) in after.iter().enumerate() {
        assert!(
            *dropped <= before + bound,
            "cycle {cycle}: {} KiB more than before the first load stay after the drop",
            dropped - before
        );
    }
}

/// Runs the cycles of a test in two processes of their own, where nothing else allocates and
/// no earlier measurement left memory. With one arena the memory after each drop is close to
/// the memory before the first load: a network or a load that stayed would show. Then with the
/// arenas of the client.
fn check(test: &str, cycles: impl Fn() -> (u64, Vec<u64>)) {
    match std::env::var(ARENAS).as_deref() {
        Ok("one") => {
            let (before, after) = cycles();
            check_bound(before, &after, BOUND_KIB);
            let growth = after[CYCLES - 1].saturating_sub(after[0]);
            assert!(
                growth <= GROWTH_KIB,
                "the memory after a drop grew by {growth} KiB over {CYCLES} cycles"
            );
        }
        Ok(_) => {
            let (before, after) = cycles();
            check_bound(before, &after, ARENAS_BOUND_KIB);
        }
        Err(_) => {
            for arenas in ["one", "client"] {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", test, "--nocapture"])
                    .env(ARENAS, arenas);
                if arenas == "one" {
                    command.env("MALLOC_ARENA_MAX", "1");
                }
                let status = command.status().unwrap();
                assert!(
                    status.success(),
                    "the cycles with the arenas `{arenas}` failed"
                );
            }
        }
    }
}

#[test]
fn strong_noise_suppression_returns_its_memory_after_each_change_off() {
    check(
        "strong_noise_suppression_returns_its_memory_after_each_change_off",
        cycles,
    );
}

#[test]
fn a_network_that_no_frame_took_returns_its_memory() {
    check("a_network_that_no_frame_took_returns_its_memory", || {
        interrupted_cycles(Interrupted::Loaded)
    });
}

#[test]
fn a_load_that_is_turned_off_returns_its_memory() {
    check("a_load_that_is_turned_off_returns_its_memory", || {
        interrupted_cycles(Interrupted::Loading)
    });
}

#[test]
fn repeated_changes_of_the_strength_load_the_model_once_at_a_time() {
    check(
        "repeated_changes_of_the_strength_load_the_model_once_at_a_time",
        || interrupted_cycles(Interrupted::Toggled),
    );
}
