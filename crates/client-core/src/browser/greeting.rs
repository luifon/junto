//! The greeting of the link between the host and the client (ADR 0738). Each side proves
//! that it knows the token of the link file without sending it: a keyed code (HMAC-SHA256)
//! over a label of its side and the nonces of both. The client proves it first, so a program
//! that took the port of a client that crashed learns nothing, and the host passes no message
//! to it.

use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub(crate) type Nonce = [u8; 32];
pub(crate) type Proof = [u8; 32];

/// A message of a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum FromHost {
    Host { nonce: String },
    Proof { proof: String },
}

/// A message of the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum FromClient {
    Client { nonce: String, proof: String },
    Accepted,
    Refused { reason: String },
}

/// The side that makes a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Host,
    Client,
}

impl Side {
    fn label(self) -> &'static [u8] {
        match self {
            Self::Host => b"junto browser link 1 host",
            Self::Client => b"junto browser link 1 client",
        }
    }
}

pub(crate) fn new_nonce() -> io::Result<Nonce> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| io::Error::other("no random bytes"))?;
    Ok(nonce)
}

pub(crate) fn encoded(bytes: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn decoded(text: &str) -> io::Result<[u8; 32]> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "a value that is not 32 bytes"))
}

fn code(token: &str, side: Side, host: &Nonce, client: &Nonce) -> Option<Hmac<Sha256>> {
    let mut code = Hmac::<Sha256>::new_from_slice(token.as_bytes()).ok()?;
    code.update(side.label());
    code.update(host);
    code.update(client);
    Some(code)
}

pub(crate) fn prove(token: &str, side: Side, host: &Nonce, client: &Nonce) -> io::Result<Proof> {
    let code = code(token, side, host, client)
        .ok_or_else(|| io::Error::other("the token of the link gives no key"))?;
    Ok(code.finalize().into_bytes().into())
}

/// Whether `proof` is the proof of `side`, in a time that does not depend on where it differs.
pub(crate) fn proves(token: &str, side: Side, host: &Nonce, client: &Nonce, proof: &Proof) -> bool {
    code(token, side, host, client).is_some_and(|code| code.verify_slice(proof).is_ok())
}
