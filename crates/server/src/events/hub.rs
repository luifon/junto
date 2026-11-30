//! The connections of this server process: their ceilings, their wake-ups and the accounts
//! that are in a call (ADR 0116). Nothing here decides what a connection may receive.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use junto_protocol::error::ErrorCode;
use junto_protocol::events::Level;
use junto_protocol::ids::{AccountId, ChannelId, DeviceId};
use time::OffsetDateTime;
use tokio::sync::{Notify, Semaphore, oneshot, watch};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::config::StreamLimits;
use crate::error::ApiError;

const NOT_SUBSCRIBED: u8 = 0;
const FULL: u8 = 1;
const BACKGROUND: u8 = 2;
const RELEASE_CHECK: Duration = Duration::from_millis(10);
const AFTER_ABORT: Duration = Duration::from_secs(1);

/// What the registry knows about one connection.
pub struct Link {
    id: u64,
    account_id: AccountId,
    device_id: DeviceId,
    session_id: Uuid,
    started_at: OffsetDateTime,
    level: AtomicU8,
    idle: AtomicBool,
    visible: AtomicBool,
    news: Notify,
    presence: watch::Sender<()>,
    interest: Mutex<PresenceInterest>,
    attention: Notify,
    replaced: AtomicBool,
    stopping: AtomicBool,
    task: Mutex<Option<AbortHandle>>,
}

const PRESENCE_WATCH: usize = 1024;

#[derive(Default)]
struct PresenceInterest {
    accounts: VecDeque<AccountId>,
    changed: HashSet<AccountId>,
}

impl Link {
    pub fn presence_watch(&self) -> watch::Receiver<()> {
        self.presence.subscribe()
    }

    pub fn take_presence_changes(&self) -> Vec<AccountId> {
        let mut interest = lock(&self.interest);
        let batch: Vec<_> = interest
            .changed
            .iter()
            .copied()
            .take(junto_protocol::presence::PRESENCE_PAGE)
            .collect();
        for id in &batch {
            interest.changed.remove(id);
        }
        batch
    }

    pub fn has_presence_changes(&self) -> bool {
        !lock(&self.interest).changed.is_empty()
    }

