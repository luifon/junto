//! The load of the model of strong noise suppression (ADR 0733). A processor has at most one
//! thread that loads: Strong chosen again while that thread runs takes its result, and a
//! change off ends the load before its next step. The thread of the input device takes the
//! network without waiting for the load.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use sha2::{Digest, Sha256};

use super::{DeepFilter, MODEL_SHA256, release};

/// A network whose memory returns to the system when it is dropped, by whichever owner.
pub(in crate::audio) struct Network {
    pub(super) network: Box<DeepFilter>,
    /// Dropped after the network: the fields of a struct are dropped in their order.
    _freed: Freed,
}

struct Freed;

impl Drop for Freed {
    fn drop(&mut self) {
        release::freed_memory();
    }
}

impl From<DeepFilter> for Network {
    fn from(network: DeepFilter) -> Self {
        Self {
            network: Box::new(network),
            _freed: Freed,
        }
    }
}

/// Reads the model file, checks that it is the model of this build, and makes the network.
/// `None` when the network is no longer `wanted` before one of these steps.
pub(super) fn read_model(
    path: &Path,
    wanted: &dyn Fn() -> bool,
) -> Result<Option<DeepFilter>, String> {
    if !wanted() {
        return Ok(None);
    }
    let archive = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !wanted() {
        return Ok(None);
    }
    let digest: String = Sha256::digest(&archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != MODEL_SHA256 {
        return Err(format!("{} is not the model of this build", path.display()));
    }
    if !wanted() {
        return Ok(None);
    }
    let model = DeepFilter::parse(&archive)?;
    drop(archive);
    if !wanted() {
        return Ok(None);
    }
    DeepFilter::with_parsed(model).map(Some)
}

/// Makes the network, or stops with `None` when the function says that it is no longer wanted.
type Source = dyn Fn(&dyn Fn() -> bool) -> Result<Option<DeepFilter>, String> + Send + Sync;

#[derive(Default)]
struct State {
    /// Strong is chosen.
    wanted: bool,
    /// A thread loads.
    running: bool,
    /// The network, until the thread of the input device takes it.
    loaded: Option<Network>,
}

struct Shared {
    source: Box<Source>,
    state: Mutex<State>,
}

/// The load of the network of one processor.
#[derive(Clone)]
pub(in crate::audio) struct ModelLoad(Arc<Shared>);

impl ModelLoad {
    pub(super) fn new(
        source: impl Fn(&dyn Fn() -> bool) -> Result<Option<DeepFilter>, String> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Shared {
            source: Box::new(source),
            state: Mutex::default(),
        }))
    }

    /// Starts the load, or takes over the one that runs.
    pub(super) fn want(&self) {
        let mut state = self.0.lock();
        if std::mem::replace(&mut state.wanted, true) || state.running {
            return;
        }
        let shared = self.0.clone();
        let spawned = std::thread::Builder::new()
            .name("junto-noise-model".to_owned())
            .spawn(move || shared.run());
        match spawned {
            Ok(_) => state.running = true,
            Err(error) => {
                drop(state);
                tracing::warn!(%error, "the model of strong noise suppression was not loaded");
            }
        }
    }

    /// Ends the load, and gives the network that no frame took, for the caller to drop.
    pub(in crate::audio) fn leave(&self) -> Option<Network> {
        let mut state = self.0.lock();
        state.wanted = false;
        state.loaded.take()
    }

    /// The network, once it is loaded. It does not wait for the thread that loads.
    pub(super) fn take(&self) -> Option<Network> {
        match self.0.state.try_lock() {
            Ok(mut state) => state.loaded.take(),
            Err(TryLockError::Poisoned(state)) => state.into_inner().loaded.take(),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Whether a loaded network waits for a frame.
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::audio) fn waits(&self) -> bool {
        self.0.lock().loaded.is_some()
    }

    /// Whether a thread loads.
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::audio) fn runs(&self) -> bool {
        self.0.lock().running
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self) {
        loop {
            let wanted = || self.lock().wanted;
            // A panic of the load must not leave `running` set.
            let made = std::panic::catch_unwind(AssertUnwindSafe(|| (self.source)(&wanted)))
                .unwrap_or_else(|_| Err("the load panicked".to_owned()))
                .map(|made| made.map(Network::from));
            // The buffers of the file and of the parse are freed.
            release::freed_memory();
            let mut state = self.lock();
            match made {
                Ok(Some(network)) if state.wanted => {
                    state.loaded = Some(network);
                    state.running = false;
                    return;
                }
                Err(error) if state.wanted => {
                    state.running = false;
                    drop(state);
                    tracing::warn!(%error, "the model of strong noise suppression was not loaded; RNNoise is used");
                    return;
                }
                unused => {
                    drop(state);
                    drop(unused);
                    let mut state = self.lock();
                    if !state.wanted {
                        state.running = false;
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    /// A load that the test controls: `entered` tells that a thread has started to load and
    /// `finish` lets it end.
    struct Controlled {
        load: ModelLoad,
        entered: mpsc::Receiver<()>,
        finish: mpsc::Sender<()>,
        most: Arc<AtomicUsize>,
    }

    fn controlled(
        make: impl Fn(&dyn Fn() -> bool) -> Result<Option<DeepFilter>, String> + Send + Sync + 'static,
    ) -> Controlled {
        let (entered_by, entered) = mpsc::channel();
        let (finish, finished) = mpsc::channel::<()>();
        let finished = Mutex::new(finished);
        let (now, most) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
        let load = ModelLoad::new({
            let most = most.clone();
            move |wanted| {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                entered_by.send(()).unwrap();
                let received = finished.lock().unwrap().recv();
                now.fetch_sub(1, Ordering::SeqCst);
                received.unwrap();
                make(wanted)
            }
        });
        Controlled {
            load,
            entered,
            finish,
            most,
        }
    }

    fn until(what: &str, holds: impl Fn() -> bool) {
        let started = Instant::now();
        while !holds() {
            assert!(started.elapsed() < Duration::from_secs(60), "{what}");
            std::thread::yield_now();
        }
    }

    fn network() -> DeepFilter {
        super::super::load_model(&super::super::model_in_tree()).unwrap()
    }

    #[test]
    fn repeated_changes_run_one_load_whose_result_the_last_choice_takes() {
        let controlled = controlled(|_| Ok(Some(network())));
        controlled.load.want();
        controlled.entered.recv().unwrap();
        for _ in 0..50 {
            assert!(controlled.load.leave().is_none());
            controlled.load.want();
        }
        controlled.finish.send(()).unwrap();
        until("the network was not loaded", || controlled.load.waits());
        assert!(controlled.entered.try_recv().is_err(), "a second load ran");
        assert_eq!(controlled.most.load(Ordering::SeqCst), 1);
        assert!(controlled.load.take().is_some());
        assert!(!controlled.load.runs());
    }

    #[test]
    fn a_load_that_is_turned_off_ends_without_a_network_and_can_start_again() {
        let controlled = controlled(|wanted| Ok(wanted().then(network)));
        controlled.load.want();
        controlled.entered.recv().unwrap();
        assert!(controlled.load.leave().is_none());
        controlled.finish.send(()).unwrap();
        until("the load did not end", || !controlled.load.runs());
        assert!(!controlled.load.waits());

        controlled.load.want();
        controlled.entered.recv().unwrap();
        controlled.finish.send(()).unwrap();
        until("the network was not loaded", || controlled.load.waits());
        assert_eq!(controlled.most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_network_that_no_frame_took_is_given_to_the_change_off() {
        let controlled = controlled(|_| Ok(Some(network())));
        controlled.load.want();
        controlled.finish.send(()).unwrap();
        until("the network was not loaded", || controlled.load.waits());
        assert!(controlled.load.leave().is_some());
        assert!(controlled.load.take().is_none());
    }

    #[test]
    fn a_load_that_panics_ends_and_can_start_again() {
        let controlled = controlled(|_| panic!("a load that panics"));
        for _ in 0..2 {
            controlled.load.want();
            controlled.entered.recv().unwrap();
            controlled.finish.send(()).unwrap();
            until("the load did not end", || !controlled.load.runs());
            assert!(controlled.load.take().is_none());
            assert!(controlled.load.leave().is_none());
        }
    }

    #[test]
    fn a_superseded_load_stops_before_the_file_is_read() {
        let missing = Path::new("a file that does not exist");
        assert!(matches!(read_model(missing, &|| false), Ok(None)));
        assert!(read_model(missing, &|| true).is_err());
    }
}
