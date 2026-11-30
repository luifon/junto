//! The share of one Chrome tab through the Junto browser extension (ADR 0737, ADR 0738): the
//! messages of the extension, the native messaging host that Chrome starts, the local link
//! between that host and the running client, and the manifest that names the host to Chrome.

pub mod frames;
mod greeting;
pub mod host;
pub mod install;
pub mod link;
pub mod messages;

/// The name of the native messaging host, which the extension connects to.
pub const HOST_NAME: &str = "junto.browser";

/// The identifiers of the extension that the host serves: the identifier of the development
/// key of the extension's manifest, which an unpacked build has. The identifier of the
/// Chrome Web Store is added at its publication.
pub const EXTENSION_IDS: &[&str] = &["lfjnokfeiegidolffmggbkbdegnmlmgf"];

/// Where the extension is installed from while it is not in the Chrome Web Store.
pub const EXTENSION_PAGE: &str = "https://github.com/luifon/junto-browser";

/// The program of the host next to the program of the client.
pub const HOST_PROGRAM: &str = if cfg!(windows) {
    "junto-browser-host.exe"
} else {
    "junto-browser-host"
};

/// The file beside the host program that makes each host of that program end and not start
/// again: the removal of Windows writes it, because Windows does not delete a running program.
pub const STOP_MARK: &str = "junto-browser-host.stop";

#[cfg(test)]
mod tests;