    pub fn restore_presence_changes(&self, accounts: &[AccountId]) {
        let mut interest = lock(&self.interest);
        for id in accounts {
            if interest.accounts.contains(id) {
                interest.changed.insert(*id);
            }
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }
    /// Resolves when the log can hold events that the connection has not read.
    pub async fn news(&self) {
        self.news.notified().await;
    }

    /// Resolves when the connection must stop what it does and look at its state: it was
    /// replaced, the server stops, or its session can have ended.
    pub async fn attention(&self) {
        self.attention.notified().await;
    }

    pub fn is_replaced(&self) -> bool {
        self.replaced.load(Ordering::SeqCst)
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    pub fn set_level(&self, level: Option<Level>) {
        let stored = match level {
            None => NOT_SUBSCRIBED,
            Some(Level::Full) => FULL,
            Some(Level::Background) => BACKGROUND,
        };
        self.level.store(stored, Ordering::SeqCst);
    }

    /// States the task that serves the connection, so that a stop of the server can end it.
    pub fn served_by(&self, task: AbortHandle) {
        *lock(&self.task) = Some(task);
    }
}

/// The new events that the watcher found, reduced to what decides a wake-up.
#[derive(Debug, Default)]
pub struct Arrivals {
    pub appearance: bool,
    /// An event of the general class that is not addressed to one account.
    pub general: bool,
    /// An event of another class that is not addressed to one account.
    pub other: bool,
    pub accounts: HashSet<AccountId>,
    pub full_accounts: HashSet<AccountId>,
    pub revalidate: HashSet<AccountId>,
}

impl Arrivals {
    pub fn everything() -> Self {
        Self {
            appearance: true,
            general: true,
            other: true,
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct Registry {
    next_id: u64,
    by_account: HashMap<AccountId, Vec<Arc<Link>>>,
    stopping: bool,
    visibility: HashMap<AccountId, Weak<tokio::sync::Mutex<()>>>,
}

/// The place of a call, as the audience of an event names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallKey {
    Group(junto_protocol::ids::ConversationId),
    Channel(ChannelId),
    /// A direct-message call, the smaller account identifier first.
    Direct(AccountId, AccountId),
}

/// The accounts that are in a call and the place of each call. A connection of such an
/// account receives every event of that call at any level (ADR 0107). The call routes enter
/// and remove the accounts, and every admission check replaces the list with the content of
/// the database (ADR 0509). The list widens the classes that a connection reads; it never
/// decides whether an account may receive an event.
#[derive(Default)]
pub struct CallRegistry {
    inner: Mutex<InCalls>,
}

#[derive(Default)]
struct InCalls {
    by_account: HashMap<AccountId, CallKey>,
    generation: u64,
}

impl CallRegistry {
    pub fn enter(&self, account_id: AccountId, key: CallKey) {
        let mut inner = lock(&self.inner);
        inner.by_account.insert(account_id, key);
        inner.generation += 1;
    }

    pub fn leave(&self, account_id: AccountId) {
        let mut inner = lock(&self.inner);
        inner.by_account.remove(&account_id);
        inner.generation += 1;
    }

    pub fn key_of(&self, account_id: AccountId) -> Option<CallKey> {
        lock(&self.inner).by_account.get(&account_id).copied()
    }

    /// A number that changes with every entry and every leave.
    pub fn generation(&self) -> u64 {
        lock(&self.inner).generation
    }

    /// Replaces the list with `members`, which were read from the database after
    /// `generation` was taken. When a request changed the list in between, the list stays
    /// as it is and the next admission check replaces it.
    pub fn replace_since(&self, generation: u64, members: HashMap<AccountId, CallKey>) -> bool {
        self.replace(generation, members).is_some()
    }

    /// Like [`Self::replace_since`]. Returns the accounts that the list did not hold with
    /// the same call before, or `None` when the list stayed as it is.
    fn replace(
        &self,
        generation: u64,
        members: HashMap<AccountId, CallKey>,
    ) -> Option<Vec<AccountId>> {
        let mut inner = lock(&self.inner);
        if inner.generation != generation {
            return None;
        }
        let entered = members
            .iter()
            .filter(|(account_id, key)| inner.by_account.get(account_id) != Some(key))
            .map(|(account_id, _)| *account_id)
            .collect();
        inner.by_account = members;
        Some(entered)
    }
}

/// The kinds of reads of the database that a connection makes. Each kind has its own places,
/// so that slow batches do not delay the checks of the sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// A batch of events, or the answer to a `subscribe`.
    Events,
    /// A check of the session.
    Session,
}

/// The read of one batch whose deadline a test controls (ADR 0904).
pub struct ControlledRead {
    /// Resolves when the read starts.
    pub started: oneshot::Receiver<()>,
    /// Lets the deadline of the read pass.
    pub pass: oneshot::Sender<()>,
    /// Resolves when the connection has given up the read because its deadline passed. A read
    /// that ended in another way is an error here.
    pub given_up: oneshot::Receiver<()>,
}

/// The side of a [`ControlledRead`] that the connection holds.
pub(super) struct ControlledDeadline {
    pub(super) started: oneshot::Sender<()>,
    pub(super) passed: oneshot::Receiver<()>,
    pub(super) given_up: oneshot::Sender<()>,
}

pub struct PresenceLink {
    pub account_id: AccountId,
    pub session_id: Uuid,
    pub idle: bool,
}

pub struct Streams {
    typing: super::typing::Activity,
    limits: Mutex<Arc<StreamLimits>>,
    registry: Mutex<Registry>,
    event_reads: Arc<Semaphore>,
    session_reads: Arc<Semaphore>,
    held: watch::Sender<bool>,
    controlled: Mutex<Option<(AccountId, ControlledDeadline)>>,
    appearance: watch::Sender<()>,
    calls: CallRegistry,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Streams {
    pub fn new(limits: &StreamLimits) -> Self {
        Self {
            typing: super::typing::Activity::default(),
            limits: Mutex::new(Arc::new(limits.clone())),
            registry: Mutex::new(Registry::default()),
            event_reads: Arc::new(Semaphore::new(limits.concurrent_deliveries.max(1))),
            session_reads: Arc::new(Semaphore::new(limits.concurrent_session_checks.max(1))),
            held: watch::Sender::new(false),
            controlled: Mutex::new(None),
            appearance: watch::Sender::new(()),
            calls: CallRegistry::default(),
        }
    }

    pub fn appearance_watch(&self) -> watch::Receiver<()> {
        self.appearance.subscribe()
    }

    pub async fn visibility_guard(&self, account: AccountId) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut registry = lock(&self.registry);
            registry
                .visibility
                .retain(|_, gate| gate.strong_count() > 0);
            match registry.visibility.get(&account).and_then(Weak::upgrade) {
                Some(gate) => gate,
                None => {
                    let gate = Arc::new(tokio::sync::Mutex::new(()));
                    registry.visibility.insert(account, Arc::downgrade(&gate));
                    gate
                }
            }
        };
        gate.lock_owned().await
    }

    pub fn watch_presence(
        &self,
        account: AccountId,
        session: Uuid,
        asked: &[AccountId],
        allowed: &HashSet<AccountId>,
    ) {
        let registry = lock(&self.registry);
        for link in registry
            .by_account
            .get(&account)
            .into_iter()
            .flatten()
            .filter(|link| link.session_id == session)
        {
            let mut interest = lock(&link.interest);
            for id in asked {
                if *id != account {
                    interest.accounts.retain(|held| held != id);
                    interest.changed.remove(id);
                }
            }
            for id in asked.iter().filter(|id| allowed.contains(id)) {
                interest.accounts.retain(|held| held != id);
                interest.accounts.push_back(*id);
            }
            while interest.accounts.len() > PRESENCE_WATCH {
                if let Some(id) = interest.accounts.pop_front() {
                    if id == account {
                        interest.accounts.push_back(id);
                    } else {
                        interest.changed.remove(&id);
                    }
                }
            }
        }
    }

    fn presence_changed(&self, account: AccountId, public: bool) {
        let registry = lock(&self.registry);
        for link in registry
            .by_account
            .values()
            .flatten()
            .filter(|link| public || link.account_id == account)
        {
            let mut interest = lock(&link.interest);
            if interest.accounts.contains(&account) {
                interest.changed.insert(account);
                link.presence.send_replace(());
            }
        }
    }

    /// The status text of an account changed. Everyone who watches the account reads it
    /// again, whether the account is connected or not: the text is shown in both cases
    /// (ADR 0401).
    pub fn status_text_changed_for(&self, account: AccountId) {
        self.presence_changed(account, true);
    }

    pub fn set_visible(&self, account: AccountId, visible: bool) {
        let registry = lock(&self.registry);
        let mut changed = false;
        for link in registry.by_account.get(&account).into_iter().flatten() {
            changed |= link.visible.swap(visible, Ordering::SeqCst) != visible;
        }
        drop(registry);
        if changed {
            self.presence_changed(account, true);
        }
    }

    pub fn presence_changed_for(&self, account: AccountId) {
        let public = lock(&self.registry)
            .by_account
            .get(&account)
            .into_iter()
            .flatten()
            .any(|link| link.visible.load(Ordering::SeqCst));
        self.presence_changed(account, public);
    }

    pub fn idle_differs(&self, account: AccountId, session: Uuid, idle: bool) -> bool {
        lock(&self.registry)
            .by_account
            .get(&account)
            .into_iter()
            .flatten()
            .any(|link| link.session_id == session && link.idle.load(Ordering::SeqCst) != idle)
    }

    pub fn set_idle(&self, account: AccountId, session: Uuid, idle: bool) {
        let registry = lock(&self.registry);
        let mut changed = false;
        for link in registry.by_account.get(&account).into_iter().flatten() {
            if link.session_id == session {
                let was = link.idle.swap(idle, Ordering::SeqCst);
                changed |= was != idle && link.visible.load(Ordering::SeqCst);
            }
        }
        drop(registry);
        if changed {
            self.presence_changed(account, true);
        }
    }

    pub fn presence_links(&self, accounts: &[AccountId]) -> Vec<PresenceLink> {
        let registry = lock(&self.registry);
        accounts
            .iter()
            .flat_map(|account| registry.by_account.get(account).into_iter().flatten())
            .filter(|link| !link.is_replaced() && !link.is_stopping())
            .map(|link| PresenceLink {
                account_id: link.account_id,
                session_id: link.session_id,
                idle: link.idle.load(Ordering::SeqCst),
            })
            .collect()
    }

    pub fn typing(&self) -> &super::typing::Activity {
        &self.typing
    }
    pub fn typing_changed(
        &self,
        source: super::typing::Source,
        place: junto_protocol::typing::TypingPlace,
        name: String,
        active: bool,
        lifetime_ms: u32,
    ) {
        let registry = lock(&self.registry);
        if registry
            .by_account
            .get(&source.account)
            .into_iter()
            .flatten()
            .any(|link| {
                link.id == source.connection
                    && link.device_id == source.device
                    && link.session_id == source.session
                    && !link.is_replaced()
                    && !link.is_stopping()
                    && (!active || link.level.load(Ordering::SeqCst) != NOT_SUBSCRIBED)
            })
        {
            self.typing.update(
                source,
                place,
                name,
                active,
                lifetime_ms,
                std::time::Instant::now(),
            );
        }
    }
    pub fn calls(&self) -> &CallRegistry {
        &self.calls
    }

    /// The limits of the event stream. A connection reads its heartbeat and its idle time
    /// when it opens, and the other time limits whenever it uses them.
    pub fn limits(&self) -> Arc<StreamLimits> {
        lock(&self.limits).clone()
    }

    /// Replaces the limits of the event stream while the server runs. Only tests do this:
    /// a test shortens a time limit for the step that it examines, after its preparation
    /// ran under the normal limits (ADR 0904).
    pub fn set_limits(&self, limits: StreamLimits) {
        *lock(&self.limits) = Arc::new(limits);
    }

    /// Admits a connection of a device. A device at its ceiling loses its oldest connection;
    /// an account at its ceiling is refused. A connection that was told to close counts for
    /// its account until its task has ended.
    pub fn open(
        self: &Arc<Self>,
        account_id: AccountId,
        device_id: DeviceId,
        session_id: Uuid,
        started_at: OffsetDateTime,
    ) -> Result<Registration, ApiError> {
        self.open_with_presence(account_id, device_id, session_id, started_at, true)
    }

    pub fn open_with_presence(
        self: &Arc<Self>,
        account_id: AccountId,
        device_id: DeviceId,
        session_id: Uuid,
        started_at: OffsetDateTime,
        visible: bool,
    ) -> Result<Registration, ApiError> {
        let limits = self.limits();
        let mut registry = lock(&self.registry);
        if registry.stopping {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "the server is stopping",
            ));
        }
        let connections = registry.by_account.entry(account_id).or_default();
        if connections.len() >= limits.connections_per_account.max(1) {
            return Err(ApiError::new(
                ErrorCode::TooManyConnections,
                "the account has too many connections to the event stream",
            ));
        }
        let in_use = |link: &&Arc<Link>| link.device_id == device_id && !link.is_replaced();
        if connections.iter().filter(in_use).count() >= limits.connections_per_device.max(1)
            && let Some(oldest) = connections.iter().find(in_use)
        {
            oldest.replaced.store(true, Ordering::SeqCst);
            oldest.attention.notify_one();
        }
        registry.next_id += 1;
        let link = Arc::new(Link {
            id: registry.next_id,
            account_id,
            device_id,
            session_id,
            started_at,
            level: AtomicU8::new(NOT_SUBSCRIBED),
            idle: AtomicBool::new(false),
            visible: AtomicBool::new(visible),
            news: Notify::new(),
            presence: watch::Sender::new(()),
            interest: Mutex::new(PresenceInterest {
                accounts: VecDeque::from([account_id]),
                ..Default::default()
            }),
            attention: Notify::new(),
            replaced: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            task: Mutex::new(None),
        });
        registry
            .by_account
            .entry(account_id)
            .or_default()
            .push(link.clone());
        drop(registry);
        self.presence_changed(account_id, visible);
        Ok(Registration {
            streams: self.clone(),
            link,
        })
    }

