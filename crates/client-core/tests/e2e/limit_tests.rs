//! The time limit of a live test (ADR 0904).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::limit::{limited_for, step};

/// Tells when it is dropped.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The line of the await of the next function.
const AWAITED_AT: u32 = line!() + 3;
/// The answer whose sender stays open and never sends.
async fn an_answer_that_does_not_come(answer: tokio::sync::oneshot::Receiver<()>) {
    let _ = answer.await;
}

/// The failure of a body names the await that the body waits at, also under a wait with a
/// time limit of its own, and a wait that stores no waker is stated.
#[tokio::test]
async fn a_body_that_does_not_end_fails_with_the_await_that_it_waits_at() {
    for own_limit in [false, true] {
        let failed = tokio::spawn(async move {
            let (_sender, answer) = tokio::sync::oneshot::channel();
            limited_for(Duration::from_millis(50), async move {
                let wait = an_answer_that_does_not_come(answer);
                if own_limit {
                    let _ = tokio::time::timeout(Duration::from_secs(60), wait).await;
                } else {
                    wait.await;
                }
            })
            .await;
        })
        .await
        .unwrap_err()
        .into_panic();
        let message = failed.downcast_ref::<String>().unwrap();
        let (_, waits_at) = message.split_once("It waits at:").expect(message);
        assert!(waits_at.contains("limit_tests.rs:"), "{message}");
        assert!(!waits_at.contains("limit.rs:"), "{message}");
        assert!(
            own_limit || waits_at.contains(&format!("limit_tests.rs:{AWAITED_AT}:")),
            "{message}"
        );
    }
    let failed = tokio::spawn(limited_for(
        Duration::from_millis(50),
        std::future::pending::<()>(),
    ))
    .await
    .unwrap_err()
    .into_panic();
    let message = failed.downcast_ref::<String>().unwrap();
    assert!(message.contains("It waits at:not read"), "{message}");
}

/// Ends when it is polled with another waker than that of its task, with the output that it
/// holds, and not before: only the reading of its await polls it so. With `second`, the first
/// of these polls does not end it.
struct EndsWhileItsAwaitIsRead {
    output: Option<Dropped>,
    of_task: Option<Waker>,
    second: bool,
}

impl Future for EndsWhileItsAwaitIsRead {
    type Output = Dropped;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Dropped> {
        let of_task = self
            .of_task
            .get_or_insert_with(|| context.waker().clone())
            .clone();
        if of_task.will_wake(context.waker()) {
            return Poll::Pending;
        }
        if std::mem::take(&mut self.second) {
            return Poll::Pending;
        }
        Poll::Ready(self.output.take().unwrap())
    }
}

/// A body that reached its limit fails also when it ends while its await is read, and the
/// failure states that end.
#[tokio::test]
async fn a_body_that_ends_while_its_await_is_read_fails_at_its_limit() {
    for second in [false, true] {
        let dropped = Arc::new(AtomicBool::new(false));
        let body = EndsWhileItsAwaitIsRead {
            output: Some(Dropped(dropped.clone())),
            of_task: None,
            second,
        };
        let ended = tokio::spawn(async move {
            step("ends too late");
            limited_for(Duration::from_millis(50), body).await;
        })
        .await;
        let Err(failed) = ended else {
            panic!("the body passed after its limit (second poll: {second})");
        };
        assert!(dropped.load(Ordering::SeqCst));
        let message = failed.into_panic();
        let message = message.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("this did not end within 50ms"),
            "{message}"
        );
        assert!(message.contains("ends too late"), "{message}");
        assert!(
            message.contains("It waits at:not read: the body ended while this was read"),
            "{message}"
        );
    }
}

