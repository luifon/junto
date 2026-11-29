//! The local link between the running client and the native messaging host (ADR 0738). The
//! client listens on a port of the loopback interface and writes the port with a random
//! token to `browser-link.json` in its data directory, a file that only the user can read
//! (ADR 0711). A host proves the token in its first message; the client takes one host at a
//! time and refuses a further one with a stated reason.

use std::io;
use std::net::{Ipv4Addr, TcpListener as StdListener};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::AbortHandle;

use super::frames::{read_frame_async, write_frame_async};
use super::messages::{FromExtension, PROTOCOL_VERSION, ToExtension};
use crate::paths::DataDir;
use crate::storage::{Dir, StorageError};

pub const LINK_FILE: &str = "browser-link.json";
/// The reason that a further host is refused with.
pub const ANOTHER_HOST: &str = "another browser host is connected to this Junto";
const GREETING_WAIT: Duration = Duration::from_secs(2);
const MAX_LINK_FILE: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Endpoint {
    pub port: u16,
    pub token: String,
}

/// The first message of a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum Greeting {
    Host { token: String },
}

/// The answer of the client to the first message of a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum GreetingAnswer {
    Accepted,
    Refused { reason: String },
}

/// What the client knows of the extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// No host is connected: Chrome does not run, or the extension or the host is missing.
    NoHost,
    /// A host is connected, and the extension has not answered yet.
    Waiting,
    Ready,
    /// The extension speaks another protocol version.
    OtherVersion(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    Message(FromExtension),
    /// The host went away.
    Lost,
}

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("the link of the browser could not be opened: {0}")]
    Io(#[from] io::Error),
    #[error("the browser extension is not connected")]
    NotConnected,
}

struct Shared {
    state: watch::Sender<LinkState>,
    events: broadcast::Sender<LinkEvent>,
    outgoing: Mutex<Option<mpsc::UnboundedSender<ToExtension>>>,
    tasks: Mutex<Vec<AbortHandle>>,
}

struct Inner {
    shared: Arc<Shared>,
    requests: AtomicU64,
    directory: DataDir,
    written: Vec<u8>,
}

/// The link of the client. Clones share one link; the file and the port close with the last.
#[derive(Clone)]
pub struct BrowserLink {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for BrowserLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrowserLink")
            .field("state", &*self.inner.shared.state.borrow())
            .finish_non_exhaustive()
    }
}

