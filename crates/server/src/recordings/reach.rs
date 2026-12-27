//! Whether the server reaches the files of its recordings (ADR 0617).
//!
//! The recorder and its files can be on a second host, whose directory the server has as a
//! network file system. That host can be off. No request, start or pass of the server waits
//! for it: a look at the directory runs beside them with a time limit, and every use of the
//! files asks for the outcome of the last look first.
//!
//! A directory without its file system is empty. The marker file tells the two apart: without
//! it the files are away, and the server never concludes that a file is lost.
//!
//! The files can also be away for a part of a longer step and be back at its end. Each loss
//! is counted, and a step that read files counts only when no loss came since its start.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use junto_protocol::events::Event;
use junto_protocol::recording::RecordingService;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::config::RecordingLimits;
use crate::error::ApiResult;
use crate::recordings::Backend;
use crate::state::AppState;
use crate::storage::Disk;
use crate::{events, transact};

/// The file that the host of the recordings keeps in their directory.
pub const MARKER: &str = ".junto-recordings";

/// The looks that can wait for an answer of the file system at one time. Each holds a thread
/// until the file system gives up.
const MOST_LOOKS: usize = 4;

#[derive(Debug, Clone, Copy)]
enum Seen {
    /// The files are on this host.
    Local,
    Reached {
        free: u64,
    },
    Away {
        since: Instant,
    },
}

pub struct Reach {
    /// The files are on another host. Files on this host are always reached.
    remote: bool,
    seen: Mutex<Seen>,
    /// How often the files went away since the start of the server.
    losses: AtomicU64,
    looks: Arc<Semaphore>,
    time_limit: Duration,
    stop_after: Duration,
}

fn look(directory: &Path, disk: &dyn Disk) -> std::io::Result<u64> {
    if !std::fs::symlink_metadata(directory.join(MARKER))?.is_file() {
        return Err(std::io::Error::other("the marker is no file"));
    }
    // The attributes of the marker can be a copy that the client of the file system keeps.
    // The free space always comes from the other host.
    disk.free_bytes()
}

impl Reach {
    pub fn new(remote: bool, limits: &RecordingLimits) -> Self {
        let seen = if remote {
            Seen::Away {
                since: Instant::now(),
            }
        } else {
            Seen::Local
        };
        Self {
            remote,
            seen: Mutex::new(seen),
            losses: AtomicU64::new(0),
            looks: Arc::new(Semaphore::new(MOST_LOOKS)),
            time_limit: limits.reach_time_limit.unsigned_abs(),
            stop_after: limits.away_stop_after.unsigned_abs(),
        }
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }

    /// The outcome of the last look.
    pub fn is_reached(&self) -> bool {
        !matches!(*self.seen(), Seen::Away { .. })
    }

    /// How often the files went away. A step keeps the number of its start, and what it read
    /// counts only when the number is the same at its end.
    pub fn losses(&self) -> u64 {
        self.losses.load(Ordering::SeqCst)
    }

    /// The free disk space at the last look, for files on another host.
    pub fn free_bytes(&self) -> Option<u64> {
        match *self.seen() {
            Seen::Reached { free } => Some(free),
            Seen::Local | Seen::Away { .. } => None,
        }
    }

    /// The files are away for so long that a recording that runs is stopped.
    pub fn stops_recordings(&self) -> bool {
        match *self.seen() {
            Seen::Local | Seen::Reached { .. } => false,
            Seen::Away { since } => since.elapsed() >= self.stop_after,
        }
    }

    /// Looks at the directory now, within the time limit, and returns whether the files are
    /// reached. An error or an empty answer of the file system is a statement about a file
    /// only when this is true after it.
    pub async fn look(&self, backend: &Backend) -> bool {
        if !self.remote {
            return true;
        }
        let (looks, disk) = (self.looks.clone(), backend.disk.clone());
        let directory = backend.settings.directory.clone();
        let looked = tokio::time::timeout(self.time_limit, async move {
            let place = looks.acquire_owned().await.map_err(std::io::Error::other)?;
            tokio::task::spawn_blocking(move || {
                let _place = place;
                look(&directory, disk.as_ref())
            })
            .await
            .map_err(std::io::Error::other)?
        })
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()));
        let mut seen = self.seen();
        match (looked, *seen) {
            (Ok(free), _) => {
                *seen = Seen::Reached { free };
                true
            }
            (Err(error), Seen::Local | Seen::Reached { .. }) => {
                tracing::warn!(%error, "the host of the recordings is not reached");
                *seen = Seen::Away {
                    since: Instant::now(),
                };
                self.losses.fetch_add(1, Ordering::SeqCst);
                false
            }
            (Err(_), Seen::Away { .. }) => false,
        }
    }
}

/// Looks at the directory at each interval and tells the clients when the outcome changes,
/// until the task is dropped. The first outcome is always told: the clients can hold the
/// state of an earlier server process. When the files are reached again, the work that
/// waited for them goes on.
pub async fn run(app: AppState) {
    let interval = app.config.limits.recordings.reach_interval.unsigned_abs();
    // Another task can see a loss that is over at the next look here. A client that took its
    // state in between holds the files for away, so a new loss is told too.
    let mut told: Option<(RecordingService, u64)> = None;
    loop {
        app.recordings.look().await;
        let losses = app.recordings.losses();
        let service = app.recordings.service();
        if told != Some((service, losses)) {
            match tell(&app, service).await {
                Ok(()) => {
                    if service == RecordingService::Available {
                        app.recordings.process_now();
                        app.recordings.transcribe_now();
                        app.exports.wake();
                    }
                    told = Some((service, losses));
                }
                Err(error) => {
                    tracing::warn!(code = ?error.code(), "the clients were not told whether \
                                   the recordings are reached");
                }
            }
        }
        tokio::time::sleep(interval).await;
    }
}

pub async fn tell(app: &AppState, service: RecordingService) -> ApiResult<()> {
    let now = app.now();
    transact!(app.background(), |connection| {
        events::publish(connection, now, &Event::RecordingServiceChanged { service }).await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_on_this_host_are_reached_and_files_on_another_one_are_away_until_a_look() {
        let limits = RecordingLimits::default();
        assert!(Reach::new(false, &limits).is_reached());
        let remote = Reach::new(true, &limits);
        assert!(!remote.is_reached());
        assert!(!remote.stops_recordings());
        assert_eq!(remote.free_bytes(), None);
    }
}