#[tokio::test]
async fn a_body_that_does_not_end_is_dropped_and_fails_with_its_last_steps() {
    let dropped = Arc::new(AtomicBool::new(false));
    let held = Dropped(dropped.clone());
    let failed = tokio::spawn(async move {
        step("waits for an answer that does not come");
        limited_for(Duration::from_millis(50), async move {
            let _held = held;
            std::future::pending::<()>().await;
        })
        .await;
    })
    .await
    .unwrap_err();
    assert!(dropped.load(Ordering::SeqCst));
    let message = failed.into_panic();
    let message = message.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("this did not end within 50ms"),
        "{message}"
    );
    assert!(
        message.contains("waits for an answer that does not come"),
        "{message}"
    );
}

/// A body that waits for a lock that other tests hold has no end while the lock changes
/// holder, and then its whole limit: it ends after more than its limit in all. A body that
/// restarts its limit and then does not end still fails at the limit.
#[tokio::test(start_paused = true)]
async fn the_wait_for_a_lock_of_other_tests_does_not_count() {
    let limit = Duration::from_secs(300);
    // Three holders take the lock one after the other, each for its whole limit.
    let holders = tokio::spawn(async move {
        for _ in 0..3 {
            limited_for(limit, async move {
                crate::limit::restart_limit();
                tokio::time::sleep(limit - Duration::from_secs(1)).await;
            })
            .await;
        }
    });
    let output = limited_for(limit, async {
        step("waits for a lock that another test holds");
        crate::limit::wait_for_others();
        tokio::time::sleep(Duration::from_secs(900)).await;
        crate::limit::restart_limit();
        tokio::time::sleep(Duration::from_secs(250)).await;
        7
    })
    .await;
    assert_eq!(output, 7);
    holders.await.unwrap();
    let failed = tokio::spawn(limited_for(limit, async {
        tokio::time::sleep(Duration::from_secs(250)).await;
        crate::limit::restart_limit();
        std::future::pending::<()>().await;
    }))
    .await
    .unwrap_err();
    assert!(failed.is_panic());
    // Outside a limited body a restart does nothing.
    crate::limit::restart_limit();
}

/// A wait for a lock that does not change holder fails once the last holder is past its limit
/// and its cleanup limit, and the failure says that it waited.
#[tokio::test(start_paused = true)]
async fn a_wait_for_a_lock_that_does_not_change_holder_fails() {
    let limit = Duration::from_secs(300);
    limited_for(limit, async { crate::limit::restart_limit() }).await;
    let started = tokio::time::Instant::now();
    let waiting = tokio::spawn(limited_for(limit, async {
        crate::limit::wait_for_others();
        std::future::pending::<()>().await;
    }));
    let ended = tokio::time::timeout(Duration::from_secs(24 * 3600), waiting)
        .await
        .expect("the wait has no end");
    let message = ended.unwrap_err().into_panic();
    let message = message.downcast_ref::<String>().unwrap();
    assert!(message.contains("did not change holder"), "{message}");
    assert!(started.elapsed() < Duration::from_secs(3600));
}

#[tokio::test]
async fn a_body_that_ends_gives_its_output() {
    assert_eq!(limited_for(Duration::from_secs(5), async { 7 }).await, 7);
}

/// Set for a run of this test binary by a test below, which runs one test of this file
/// in a process of its own.
const CHILD: &str = "JUNTO_LIMIT_TEST_CHILD";

/// Runs one ignored test of this file in a new process of this binary. Returns its exit
/// code, its standard error and how long it ran.
fn run_child(test: &str) -> (Option<i32>, String, std::time::Duration) {
    let started = std::time::Instant::now();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            test,
            "--ignored",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        started.elapsed(),
    )
}

/// Holds its thread for longer than every limit of these tests. The stacks of the threads
/// name this function.
#[inline(never)]
fn held_thread_of_a_limit_test() {
    std::thread::sleep(Duration::from_secs(20));
}

/// Waits in its drop for longer than every limit of these tests.
struct Stuck;

impl Drop for Stuck {
    fn drop(&mut self) {
        held_thread_of_a_limit_test();
    }
}

