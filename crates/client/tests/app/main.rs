//! The application window against the real server of this repository (ADR 0902): the first
//! start, joining, several servers, the lists that follow the event stream, and the states
//! of a server that a person must see.
//!
//! A test opens the real window code on gpui's test platform, with a client on a data
//! directory of its own, and acts as a person does: it puts text into a field and clicks
//! what is drawn. A second client, without a window, is the administrator of the server.
//!
//! ```sh
//! tools/with-test-postgres.sh tools/serial.sh cargo test -p junto-client --test app
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used)]
// A test waits for its files by design; the refusals of the file system in `clippy.toml`
// are for the code of the application (ADR 0730).
#![allow(clippy::disallowed_methods)]

#[allow(dead_code)]
#[path = "../../../client-core/tests/e2e/limit.rs"]
mod limit;
#[allow(dead_code)]
#[path = "../../../client-core/tests/e2e/recording_server.rs"]
mod recording_server;
#[allow(dead_code)]
#[path = "../../../client-core/tests/e2e/support.rs"]
mod support;

mod accessibility;
mod account;
mod admin;
mod admin_pages;
mod admin_soundboard;
mod attachment_menus;
mod badges;
mod book;
mod browser_share;
mod call_column;
mod call_notices;
mod call_settings;
mod calls;
mod category_collapse;
mod channel_calls;
mod channel_creation;
mod channel_files;
mod channel_history;
mod channel_references;
mod channel_topics;
mod channel_use;
mod composer_preview;
mod composing;
mod contacts;
mod context_menus;
mod copying;
mod data_directory;
mod departures;
mod device_checks;
mod direct_collapse;
mod drafts;
mod emoji_completion;
mod event_alerts;
mod files;
mod files_recordings;
mod flows;
mod formatting_marks;
mod forwarding;
mod glossary;
mod gpui_panics;
mod gpui_scheduler;
mod group_conversations;
mod hidden_conversations;
mod keybinds;
mod message_actions;
mod message_copy_actions;
mod message_links;
mod play_role;
mod review_headers;
mod review_identity;
mod rule_changes;
mod share_dialog;
mod share_sound;
mod target_links;
mod typing;
mod voice_status;
// The rate of growth of the long use of `tests/endurance/`, tested here because that
// target runs without the test runner.
mod favourites;
#[path = "../rehearsal/growth.rs"]
mod growth;
mod growth_tests;
mod harness;
mod header;
mod hidden;
mod invite_menu;
mod layout;
mod layout_forms;
mod linking;
mod links;
mod live;
mod logo;
mod logout;
mod member_search;
mod messages;
mod notice_settings;
mod notices;
mod own_controls;
mod panel_widths;
mod panics;
mod people;
mod permissions;
mod pictures;
mod presence;
mod presses;
mod profile_cards;
mod reaction_people;
mod reconnect;
mod recording_host;
mod recordings;
mod recovery;
mod release_notes;
mod reply_quotes;
mod review_corrections;
mod system_lines;
// The steps of a recording need the recorder of a deployment: only the native rehearsal
// (`tests/rehearsal/`) runs them.
#[allow(dead_code)]
mod rehearsal;
mod remaining;
mod roles;
mod rules_pages;
mod scroll;
mod search;
mod servers;
mod settings;
mod soundboard_call;
mod soundboard_settings;
mod states;
mod system_permissions;
mod thread_actions;
mod threads;
mod transcripts;
mod tray;
mod unread;
mod window_frame;
mod window_placement;
mod workspace_invites;

mod updates;

mod menus;
mod own_press;

mod zoom;

mod clock_format;
mod switcher;

mod group_identity_join;
mod group_message_join;
mod group_search_join;