    pub fn live_since(
        &self,
        account_id: AccountId,
        device_id: DeviceId,
        session_id: Uuid,
    ) -> Option<OffsetDateTime> {
        lock(&self.registry)
            .by_account
            .get(&account_id)?
            .iter()
            .filter(|link| {
                link.device_id == device_id
                    && link.session_id == session_id
                    && link.level.load(Ordering::SeqCst) != NOT_SUBSCRIBED
                    && !link.is_replaced()
                    && !link.is_stopping()
            })
            .max_by_key(|link| link.id)
            .map(|link| link.started_at)
    }

    fn close(&self, link: &Link) {
        let mut registry = lock(&self.registry);
        if let Some(connections) = registry.by_account.get_mut(&link.account_id) {
            connections.retain(|other| other.id != link.id);
            if connections.is_empty() {
                registry.by_account.remove(&link.account_id);
            }
        }
        self.typing.close(link.id);
        drop(registry);
        self.presence_changed(link.account_id, link.visible.load(Ordering::SeqCst));
    }

    /// Replaces the list of the accounts in calls with `members`, as
    /// [`CallRegistry::replace_since`] does, and wakes the connections of the accounts that
    /// the list did not hold with the same call before. The list decides which events wake
    /// a background connection, so such a connection can have slept through events of its
    /// call; it reads them now.
    pub fn replace_calls(&self, generation: u64, members: HashMap<AccountId, CallKey>) -> bool {
        let Some(entered) = self.calls.replace(generation, members) else {
            return false;
        };
        let registry = lock(&self.registry);
        for account_id in entered {
            for link in registry.by_account.get(&account_id).into_iter().flatten() {
                link.news.notify_one();
            }
        }
        true
    }