#[tokio::test]
#[ignore = "run in its own process by a_cleanup_that_does_not_end_ends_the_test_process_after_the_report"]
async fn child_whose_cleanup_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    step("waits for an answer that does not come");
    crate::limit::limited_within(
        Duration::from_millis(50),
        Duration::from_millis(300),
        async {
            let _stuck = Stuck;
            std::future::pending::<()>().await;
        },
    )
    .await;
}

#[test]
fn a_cleanup_that_does_not_end_ends_the_test_process_after_the_report() {
    let (code, errors, took) = run_child("limit_tests::child_whose_cleanup_does_not_end");
    assert_eq!(code, Some(crate::limit::LIMIT_EXIT_CODE), "{errors}");
    assert!(took < Duration::from_secs(10), "it took {took:?}: {errors}");
    let reported = errors.find("did not end within 50ms").expect(&errors);
    assert!(
        errors.contains("waits for an answer that does not come"),
        "{errors}"
    );
    let ended = errors
        .find("this and its cleanup did not end within 350ms")
        .expect(&errors);
    assert!(reported < ended, "{errors}");
}

#[test]
#[ignore = "run in its own process by a_test_that_is_not_one_future_ends_the_test_process_after_its_limit"]
fn child_that_is_not_one_future_and_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let _limit = crate::limit::watch(Duration::from_millis(100));
    step("reads a pipe whose writer stays open");
    std::thread::sleep(Duration::from_secs(20));
}

#[test]
fn a_test_that_is_not_one_future_ends_the_test_process_after_its_limit() {
    let (code, errors, took) =
        run_child("limit_tests::child_that_is_not_one_future_and_does_not_end");
    assert_eq!(code, Some(crate::limit::LIMIT_EXIT_CODE), "{errors}");
    assert!(took < Duration::from_secs(10), "it took {took:?}: {errors}");
    assert!(errors.contains("did not end within 100ms"), "{errors}");
    assert!(
        errors.contains("reads a pipe whose writer stays open"),
        "{errors}"
    );
}

#[tokio::test]
#[ignore = "run in its own process by a_cleanup_after_the_end_of_the_body_is_bounded_too"]
async fn child_whose_body_ends_and_whose_cleanup_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    step("ends at once");
    crate::limit::limited_within(Duration::from_secs(5), Duration::from_millis(300), async {
        let _stuck = Stuck;
    })
    .await;
}

#[tokio::test]
#[ignore = "run in its own process by a_cleanup_after_the_end_of_the_body_is_bounded_too"]
async fn child_whose_body_fails_and_whose_cleanup_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    step("fails at once");
    crate::limit::limited_within(Duration::from_secs(5), Duration::from_millis(300), async {
        let _stuck = Stuck;
        panic!("the body fails");
    })
    .await;
}

#[test]
fn a_cleanup_after_the_end_of_the_body_is_bounded_too() {
    for child in [
        "limit_tests::child_whose_body_ends_and_whose_cleanup_does_not_end",
        "limit_tests::child_whose_body_fails_and_whose_cleanup_does_not_end",
    ] {
        let (code, errors, took) = run_child(child);
        assert_eq!(
            code,
            Some(crate::limit::LIMIT_EXIT_CODE),
            "{child}: {errors}"
        );
        assert!(
            took < Duration::from_secs(12),
            "{child} took {took:?}: {errors}"
        );
        assert!(
            errors.contains("this and its cleanup did not end within 5.3s"),
            "{child}: {errors}"
        );
    }
}

#[tokio::test]
#[ignore = "run in its own process by the_end_of_the_runtime_of_a_test_is_bounded_too"]
async fn child_whose_body_leaves_a_task_that_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    crate::limit::limited_test(Duration::from_secs(5), Duration::from_millis(300), async {
        step("leaves a task whose drop waits");
        let stuck = Stuck;
        tokio::spawn(async move {
            let _stuck = stuck;
            std::future::pending::<()>().await;
        });
    })
    .await;
}

