//! The scheduler of gpui's test platform while threads outside the test wake its tasks, as
//! the threads of the runtime of the client core do (ADR 0757). The test thread of a window
//! test waits with a time limit at the end of the writes (`state::finish_writes`), and a
//! thread of the runtime that ends its work wakes a task of the window at the same time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use futures_util::task::AtomicWaker;
use gpui::TestAppContext;

/// The waits of the test thread.
const WAITS: usize = 20_000;

/// How long the waits may stop before the watch ends the process: the test thread cannot
/// report a wait that does not end.
const STOPPED: Duration = Duration::from_secs(20);

#[gpui::test]
fn a_wait_with_a_time_limit_and_a_wake_from_another_thread_do_not_stop_each_other(
    cx: &mut TestAppContext,
) {
    // The start of a window in `harness.rs` accepts wakes from other threads in the same way.
    cx.executor().allow_parking();
    let waits = Arc::new(AtomicUsize::new(0));
    let ended = Arc::new(AtomicBool::new(false));
    let watch = {
        let (waits, ended) = (waits.clone(), ended.clone());
        std::thread::spawn(move || {
            let (mut last, mut since) = (0, Instant::now());
            while !ended.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
                let now = waits.load(Ordering::SeqCst);
                if now != last {
                    (last, since) = (now, Instant::now());
                } else if since.elapsed() > STOPPED {
                    eprintln!(
                        "gpui_scheduler: after {now} waits, a wait with a time limit of the test \
                         thread and a wake from another thread stopped each other for \
                         {STOPPED:?}"
                    );
                    std::process::exit(1);
                }
            }
        })
    };
    // A background task runs in the steps of each wait, one short poll at a time; the waking
    // thread wakes it after each poll.
    let parked = Arc::new(AtomicWaker::new());
    let woken = cx.executor().spawn({
        let parked = parked.clone();
        std::future::poll_fn(move |cx| -> Poll<()> {
            parked.register(cx.waker());
            Poll::Pending
        })
    });
    let waking = Arc::new(AtomicBool::new(true));
    let waker = {
        let waking = waking.clone();
        std::thread::spawn(move || {
            while waking.load(Ordering::SeqCst) {
                parked.wake();
                std::thread::yield_now();
            }
        })
    };
    for _ in 0..WAITS {
        let waited = cx
            .foreground_executor()
            .block_with_timeout(Duration::ZERO, std::future::pending::<()>());
        assert!(waited.is_err());
        waits.fetch_add(1, Ordering::SeqCst);
    }
    waking.store(false, Ordering::SeqCst);
    waker.join().unwrap();
    ended.store(true, Ordering::SeqCst);
    watch.join().unwrap();
    drop(woken);
}