    /// Wakes the connections that the new events can concern and makes the connections of
    /// the accounts in `revalidate` check their session.
    pub fn wake(&self, arrivals: &Arrivals) {
        if arrivals.appearance {
            self.appearance.send_replace(());
        }
        let registry = lock(&self.registry);
        for account_id in &arrivals.revalidate {
            for link in registry.by_account.get(account_id).into_iter().flatten() {
                link.attention.notify_one();
            }
        }
        for (account_id, connections) in &registry.by_account {
            let addressed = arrivals.accounts.contains(account_id);
            let full_addressed = arrivals.full_accounts.contains(account_id);
            if !(addressed || full_addressed || arrivals.other || arrivals.general) {
                continue;
            }
            let in_call = self.calls.key_of(*account_id).is_some();
            for link in connections {
                let wanted = match link.level.load(Ordering::SeqCst) {
                    FULL => true,
                    BACKGROUND => addressed || arrivals.other || (arrivals.general && in_call),
                    _ => false,
                };
                if wanted {
                    link.news.notify_one();
                }
            }
        }
    }

    /// Makes every connection close and refuses new ones.
    pub fn shut_down(&self) {
        let mut registry = lock(&self.registry);
        registry.stopping = true;
        for link in registry.by_account.values().flatten() {
            link.stopping.store(true, Ordering::SeqCst);
            link.attention.notify_one();
        }
    }