#[tokio::test]
#[ignore = "run in its own process by the_end_of_the_runtime_of_a_test_is_bounded_too"]
async fn child_whose_body_leaves_a_blocking_task_that_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    crate::limit::limited_test(Duration::from_secs(5), Duration::from_millis(300), async {
        step("leaves a blocking task that waits");
        let (started, has_started) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _ = started.send(());
            held_thread_of_a_limit_test();
        });
        has_started.await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "run in its own process by the_end_of_the_runtime_of_a_test_is_bounded_too"]
async fn child_whose_body_fails_and_leaves_a_task_that_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    crate::limit::limited_test(Duration::from_secs(5), Duration::from_millis(300), async {
        step("leaves a task whose drop waits, and fails");
        let stuck = Stuck;
        tokio::spawn(async move {
            let _stuck = stuck;
            std::future::pending::<()>().await;
        });
        panic!("the body fails");
    })
    .await;
}

/// The runtime of a test ends after its body: it drops the tasks that the body left and
/// waits for its blocking tasks. A task of the call library can wait in its drop, as the
/// close of a peer connection waits for the signaling thread, and that wait is after the
/// limit of the body. The test process ends with the report of what it waited for.
#[test]
fn the_end_of_the_runtime_of_a_test_is_bounded_too() {
    for (child, step) in [
        (
            "limit_tests::child_whose_body_leaves_a_task_that_does_not_end",
            "leaves a task whose drop waits",
        ),
        (
            "limit_tests::child_whose_body_leaves_a_blocking_task_that_does_not_end",
            "leaves a blocking task that waits",
        ),
        (
            "limit_tests::child_whose_body_fails_and_leaves_a_task_that_does_not_end",
            "leaves a task whose drop waits, and fails",
        ),
    ] {
        let (code, errors, took) = run_child(child);
        assert_eq!(
            code,
            Some(crate::limit::LIMIT_EXIT_CODE),
            "{child} took {took:?}: {errors}"
        );
        assert!(
            took < Duration::from_secs(10),
            "{child} took {took:?}: {errors}"
        );
        assert!(
            errors.contains(
                "did not end within 300ms after its body: the end of its runtime waits for a \
                 task or a blocking task that the test left"
            ),
            "{child}: {errors}"
        );
        assert!(errors.contains(step), "{child}: {errors}");
        let (_, threads) = errors
            .split_once("The threads of the test process: ")
            .expect(&errors);
        check_threads(threads).unwrap_or_else(|missing| panic!("{child}: {missing}: {errors}"));
    }
}

/// Linux reads the stacks with gdb, and a machine without gdb states that.
#[cfg(target_os = "linux")]
fn check_threads(threads: &str) -> Result<(), &'static str> {
    if threads.contains("held_thread_of_a_limit_test") || threads.contains("timeout: failed to run")
    {
        Ok(())
    } else {
        Err("no stack names the function that holds its thread")
    }
}

/// `sample` is a part of macOS.
#[cfg(target_os = "macos")]
fn check_threads(threads: &str) -> Result<(), &'static str> {
    if !threads.starts_with("\"sample\"") || !threads.contains("ended with exit status: 0\n") {
        Err("sample did not read the stacks")
    } else if !threads.contains("held_thread_of_a_limit_test") {
        Err("no stack names the function that holds its thread")
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn check_threads(threads: &str) -> Result<(), &'static str> {
    if threads
        .lines()
        .next()
        .is_some_and(|line| line == "not read: no program of this system reads them")
    {
        Ok(())
    } else {
        Err("the report does not state that no program reads the stacks")
    }
}

