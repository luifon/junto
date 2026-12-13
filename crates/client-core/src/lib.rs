//! The Junto client without a user interface: where it stores its files, the device keys,
//! the client of the server API, the join and login flows, and the manager that holds
//! several servers at once. A user interface and the command-line tool both build on it.

#![cfg_attr(not(any(windows, target_os = "macos")), forbid(unsafe_code))]

pub mod activity;
pub mod address;
pub mod api;
pub mod app_badge;
pub mod app_identity;
pub mod arrangement;
pub mod book;
pub mod browser;
pub mod clock;
pub mod console;
pub mod drafts;
pub mod emoji_history;
pub mod events;
pub mod flow;
pub mod global_keys;
pub mod instance;
pub mod keybinds;
pub mod keys;
pub mod link;
pub mod links;
pub mod live;
pub mod manager;
#[cfg(target_os = "macos")]
pub mod menu_bar;
pub mod model;
pub mod notification_access;
#[cfg(windows)]
pub mod notification_area;
pub mod paths;
pub mod profile;
pub mod release_configuration;
pub mod releases;
pub mod runtime;
pub mod saved_exports;
pub mod secret;
pub mod settings;
pub mod sound_cache;
pub mod soundboard;
pub mod soundboard_settings;
pub mod startup;
pub mod storage;
pub mod stream;
#[cfg(windows)]
pub mod taskbar;
pub mod transfers;
pub mod updates;
pub mod version;
pub mod voice;

pub use book::{EntryKey, Owner};
pub use junto_protocol as protocol;
pub use manager::{Client, ClientOptions, OpenError, Reach, ServerHandle};

pub mod window_placement;
pub mod call_window {
    pub use crate::window_placement::{
        WindowPlacement as CallWindowSettings, WindowStore as CallWindowStore,
    };
}
pub mod emoji_fonts;

#[cfg(any(windows, test))]
pub mod url_scheme;
