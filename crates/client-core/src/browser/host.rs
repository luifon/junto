//! The native messaging host (`junto-browser-host`, ADR 0738). Chrome starts it when the
//! extension connects and passes messages on its standard input and output. The host
//! connects to the client of the data directory of the user (`browser-link.json`), takes the
//! client's proof of the token of the link, gives its own (`greeting`), and relays the frames
//! in both directions unchanged. While no client runs it tries again every second; when the
//! client goes away it tells the extension (`client-ended`) and waits for the next client. It
//! ends when Chrome closes its standard input, and when the removal of the installation has
//! written its mark (`STOP_MARK`).

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::frames::{read_frame, write_frame};
use super::greeting::{FromClient, FromHost, Side, decoded, encoded, new_nonce, prove, proves};
use super::link::{Endpoint, read_endpoint};
use super::messages::ToExtension;

/// The time between two attempts to reach a client.
pub const ATTEMPT_INTERVAL: Duration = Duration::from_secs(1);
const CONNECT_WAIT: Duration = Duration::from_secs(2);
/// The time of the whole greeting: a listener that does not prove the token holds the host no
/// longer.
const GREETING_WAIT: Duration = Duration::from_secs(2);

enum Event {
    FromChrome(Vec<u8>),
    ChromeEnded,
    ClientEnded(u64),
}

/// Why the host could not take a client now.
#[derive(Debug, thiserror::Error)]
pub enum ReachError {
    #[error("no Junto client runs for this data directory")]
    NoClient,
    #[error("the program on the port of the link did not prove the token of the client")]
    NotTheClient,
    #[error("the Junto client refused the host: {0}")]
    Refused(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// Reads from the stream until the greeting must have ended.
struct Greeted<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Greeted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buffer)
    }
}

impl Greeted<'_> {
    fn receive(&mut self) -> io::Result<FromClient> {
        let frame =
            read_frame(self)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        serde_json::from_slice(&frame).map_err(invalid)
    }

    fn send(&mut self, message: &FromHost) -> io::Result<()> {
        write_frame(
            &mut self.stream,
            &serde_json::to_vec(message).map_err(invalid)?,
        )
    }
}

/// Connects to the client of the data directory at `root`. The client proves the token of the
/// link, then the host does.
pub fn reach(root: &Path) -> Result<TcpStream, ReachError> {
    let endpoint = read_endpoint(root)
        .map_err(|error| ReachError::Io(io::Error::other(error.to_string())))?
        .ok_or(ReachError::NoClient)?;
    let stream = match TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port)),
        CONNECT_WAIT,
    ) {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            return Err(ReachError::NoClient);
        }
        Err(error) => return Err(error.into()),
    };
    stream.set_nodelay(true)?;
    greet(&stream, &endpoint)?;
    stream.set_read_timeout(None)?;
    Ok(stream)
}

fn greet(stream: &TcpStream, endpoint: &Endpoint) -> Result<(), ReachError> {
    let mut link = Greeted {
        stream,
        until: Instant::now() + GREETING_WAIT,
    };
    let host = new_nonce()?;
    link.send(&FromHost::Host {
        nonce: encoded(&host),
    })?;
    let FromClient::Client { nonce, proof } = link.receive()? else {
        return Err(ReachError::NotTheClient);
    };
    let (client, proof) = (decoded(&nonce)?, decoded(&proof)?);
    if !proves(&endpoint.token, Side::Client, &host, &client, &proof) {
        return Err(ReachError::NotTheClient);
    }
    let proof = prove(&endpoint.token, Side::Host, &host, &client)?;
    link.send(&FromHost::Proof {
        proof: encoded(&proof),
    })?;
    match link.receive()? {
        FromClient::Accepted => Ok(()),
        FromClient::Refused { reason } => Err(ReachError::Refused(reason)),
        FromClient::Client { .. } => Err(ReachError::NotTheClient),
    }
}

/// Runs the host on the given standard input and output until the input ends, or until the
/// file `stop` exists, which it looks for at each `interval`.
pub fn run(
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
    root: PathBuf,
    interval: Duration,
    stop: Option<PathBuf>,
) -> io::Result<()> {
    let stopped = || stop.as_deref().is_some_and(Path::exists);
    let output = Arc::new(Mutex::new(output));
    let (events, received) = mpsc::channel();
    let from_chrome = events.clone();
    thread::Builder::new()
        .name("chrome-input".into())
        .spawn(move || {
            let mut input = input;
            loop {
                match read_frame(&mut input) {
                    Ok(Some(frame)) => {
                        if from_chrome.send(Event::FromChrome(frame)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        eprintln!("junto-browser-host: the input of Chrome was not read: {error}");
                        break;
                    }
                }
            }
            let _ = from_chrome.send(Event::ChromeEnded);
        })?;
    let mut generation = 0u64;
    let mut last_problem: Option<String> = None;
    loop {
        if stopped() {
            return Ok(());
        }
        let mut client = match reach(&root) {
            Ok(client) => {
                last_problem = None;
                client
            }
            Err(problem) => {
                let told = problem.to_string();
                if last_problem.as_deref() != Some(told.as_str()) {
                    eprintln!("junto-browser-host: {told}");
                    last_problem = Some(told);
                }
                match wait_without_client(&received, interval) {
                    Waited::Again => continue,
                    Waited::ChromeEnded => return Ok(()),
                }
            }
        };
        generation += 1;
        let reader = client.try_clone()?;
        let to_chrome = output.clone();
        let ended = events.clone();
        let this = generation;
        thread::Builder::new()
            .name("client-input".into())
            .spawn(move || {
                let mut reader = reader;
                while let Ok(Some(frame)) = read_frame(&mut reader) {
                    let mut output = to_chrome.lock().unwrap_or_else(PoisonError::into_inner);
                    if write_frame(&mut *output, &frame).is_err() {
                        break;
                    }
                }
                let _ = ended.send(Event::ClientEnded(this));
            })?;
        let mut look = Instant::now() + interval;
        loop {
            match received.recv_timeout(look.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Timeout) => {
                    if stopped() {
                        let _ = client.shutdown(std::net::Shutdown::Both);
                        return Ok(());
                    }
                    look = Instant::now() + interval;
                }
                Ok(Event::FromChrome(frame)) => {
                    if write_frame(&mut client, &frame).is_err() {
                        let _ = client.shutdown(std::net::Shutdown::Both);
                    }
                }
                Ok(Event::ClientEnded(ended)) if ended == generation => {
                    let message = serde_json::to_vec(&ToExtension::ClientEnded).map_err(invalid)?;
                    let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
                    write_frame(&mut *output, &message)?;
                    break;
                }
                Ok(Event::ClientEnded(_)) => {}
                Ok(Event::ChromeEnded) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = client.shutdown(std::net::Shutdown::Both);
                    return Ok(());
                }
            }
        }
    }
}

enum Waited {
    Again,
    ChromeEnded,
}

/// Waits for the next attempt. A message of the extension while no client runs has nobody
/// to answer it and is dropped.
fn wait_without_client(received: &mpsc::Receiver<Event>, interval: Duration) -> Waited {
    let until = Instant::now() + interval;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match received.recv_timeout(left) {
            Ok(Event::FromChrome(_) | Event::ClientEnded(_)) => {}
            Ok(Event::ChromeEnded) | Err(RecvTimeoutError::Disconnected) => {
                return Waited::ChromeEnded;
            }
            Err(RecvTimeoutError::Timeout) => return Waited::Again,
        }
    }
}
