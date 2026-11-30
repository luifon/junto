//! The time limit of one live test (ADR 0904). A live test against PostgreSQL and LiveKit
//! waits for the network, for other processes and for locks that it shares with the other
//! tests of its binary. A wait without an end would hold the run and the lock of the
//! machine.
//!
//! The body of each async live test runs under [`limited`]. A watch is armed before the
//! body starts and covers the body and every cleanup of it, on every way the test ends.
//! When the body has not ended after [`TEST_LIMIT`], the failure is reported with the await
//! that the body waits at ([`pending_await`]), the body is dropped, which ends its servers
//! and calls, and the test fails with its last steps. When the test and its cleanup have not
//! ended after [`TEST_LIMIT`] and [`CLEANUP_LIMIT`], the watch ends the processes that the
//! tests started ([`adopt`]), reports the test and the stacks of the threads of the process
//! ([`threads`]), and ends the test process with [`LIMIT_EXIT_CODE`]. A test that is not one future holds a
//! [`watch`] for its whole run.
//!
//! A test that waits for a lock that other tests hold, such as the media server of the
//! tests of calls, calls [`wait_for_others`] before the wait and [`restart_limit`] when it
//! holds the lock: the wait does not count, because the holders have limits of their own, so
//! a test fails for its own steps only.

use std::collections::VecDeque;
use std::future::Future;
use std::io::Write as _;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Wake, Waker};
use std::time::{Duration, Instant};

/// The longest time that the body of one live test may take. A wait for a lock that other
/// tests hold under their own limits does not count ([`wait_for_others`]). All 40 tests of
/// calls of the media engine take about three minutes together.
pub const TEST_LIMIT: Duration = Duration::from_secs(300);

/// The longest time that the cleanup of a test may take after its body.
pub const CLEANUP_LIMIT: Duration = Duration::from_secs(60);

/// The exit code of a test process that a limit ended.
pub const LIMIT_EXIT_CODE: i32 = 124;

/// How long a forced end waits for the report and for the end of the started processes.
/// The standard error can be a pipe that nobody reads.
const FORCED_END_WAIT: Duration = Duration::from_secs(2);

/// How many seconds the program that reads the stacks of the threads may take.
const THREADS_SECONDS: u32 = 30;

/// How many steps a failure names.
const KEPT_STEPS: usize = 12;

/// The steps that one test began, with the time at which each began.
type Steps = Arc<Mutex<VecDeque<(Instant, String)>>>;

thread_local! {
    /// The steps of the test of this thread. A test runs its body on its own thread; a
    /// watch reads them from its own thread.
    static STEPS: Steps = Steps::default();
}

/// The processes that the tests of this process started and that would remain after a
/// forced end: call participants, Docker commands and helper programs. Each holds an
/// inherited copy of what the test process inherited, such as the lock of the machine.
static CHILDREN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The latest time at which the holders of the lock of the tests end, cleanup included: each
/// holder that takes the lock ([`restart_limit`]) moves it to its own limit and cleanup limit
/// from then, if that is later.
static HELD_UNTIL: Mutex<Option<tokio::time::Instant>> = Mutex::new(None);

/// When the limit of a body ends, on the clock of the runtime, which a test of a limit
/// pauses. While the body waits for others, its end is its whole limit after the start of the
/// wait, or the end of the holders of the lock when that is later; a restart gives it its
/// whole limit again.
struct Deadline {
    /// The end, and since when the body waits for others.
    state: Mutex<(tokio::time::Instant, Option<tokio::time::Instant>)>,
    limit: Duration,
    cleanup: Duration,
}

impl Deadline {
    fn new(limit: Duration, cleanup: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((tokio::time::Instant::now() + limit, None)),
            limit,
            cleanup,
        })
    }

    /// The end as it stands now.
    fn at(&self) -> tokio::time::Instant {
        let (at, waits) = *self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match waits {
            Some(since) => {
                let held = *HELD_UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
                held.map_or(since + self.limit, |held| held.max(since + self.limit))
            }
            None => at,
        }
    }

    fn waits(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .is_some()
    }

    fn wait_for_others(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.1.get_or_insert_with(tokio::time::Instant::now);
    }

    fn restart(&self) {
        let now = tokio::time::Instant::now();
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = (now + self.limit, None);
        let mut held = HELD_UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
        let until = now + self.limit + self.cleanup;
        *held = Some(held.map_or(until, |held| held.max(until)));
    }
}

