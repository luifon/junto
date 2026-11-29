//! The native messaging host (`junto-browser-host`, ADR 0738). Chrome starts it when the
//! extension connects and passes messages on its standard input and output. The host
//! connects to the client of the data directory of the user (`browser-link.json`), proves
//! the token of the link, and relays the frames in both directions unchanged. While no
//! client runs it tries again every second; when the client goes away it tells the
//! extension (`client-ended`) and waits for the next client. It ends when Chrome closes its
//! standard input.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use super::frames::{read_frame, write_frame};
use super::link::{Greeting, GreetingAnswer, read_endpoint};
use super::messages::ToExtension;

/// The time between two attempts to reach a client.
pub const ATTEMPT_INTERVAL: Duration = Duration::from_secs(1);
const CONNECT_WAIT: Duration = Duration::from_secs(2);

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
    #[error("the Junto client refused the host: {0}")]
    Refused(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// Connects to the client of the data directory at `root` and proves the token.
pub fn reach(root: &Path) -> Result<TcpStream, ReachError> {
    let endpoint = read_endpoint(root)
        .map_err(|error| ReachError::Io(io::Error::other(error.to_string())))?
        .ok_or(ReachError::NoClient)?;
    let mut stream = match TcpStream::connect_timeout(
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
    stream.set_read_timeout(Some(CONNECT_WAIT))?;
    let greeting = Greeting::Host {
        token: endpoint.token,
    };
    write_frame(
        &mut stream,
        &serde_json::to_vec(&greeting).map_err(invalid)?,
    )?;
    let answer =
        read_frame(&mut stream)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
    match serde_json::from_slice(&answer).map_err(invalid)? {
        GreetingAnswer::Accepted => {
            stream.set_read_timeout(None)?;
            Ok(stream)
        }
        GreetingAnswer::Refused { reason } => Err(ReachError::Refused(reason)),
    }
}

/// Runs the host on the given standard input and output until the input ends.
pub fn run(
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
    root: PathBuf,
    interval: Duration,
) -> io::Result<()> {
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
        loop {
            match received.recv() {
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
                Ok(Event::ChromeEnded) | Err(_) => {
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
    let until = std::time::Instant::now() + interval;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        match received.recv_timeout(left) {
            Ok(Event::FromChrome(_) | Event::ClientEnded(_)) => {}
            Ok(Event::ChromeEnded) | Err(RecvTimeoutError::Disconnected) => {
                return Waited::ChromeEnded;
            }
            Err(RecvTimeoutError::Timeout) => return Waited::Again,
        }
    }
}