/// True when both tokens are equal, in a time that does not depend on where they differ.
pub(crate) fn same_token(given: &str, held: &str) -> bool {
    let (given, held) = (given.as_bytes(), held.as_bytes());
    if given.len() != held.len() {
        return false;
    }
    given
        .iter()
        .zip(held)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("no random bytes"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Reads the endpoint of the client of the data directory at `root`. `None` when the
/// directory or the file does not exist. Nothing is created or removed.
pub(crate) fn read_endpoint(root: &Path) -> Result<Option<Endpoint>, LinkError> {
    if !root.is_dir() {
        return Ok(None);
    }
    let directory = Dir::open(root)?;
    let mut buffer = [0u8; MAX_LINK_FILE];
    let Some(count) = directory.read_private(LINK_FILE, &mut buffer)? else {
        return Ok(None);
    };
    serde_json::from_slice(&buffer[..count])
        .map(Some)
        .map_err(|error| LinkError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))
}

impl BrowserLink {
    /// Opens the port and writes the link file. The tasks of the link run on `runtime`.
    pub fn start(directory: &DataDir, runtime: &tokio::runtime::Handle) -> Result<Self, LinkError> {
        let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let endpoint = Endpoint {
            port: listener.local_addr()?.port(),
            token: new_token()?,
        };
        let written = serde_json::to_vec(&endpoint).map_err(io::Error::other)?;
        {
            let _writing = directory.lock()?;
            directory.files().write(LINK_FILE, &written)?;
        }
        let shared = Arc::new(Shared {
            state: watch::Sender::new(LinkState::NoHost),
            events: broadcast::Sender::new(256),
            outgoing: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
        });
        let listener = {
            let _entered = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let accepting = runtime.spawn(accept(
            listener,
            endpoint.token,
            shared.clone(),
            runtime.clone(),
        ));
        shared
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(accepting.abort_handle());
        Ok(Self {
            inner: Arc::new(Inner {
                shared,
                requests: AtomicU64::new(0),
                directory: directory.clone(),
                written,
            }),
        })
    }

    pub fn state(&self) -> watch::Receiver<LinkState> {
        self.inner.shared.state.subscribe()
    }

    pub fn current(&self) -> LinkState {
        *self.inner.shared.state.borrow()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LinkEvent> {
        self.inner.shared.events.subscribe()
    }

    /// A number for a request that no other request of this link has.
    pub fn next_request(&self) -> u64 {
        self.inner.requests.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn send(&self, message: ToExtension) -> Result<(), LinkError> {
        let outgoing = self
            .inner
            .shared
            .outgoing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        outgoing
            .as_ref()
            .ok_or(LinkError::NotConnected)?
            .send(message)
            .map_err(|_| LinkError::NotConnected)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for task in self
            .shared
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            task.abort();
        }
        // A later start of another client of this directory may have written its own file.
        let Ok(_writing) = self.directory.lock() else {
            return;
        };
        let mut buffer = [0u8; MAX_LINK_FILE];
        if let Ok(Some(count)) = self.directory.files().read_private(LINK_FILE, &mut buffer)
            && buffer[..count] == self.written[..]
        {
            let _ = self.directory.files().remove(LINK_FILE);
        }
    }
}

async fn accept(
    listener: TcpListener,
    token: String,
    shared: Arc<Shared>,
    runtime: tokio::runtime::Handle,
) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "a connection of the browser host was not accepted");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (token, held) = (token.clone(), shared.clone());
        let serving = runtime.spawn(async move {
            if let Err(error) = serve(stream, &token, &held).await {
                tracing::info!(%error, "the connection of the browser host ended");
            }
        });
        let mut tasks = shared.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.retain(|task| !task.is_finished());
        tasks.push(serving.abort_handle());
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

async fn write_message<T: Serialize>(
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    message: &T,
) -> io::Result<()> {
    write_frame_async(writer, &serde_json::to_vec(message).map_err(invalid)?).await
}

async fn serve(stream: TcpStream, token: &str, shared: &Shared) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (mut reader, mut writer) = stream.into_split();
    let first = tokio::time::timeout(GREETING_WAIT, read_frame_async(&mut reader))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the host did not greet"))??
        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
    let Greeting::Host { token: given } = serde_json::from_slice(&first).map_err(invalid)?;
    if !same_token(&given, token) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the host did not give the token of the link",
        ));
    }
    let (sender, mut outgoing) = mpsc::unbounded_channel();
    let taken = {
        let mut held = shared
            .outgoing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let busy = held.as_ref().is_some_and(|other| !other.is_closed());
        if !busy {
            *held = Some(sender.clone());
        }
        !busy
    };
    if !taken {
        let refused = GreetingAnswer::Refused {
            reason: ANOTHER_HOST.to_owned(),
        };
        write_message(&mut writer, &refused).await?;
        return Ok(());
    }
    let result = relay(&mut reader, &mut writer, &mut outgoing, &sender, shared).await;
    {
        let mut held = shared
            .outgoing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if held.as_ref().is_some_and(|kept| kept.same_channel(&sender)) {
            *held = None;
        }
    }
    shared.state.send_replace(LinkState::NoHost);
    let _ = shared.events.send(LinkEvent::Lost);
    result
}

async fn relay(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    outgoing: &mut mpsc::UnboundedReceiver<ToExtension>,
    sender: &mpsc::UnboundedSender<ToExtension>,
    shared: &Shared,
) -> io::Result<()> {
    write_message(writer, &GreetingAnswer::Accepted).await?;
    shared.state.send_replace(LinkState::Waiting);
    let _ = sender.send(ToExtension::Hello {
        version: PROTOCOL_VERSION,
    });
    let writing = async {
        while let Some(message) = outgoing.recv().await {
            write_message(writer, &message).await?;
        }
        Ok::<(), io::Error>(())
    };
    let reading = async {
        while let Some(frame) = read_frame_async(reader).await? {
            let message = match serde_json::from_slice::<FromExtension>(&frame) {
                Ok(message) => message,
                Err(error) => {
                    tracing::warn!(%error, "a message of the browser extension was not read");
                    continue;
                }
            };
            if let FromExtension::Hello { version } = message {
                shared.state.send_replace(if version == PROTOCOL_VERSION {
                    LinkState::Ready
                } else {
                    LinkState::OtherVersion(version)
                });
            }
            let _ = shared.events.send(LinkEvent::Message(message));
        }
        Ok::<(), io::Error>(())
    };
    tokio::select! {
        written = writing => written,
        read = reading => read,
    }
}
