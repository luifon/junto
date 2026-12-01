//! The messages between the client and the extension, protocol version 2 of the extension
//! (`docs/protocol.md` of the extension repository). The host passes them unchanged.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 2;

/// The largest picture that a share asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureLimit {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ToExtension {
    Hello {
        version: u32,
    },
    /// Asks the person to choose a tab in the picker of Chrome.
    Choose {
        request: u64,
        #[serde(rename = "frameRate")]
        frame_rate: u32,
        limit: Option<PictureLimit>,
    },
    /// The client no longer wants the tab of a `Choose` whose picker is open.
    Cancel {
        request: u64,
    },
    Answer {
        share: String,
        sdp: String,
    },
    Candidate {
        share: String,
        candidate: String,
        mid: Option<String>,
    },
    Stop {
        share: String,
    },
    /// Sent by the host: the client went away.
    ClientEnded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndReason {
    Stopped,
    /// The tab closed, or the person pressed "Stop sharing" in Chrome.
    SourceEnded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    /// The person closed the picker.
    Cancelled,
    /// The person chose a window in the picker.
    NotATab,
    /// A picker is open already.
    Busy,
    CaptureFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FromExtension {
    Hello {
        version: u32,
    },
    Offer {
        request: u64,
        share: String,
        sdp: String,
        /// The tab's sound is sent.
        sound: bool,
    },
    Candidate {
        share: String,
        candidate: String,
        mid: Option<String>,
    },
    Ended {
        share: String,
        reason: EndReason,
    },
    Refused {
        request: u64,
        reason: Refusal,
        detail: Option<String>,
    },
}