/// The report states a reader of the stacks that does not start, that fails or that does not
/// end, with what the reader wrote, and the last one is ended at its limit.
#[cfg(unix)]
#[test]
fn a_reader_of_the_stacks_that_fails_is_stated_and_bounded() {
    let path = std::env::temp_dir().join(format!("junto-test-reader-{}", std::process::id()));
    let read = |program: &str, arguments: &[&str], limit| {
        let mut command = std::process::Command::new(program);
        command.args(arguments);
        crate::limit::read_by(command, &path, limit)
    };
    let minute = Duration::from_secs(60);

    let text = read("/nonexistent/reader-of-the-stacks", &[], minute);
    assert!(text.starts_with("not read: "), "{text}");

    let text = read(
        "sh",
        &["-c", "echo it has no permission >&2; exit 3"],
        minute,
    );
    assert!(text.starts_with("not read: \"sh\""), "{text}");
    assert!(text.contains("ended with exit status: 3\n"), "{text}");
    assert!(text.contains("it has no permission"), "{text}");

    let started = std::time::Instant::now();
    let text = read("sleep", &["60"], Duration::from_millis(100));
    assert!(started.elapsed() < Duration::from_secs(10), "{text}");
    assert!(text.starts_with("not read: \"sleep\""), "{text}");
    assert!(text.contains("signal: 9"), "{text}");

    let text = read("echo", &["the stacks"], minute);
    assert!(text.starts_with("\"echo\""), "{text}");
    assert!(
        text.contains("ended with exit status: 0\nthe stacks"),
        "{text}"
    );
    assert!(!path.exists());
}

/// True while a process with this number exists.
#[cfg(unix)]
fn exists(process: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &process.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
#[ignore = "run in its own process by a_forced_end_also_ends_the_processes_that_the_tests_started"]
fn child_with_a_started_process_that_does_not_end() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut started = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let _adopted = crate::limit::adopt(started.id());
    eprintln!("started process {}", started.id());
    let _limit = crate::limit::watch(Duration::from_millis(300));
    std::thread::sleep(Duration::from_secs(20));
    let _ = started.kill();
    let _ = started.wait();
}

#[cfg(unix)]
#[test]
fn a_forced_end_also_ends_the_processes_that_the_tests_started() {
    // The started process holds the pipes of the child, so the child ends for its parent
    // only when the started process has ended.
    let (code, errors, took) =
        run_child("limit_tests::child_with_a_started_process_that_does_not_end");
    assert_eq!(code, Some(crate::limit::LIMIT_EXIT_CODE), "{errors}");
    assert!(took < Duration::from_secs(10), "it took {took:?}: {errors}");
    let process: u32 = errors
        .lines()
        .find_map(|line| line.strip_prefix("started process "))
        .expect(&errors)
        .trim()
        .parse()
        .unwrap();
    let ended = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        !exists(process)
    });
    if !ended {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &process.to_string()])
            .status();
    }
    assert!(ended, "the started process {process} still runs: {errors}");
}

#[test]
#[ignore = "run in its own process by a_forced_end_does_not_wait_for_a_standard_error_that_nobody_reads"]
fn child_whose_standard_error_is_full() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    // A writer fills the pipe of the standard error, which the parent does not read, and
    // waits there.
    std::thread::spawn(|| {
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(&vec![b'.'; 1 << 20]);
    });
    std::thread::sleep(Duration::from_millis(300));
    let _limit = crate::limit::watch(Duration::from_millis(100));
    std::thread::sleep(Duration::from_secs(20));
}

#[test]
fn a_forced_end_does_not_wait_for_a_standard_error_that_nobody_reads() {
    let started = std::time::Instant::now();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "limit_tests::child_whose_standard_error_is_full",
            "--ignored",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ended_in_time = false;
    while started.elapsed() < Duration::from_secs(12) {
        if child.try_wait().unwrap().is_some() {
            ended_in_time = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !ended_in_time {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    assert!(ended_in_time, "the child did not end within 12 s");
    assert_eq!(status.code(), Some(crate::limit::LIMIT_EXIT_CODE));
}