tokio::task_local! {
    /// The limit of the body that runs, for [`restart_limit`]. It follows the body from
    /// thread to thread.
    static RUNNING: Arc<Deadline>;
}

/// The test of this body waits for a lock that other tests hold under their own limits: the
/// time until [`restart_limit`] does not count while the lock changes holder within the limits
/// of its holders. A wait that outlasts both its own limit and the limits of the last holder
/// fails. Outside a limited body it does nothing.
pub fn wait_for_others() {
    let _ = RUNNING.try_with(|deadline| deadline.wait_for_others());
}

/// The test of this body holds the lock that it waited for: its whole limit starts again, and
/// the waiters of the lock wait at most until it ended with its cleanup. Outside a limited body
/// it does nothing.
pub fn restart_limit() {
    let _ = RUNNING.try_with(|deadline| deadline.restart());
}

fn steps_of_this_thread() -> Steps {
    STEPS.with(Arc::clone)
}

/// Notes that the test of this thread begins a step.
pub fn step(what: impl Into<String>) {
    let steps = steps_of_this_thread();
    let mut steps = steps.lock().unwrap_or_else(PoisonError::into_inner);
    if steps.len() == KEPT_STEPS {
        steps.pop_front();
    }
    steps.push_back((Instant::now(), what.into()));
}

/// The last steps of the test of this thread, oldest first, each with the time since it
/// began.
pub fn last_steps() -> String {
    described(&steps_of_this_thread())
}

fn described(steps: &Steps) -> String {
    let steps = steps.lock().unwrap_or_else(PoisonError::into_inner);
    if steps.is_empty() {
        return "none noted".to_owned();
    }
    steps
        .iter()
        .map(|(began, what)| format!("\n  {what} (began {:.1?} ago)", began.elapsed()))
        .collect()
}