    /// Closes every connection and waits until the task of each has ended, its close
    /// handshake included. The tasks that have not ended after `limit` are aborted.
    pub async fn stop(&self, limit: Duration) {
        self.shut_down();
        if tokio::time::timeout(limit, self.released()).await.is_ok() {
            return;
        }
        let aborted = self.abort();
        tracing::warn!(
            aborted,
            "connections of the event stream did not close in time"
        );
        let _ = tokio::time::timeout(AFTER_ABORT, self.released()).await;
    }

    async fn released(&self) {
        while self.connections() > 0 {
            tokio::time::sleep(RELEASE_CHECK).await;
        }
    }

    fn abort(&self) -> usize {
        let registry = lock(&self.registry);
        let mut aborted = 0;
        for link in registry.by_account.values().flatten() {
            if let Some(task) = lock(&link.task).as_ref() {
                task.abort();
                aborted += 1;
            }
        }
        aborted
    }

    /// The connections whose tasks have not ended, the ones that are closing included.
    pub fn connections(&self) -> usize {
        lock(&self.registry).by_account.values().map(Vec::len).sum()
    }

    /// Accounts with a connection in this process, for indexed notice wake-ups.
    pub fn connected_accounts(&self) -> Vec<AccountId> {
        lock(&self.registry).by_account.keys().copied().collect()
    }

    pub fn connections_of(&self, account_id: AccountId) -> usize {
        lock(&self.registry)
            .by_account
            .get(&account_id)
            .map_or(0, Vec::len)
    }

    /// The places of the reads of one kind. A read holds its place until its work in the
    /// database has ended, also when the connection no longer waits for it (ADR 0011).
    pub fn places(&self, lane: Lane) -> Arc<Semaphore> {
        match lane {
            Lane::Events => self.event_reads.clone(),
            Lane::Session => self.session_reads.clone(),
        }
    }

    /// Stops the delivery of events on every connection until [`Streams::release`]. Only
    /// tests hold deliveries (ADR 0904).
    pub fn hold(&self) {
        self.held.send_replace(true);
    }

    pub fn release(&self) {
        self.held.send_replace(false);
    }

    pub fn held(&self) -> watch::Receiver<bool> {
        self.held.subscribe()
    }

    /// Gives the next read of a batch for this account a deadline that passes when the test
    /// says so, in place of the deadline of the limits. Every other read keeps the deadline
    /// of the limits. Only tests control a read (ADR 0904).
    pub fn control_next_batch(&self, account_id: AccountId) -> ControlledRead {
        let (started, starts) = oneshot::channel();
        let (pass, passed) = oneshot::channel();
        let (given_up, gives_up) = oneshot::channel();
        *lock(&self.controlled) = Some((
            account_id,
            ControlledDeadline {
                started,
                passed,
                given_up,
            },
        ));
        ControlledRead {
            started: starts,
            pass,
            given_up: gives_up,
        }
    }

    pub(super) fn controlled_batch(&self, account_id: AccountId) -> Option<ControlledDeadline> {
        lock(&self.controlled)
            .take_if(|(controlled, _)| *controlled == account_id)
            .map(|(_, deadline)| deadline)
    }
}

/// The place of one connection in the registry. It is held until the task of the connection
/// ends, and dropping it frees the place.
pub struct Registration {
    streams: Arc<Streams>,
    link: Arc<Link>,
}