fn clear_steps() {
    steps_of_this_thread()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// The name of the test of this thread, as the test runner gives it.
fn this_test() -> String {
    std::thread::current().name().unwrap_or("a test").to_owned()
}

/// Writes to the standard error of the process, past the capture of the test runner, on a
/// thread of its own: the standard error can be a pipe that nobody reads. The receiver
/// tells when the text is written.
fn report(text: String) -> mpsc::Receiver<()> {
    let (written, writing) = mpsc::channel();
    std::thread::spawn(move || {
        let mut errors = std::io::stderr().lock();
        let _ = writeln!(errors, "{text}");
        let _ = errors.flush();
        let _ = written.send(());
    });
    writing
}

/// A process that a test started, ended by a forced end of the test process. The record
/// ends when this is dropped, after the test has ended the process itself.
pub struct Adopted(u32);

/// Records a process that a test started.
pub fn adopt(process: u32) -> Adopted {
    CHILDREN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(process);
    Adopted(process)
}

impl Drop for Adopted {
    fn drop(&mut self) {
        let mut children = CHILDREN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = children.iter().position(|child| *child == self.0) {
            children.remove(at);
        }
    }
}

/// Runs a command to its end, as `Command::output` does, with the process recorded.
pub fn output_of(command: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let _adopted = adopt(child.id());
    child.wait_with_output()
}

/// Ends every recorded process, and waits for that a bounded time.
fn end_children() {
    let children: Vec<String> = CHILDREN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(u32::to_string)
        .collect();
    if children.is_empty() {
        return;
    }
    let mut ending = if cfg!(windows) {
        let mut command = std::process::Command::new("taskkill");
        command.arg("/F").arg("/T");
        for child in &children {
            command.args(["/PID", child]);
        }
        command
    } else {
        let mut command = std::process::Command::new("kill");
        command.arg("-KILL").args(&children);
        command
    };
    let Ok(mut ending) = ending
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    let started = Instant::now();
    while matches!(ending.try_wait(), Ok(None)) && started.elapsed() < FORCED_END_WAIT {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A waker whose release by a wait of the body is the moment at which the stack of that wait
/// is read.
struct WaitingAt {
    thread: std::thread::ThreadId,
    reading: Arc<AtomicBool>,
    stack: Arc<Mutex<Option<String>>>,
    woken: Arc<AtomicBool>,
}

impl Wake for WaitingAt {
    fn wake(self: Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
    }
}

impl Drop for WaitingAt {
    fn drop(&mut self) {
        if self.thread == std::thread::current().id() && self.reading.load(Ordering::SeqCst) {
            let stack = std::backtrace::Backtrace::force_capture().to_string();
            *self.stack.lock().unwrap_or_else(PoisonError::into_inner) = Some(stack);
        }
    }
}

/// The await that a body waits at, as the stack of the poll that reached it. The body is polled with one waker and then with another: the wait
/// releases the waker of the first poll when it stores the one of the second, in the second
/// poll, and the stack of that release is the stack of the wait. Of several waits at the same
/// time, the one that is polled last is read. A wait whose end came between the two polls is
/// stated. The body is past its limit: when one of the polls ends it, its output is dropped
/// and its end is stated.
fn pending_await<F: Future>(mut body: Pin<&mut F>) -> String {
    const ENDED: &str = "not read: the body ended while this was read, after its limit";
    let reading = Arc::new(AtomicBool::new(false));
    let stack = Arc::new(Mutex::new(None));
    let woken = Arc::new(AtomicBool::new(false));
    let waker = Waker::from(Arc::new(WaitingAt {
        thread: std::thread::current().id(),
        reading: reading.clone(),
        stack: stack.clone(),
        woken: woken.clone(),
    }));
    if body
        .as_mut()
        .poll(&mut Context::from_waker(&waker))
        .is_ready()
    {
        return ENDED.to_owned();
    }
    drop(waker);
    reading.store(true, Ordering::SeqCst);
    let polled = body.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    reading.store(false, Ordering::SeqCst);
    if polled.is_ready() {
        return ENDED.to_owned();
    }
    let stack = stack.lock().unwrap_or_else(PoisonError::into_inner).take();
    let read = stack.map_or_else(
        || "not read: the wait stored no waker of its own".to_owned(),
        |stack| own_frames(&stack),
    );
    if woken.load(Ordering::SeqCst) {
        format!("{read}\nIts waker was called while this was read.")
    } else {
        read
    }
}

/// The frames of a stack without those of the standard library and of [`pending_await`]
/// itself.
fn own_frames(stack: &str) -> String {
    let mut frames: Vec<Vec<&str>> = Vec::new();
    for line in stack.lines() {
        let start = line
            .trim_start()
            .split_once(": ")
            .is_some_and(|(number, _)| number.bytes().all(|byte| byte.is_ascii_digit()));
        match frames.last_mut() {
            Some(frame) if !start => frame.push(line),
            _ => frames.push(vec![line]),
        }
    }
    // The name of a frame without the types that it is made for, which can name anything.
    let name = |frame: &Vec<&str>| {
        let name = frame[0].split_once(": ").map_or("", |(_, name)| name);
        match name.find('<') {
            None | Some(0) => name.to_owned(),
            Some(types) => name[..types].to_owned(),
        }
    };
    let library = [
        "core::", "<core::", "alloc::", "<alloc::", "std::", "<std::",
    ];
    let kept: Vec<String> = frames
        .iter()
        .take_while(|frame| !name(frame).contains("pending_await"))
        .filter(|frame| {
            !name(frame).contains("WaitingAt")
                && !library.iter().any(|path| name(frame).starts_with(path))
                && !frame.iter().any(|line| line.contains("/rustc/"))
        })
        .map(|frame| frame.join("\n"))
        .collect();
    if kept.is_empty() {
        format!("\n{stack}")
    } else {
        format!("\n{}", kept.join("\n"))
    }
}

/// The stacks of the threads of this process, which name what a wait without an end waits
/// for when the wait holds a thread: the drop of a task, or a blocking task. A program of the
/// system reads them, because the process can read the stack of its own threads only with
/// unsafe code.
fn threads() -> String {
    let process = std::process::id();
    let path = std::env::temp_dir().join(format!("junto-test-threads-{process}"));
    let written = path.with_extension("sample");
    let command = if cfg!(target_os = "linux") {
        #[cfg(target_os = "linux")]
        if let Err(error) = rustix::process::set_ptracer(rustix::process::PTracer::Any) {
            return format!("not read: {error}");
        }
        // The reader stops every thread of this process, so another program has to end it.
        let mut command = std::process::Command::new("timeout");
        command
            .args(["--signal=KILL", &THREADS_SECONDS.to_string()])
            .args(["gdb", "-nx", "-batch", "-p", &process.to_string()])
            .args(["-ex", "thread apply all bt 40"])
            .env_remove("DEBUGINFOD_URLS");
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("sample");
        command
            .args([&process.to_string(), "1", "-file"])
            .arg(&written);
        command
    } else {
        return "not read: no program of this system reads them".to_owned();
    };
    let limit = Duration::from_secs(THREADS_SECONDS.into());
    let mut text = read_by(command, &path, limit);
    if let Ok(report) = std::fs::read(&written) {
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&report));
        let _ = std::fs::remove_file(&written);
    }
    text
}

/// Runs a program that reads the stacks, which is ended after `limit`. Returns how it ended
/// and what it wrote, with `path` as the file of its output while it runs. A program that does
/// not start, that fails or that is ended is stated as not read.
pub fn read_by(
    mut command: std::process::Command,
    path: &std::path::Path,
    limit: Duration,
) -> String {
    let mut run = || -> std::io::Result<String> {
        // A file takes the output: a pipe is not read while the reader holds this process.
        let file = std::fs::File::create(path)?;
        let errors = file.try_clone()?;
        let mut reader = command
            .stdin(std::process::Stdio::null())
            .stdout(file)
            .stderr(errors)
            .spawn()?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = reader.try_wait()? {
                break status;
            }
            if started.elapsed() >= limit {
                reader.kill()?;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = std::fs::read(path)?;
        Ok(format!(
            "{}{command:?} ended with {status}\n{}",
            if status.success() { "" } else { "not read: " },
            String::from_utf8_lossy(&text)
        ))
    };
    let text = run().unwrap_or_else(|error| format!("not read: {error}"));
    let _ = std::fs::remove_file(path);
    text
}

/// Runs the body of a live test. A body that has not ended after [`TEST_LIMIT`] is
/// dropped, and the test fails with its last steps.
pub async fn limited<F: Future>(body: F) -> F::Output {
    limited_test(TEST_LIMIT, CLEANUP_LIMIT, body).await
}

/// Runs the whole body of a test, as [`limited`] does, with these limits. After the body,
/// whether it ended, failed or reached its limit, the test has `cleanup_limit` to end: the
/// runtime of the test then drops the tasks that the body left and waits for its blocking
/// tasks, and a task of the call library can wait in its drop, as the close of a peer
/// connection waits for the signaling thread. The watch of that end lasts until the thread of
/// the test ends.
pub async fn limited_test<F: Future>(
    limit: Duration,
    cleanup_limit: Duration,
    body: F,
) -> F::Output {
    clear_steps();
    let _end = EndOfTest(cleanup_limit);
    limited_within(limit, cleanup_limit, body).await
}

thread_local! {
    /// The watch of the end of the test of this thread after its body, dropped when the
    /// thread ends.
    static END_OF_TEST: std::cell::RefCell<Option<Watch>> =
        const { std::cell::RefCell::new(None) };
}

/// Arms the watch of the end of the test when the body is over, in every way it can be.
struct EndOfTest(Duration);

impl Drop for EndOfTest {
    fn drop(&mut self) {
        let watch = Watch::start(
            Deadline::new(self.0, Duration::ZERO),
            Duration::ZERO,
            format!(
                "{}: this did not end within {:?} after its body: the end of its runtime waits \
                 for a task or a blocking task that the test left",
                this_test(),
                self.0
            ),
        );
        let _ = END_OF_TEST.try_with(|slot| slot.replace(Some(watch)));
    }
}

/// Runs one step of a test whose body is not one future, as a test of the window is. A
/// step that has not ended after [`TEST_LIMIT`] is dropped, and the test fails with its
/// last steps.
pub async fn limited_step<F: Future>(body: F) -> F::Output {
    limited_for(TEST_LIMIT, body).await
}

/// Runs one step with its own limit, for a step that takes longer than a live test may.
pub async fn limited_for<F: Future>(limit: Duration, body: F) -> F::Output {
    limited_within(limit, CLEANUP_LIMIT, body).await
}

/// Runs a body with a limit, and every cleanup of it within `cleanup_limit` more. The watch
/// is armed first, so a cleanup that waits after the end of the body, after its failure or
/// after its limit ends the test process.
pub async fn limited_within<F: Future>(
    limit: Duration,
    cleanup_limit: Duration,
    body: F,
) -> F::Output {
    let deadline = Deadline::new(limit, cleanup_limit);
    let watch = Watch::start(
        deadline.clone(),
        cleanup_limit,
        format!(
            "{}: this and its cleanup did not end within {:?}",
            this_test(),
            limit + cleanup_limit
        ),
    );
    let mut body = Box::pin(RUNNING.scope(deadline.clone(), body));
    loop {
        let at = deadline.at();
        match tokio::time::timeout_at(at, body.as_mut()).await {
            Ok(output) => {
                drop(body);
                drop(watch);
                return output;
            }
            // The body restarted its limit while it ran.
            Err(_) if deadline.at() > at => {}
            Err(_) => break,
        }
    }
    let waited = if deadline.waits() {
        " while it waited for a lock of other tests that did not change holder within the \
         limits of its holders"
    } else {
        ""
    };
    let waits_at = pending_await(body.as_mut());
    let failure = format!(
        "{}: this did not end within {limit:?}{waited}; the last steps of the test:{}\n\
         It waits at:{waits_at}",
        this_test(),
        last_steps()
    );
    drop(report(format!("{failure}\nIts cleanup begins.")));
    drop(body);
    drop(watch);
    panic!("{failure}");
}

/// The limit of a test that is not one future, such as a test that waits for processes and
/// reads their pipes. When it has not been dropped after its limit, it ends the processes
/// that the tests started, reports the test and its last steps, and ends the test process.
pub struct Watch {
    ended: Option<mpsc::Sender<()>>,
    watching: Option<std::thread::JoinHandle<()>>,
}

/// Starts the limit of the test of this thread. Hold it for the whole test, cleanup
/// included.
pub fn watch(limit: Duration) -> Watch {
    Watch::start(
        Deadline::new(limit, Duration::ZERO),
        Duration::ZERO,
        format!("{}: this did not end within {limit:?}", this_test()),
    )
}

impl Watch {
    /// Watches until `extra` after `deadline`, which a restart of the body moves on.
    fn start(deadline: Arc<Deadline>, extra: Duration, failure: String) -> Self {
        let steps = steps_of_this_thread();
        let (ended, ending) = mpsc::channel::<()>();
        let watching = std::thread::spawn(move || {
            let mut over = false;
            while !over {
                let end = deadline.at().into_std() + extra;
                match ending.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        over = deadline.at().into_std() + extra <= end;
                    }
                    _ => return,
                }
            }
            end_children();
            let reported = report(format!(
                "{failure}; the last steps of the test:{}\nThe processes that the tests \
                 started end, and the test process ends after the stacks of its threads.",
                described(&steps)
            ));
            let _ = reported.recv_timeout(FORCED_END_WAIT);
            let reported = report(format!("The threads of the test process: {}", threads()));
            let _ = reported.recv_timeout(FORCED_END_WAIT);
            std::process::exit(LIMIT_EXIT_CODE);
        });
        Self {
            ended: Some(ended),
            watching: Some(watching),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        drop(self.ended.take());
        if let Some(watching) = self.watching.take() {
            let _ = watching.join();
        }
    }
}