impl Registration {
    pub fn link(&self) -> &Arc<Link> {
        &self.link
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.streams.close(&self.link);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn presence_interest_and_pending_identities_are_bounded_and_replaced_reads_are_pruned() {
        let streams = Arc::new(Streams::new(&StreamLimits::default()));
        let account = AccountId::generate();
        let session = Uuid::new_v4();
        let held = streams
            .open(
                account,
                DeviceId::generate(),
                session,
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        let ids: Vec<_> = (0..PRESENCE_WATCH + 100)
            .map(|_| AccountId::generate())
            .collect();
        for page in ids.chunks(junto_protocol::presence::PRESENCE_PAGE) {
            streams.watch_presence(account, session, page, &page.iter().copied().collect());
            for id in page {
                streams.presence_changed(*id, true);
            }
        }
        let interest = lock(&held.link.interest);
        assert_eq!(interest.accounts.len(), PRESENCE_WATCH);
        assert!(interest.accounts.contains(&account));
        assert!(interest.changed.len() <= PRESENCE_WATCH);
        assert!(!interest.accounts.contains(&ids[0]));
        drop(interest);
        streams.watch_presence(account, session, &ids, &HashSet::new());
        assert_eq!(
            lock(&held.link.interest).accounts,
            VecDeque::from([account])
        );
        assert!(
            held.link
                .take_presence_changes()
                .iter()
                .all(|id| *id == account)
        );
    }

    use super::*;

    fn streams(per_device: usize, per_account: usize) -> Arc<Streams> {
        Arc::new(Streams::new(&StreamLimits {
            connections_per_device: per_device,
            connections_per_account: per_account,
            ..StreamLimits::default()
        }))
    }

    #[test]
    fn live_reads_use_the_latest_subscribed_connection_of_the_same_session() {
        let streams = streams(2, 4);
        let account = AccountId::generate();
        let device = DeviceId::generate();
        let session = Uuid::new_v4();
        let first_at = OffsetDateTime::UNIX_EPOCH;
        let second_at = first_at + time::Duration::seconds(1);
        let first = streams.open(account, device, session, first_at).unwrap();
        assert_eq!(streams.live_since(account, device, session), None);
        first.link().set_level(Some(Level::Full));
        assert_eq!(streams.live_since(account, device, session), Some(first_at));
        assert_eq!(streams.live_since(account, device, Uuid::new_v4()), None);
        assert_eq!(
            streams.live_since(account, DeviceId::generate(), session),
            None
        );
        let second = streams.open(account, device, session, second_at).unwrap();
        second.link().set_level(Some(Level::Full));
        assert_eq!(
            streams.live_since(account, device, session),
            Some(second_at)
        );
        first.link().replaced.store(true, Ordering::SeqCst);
        second.link().set_level(None);
        assert_eq!(streams.live_since(account, device, session), None);
        second.link().set_level(Some(Level::Background));
        assert_eq!(
            streams.live_since(account, device, session),
            Some(second_at)
        );
        streams.shut_down();
        assert_eq!(streams.live_since(account, device, session), None);
    }

    #[test]
    fn an_account_is_in_at_most_one_call() {
        let calls = CallRegistry::default();
        let account_id = AccountId::generate();
        let first = CallKey::Channel(ChannelId::generate());
        let second = CallKey::Direct(account_id, AccountId::generate());
        assert_eq!(calls.key_of(account_id), None);
        calls.enter(account_id, first);
        calls.enter(account_id, second);
        assert_eq!(calls.key_of(account_id), Some(second));
        calls.leave(account_id);
        assert_eq!(calls.key_of(account_id), None);
        let read_at = calls.generation();
        assert!(calls.replace_since(read_at, HashMap::from([(account_id, first)])));
        assert_eq!(calls.key_of(account_id), Some(first));
        let read_at = calls.generation();
        calls.enter(account_id, second);
        assert!(!calls.replace_since(read_at, HashMap::new()));
        assert_eq!(calls.key_of(account_id), Some(second));
        assert!(calls.replace_since(calls.generation(), HashMap::new()));
        assert_eq!(calls.key_of(account_id), None);
    }

    #[test]
    fn a_replaced_connection_counts_for_its_account_until_it_is_released() {
        let streams = streams(1, 3);
        let account_id = AccountId::generate();
        let device_id = DeviceId::generate();

        let first = streams
            .open(
                account_id,
                device_id,
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        let second = streams
            .open(
                account_id,
                device_id,
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        assert!(first.link().is_replaced());
        assert!(!second.link().is_replaced());
        assert_eq!(streams.connections_of(account_id), 2);

        let third = streams
            .open(
                account_id,
                device_id,
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        assert!(second.link().is_replaced());
        let refused = streams
            .open(
                account_id,
                device_id,
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .err()
            .unwrap();
        assert_eq!(refused.code(), ErrorCode::TooManyConnections);
        assert!(!third.link().is_replaced());

        drop(first);
        assert_eq!(streams.connections_of(account_id), 2);
        let fourth = streams
            .open(
                account_id,
                device_id,
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        assert!(third.link().is_replaced());
        drop((second, third, fourth));
        assert_eq!(streams.connections(), 0);
    }

    #[test]
    fn another_device_is_refused_at_the_ceiling_of_the_account_and_closes_nothing() {
        let streams = streams(2, 2);
        let account_id = AccountId::generate();
        let first = streams
            .open(
                account_id,
                DeviceId::generate(),
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        let second = streams
            .open(
                account_id,
                DeviceId::generate(),
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        assert!(
            streams
                .open(
                    account_id,
                    DeviceId::generate(),
                    Uuid::nil(),
                    OffsetDateTime::UNIX_EPOCH
                )
                .is_err()
        );
        assert!(!first.link().is_replaced() && !second.link().is_replaced());
        let other_account = streams.open(
            AccountId::generate(),
            DeviceId::generate(),
            Uuid::nil(),
            OffsetDateTime::UNIX_EPOCH,
        );
        assert!(other_account.is_ok());
    }

    #[tokio::test]
    async fn a_stop_aborts_the_tasks_that_do_not_end() {
        let streams = streams(2, 2);
        let registration = streams
            .open(
                AccountId::generate(),
                DeviceId::generate(),
                Uuid::nil(),
                OffsetDateTime::UNIX_EPOCH,
            )
            .unwrap();
        let link = registration.link().clone();
        let task = tokio::spawn(async move {
            let _registration = registration;
            std::future::pending::<()>().await;
        });
        link.served_by(task.abort_handle());

        streams.stop(Duration::from_millis(50)).await;
        assert!(link.is_stopping());
        assert_eq!(streams.connections(), 0);
        assert!(task.await.unwrap_err().is_cancelled());
        let after_the_stop = streams.open(
            AccountId::generate(),
            DeviceId::generate(),
            Uuid::nil(),
            OffsetDateTime::UNIX_EPOCH,
        );
        assert!(after_the_stop.is_err());
    }
}
