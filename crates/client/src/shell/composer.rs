//! The composer of a message (ADR 0740): a text area with the marks of
//! [`crate::compose`], the toolbar of the design, mentions as tokens with a picker, the
//! emoji picker, the files of the next message, and the states of a reply and of an edit.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
mod formatting;

use gpui_base::input::{
    self, InlineToken, InputContent, InputEditorStyle, InputEvent, InputState, Textarea,
    TextareaState,
};
use junto_client_core::model::PlaceId;
use junto_client_core::protocol::WorkspacePermission;
use junto_client_core::protocol::ids::{MessageId, ServerId};
use junto_client_core::protocol::message::{Document, Message};
use junto_client_core::protocol::structure::ChannelKind;
use junto_client_core::transfers::{UploadSource, UploadStage};

use super::{EmojiTarget, Layer, Pane, Pen, Shell};
use crate::assets::Icon;
use crate::compose::{self, Mention, MentionTarget};
use crate::emoji::{Drawing, Drawings};
use crate::state::feed::{Feed, FeedRow, plain_text};
use crate::state::view::{DirectRow, DraftFile, Members, ShellView, WorkspaceView, Writing};
use crate::text;
use crate::theme::{theme, u};
use crate::ui::{
    Button, ButtonKind, ContextMenuExt, Dialog, Field, FieldKind, ScrollArea, Segmented, StyleExt,
    float_shadow, focus_ring_inside, icon, ledge, tooltip,
};

/// The rows of the text area: it grows with the text up to this number.
const MOST_ROWS: usize = 10;
/// The members and roles that the mention picker lists at one time.
const MOST_CANDIDATES: usize = 8;
/// The candidates that the mention picker shows without a scroll.
const MOST_SHOWN_CANDIDATES: usize = 5;
const CANDIDATE_HEIGHT: f32 = 30.0;
/// The emoji that the picker draws at one time.
const MOST_EMOJI: usize = 240;

/// What stays with a place while the window shows another one.
struct Draft {
    content: InputContent,
    reply_to: Option<MessageId>,
    editing: Option<Editing>,
}

/// The list of members and roles that a typed `@` opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MentionPicker {
    /// The byte of the text at which the `@` stands.
    start: usize,
    channel: bool,
    query: String,
    /// The candidate that Enter takes.
    chosen: usize,
}

struct EmojiCompletion {
    query: crate::emoji::completion::Query,
    chosen: usize,
    drawings: Drawings,
    closed_ready: bool,
}

/// A key of the text area that the composer can take before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Up,
    Down,
    Tab,
    Escape,
}

/// One entry of the mention picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub color: Option<junto_client_core::protocol::appearance::RoleColor>,
    pub target: MentionTarget,
    pub name: String,
    /// What the entry is, under its name.
    pub detail: &'static str,
}

/// A place of a server and the account that writes there. The text that one account
/// left in a place is not shown to another account of the same server.
type Desk = crate::drafts::Desk;

/// The message that the composer changes.
#[derive(Clone)]
pub(crate) struct Editing {
    pub(crate) message_id: MessageId,
    /// The document at the start of the edit, and the text that the composer got for it.
    /// What the person does not change is taken from the document (ADR 0740).
    pub(super) original: Arc<(Document, compose::Written)>,
}

/// Files attached to the next message of a place whose sizes are being read.
struct Attaching {
    number: u64,
    /// The place and the account that the composer wrote to when the files were attached,
    /// and the owner that the server had then (ADR 0746).
    asked: Desk,
    owner: junto_client_core::Owner,
    /// The sizes, when they have been read.
    measured: Option<Vec<crate::state::Measured>>,
}

pub(crate) struct Composer {
    pub(crate) input: Entity<TextareaState>,
    /// The place whose text the input holds, and the account that writes there.
    pub(super) place: Option<Desk>,
    pub(super) saved: std::cell::RefCell<Option<crate::drafts::SavedDraft>>,
    typing_source: gpui::EntityId,
    typing: Option<(junto_client_core::Owner, PlaceId)>,
    /// The composer has held the text of a place before.
    placed: bool,
    pub(crate) reply_to: Option<MessageId>,
    pub(crate) editing: Option<Editing>,
    edit_generation: u64,
    drafts: HashMap<Desk, Draft>,
    /// Why the message was not sent as it is.
    pub(crate) problem: Option<String>,
    preview: bool,
    preview_focus: FocusHandle,
    preview_scroll: ScrollHandle,
    /// Files whose sizes are read on a background thread, in the order in which they were
    /// attached. They go into the draft in that order, and a new message of their place
    /// is not sent before they are in it.
    attaching: VecDeque<Attaching>,
    next_attaching: u64,
    pub(crate) mention: Option<MentionPicker>,
    /// The formatting of the text while the person writes it (ADR 0740).
    formatting: formatting::Formatting,
    emoji_completion: Option<EmojiCompletion>,
    pub(crate) emoji_find: Entity<InputState>,
    emoji_group: usize,
    emoji_scroll: ScrollHandle,
    /// The measurement of the emoji when the picker opened: the grid of an open picker
    /// does not change when a measurement arrives (ADR 0758).
    emoji_drawings: Drawings,
}

pub(crate) struct Mode {
    pub compact: bool,
    pub permanent: bool,
    pub writing: Writing,
}

fn token_id(target: MentionTarget) -> String {
    match target {
        MentionTarget::Channel(channel_id) => format!("channel:{channel_id}"),
        MentionTarget::Account(account_id) => format!("account:{account_id}"),
        MentionTarget::Role(role_id) => format!("role:{role_id}"),
        MentionTarget::Everyone => "everyone".to_owned(),
    }
}

fn token_target(id: &str) -> Option<MentionTarget> {
    match id.split_once(':') {
        Some(("channel", id)) => id.parse().ok().map(MentionTarget::Channel),
        Some(("account", id)) => id.parse().ok().map(MentionTarget::Account),
        Some(("role", id)) => id.parse().ok().map(MentionTarget::Role),
        None if id == "everyone" => Some(MentionTarget::Everyone),
        _ => None,
    }
}

/// The text of the input with its tokens as the mentions of [`compose`].
fn mentions_of(tokens: &[input::InlineTokenSpan]) -> Vec<Mention> {
    tokens
        .iter()
        .filter_map(|span| {
            Some(Mention {
                range: span.range(),
                target: token_target(span.token().id())?,
            })
        })
        .collect()
}

/// The text after the last `@` before the cursor, when a mention can start there: the
/// `@` stands at the start of the text or after white space, and no line ends after it.
fn mention_query(text: &str, cursor: usize) -> Option<(usize, String)> {
    let before = text.get(..cursor)?;
    let start = before.rfind(['@', '#'])?;
    let query = &before[start + 1..];
    let opens = before[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    (opens
        && !query.starts_with(char::is_whitespace)
        && query.chars().count() <= 32
        && !query.contains('\n'))
    .then(|| (start, query.to_owned()))
}

/// The other participants of a direct conversation, when the query finds their names. A
/// participant whose name the client has not read yet is not offered: the mention would
/// have no name to show.
fn direct_candidates(row: &DirectRow, query: &str) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut found: Vec<_> = row
        .members
        .iter()
        .filter_map(|(account, name)| {
            let candidate = Candidate {
                color: None,
                target: MentionTarget::Account(*account),
                name: name.clone(),
                detail: text::IN_THIS_CONVERSATION,
            };
            rank(&candidate, &query).map(|rank| (rank, candidate))
        })
        .collect();
    found.sort_by(|one, other| {
        one.0
            .cmp(&other.0)
            .then_with(|| one.1.name.to_lowercase().cmp(&other.1.name.to_lowercase()))
    });
    found.into_iter().map(|(_, candidate)| candidate).collect()
}

/// Where a candidate stands for a query in lower case: 0 when its name starts with the
/// query, 1 when the name holds it, and absent otherwise.
fn rank(candidate: &Candidate, query: &str) -> Option<u8> {
    let name = candidate.name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.contains(query) {
        Some(1)
    } else {
        None
    }
}

/// The members and roles whose names start with the query, and then those that hold it.
fn candidates(
    workspace: &WorkspaceView,
    writing: Writing,
    own: Option<junto_client_core::protocol::ids::AccountId>,
    query: &str,
) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut all: Vec<Candidate> = Vec::new();
    if let Members::Loaded(members) = &workspace.members {
        all.extend(
            members
                .iter()
                .filter(|member| Some(member.account_id) != own)
                .map(|member| Candidate {
                    color: None,
                    target: MentionTarget::Account(member.account_id),
                    name: member.name.clone(),
                    detail: text::MEMBER,
                }),
        );
    }
    // The server takes a mention of a role from a person with "mention roles", and of
    // everyone from a person with "mention everyone" (ADR 0790).
    if writing.mention_roles {
        all.extend(workspace.roles.iter().map(|(role_id, name)| Candidate {
            color: workspace.role_colors.get(role_id).copied(),
            target: MentionTarget::Role(*role_id),
            name: name.clone(),
            detail: text::ROLE,
        }));
    }
    if writing.mention_everyone {
        all.push(Candidate {
            color: None,
            target: MentionTarget::Everyone,
            name: text::EVERYONE.to_owned(),
            detail: text::EVERYONE_HELP,
        });
    }
    let mut found: Vec<(u8, Candidate)> = all
        .into_iter()
        .filter_map(|candidate| rank(&candidate, &query).map(|rank| (rank, candidate)))
        .collect();
    found.sort_by(|one, other| {
        one.0
            .cmp(&other.0)
            .then_with(|| one.1.name.to_lowercase().cmp(&other.1.name.to_lowercase()))
    });
    found
        .into_iter()
        .map(|(_, candidate)| candidate)
        .take(MOST_CANDIDATES)
        .collect()
}

/// The emoji that the picker offers: one group, or what a search finds in all groups. An
/// emoji with a skin tone is not listed by itself, and an emoji that the fonts of the
/// system do not draw whole is not offered (ADR 0758).
fn emoji_shown(group: usize, find: &str, drawings: &Drawings) -> Vec<&'static emojis::Emoji> {
    let offered = |emoji: &&'static emojis::Emoji| drawings.drawing(emoji) != Drawing::Broken;
    let find = find.trim().to_lowercase();
    if find.is_empty() {
        return emojis::Group::iter()
            .nth(group)
            .map(|group| group.emojis().filter(offered).take(MOST_EMOJI).collect())
            .unwrap_or_default();
    }
    emojis::iter()
        .filter(|emoji| {
            emoji.name().contains(&find)
                || emoji
                    .shortcodes()
                    .any(|shortcode| shortcode.contains(&find))
        })
        .filter(offered)
        .take(MOST_EMOJI)
        .collect()
}

/// The groups of the picker that have an emoji that it offers, with their place in the
/// table.
fn groups_offered(drawings: &Drawings) -> Vec<(usize, emojis::Group)> {
    emojis::Group::iter()
        .enumerate()
        .filter(|(_, group)| {
            group
                .emojis()
                .any(|emoji| drawings.drawing(emoji) != Drawing::Broken)
        })
        .collect()
}

/// The name, the icon and the test name of the tab of a group.
fn group_tab(group: emojis::Group) -> (&'static str, Icon, &'static str) {
    match group {
        emojis::Group::SmileysAndEmotion => ("Smileys", Icon::Smile, "emoji-group-smileys"),
        emojis::Group::PeopleAndBody => ("People", Icon::Person, "emoji-group-people"),
        emojis::Group::AnimalsAndNature => ("Nature", Icon::Leaf, "emoji-group-nature"),
        emojis::Group::FoodAndDrink => ("Food", Icon::Cup, "emoji-group-food"),
        emojis::Group::TravelAndPlaces => ("Travel", Icon::Car, "emoji-group-travel"),
        emojis::Group::Activities => ("Activities", Icon::Ball, "emoji-group-activities"),
        emojis::Group::Objects => ("Objects", Icon::Bulb, "emoji-group-objects"),
        emojis::Group::Symbols => ("Symbols", Icon::Heart, "emoji-group-symbols"),
        emojis::Group::Flags => ("Flags", Icon::Flag, "emoji-group-flags"),
    }
}

impl Composer {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let input = gpui::AppContext::new(cx, |cx| {
            TextareaState::new(window, cx)
                .context_menu(false)
                .auto_grow(1, MOST_ROWS)
                .submit_on_enter(true)
        });
        Self {
            input,
            place: None,
            saved: Default::default(),
            typing_source: cx.entity_id(),
            typing: None,
            placed: false,
            reply_to: None,
            editing: None,
            edit_generation: 0,
            drafts: HashMap::new(),
            problem: None,
            preview: false,
            preview_focus: cx.focus_handle(),
            preview_scroll: ScrollHandle::new(),
            attaching: VecDeque::new(),
            next_attaching: 0,
            mention: None,
            formatting: formatting::Formatting::default(),
            emoji_completion: None,
            emoji_find: Field::state(text::FIND_EMOJI, window, cx),
            emoji_group: 0,
            emoji_scroll: ScrollHandle::new(),
            emoji_drawings: Drawings::default(),
        }
    }
}

/// The texts that a call window held when it closed, until another window takes them
/// (ADR 0772). The call window that opens again with another kind takes its own; the main
/// window takes the texts of a call window that closed for another reason.
#[derive(Default)]
pub(crate) struct HandedDrafts {
    call_window: Vec<(Desk, Draft)>,
    main: Vec<(Desk, Draft)>,
}

impl gpui::Global for HandedDrafts {}

/// The window that takes the texts of a call window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandTo {
    /// The call window that opens again in place of the closed one.
    CallWindow,
    Main,
}

impl HandedDrafts {
    /// The texts for the call window move to the main window: the call window that was to
    /// take them did not open.
    pub(crate) fn to_main(cx: &mut gpui::App) {
        let handed = cx.default_global::<Self>();
        let waiting = std::mem::take(&mut handed.call_window);
        handed.main.extend(waiting);
    }
}

/// The text of `second` after the text of `first`, on a line of its own, with the mentions
/// of both.
fn joined(first: &InputContent, second: &InputContent) -> InputContent {
    let offset = first.text().len() + 1;
    let mut content = InputContent::new(format!("{}\n{}", first.text(), second.text()));
    let spans = first
        .tokens()
        .iter()
        .map(|span| (span.range(), span.token()))
        .chain(second.tokens().iter().map(|span| {
            let range = span.range();
            (range.start + offset..range.end + offset, span.token())
        }));
    for (range, token) in spans {
        // A span that does not fit the joined text keeps its text without the mention.
        if let Ok(with) = content.clone().with_token(range, token.clone()) {
            content = with;
        }
    }
    content
}

impl Composer {
    /// The text of the shown place and the texts of the other places, taken out of the
    /// composer. The composer then holds no place, so that its text is taken once.
    fn take_all(&mut self, cx: &gpui::App) -> Vec<(Desk, Draft)> {
        let mut taken: Vec<(Desk, Draft)> = self.drafts.drain().collect();
        if let Some(place) = self.place.take() {
            taken.push((
                place,
                Draft {
                    content: self.input.read(cx).content(),
                    reply_to: self.reply_to.take(),
                    editing: self.editing.take(),
                },
            ));
        }
        taken.retain(|(_, draft)| {
            !draft.content.text().trim().is_empty()
                || draft.reply_to.is_some()
                || draft.editing.is_some()
        });
        taken
    }

    /// Takes the text of a place that another window held. A place whose text is empty
    /// gets it with its reply or edit; otherwise the other text follows the text that is
    /// there, and the reply or edit that is there stays.
    fn receive(&mut self, desk: Desk, draft: Draft, window: &mut Window, cx: &mut Context<Shell>) {
        if self.place == Some(desk) {
            let shown = self.input.read(cx).content();
            let empty =
                shown.text().trim().is_empty() && self.reply_to.is_none() && self.editing.is_none();
            if shown == draft.content
                && self.reply_to == draft.reply_to
                && self.editing.as_ref().map(|edit| edit.message_id)
                    == draft.editing.as_ref().map(|edit| edit.message_id)
            {
                return;
            }
            let content = if empty {
                self.reply_to = draft.reply_to;
                self.editing = draft.editing;
                draft.content
            } else {
                joined(&shown, &draft.content)
            };
            self.input
                .update(cx, |input, cx| input.set_value(content, window, cx));
            return;
        }
        match self.drafts.entry(desk) {
            std::collections::hash_map::Entry::Occupied(mut held) => {
                let held = held.get_mut();
                held.content = joined(&held.content, &draft.content);
            }
            std::collections::hash_map::Entry::Vacant(place) => {
                place.insert(draft);
            }
        }
    }
}

/// What a press on an emoji of the emoji choices does.
pub(crate) type TakeEmoji =
    std::rc::Rc<dyn Fn(&mut Shell, &'static str, &mut Window, &mut Context<Shell>)>;

impl Shell {
    /// The call window gives the texts of its composer to another window (ADR 0772).
    pub(crate) fn hand_over_drafts(&mut self, to: HandTo, cx: &mut gpui::App) {
        self.typing_activity(Pane::Main, false, cx);
        self.typing_activity(Pane::Thread, false, cx);
        let taken = self.composer.take_all(cx);
        if taken.is_empty() {
            return;
        }
        let handed = cx.default_global::<HandedDrafts>();
        match to {
            HandTo::CallWindow => handed.call_window.extend(taken),
            HandTo::Main => handed.main.extend(taken),
        }
    }

    /// The window takes the texts that a call window gave to it.
    pub(crate) fn take_handed_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handed) = cx.try_global::<HandedDrafts>() else {
            return;
        };
        let waiting = if self.detached {
            handed.call_window.is_empty()
        } else {
            handed.main.is_empty()
        };
        if waiting {
            return;
        }
        let handed = cx.default_global::<HandedDrafts>();
        let taken = std::mem::take(if self.detached {
            &mut handed.call_window
        } else {
            &mut handed.main
        });
        for (desk, draft) in taken {
            self.composer.receive(desk, draft, window, cx);
        }
    }
}

impl Shell {
    /// The place that the composer writes to.
    fn composer_place(&self, pen: impl Into<Pen>) -> Option<(ServerId, PlaceId)> {
        let pen: Pen = pen.into();
        self.pen(pen)
            .place
            .map(|(server_id, _, place)| (server_id, place))
    }

    pub(super) fn composer_feed(&self, pane: Pane) -> Option<&Feed> {
        self.pane_feed(pane)
    }

    /// What the person may put into a message of the place of a pane (ADR 0790).
    pub(crate) fn pane_writing(&self, pane: Pane) -> Writing {
        let view = self.view.as_ref();
        match pane {
            Pane::Main => view.and_then(|view| Some(view.lists()?.writing)),
            Pane::Thread => view.and_then(|view| Some(view.workspace()?.thread.as_ref()?.writing)),
        }
        .unwrap_or(Writing::OPEN)
    }

    /// Each composer holds the text of the place that its pane shows: the place of the
    /// main area, and the thread of the side panel. The text of the place before stays
    /// with that place.
    pub(crate) fn composer_follows(
        &mut self,
        view: &ShellView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let desk = |place: Option<PlaceId>| -> Option<Desk> {
            Some((view.selected.as_ref()?.id, view.person.account_id?, place?))
        };
        let shown = view.shown();
        let conversation = view.lists().and_then(|lists| lists.conversation.as_ref());
        let channel = view
            .workspace()
            .and_then(|workspace| workspace.channel.as_ref());
        let main: SharedString = match (conversation, channel) {
            (Some(conversation), _) => text::direct_placeholder(
                conversation.name.as_deref().unwrap_or(text::UNKNOWN_PERSON),
            ),
            (None, Some(channel)) => {
                text::message_placeholder(&channel.name, channel.kind == ChannelKind::Voice)
            }
            (None, None) => String::new(),
        }
        .into();
        self.pen_follows(Pane::Main, desk(shown.place()), main, window, cx);
        let thread = desk(shown.thread_place());
        self.pen_follows(
            Pane::Thread,
            thread,
            text::REPLY_IN_THREAD.into(),
            window,
            cx,
        );
        // The editors of a row follow the places of their panes.
        self.pen_follows(
            Pen::Edit(Pane::Main),
            desk(shown.place()),
            SharedString::default(),
            window,
            cx,
        );
        self.pen_follows(
            Pen::Edit(Pane::Thread),
            thread,
            SharedString::default(),
            window,
            cx,
        );
        for pane in [Pane::Main, Pane::Thread] {
            if self.pane_writing(pane).refused.is_some() || self.shown_archived().is_some() {
                self.typing_activity(pane, false, cx);
            }
        }
        // The search field names where a new search starts (ADR 0743).
        let searched: SharedString = match (conversation, channel, view.selected.as_ref()) {
            (Some(conversation), _, _) => {
                text::search_in(conversation.name.as_deref().unwrap_or(text::UNKNOWN_PERSON))
            }
            (None, Some(channel), _) => text::search_in(&format!("#{}", channel.name)),
            (None, None, Some(server)) => text::search_in(&server.name),
            (None, None, None) => text::SEARCH_FIELD.to_owned(),
        }
        .into();
        if self.search_placeholder != searched {
            self.search_placeholder = searched.clone();
            self.search_field
                .update(cx, |field, cx| field.set_placeholder(searched, window, cx));
        }
    }

    fn pen_follows(
        &mut self,
        pen: impl Into<Pen>,
        shown: Option<Desk>,
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key: Pen = pen.into();
        if shown != self.pen(key).place {
            self.typing_activity(key, false, cx);
        }
        self.save_composer(key, cx);
        // The composer takes the new message of the place, the editor of a row its edit
        // (ADR 0740).
        let restored = shown.and_then(|desk| {
            let state = self.state.read(cx);
            if key.edits() {
                state.saved_edit(desk).cloned()
            } else {
                state.saved_draft(desk).cloned()
            }
        });
        let generation = shown.and_then(|desk| self.state.read(cx).draft_entry_generation(desk.0));
        let pen = self.pen_mut(key);
        if shown == pen.place
            && pen
                .saved
                .borrow()
                .as_ref()
                .is_none_or(|saved| Some(saved.entry_generation) == generation)
        {
            return;
        }
        pen.edit_generation = pen.edit_generation.wrapping_add(1);
        if let Some(before) = pen.place.take() {
            pen.drafts.remove(&before);
            pen.reply_to = None;
            pen.editing = None;
        }
        let first = shown.is_some() && !std::mem::replace(&mut pen.placed, true);
        if let Some(place) = shown {
            pen.drafts.remove(&place);
        }
        let held = restored.map(|draft| Draft {
            content: draft.content(),
            reply_to: draft.reply,
            editing: draft.editing.filter(|_| key.edits()).map(
                |(message_id, document, written)| Editing {
                    message_id,
                    original: Arc::new((document, written)),
                },
            ),
        });
        let (content, reply_to, editing) = match held {
            Some(draft) => (draft.content, draft.reply_to, draft.editing),
            // What was put into the composer before the window had a place stays.
            None if first => (
                pen.input.read(cx).content(),
                pen.reply_to,
                pen.editing.clone(),
            ),
            None => (InputContent::new(""), None, None),
        };
        pen.input.update(cx, |input, cx| {
            input.set_value(content, window, cx);
            input.set_placeholder(placeholder, window, cx);
        });
        pen.place = shown;
        pen.preview = false;
        pen.preview_scroll = ScrollHandle::new();
        pen.reply_to = reply_to;
        pen.editing = editing;
        pen.saved.replace(None);
        if !first {
            pen.problem = None;
            pen.mention = None;
            pen.emoji_completion = None;
        }
        self.save_composer(key, cx);
    }

    pub(super) fn typing_activity(
        &mut self,
        pen: impl Into<Pen>,
        active: bool,
        cx: &mut gpui::App,
    ) {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        // An edit tells nobody that the person types.
        let active = active
            && !pen.edits()
            && !self.pen(pen).preview
            && !self.pen(pen).input.read(cx).value().trim().is_empty();
        let wanted = active
            .then(|| {
                self.pen(pen).place.and_then(|(server, account, place)| {
                    self.state
                        .read(cx)
                        .owner(server)
                        .filter(|owner| owner.account_id == account)
                        .map(|owner| (owner, place))
                })
            })
            .flatten();
        let previous = self.pen_mut(pen).typing.take();
        let source = (self.pen(pen).typing_source, pane == Pane::Thread);
        let stopped = previous.filter(|held| Some(*held) != wanted);
        self.pen_mut(pen).typing = wanted;
        if stopped.is_some() || wanted.is_some() {
            let state = self.state.clone();
            // A call-window handover can run inside an update of the application state.
            cx.defer(move |cx| {
                state.update(cx, |state, _| {
                    if let Some((owner, place)) = stopped {
                        state.typing_activity(source, owner, place, false);
                    }
                    if let Some((owner, place)) = wanted {
                        state.typing_activity(source, owner, place, true);
                    }
                })
            });
        }
    }

    /// The text of the composer changed: the mention picker follows the text before the
    /// cursor, and a statement about the text before is put away.
    pub(crate) fn composer_changed(&mut self, pen: impl Into<Pen>, cx: &mut Context<Self>) {
        let pen: Pen = pen.into();
        self.pen_mut(pen).edit_generation = self.pen(pen).edit_generation.wrapping_add(1);
        self.typing_activity(pen, true, cx);
        self.save_composer(pen, cx);
        let drawings = Drawings::current(cx);
        let pen = self.pen_mut(pen);
        pen.problem = None;
        let (value, cursor) = {
            let input = pen.input.read(cx);
            (input.value(), input.cursor())
        };
        let previous = pen.emoji_completion.take();
        let emoji_query = crate::emoji::completion::query(&value, cursor).filter(|query| {
            !pen.input.read(cx).content().tokens().iter().any(|span| {
                let range = span.range();
                query.start < range.end && cursor > range.start
            })
        });
        pen.emoji_completion = emoji_query.map(|query| {
            let matching = previous
                .as_ref()
                .filter(|before| before.query.start == query.start);
            let closed_ready = query.closed
                && matching
                    .is_some_and(|before| !before.query.closed && before.query.text == query.text);
            EmojiCompletion {
                chosen: matching
                    .filter(|before| before.query.text == query.text)
                    .map_or(0, |before| before.chosen),
                drawings: matching
                    .map_or_else(|| drawings.clone(), |before| before.drawings.clone()),
                query,
                closed_ready,
            }
        });
        let query = mention_query(&value, cursor);
        let open = pen.mention.take();
        pen.mention = query.map(|(start, query)| MentionPicker {
            chosen: match &open {
                Some(open) if open.start == start && open.query == query => open.chosen,
                _ => 0,
            },
            start,
            channel: value.as_bytes().get(start) == Some(&b'#'),
            query,
        });
        cx.notify();
    }

    fn emoji_candidates(&self, pen: impl Into<Pen>, cx: &gpui::App) -> Vec<&'static emojis::Emoji> {
        let pen: Pen = pen.into();
        self.pen(pen)
            .emoji_completion
            .as_ref()
            .map_or_else(Vec::new, |open| {
                crate::emoji::completion::candidates(
                    &open.query.text,
                    self.state.read(cx).recent_emoji(),
                    &open.drawings,
                )
            })
    }

    fn take_emoji_completion(
        &mut self,
        pen: impl Into<Pen>,
        emoji: &'static emojis::Emoji,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let Some(open) = self.pen_mut(pen).emoji_completion.take() else {
            return;
        };
        let input = self.pen(pen).input.read(cx);
        if crate::emoji::completion::query(&input.value(), input.cursor()).as_ref()
            != Some(&open.query)
        {
            self.composer_changed(pen, cx);
            return;
        }
        self.pen_mut(pen).input.update(cx, |input, cx| {
            let end = input.cursor();
            input.set_selected_range(open.query.start..end, cx);
            input.replace(
                format!(
                    "{}{}",
                    emoji.as_str(),
                    if open.query.closed { "" } else { " " }
                ),
                window,
                cx,
            );
            input.focus(window, cx);
        });
        self.composer_changed(pen, cx);
        self.state
            .update(cx, |state, cx| state.remember_emoji(emoji.as_str(), cx));
        cx.notify();
    }

    fn complete_closed_emoji(
        &mut self,
        pen: impl Into<Pen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let emoji = self
            .pen(pen)
            .emoji_completion
            .as_ref()
            .filter(|open| open.closed_ready)
            .and_then(|open| crate::emoji::completion::exact(&open.query.text));
        if let Some(emoji) = emoji {
            self.take_emoji_completion(pen, emoji, window, cx);
        }
    }

    /// The entries of the mention picker of a pane. A message of a channel mentions the
    /// members and the roles of its workspace; a message of a direct conversation mentions
    /// only its participants (ADR 0408).
    fn mention_candidates(&self, pen: impl Into<Pen>) -> Vec<Candidate> {
        let pen: Pen = pen.into();
        self.view
            .as_ref()
            .map_or_else(Vec::new, |view| self.mention_candidates_in(pen, view))
    }

    fn mention_candidates_in(
        &self,
        pen: impl Into<Pen>,
        view: &crate::state::view::ShellView,
    ) -> Vec<Candidate> {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        let Some(open) = &self.pen(pen).mention else {
            return Vec::new();
        };
        if open.channel {
            let Some(feed) = self.composer_feed(pane) else {
                return Vec::new();
            };
            let mut found: Vec<_> = feed
                .names
                .channels
                .iter()
                .filter_map(|(id, name)| {
                    let candidate = Candidate {
                        target: MentionTarget::Channel(*id),
                        color: None,
                        name: name.clone(),
                        detail: text::CHANNEL_REFERENCE,
                    };
                    rank(&candidate, &open.query.to_lowercase()).map(|rank| (rank, candidate))
                })
                .collect();
            found.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
            });
            return found
                .into_iter()
                .take(MOST_CANDIDATES)
                .map(|(_, candidate)| candidate)
                .collect();
        }
        match self.composer_place(pen).map(|(_, place)| place) {
            Some(PlaceId::Direct(conversation_id)) => view
                .lists()
                .and_then(|lists| {
                    lists
                        .directs
                        .iter()
                        .chain(&lists.conversation)
                        .find(|row| row.id == conversation_id)
                })
                .map(|row| direct_candidates(row, &open.query))
                .unwrap_or_default(),
            _ => view
                .workspace()
                .map(|workspace| {
                    candidates(
                        workspace,
                        self.pane_writing(pane),
                        view.person.account_id,
                        &open.query,
                    )
                })
                .unwrap_or_default(),
        }
    }

    pub(super) fn mention_identity_current(
        &self,
        pen: Pen,
        query: &str,
        people: &[super::account_menus::AccountTarget],
        view: &crate::state::view::ShellView,
    ) -> bool {
        self.pen(pen)
            .mention
            .as_ref()
            .is_some_and(|open| open.query == query)
            && people.iter().all(|person| {
                self.mention_candidates_in(pen, view)
                    .iter()
                    .any(|candidate| candidate.target == MentionTarget::Account(person.account_id))
            })
    }

    /// Puts a mention into the text in place of the typed `@` and its query.
    fn take_candidate(
        &mut self,
        pen: impl Into<Pen>,
        candidate: &Candidate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let Some(open) = self.pen_mut(pen).mention.take() else {
            return;
        };
        let prefix = if matches!(candidate.target, MentionTarget::Channel(_)) {
            '#'
        } else {
            '@'
        };
        let token = InlineToken::new(
            token_id(candidate.target),
            format!("{prefix}{}", candidate.name),
        );
        self.pen_mut(pen).input.update(cx, |input, cx| {
            let end = input.cursor();
            if input
                .replace_range_with_token(open.start..end, token, window, cx)
                .is_ok()
            {
                input.insert(" ", window, cx);
            }
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// A key of the text area before the text area takes it. The mention picker takes the
    /// arrow keys, Tab and Escape; an empty composer edits the last own message with the
    /// arrow up; Escape ends a reply or an edit. True when the key was taken.
    fn composer_step(
        &mut self,
        pen: impl Into<Pen>,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        if self.pen(pen).emoji_completion.is_some() {
            let found = self.emoji_candidates(pen, cx);
            if let Some(open) = &mut self.pen_mut(pen).emoji_completion {
                match step {
                    Step::Down if !found.is_empty() => {
                        open.chosen = (open.chosen + 1) % found.len()
                    }
                    Step::Up if !found.is_empty() => {
                        open.chosen = (open.chosen + found.len() - 1) % found.len()
                    }
                    Step::Tab if !found.is_empty() => {
                        let emoji = found[open.chosen.min(found.len() - 1)];
                        self.take_emoji_completion(pen, emoji, window, cx);
                    }
                    Step::Escape => self.pen_mut(pen).emoji_completion = None,
                    _ => return false,
                }
                cx.notify();
                return true;
            }
        }
        if self.pen_mut(pen).mention.is_some() {
            let found = self.mention_candidates(pen);
            if !found.is_empty() {
                let Some(open) = &mut self.pen_mut(pen).mention else {
                    return false;
                };
                match step {
                    Step::Down => open.chosen = (open.chosen + 1) % found.len(),
                    Step::Up => open.chosen = (open.chosen + found.len() - 1) % found.len(),
                    Step::Tab => {
                        let chosen = found[open.chosen.min(found.len() - 1)].clone();
                        self.take_candidate(pen, &chosen, window, cx);
                    }
                    Step::Escape => self.pen_mut(pen).mention = None,
                }
                cx.notify();
                return true;
            }
        }
        let empty = self.pen_mut(pen).input.read(cx).value().is_empty();
        match step {
            Step::Escape
                if self.pen_mut(pen).editing.is_some() || self.pen_mut(pen).reply_to.is_some() =>
            {
                self.cancel_compose_state(pen, window, cx);
                true
            }
            // Up in an empty composer edits the newest own message in its row (ADR 0740).
            Step::Up if empty && !pen.edits() => self.edit_last_own_message(pane, window, cx),
            _ => false,
        }
    }

    /// A key that the text area has no action for: the keys of bold and italic.
    fn composer_key(
        &mut self,
        pen: impl Into<Pen>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pen: Pen = pen.into();
        let modifiers = event.keystroke.modifiers;
        if !modifiers.secondary() || modifiers.shift {
            return false;
        }
        match event.keystroke.key.as_str() {
            "b" => self.wrap_selection(pen, "**", "**", window, cx),
            "i" => self.wrap_selection(pen, "*", "*", window, cx),
            _ => return false,
        }
        true
    }

    /// A picture in the clipboard becomes a file of the message. False when the clipboard
    /// holds no picture: the text area pastes its text.
    fn paste_picture(&mut self, pen: impl Into<Pen>, cx: &mut Context<Self>) -> bool {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let pictures: Vec<UploadSource> = item
            .into_entries()
            .filter_map(|entry| match entry {
                gpui::ClipboardEntry::Image(image) if image.format == gpui::ImageFormat::Png => {
                    Some(UploadSource::Bytes {
                        name: text::PASTED_PICTURE.to_owned(),
                        bytes: Arc::new(image.bytes),
                    })
                }
                _ => None,
            })
            .collect();
        if pictures.is_empty() {
            return false;
        }
        // An edit changes the text of a message and adds no file (ADR 0740).
        if pen.edits() {
            self.pen_mut(pen).problem = Some(text::EDIT_TAKES_NO_FILES.to_owned());
            cx.notify();
            return true;
        }
        self.attach(pane, pictures, cx);
        true
    }

    /// Attaches files to the next message of the shown place. The sizes of the files are
    /// read on a background thread (ADR 0730); the files are attached when that is done,
    /// after the files that were attached before them, while the composer still writes to
    /// the place and the server still has the owner that asked (ADR 0746).
    pub(crate) fn attach(
        &mut self,
        pane: Pane,
        sources: Vec<UploadSource>,
        cx: &mut Context<Self>,
    ) {
        let Some(asked) = self.pen(pane).place else {
            return;
        };
        let Some(owner) = self.state.read(cx).owner(asked.0) else {
            return;
        };
        // A file from the dialog, a drop or the clipboard is refused alike.
        if !self.pane_writing(pane).attach {
            self.pen_mut(pane).problem =
                Some(text::not_permitted(WorkspacePermission::AttachFiles).to_owned());
            cx.notify();
            return;
        }
        let pen = self.pen_mut(pane);
        let number = pen.next_attaching;
        pen.next_attaching += 1;
        pen.attaching.push_back(Attaching {
            number,
            asked,
            owner,
            measured: None,
        });
        cx.notify();
        let measuring = cx
            .background_executor()
            .spawn(async move { crate::state::measure(sources) });
        cx.spawn(async move |this, cx| {
            let measured = measuring.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(entry) = this
                    .pen_mut(pane)
                    .attaching
                    .iter_mut()
                    .find(|entry| entry.number == number)
                {
                    entry.measured = Some(measured);
                }
                this.attach_measured(pane, cx);
            });
        })
        .detach();
    }

    /// Puts the measured files into the draft of their place, in the order in which they
    /// were attached: it stops at the first files whose sizes are still being read.
    fn attach_measured(&mut self, pane: Pane, cx: &mut Context<Self>) {
        while self
            .pen(pane)
            .attaching
            .front()
            .is_some_and(|entry| entry.measured.is_some())
        {
            let Some(Attaching {
                asked,
                owner,
                measured: Some(measured),
                ..
            }) = self.pen_mut(pane).attaching.pop_front()
            else {
                return;
            };
            let same_owner = self.state.read(cx).owner(asked.0) == Some(owner);
            if self.pen(pane).place != Some(asked) || !same_owner {
                self.pen_mut(pane).problem = Some(text::FILES_OF_ANOTHER_PLACE.to_owned());
                continue;
            }
            let (server_id, _, place) = asked;
            let refused = self
                .state
                .update(cx, |state, cx| state.attach(server_id, place, measured, cx));
            self.pen_mut(pane).problem = refused.first().map(text::attach_refusal);
        }
        cx.notify();
    }

    /// Files are being attached to the next message of the place that the composer shows.
    fn attaching_here(&self, pane: Pane, cx: &gpui::App) -> bool {
        let pen = self.pen(pane);
        pen.attaching
            .iter()
            .any(|entry| Some(entry.asked) == pen.place)
            || pen
                .place
                .is_some_and(|desk| self.state.read(cx).recovering_draft_files(desk))
    }

    /// Attaches the files at these paths, as the file dialog and a drop do.
    pub fn attach_paths(
        &mut self,
        pane: Pane,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.attach(
            pane,
            paths.into_iter().map(UploadSource::File).collect(),
            cx,
        );
    }

    /// Opens the file dialog for the next message of the place that the composer writes
    /// to. The dialog does not stop the window: the person, and an event of a server, can
    /// change what the composer shows before the dialog is answered.
    pub(crate) fn choose_files(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let Some(asked) = self.pen(pane).place else {
            return;
        };
        let Some(owner) = self.state.read(cx).owner(asked.0) else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |this, cx| {
                    this.attach_chosen(pane, (asked, owner), paths, cx);
                });
            }
        })
        .detach();
    }

    /// Takes the files of a file dialog that was opened for `asked`: a place of a server
    /// and the owner that writes there. They are attached only while the composer still
    /// writes to that place and the server still has that owner (ADR 0746). Otherwise
    /// nothing is uploaded, and the composer says so, because the person chose the files
    /// for another place.
    fn attach_chosen(
        &mut self,
        pane: Pane,
        asked: (Desk, junto_client_core::Owner),
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let (asked, owner) = asked;
        let same_owner = self.state.read(cx).owner(asked.0) == Some(owner);
        if self.pen(pane).place != Some(asked) || !same_owner {
            self.pen_mut(pane).problem = Some(text::FILES_OF_ANOTHER_PLACE.to_owned());
            cx.notify();
            return;
        }
        self.attach_paths(pane, paths, cx);
    }

    /// Puts marks around the selected text, or around the place of the cursor.
    fn wrap_selection(
        &mut self,
        pen: impl Into<Pen>,
        before: &str,
        after: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let (before, after) = (before.to_owned(), after.to_owned());
        self.pen_mut(pen).input.update(cx, |input, cx| {
            let range = input.selected_range();
            let selected = input.value()[range.clone()].to_owned();
            input.replace(format!("{before}{selected}{after}"), window, cx);
            // With nothing selected the cursor stands between the marks.
            let start = range.start + before.len();
            input.set_selected_range(start..start + selected.len(), cx);
            input.focus(window, cx);
        });
        self.composer_changed(pen, cx);
    }

    /// Puts a mark at the start of the line of the cursor, or of each selected line.
    fn prefix_lines(
        &mut self,
        pen: impl Into<Pen>,
        prefix: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let prefix = prefix.to_owned();
        self.pen_mut(pen).input.update(cx, |input, cx| {
            let value = input.value().to_string();
            let range = input.selected_range();
            let start = value[..range.start].rfind('\n').map_or(0, |at| at + 1);
            let end = range.end.max(start);
            let lines: Vec<String> = value[start..end]
                .split('\n')
                .map(|line| format!("{prefix}{line}"))
                .collect();
            let made = lines.join("\n");
            input.set_selected_range(start..end, cx);
            input.replace(made.clone(), window, cx);
            let cursor = start + made.len();
            input.set_selected_range(cursor..cursor, cx);
            input.focus(window, cx);
        });
        self.composer_changed(pen, cx);
    }

    /// Starts a reply to a message of the shown place.
    pub fn reply_to_message(
        &mut self,
        pane: Pane,
        message_id: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pen_mut(pane).edit_generation = self.pen(pane).edit_generation.wrapping_add(1);
        self.pen_mut(pane).preview = false;
        self.pen_mut(pane).reply_to = Some(message_id);
        self.pen_mut(pane)
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        self.save_composer(pane, cx);
        cx.notify();
    }

    fn held_message(&self, pane: Pane, message_id: MessageId) -> Option<Arc<Message>> {
        self.message_row_of(pane, message_id).map(|row| row.message)
    }

    /// Puts the text of the newest own message that the pane lists into the composer, to
    /// change it. False when the pane lists none.
    pub(crate) fn edit_last_own_message(
        &mut self,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let last = self.composer_feed(pane).and_then(|feed| {
            feed.rows.iter().rev().find_map(|row| match row {
                FeedRow::Message(row) if row.can_edit => Some(row.message.id),
                _ => None,
            })
        });
        match last {
            Some(message_id) => {
                self.edit_message(pane, message_id, window, cx);
                true
            }
            None => false,
        }
    }

    /// Opens the editor of an own message in its row with the text of the message (ADR 0740).
    /// The editor of a forward changes its comment: the forwarded content stays as the server
    /// stored it (ADR 0408).
    pub fn edit_message(
        &mut self,
        pane: Pane,
        message_id: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = self.held_message(pane, message_id) else {
            return;
        };
        let Some(stored) = &message.document else {
            return;
        };
        let empty = Document { blocks: Vec::new() };
        let document = if stored.forward_origins() > 0 {
            message.comment.as_ref().unwrap_or(&empty)
        } else {
            stored
        };
        let pen = Pen::Edit(pane);
        // The editor of the row writes to the place of the composer of its pane.
        let desk = self.pen(pane).place;
        self.pen_mut(pen).place = desk;
        let names = self
            .composer_feed(pane)
            .map(|feed| feed.names.clone())
            .unwrap_or_default();
        let name = |target: MentionTarget| match target {
            MentionTarget::Account(account_id) => names
                .accounts
                .get(&account_id)
                .cloned()
                .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned()),
            MentionTarget::Role(role_id) => names
                .roles
                .get(&role_id)
                .cloned()
                .unwrap_or_else(|| text::UNKNOWN_ROLE.to_owned()),
            MentionTarget::Channel(id) => names
                .channels
                .get(&id)
                .cloned()
                .unwrap_or_else(|| text::UNKNOWN_CHANNEL_REFERENCE.to_owned()),
            MentionTarget::Everyone => text::EVERYONE.to_owned(),
        };
        let shown = compose::written(document, &name);
        self.pen_mut(pen).edit_generation = self.pen(pen).edit_generation.wrapping_add(1);
        let mut content = InputContent::new(shown.text.clone());
        for mention in &shown.mentions {
            let token = InlineToken::new(
                token_id(mention.target),
                shown.text[mention.range.clone()].to_owned(),
            );
            if let Ok(with) = content.clone().with_token(mention.range.clone(), token) {
                content = with;
            }
        }
        self.pen_mut(pen).preview = false;
        self.pen_mut(pen).editing = Some(Editing {
            message_id,
            original: Arc::new((document.clone(), shown)),
        });
        self.pen_mut(pen).problem = None;
        self.pen_mut(pen).input.update(cx, |input, cx| {
            input.set_value(content, window, cx);
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
            input.focus(window, cx);
        });
        self.reveal_feed_message(pane, message_id);
        self.save_composer(pen, cx);
        cx.notify();
    }

    /// Ends a reply or an edit without sending.
    fn cancel_compose_state(
        &mut self,
        pen: impl Into<Pen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        self.pen_mut(pen).edit_generation = self.pen(pen).edit_generation.wrapping_add(1);
        if self.pen_mut(pen).editing.take().is_some() {
            self.pen_mut(pen)
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.pen_mut(pen).reply_to = None;
        self.pen_mut(pen).problem = None;
        self.save_composer(pen, cx);
        // Escape in the editor of a row returns the keyboard to the composer of the pane.
        if pen.edits() {
            self.pen(pane)
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn composer_document(&self, pen: impl Into<Pen>, cx: &App) -> Document {
        let pen: Pen = pen.into();
        let content = self.pen(pen).input.read(cx).content();
        match &self.pen(pen).editing {
            Some(editing) => {
                let (original, shown) = editing.original.as_ref();
                compose::parse_edit(
                    original,
                    shown,
                    content.text(),
                    &mentions_of(content.tokens()),
                )
            }
            None => compose::parse(content.text(), &mentions_of(content.tokens())),
        }
    }

    pub(super) fn composer_preview_document(
        &self,
        pen: impl Into<Pen>,
        cx: &App,
    ) -> Option<Document> {
        let pen: Pen = pen.into();
        self.pen(pen)
            .preview
            .then(|| self.composer_document(pen, cx))
    }

    pub fn show_composer_preview(
        &mut self,
        pen: impl Into<Pen>,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        if preview {
            self.typing_activity(pen, false, cx);
        }
        let pen = self.pen_mut(pen);
        pen.preview = preview;
        pen.mention = None;
        pen.emoji_completion = None;
        if preview {
            pen.preview_focus.focus(window, cx);
        } else {
            pen.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    /// Sends what the composer holds: a new message, or the new text of the message that
    /// is edited. A text that the server would refuse is not sent, and the reason is told.
    pub fn submit_message(
        &mut self,
        pen: impl Into<Pen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        if let Some(open) = &self.pen(pen).emoji_completion {
            let found = self.emoji_candidates(pen, cx);
            if let Some(emoji) = found.get(open.chosen.min(found.len().saturating_sub(1))) {
                self.take_emoji_completion(pen, emoji, window, cx);
                return;
            }
        }
        if self.pen_mut(pen).mention.is_some() {
            let found = self.mention_candidates(pen);
            if let Some(open) = &self.pen_mut(pen).mention
                && let Some(chosen) = found.get(open.chosen.min(found.len().saturating_sub(1)))
            {
                let chosen = chosen.clone();
                self.take_candidate(pen, &chosen, window, cx);
                return;
            }
        }
        let Some((server_id, place)) = self.composer_place(pen) else {
            return;
        };
        let document = self.composer_document(pen, cx);
        let required = document.required_revision();
        if required > 0
            && self
                .state
                .read(cx)
                .server(server_id)
                .and_then(|server| server.live().view().server_events)
                .is_some_and(|revision| revision < required)
        {
            self.pen_mut(pen).problem = Some(text::SERVER_MESSAGE_UPDATE.into());
            cx.notify();
            return;
        }
        let editing = self
            .pen(pen)
            .editing
            .as_ref()
            .map(|editing| editing.message_id)
            .filter(|_| pen.edits());
        if editing.is_none() && self.attaching_here(pane, cx) {
            self.pen_mut(pen).problem = Some(text::FILES_STILL_ATTACHING.to_owned());
            cx.notify();
            return;
        }
        let draft = self
            .view
            .as_ref()
            .and_then(|view| match pane {
                Pane::Main => Some(view.lists()?.draft.clone()),
                Pane::Thread => Some(view.workspace()?.thread.as_ref()?.draft.clone()),
            })
            .unwrap_or_default();
        // Files attached before the permission was taken are not sent.
        if editing.is_none() && !draft.is_empty() && !self.pane_writing(pane).attach {
            self.pen_mut(pen).problem =
                Some(text::not_permitted(WorkspacePermission::AttachFiles).to_owned());
            cx.notify();
            return;
        }
        if draft
            .iter()
            .any(|file| matches!(file.progress.stage, UploadStage::Failed(_)))
        {
            self.pen_mut(pen).problem = Some(text::REMOVE_FAILED_FILE.to_owned());
            cx.notify();
            return;
        }
        // The edit of a forward changes its comment and keeps the forwarded content
        // (ADR 0408); an empty comment is removed.
        let forward = editing
            .and_then(|message_id| self.held_message(pane, message_id))
            .and_then(|message| message.document.clone())
            .filter(|stored| stored.forward_origins() > 0);
        let has_files = match editing {
            Some(message_id) => self
                .held_message(pane, message_id)
                .is_some_and(|message| !message.attachments.is_empty()),
            None => !draft.is_empty(),
        };
        let checked = match &forward {
            Some(_) if !compose::has_content(&document) => Ok(()),
            Some(_) => compose::check(&document, false),
            None => compose::check(&document, has_files),
        };
        if let Err(problem) = checked {
            self.pen_mut(pen).problem = Some(text::compose_problem(problem));
            cx.notify();
            return;
        }
        let used_emoji = crate::emoji::completion::used(&document);
        let reply_to = self.pen_mut(pen).reply_to;
        if let Some(message_id) = editing {
            let pen_key = pen;
            self.save_composer(pen, cx);
            self.state.update(cx, |state, cx| state.flush_drafts(cx));
            let pen = self.pen_mut(pen);
            pen.edit_generation = pen.edit_generation.wrapping_add(1);
            let generation = pen.edit_generation;
            let desk = pen.place;
            let saved = pen.saved.borrow().clone();
            let owner = self.state.read(cx).owner(server_id);
            let edited = pen_key;
            let receive = self.state.update(cx, |state, cx| match forward {
                Some(stored) => {
                    state.confirm_comment_edit(server_id, message_id, stored, document, cx)
                }
                None => state.confirm_edit(server_id, message_id, document, cx),
            });
            cx.spawn_in(window, async move |this, cx| {
                let accepted = receive.await.unwrap_or(false);
                let _ = this.update_in(cx, |this, window, cx| {
                    let held = this.pen(edited);
                    if !accepted
                        || this.state.read(cx).owner(server_id) != owner
                        || held.place != desk
                        || held.edit_generation != generation
                        || held.saved.borrow().as_ref() != saved.as_ref()
                        || desk.is_none_or(|desk| {
                            this.state.read(cx).saved_edit(desk) != saved.as_ref()
                        })
                    {
                        return;
                    }
                    this.clear_submitted_composer(edited, window, cx);
                    this.state.update(cx, |state, cx| {
                        state
                            .remember_emoji_choices(used_emoji.iter().rev().map(String::as_str), cx)
                    });
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let sent = self.state.update(cx, |state, cx| {
            state.send_message(server_id, place, document, reply_to, cx)
        });
        if !sent {
            self.pen_mut(pen).problem = Some(text::NOT_SENT.to_owned());
            cx.notify();
            return;
        }
        self.state.update(cx, |state, cx| {
            state.remember_emoji_choices(used_emoji.iter().rev().map(String::as_str), cx)
        });
        self.clear_submitted_composer(pen, window, cx);
        self.list(pane).list.set_follow_mode(gpui::FollowMode::Tail);
        cx.notify();
    }

    fn clear_submitted_composer(
        &mut self,
        pen: impl Into<Pen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        self.typing_activity(pen, false, cx);
        let was_preview = self.pen(pen).preview;
        self.pen_mut(pen).preview = false;
        self.pen_mut(pen).editing = None;
        self.pen_mut(pen).reply_to = None;
        self.pen_mut(pen).problem = None;
        self.pen_mut(pen).input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            if was_preview {
                input.focus(window, cx);
            }
        });
        self.save_composer(pen, cx);
        self.state.update(cx, |state, cx| state.flush_drafts(cx));
        // After an edit the keyboard returns to the composer of the pane.
        if pen.edits() {
            self.pen(pane)
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Opens the emoji picker: for a reaction to a message, or for the text of a composer.
    pub fn open_emoji_picker(
        &mut self,
        target: EmojiTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_layer(Layer::Emoji(target), window, cx);
        self.reset_emoji_choices(window, cx);
    }

    /// Empties the search of the emoji choices, shows their first group and focuses the
    /// search: the picker or a form of a row opens them (ADR 0709).
    pub(crate) fn reset_emoji_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .emoji_find
            .update(cx, |find, cx| find.set_value("", window, cx));
        self.composer.emoji_drawings = Drawings::of(cx);
        self.composer.emoji_group = 0;
        self.composer.emoji_scroll = ScrollHandle::new();
        self.focus_field(&self.composer.emoji_find.clone(), window, cx);
    }

    fn take_emoji(&mut self, emoji: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Layer::Emoji(target) = self.layer else {
            return;
        };
        self.close_layer(window, cx);
        let server_id = self
            .view
            .as_ref()
            .and_then(|view| view.selected.as_ref())
            .map(|server| server.id);
        match (target, server_id) {
            (EmojiTarget::React(message_id), Some(server_id)) => {
                self.state.update(cx, |state, cx| {
                    state.react(server_id, message_id, emoji.to_owned(), true, cx);
                });
            }
            (EmojiTarget::React(_), None) => {}
            (EmojiTarget::Compose(pen), _) => {
                self.state
                    .update(cx, |state, cx| state.remember_emoji(emoji, cx));
                self.pen_mut(pen).input.update(cx, |input, cx| {
                    input.insert(emoji, window, cx);
                    input.focus(window, cx);
                });
                self.composer_changed(pen, cx);
            }
        }
    }

    pub(crate) fn render_emoji_picker(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let take: TakeEmoji =
            std::rc::Rc::new(|this: &mut Self, sign, window, cx| this.take_emoji(sign, window, cx));
        let choices = self.emoji_choices(take, false, cx);
        Dialog::new(text::EMOJI, self.layer_focus())
            .selector("emoji-picker")
            .on_close(Self::handler(cx, |this, window, cx| {
                this.close_layer(window, cx);
            }))
            .children(choices)
            .into_any_element()
    }

    /// The content of the emoji picker: the search, the tabs of the groups, the name of the
    /// open group and the grid. The picker of a reaction or a composer and the form of the
    /// emoji of a sound draw it (ADR 0709); a press on an emoji runs `take`. While `held`, the
    /// emoji are shown and take no press.
    pub(crate) fn emoji_choices(
        &mut self,
        take: TakeEmoji,
        held: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = theme(cx);
        let colors = theme.colors;
        let find = self.composer.emoji_find.read(cx).value().to_string();
        let searching = !find.trim().is_empty();
        let drawings = self.composer.emoji_drawings.clone();
        let offered = groups_offered(&drawings);
        let none_drawn = offered.is_empty();
        // The group that is open, or the first that has an emoji to offer.
        let open = offered
            .iter()
            .map(|(index, _)| *index)
            .find(|index| *index == self.composer.emoji_group)
            .or_else(|| offered.first().map(|(index, _)| *index));
        let shown = match open {
            Some(group) => emoji_shown(group, &find, &drawings),
            None => Vec::new(),
        };
        let recent: Vec<_> = if !searching && self.composer.emoji_group == 0 {
            self.state
                .read(cx)
                .recent_emoji()
                .iter()
                .filter_map(|value| emojis::get(value))
                .filter(|emoji| drawings.drawing(emoji) != Drawing::Broken)
                .collect()
        } else {
            Vec::new()
        };
        let shown: Vec<_> = shown
            .into_iter()
            .filter(|emoji| !recent.iter().any(|held| held.as_str() == emoji.as_str()))
            .collect();
        let ring_width = theme.metrics.focus_ring;
        let radius = theme.metrics.radius;
        let groups: Vec<_> = offered
            .into_iter()
            .map(|(index, group)| {
                let on = Some(index) == open && !searching;
                let (name, icon, selector) = group_tab(group);
                Button::new(("emoji-group", index))
                    .kind(ButtonKind::Ghost)
                    .icon(icon)
                    .tooltip(name)
                    .selector(selector)
                    .selected(on)
                    .when(on, |button| button.bg(Hsla::from(colors.limestone_lo)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.composer.emoji_group = index;
                        this.composer.emoji_scroll = ScrollHandle::new();
                        cx.notify();
                    }))
            })
            .collect();
        let cells: Vec<_> = shown
            .iter()
            .enumerate()
            .map(|(index, emoji)| {
                let sign = emoji.as_str();
                div()
                    .id(("emoji", index))
                    .role(Role::Button)
                    .aria_label(SharedString::from(emoji.name()))
                    .debug_selector(move || format!("emoji:{sign}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(u(34.0))
                    .rounded(u(radius))
                    .text_size(u(21.0))
                    .line_height(u(26.0))
                    .when(held, |cell| cell.aria_disabled(true).opacity(0.5))
                    .when(!held, |cell| cell.cursor_pointer())
                    .focusable()
                    .tab_stop(true)
                    .hover(move |style| style.bg(Hsla::from(colors.plaster)))
                    .focus_visible(move |style| {
                        style.shadow(focus_ring_inside(colors.terracotta_deep, ring_width))
                    })
                    .tooltip(tooltip(emoji.name()))
                    .when(!held, |cell| {
                        let take = take.clone();
                        cell.on_click(
                            cx.listener(move |this, _, window, cx| take(this, sign, window, cx)),
                        )
                    })
                    .child(sign)
            })
            .collect();
        let recent_cells: Vec<_> = recent
            .iter()
            .enumerate()
            .map(|(index, emoji)| {
                let emoji = *emoji;
                let sign = emoji.as_str();
                div()
                    .id(("recent-emoji", index))
                    .role(Role::Button)
                    .aria_label(SharedString::from(emoji.name()))
                    .debug_selector(move || format!("recent-emoji:{sign}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(u(34.0))
                    .rounded(u(radius))
                    .text_size(u(21.0))
                    .line_height(u(26.0))
                    .when(held, |cell| cell.aria_disabled(true).opacity(0.5))
                    .when(!held, |cell| cell.cursor_pointer())
                    .focusable()
                    .tab_stop(true)
                    .hover(move |style| style.bg(Hsla::from(colors.plaster)))
                    .focus_visible(move |style| {
                        style.shadow(focus_ring_inside(colors.terracotta_deep, ring_width))
                    })
                    .tooltip(tooltip(emoji.name()))
                    .when(!held, |cell| {
                        let take = take.clone();
                        cell.on_click(
                            cx.listener(move |this, _, window, cx| take(this, sign, window, cx)),
                        )
                    })
                    .child(sign)
                    .into_any_element()
            })
            .collect();
        vec![
            Field::new(&self.composer.emoji_find, text::FIND_EMOJI)
                .kind(FieldKind::Find)
                .selector("find-emoji")
                .into_any_element(),
            div()
                .flex()
                .flex_wrap()
                .gap(u(2.0))
                .mt(u(8.0))
                .children(groups)
                .into_any_element(),
            div()
                .mt(u(6.0))
                .typeface(theme.types.small, &theme)
                .ink(colors.ink_2)
                .debug_selector(|| "emoji-group-name".to_owned())
                .child(crate::ui::paint_text(
                    if !recent.is_empty() {
                        text::RECENT_EMOJI
                    } else if searching {
                        text::EMOJI_FOUND
                    } else {
                        open.and_then(|index| emojis::Group::iter().nth(index))
                            .map_or("", |group| group_tab(group).0)
                    }
                    .into(),
                    None,
                ))
                .into_any_element(),
            div()
                .flex()
                .flex_col()
                .mt(u(4.0))
                .h(u(260.0))
                .child(if shown.is_empty() && recent.is_empty() {
                    div()
                        .typeface(theme.types.small, &theme)
                        .ink(colors.ink_2)
                        .child(if none_drawn {
                            text::NO_EMOJI_FONT
                        } else {
                            text::NO_EMOJI_FOUND
                        })
                        .into_any_element()
                } else {
                    ScrollArea::new("emoji-list", &self.composer.emoji_scroll, text::EMOJI)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .children((!recent.is_empty()).then(|| {
                                    div()
                                        .id("emoji-recents")
                                        .debug_selector(|| "emoji-recents".to_owned())
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(u(2.0))
                                                .children(recent_cells),
                                        )
                                        .child(
                                            div()
                                                .py(u(6.0))
                                                .text_size(u(12.5))
                                                .ink(colors.ink_2)
                                                .child(
                                                    open.and_then(|index| {
                                                        emojis::Group::iter().nth(index)
                                                    })
                                                    .map_or("", |group| group_tab(group).0),
                                                ),
                                        )
                                }))
                                .child(div().flex().flex_wrap().gap(u(2.0)).children(cells)),
                        )
                        .into_any_element()
                })
                .into_any_element(),
        ]
    }

    /// The composer of a pane (view A of the design): of the place of the main area, or
    /// of the thread of the side panel. `draft` holds the files of the next message, and
    /// `permanent` states that a sent message of the place cannot be edited.
    pub(crate) fn render_composer(
        &mut self,
        pen: impl Into<Pen>,
        draft: &[DraftFile],
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pen: Pen = pen.into();
        let pane = pen.pane();
        let Mode {
            compact,
            permanent,
            writing,
        } = mode;
        let preview = self.pen(pen).preview;
        let theme = theme(cx);
        let faces = self.shown_faces();
        let colors = theme.colors;
        let side = if compact { 12.0 } else { 16.0 };
        let ring_width = theme.metrics.focus_ring;
        let radius_small = theme.metrics.radius_small;
        self.pen_mut(pen).input.update(cx, |input, _| {
            input.set_editor_style(InputEditorStyle {
                foreground: colors.ink.into(),
                muted_foreground: colors.ink_3.into(),
                background: colors.travertine_hi.into(),
                border: colors.travertine_hi.into(),
                selection: colors.terracotta_wash.into(),
                caret: colors.ink.into(),
                ..InputEditorStyle::default()
            });
        });
        let tool = |id: &'static str, label: &'static str, mark: AnyElement| {
            div()
                .id(pen.id(id))
                .role(Role::Button)
                .aria_label(label)
                .debug_selector(move || pen.id(id).to_owned())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(u(26.0))
                .h(u(22.0))
                .rounded(u(radius_small))
                .text_size(u(14.0))
                .line_height(u(14.0))
                .ink(colors.ink_2)
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(move |style| style.bg(Hsla::from(colors.plaster)))
                .focus_visible(move |style| {
                    style.shadow(focus_ring_inside(colors.terracotta_deep, ring_width))
                })
                .tooltip(tooltip(label))
                .child(mark)
        };
        let letter = |letter: &'static str, weight: FontWeight| {
            div().font_weight(weight).child(letter).into_any_element()
        };
        let shown = |shown: Icon| icon(shown, 15.0, colors.ink_2).into_any_element();
        let divider = || {
            div()
                .flex_none()
                .w(px(1.0))
                .h(u(14.0))
                .mx(u(3.0))
                .bg(Hsla::from(colors.rule))
        };
        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(1.0))
            .flex_wrap()
            .min_h(u(28.0))
            .py(u(3.0))
            .px(u(4.0))
            .border_b_1()
            .border_color(Hsla::from(colors.rule_soft))
            .when(!preview, |tools| {
                tools
                    .child(
                        tool(
                            "format-bold",
                            text::BOLD,
                            letter("B", FontWeight::EXTRA_BOLD),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.wrap_selection(pen, "**", "**", window, cx)
                            },
                        )),
                    )
                    .child(
                        tool(
                            "format-italic",
                            text::ITALIC,
                            div()
                                .italic()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("I")
                                .into_any_element(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.wrap_selection(pen, "*", "*", window, cx)
                            },
                        )),
                    )
                    .child(
                        tool(
                            "format-strike",
                            text::STRIKETHROUGH,
                            div().line_through().child("S").into_any_element(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.wrap_selection(pen, "~~", "~~", window, cx)
                            },
                        )),
                    )
                    .child(divider())
                    .child(
                        tool("format-code", text::INLINE_CODE, shown(Icon::Code)).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.wrap_selection(pen, "`", "`", window, cx)
                            }),
                        ),
                    )
                    .child(
                        tool(
                            "format-code-block",
                            text::CODE_BLOCK,
                            shown(Icon::CodeBlock),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.wrap_selection(pen, "```\n", "\n```", window, cx);
                            },
                        )),
                    )
                    .child(divider())
                    .child(tool("format-link", text::LINK, shown(Icon::Link)).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.wrap_selection(pen, "[", "](https://)", window, cx);
                        }),
                    ))
                    .child(tool("format-list", text::LIST, shown(Icon::List)).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.prefix_lines(pen, "- ", window, cx)
                        }),
                    ))
                    .child(
                        tool("format-quote", text::QUOTE, shown(Icon::Quote)).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.prefix_lines(pen, "> ", window, cx)
                            }),
                        ),
                    )
                    .child(
                        tool(
                            "format-heading",
                            text::HEADING,
                            letter("H", FontWeight::BOLD),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.prefix_lines(pen, "# ", window, cx),
                        )),
                    )
                    .child(
                        tool(
                            "format-small",
                            text::SMALL_TEXT,
                            letter("t", FontWeight::NORMAL),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.prefix_lines(pen, "-# ", window, cx),
                        )),
                    )
                    .child(
                        tool(
                            "format-spoiler",
                            text::SPOILER,
                            letter("||", FontWeight::BOLD),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.wrap_selection(pen, "||", "||", window, cx)
                            },
                        )),
                    )
                    .child(divider())
                    // An edit changes the text of a message and adds no file.
                    .when(writing.attach && !pen.edits(), |tools| {
                        tools.child(
                            tool("attach-file", text::ATTACH_FILE, shown(Icon::Clip)).on_click(
                                cx.listener(move |this, _, _, cx| this.choose_files(pane, cx)),
                            ),
                        )
                    })
                    .child(
                        tool("insert-emoji", text::EMOJI, shown(Icon::Smile)).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.open_emoji_picker(EmojiTarget::Compose(pen), window, cx)
                            }),
                        ),
                    )
            })
            .child(
                div().flex_none().ml_auto().w(u(150.0)).child(
                    Segmented::new(
                        pen.id("composer-view"),
                        text::COMPOSER_VIEW,
                        [text::WRITE.into(), text::PREVIEW.into()],
                    )
                    .selector(pen.id("composer-view"))
                    .selected(Some(usize::from(preview)))
                    .on_select({
                        let select = cx.listener(move |this, selected: &usize, window, cx| {
                            this.show_composer_preview(pen, *selected == 1, window, cx)
                        });
                        move |index, window, cx| select(&index, window, cx)
                    }),
                ),
            );

        // The state above the box: a reply or an edit, with the control that ends it.
        let drawings = Drawings::of(cx);
        // The editor of a row stands in the row of its message and needs no banner.
        let banner = match (pen.edits(), self.pen(pen).reply_to) {
            (true, _) => None,
            (false, Some(message_id)) => {
                let quoted = self.held_message(pane, message_id);
                let names = self
                    .pane_feed(pane)
                    .map(|feed| feed.names.clone())
                    .unwrap_or_default();
                let author = quoted
                    .as_ref()
                    .and_then(|message| message.author_name.clone())
                    .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned());
                let excerpt = quoted
                    .as_ref()
                    .and_then(|message| message.document.as_ref())
                    .map(|document| {
                        drawings
                            .shown(&plain_text(document, &names, 80))
                            .styled(colors.ink_3.into())
                    });
                Some((
                    Icon::Reply,
                    SharedString::from(text::replying_to(&author)),
                    excerpt,
                ))
            }
            (false, None) => None,
        }
        .map(|(shown, title, excerpt)| {
            div()
                .id("compose-state")
                .debug_selector(|| "compose-state".to_owned())
                .flex()
                .items_center()
                .gap(u(7.0))
                .mb(u(4.0))
                .text_size(u(12.5))
                .line_height(u(18.0))
                .ink(colors.ink_2)
                .child(icon(shown, 13.0, colors.terracotta_deep))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::BOLD)
                        .ink(colors.ink)
                        .child(title),
                )
                .children(excerpt.map(|excerpt| div().min_w_0().truncate().child(excerpt)))
                .child(div().flex_1())
                .child(
                    Button::new("cancel-compose-state")
                        .kind(ButtonKind::Ghost)
                        .icon(Icon::X)
                        .tooltip(text::CANCEL)
                        .selector("cancel-compose-state")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.cancel_compose_state(pen, window, cx);
                        })),
                )
        });

        // The files of the next message, each with the state of its upload.
        let place = self.composer_place(pen);
        let attaching = self.attaching_here(pane, cx);
        let files = (!draft.is_empty() || attaching).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(u(6.0))
                .mb(u(5.0))
                .children(draft.iter().enumerate().map(|(index, file)| {
                    let upload = file.upload;
                    let progress = file.progress;
                    let (state, failed): (SharedString, bool) = match progress.stage {
                        UploadStage::Reading => (text::UPLOAD_READING.into(), false),
                        UploadStage::Sending if progress.interrupted => {
                            (text::UPLOAD_INTERRUPTED.into(), false)
                        }
                        UploadStage::Sending => (
                            text::transfer_progress(progress.sent, progress.bytes).into(),
                            false,
                        ),
                        UploadStage::Checking => (text::UPLOAD_CHECKING.into(), false),
                        UploadStage::Complete(_) => (text::file_size(progress.bytes).into(), false),
                        UploadStage::Failed(failure) => {
                            (text::transfer_failure(failure).into(), true)
                        }
                        UploadStage::Cancelled => (text::DISCARD.into(), true),
                    };
                    div()
                        .debug_selector(move || format!("draft-file:{index}"))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(7.0))
                        .max_w(u(340.0))
                        .h(u(30.0))
                        .pl(u(8.0))
                        .pr(u(2.0))
                        .rounded(u(theme.metrics.radius))
                        .border_1()
                        .border_color(Hsla::from(if failed {
                            colors.cinnabar_wash_rule
                        } else {
                            colors.rule
                        }))
                        .bg(Hsla::from(if failed {
                            colors.cinnabar_wash
                        } else {
                            colors.travertine_hi
                        }))
                        .text_size(u(13.0))
                        .child(icon(Icon::Clip, 14.0, colors.ink_2))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::BOLD)
                                .ink(colors.ink)
                                .child(SharedString::from(file.name.clone())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .max_w(u(170.0))
                                .truncate()
                                .text_size(u(12.5))
                                .ink(if failed {
                                    colors.cinnabar_ink
                                } else {
                                    colors.ink_3
                                })
                                .child(state),
                        )
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(move || format!("remove-file:{index}"))
                                .child(
                                    Button::new(("remove-file", index))
                                        .kind(ButtonKind::Ghost)
                                        .icon(Icon::X)
                                        .tooltip(text::REMOVE_FILE)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some((server_id, place)) = place {
                                                this.state.update(cx, |state, cx| {
                                                    state.remove_attachment(
                                                        server_id, place, upload, cx,
                                                    );
                                                });
                                            }
                                        })),
                                ),
                        )
                }))
                .children(attaching.then(|| {
                    div()
                        .debug_selector(|| "draft-attaching".to_owned())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(7.0))
                        .h(u(30.0))
                        .px(u(8.0))
                        .rounded(u(theme.metrics.radius))
                        .border_1()
                        .border_color(Hsla::from(colors.rule))
                        .bg(Hsla::from(colors.travertine_hi))
                        .text_size(u(12.5))
                        .ink(colors.ink_3)
                        .child(icon(Icon::Clip, 14.0, colors.ink_2))
                        .child(text::FILES_BEING_READ)
                }))
        });

        let preview_document = preview.then(|| self.composer_document(pen, cx));
        let preview_problem = preview_document.as_ref().and_then(|document| {
            let has_files = !draft.is_empty()
                || self.pen(pen).editing.as_ref().is_some_and(|edit| {
                    self.held_message(pane, edit.message_id)
                        .is_some_and(|message| !message.attachments.is_empty())
                });
            compose::check(document, has_files)
                .err()
                .filter(|problem| *problem != compose::Problem::Empty)
                .map(text::compose_problem)
        });
        // The refusal of the last message request stands under the editor of a row while it
        // edits, and under the composer otherwise.
        let refusal_here = pen.edits() || self.pen(Pen::Edit(pane)).editing.is_none();
        let problem = self
            .pen(pen)
            .problem
            .clone()
            .or(preview_problem.clone())
            .or_else(|| {
                refusal_here
                    .then(|| self.state.read(cx).message_refusal().map(str::to_owned))
                    .flatten()
            })
            .map(|sentence| {
                let sentence = SharedString::from(sentence);
                // The line keeps one line of height, so a problem that arrives moves no
                // control (ADR 0740). The line takes the keyboard focus and shows its whole
                // sentence while it holds it, as the tooltip does for the pointer.
                let focus = window
                    .use_keyed_state(pen.id("compose-problem-focus"), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone();
                let focused = focus.is_focused(window);
                div()
                    .id(pen.id("compose-problem-line"))
                    .relative()
                    .min_w_0()
                    .child(
                        div()
                            .id(pen.id("compose-problem"))
                            .debug_selector(move || pen.id("compose-problem").to_owned())
                            .role(Role::Alert)
                            .aria_label(sentence.clone())
                            .track_focus(&focus)
                            // Only the keyboard gives the line the focus: a press of the
                            // pointer leaves it in the input, where the person writes.
                            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            })
                            .tooltip(crate::ui::tooltip(sentence.clone()))
                            .min_w_0()
                            .truncate()
                            .text_size(u(12.5))
                            .line_height(u(18.0))
                            .ink(colors.cinnabar_ink)
                            .child(sentence.clone()),
                    )
                    .when(focused, |line| {
                        line.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .child(crate::ui::focused_tooltip(sentence, cx)),
                        )
                    })
            });

        // The line under the box: a problem of the message, or how to send. It always has
        // its height, so a problem that arrives moves nothing (ADR 0740).
        let status = div()
            .flex()
            .flex_none()
            .items_center()
            .h(u(22.0))
            .pt(u(4.0))
            .min_w_0()
            .child(problem.unwrap_or_else(|| {
                div()
                    .id(pen.id("composer-hint"))
                    .debug_selector(move || pen.id("composer-hint").to_owned())
                    .min_w_0()
                    .truncate()
                    .text_size(u(12.5))
                    .ink(colors.ink_3)
                    // A narrow composer states the permanence in a line above its box.
                    .child(if pen.edits() {
                        text::EDIT_HINT
                    } else if permanent && !compact {
                        text::PERMANENT_COMPOSER
                    } else {
                        text::SEND_HINT
                    })
            }));

        // The mention picker, above the box.
        let found = self.mention_candidates(pen);
        let chosen = self
            .pen(pen)
            .mention
            .as_ref()
            .map_or(0, |open| open.chosen.min(found.len().saturating_sub(1)));
        // At most five candidates are shown and the others scroll, so that the list covers
        // less of the end of the message list, where the waiting messages are; the chosen
        // candidate stays in view.
        let picker_scroll = window
            .use_keyed_state(
                gpui::ElementId::Name(pane.id("mention-picker-scroll").into()),
                cx,
                |_, _| gpui::ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        picker_scroll.scroll_to_item(chosen);
        let picker =
            (!preview && self.pen(pen).mention.is_some() && !found.is_empty()).then(|| {
                div()
                    .id("mention-picker")
                    .role(Role::ListBox)
                    .aria_label(text::MENTION_SOMEONE)
                    .debug_selector(|| "mention-picker".to_owned())
                    .absolute()
                    .bottom_full()
                    .left_0()
                    .mb(u(4.0))
                    .w(u(280.0))
                    .py(u(4.0))
                    .rounded(u(theme.metrics.radius_menu))
                    .border_1()
                    .border_color(Hsla::from(colors.rule))
                    .bg(Hsla::from(colors.travertine_hi))
                    .shadow(float_shadow(colors.shadow_deep, 8.0, 22.0))
                    .occlude()
                    .max_h(u(MOST_SHOWN_CANDIDATES as f32 * CANDIDATE_HEIGHT + 8.0))
                    .overflow_y_scroll()
                    .track_scroll(&picker_scroll)
                    .children(found.iter().enumerate().map(|(index, candidate)| {
                        let taken = candidate.clone();
                        let person = match candidate.target {
                            MentionTarget::Account(account_id) => Some(account_id),
                            _ => None,
                        };
                        let frame = div()
                            .id(("candidate", index))
                            .role(Role::ListBoxOption)
                            .aria_label(SharedString::from(candidate.name.clone()))
                            .aria_selected(index == chosen)
                            .debug_selector(move || format!("candidate:{index}"))
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .h(u(CANDIDATE_HEIGHT))
                            .flex_none()
                            .px(u(10.0))
                            .cursor_pointer()
                            .when(index == chosen, |row| {
                                row.bg(Hsla::from(colors.limestone_lo))
                            })
                            .hover(move |style| style.bg(Hsla::from(colors.plaster)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.take_candidate(pen, &taken, window, cx);
                            }))
                            .child(match person {
                                Some(account_id) => super::people::avatar(&faces, account_id, 18.0)
                                    .radius(2.0)
                                    .into_any_element(),
                                None => icon(Icon::People, 15.0, colors.ink_2).into_any_element(),
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(u(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .ink(colors.ink)
                                    .child(match person {
                                        Some(account) => super::people::person_name(
                                            &faces,
                                            account,
                                            candidate.name.clone(),
                                            "mention-candidate-name",
                                        ),
                                        None => crate::ui::role_name(
                                            candidate.name.clone(),
                                            candidate.color,
                                            &theme,
                                        )
                                        .into_any_element(),
                                    }),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(u(12.5))
                                    .ink(colors.ink_3)
                                    .child(candidate.detail),
                            );
                        let owner = self.composer_place(pen).and_then(|(server, place)| {
                            self.state
                                .read(cx)
                                .server(server)?
                                .owner()
                                .map(|owner| (owner, place))
                        });
                        if let Some((owner, place)) = owner
                            && let Some(account_id) = person
                        {
                            let query = self
                                .pen(pen)
                                .mention
                                .as_ref()
                                .map(|open| open.query.clone())
                                .unwrap_or_default();
                            let open = self.identity_context(
                                owner,
                                super::account_menus::AccountTarget {
                                    account_id,
                                    name: candidate.name.clone(),
                                    departed: false,
                                },
                                super::account_menus::AccountSource::MentionCandidate {
                                    pen,
                                    query,
                                    place,
                                },
                            );
                            let ring = crate::ui::focus_ring_inside(
                                colors.terracotta_deep,
                                theme.metrics.focus_ring,
                            );
                            self.bind_identity_context(
                                frame
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(move |style| style.shadow(ring)),
                                "mention",
                                open,
                                window,
                                cx,
                            )
                            .into_any_element()
                        } else {
                            frame.into_any_element()
                        }
                    }))
            });

        let emoji_found = self.emoji_candidates(pen, cx);
        let emoji_chosen = self.pen(pen).emoji_completion.as_ref().map_or(0, |open| {
            open.chosen.min(emoji_found.len().saturating_sub(1))
        });
        let emoji_picker = (!preview
            && self.pen(pen).emoji_completion.is_some()
            && !emoji_found.is_empty())
        .then(|| {
            div()
                .id(pen.id("emoji-completion"))
                .debug_selector(move || pen.id("emoji-completion").to_owned())
                .role(Role::ListBox)
                .aria_label(text::EMOJI_COMPLETION)
                .absolute()
                .bottom_full()
                .left_0()
                .mb(u(4.0))
                .w(u(280.0))
                .max_w_full()
                .py(u(4.0))
                .rounded(u(theme.metrics.radius_menu))
                .border_1()
                .border_color(colors.rule)
                .bg(colors.travertine_hi)
                .shadow(float_shadow(colors.shadow_deep, 8.0, 22.0))
                .occlude()
                .children(emoji_found.iter().enumerate().map(|(index, emoji)| {
                    let emoji = *emoji;
                    div()
                        .id(("emoji-candidate", index))
                        .role(Role::ListBoxOption)
                        .aria_label(SharedString::from(emoji.name()))
                        .aria_selected(index == emoji_chosen)
                        .debug_selector(move || format!("{}:{index}", pen.id("emoji-candidate")))
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .h(u(32.0))
                        .px(u(10.0))
                        .cursor_pointer()
                        .when(index == emoji_chosen, |row| row.bg(colors.limestone_lo))
                        .hover(move |style| style.bg(Hsla::from(colors.plaster)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.take_emoji_completion(pen, emoji, window, cx)
                        }))
                        .child(
                            div()
                                .flex_none()
                                .w(u(24.0))
                                .text_size(u(20.0))
                                .child(emoji.as_str()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(u(13.0))
                                .child(SharedString::from(format!(
                                    ":{}:",
                                    crate::emoji::completion::label(emoji)
                                ))),
                        )
                }))
        });

        // A side panel has no room for the statement in its toolbar.
        let permanence = (permanent && compact).then(|| {
            div()
                .id("composer-permanent")
                .debug_selector(|| "composer-permanent".to_owned())
                .mb(u(4.0))
                .text_size(u(12.5))
                .line_height(u(17.0))
                .ink(colors.ink_2)
                .child(text::PERMANENT_COMPOSER)
        });
        let editing = self.pen(pen).editing.is_some();
        let token_wash = colors.terracotta_wash;
        let token_ink = colors.terracotta_deep;
        let input = Textarea::new(&self.pen(pen).input).token(move |context, _, _| {
            div()
                .px(u(3.0))
                .rounded(u(2.0))
                .bg(Hsla::from(token_wash))
                .text_color(Hsla::from(token_ink))
                .font_weight(FontWeight::BOLD)
                .child(context.token().label().clone())
        });
        let preview_body = preview_document.map(|document| {
            let names = self
                .composer_feed(pane)
                .map(|feed| feed.names.clone())
                .unwrap_or_default();
            let blocks = if preview_problem.is_some() {
                vec![
                    div()
                        .ink(colors.ink_3)
                        .child(text::PREVIEW_FIX)
                        .into_any_element(),
                ]
            } else if document.blocks.is_empty() {
                vec![
                    div()
                        .ink(colors.ink_3)
                        .child(text::PREVIEW_EMPTY)
                        .into_any_element(),
                ]
            } else {
                self.document(
                    (
                        names.server_id,
                        Some(super::feed::DocumentSource::Composer(pane)),
                    ),
                    &document,
                    None,
                    &names,
                    &theme,
                    cx,
                )
            };
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .id(pen.id("composer-preview"))
                        .debug_selector(move || pen.id("composer-preview").to_owned())
                        .role(Role::Group)
                        .aria_label(text::PREVIEW)
                        .text_size(u(14.5))
                        .line_height(u(21.0))
                        .ink(colors.ink)
                        .track_focus(&self.pen(pen).preview_focus)
                        .min_w_0()
                        .min_h(u(32.0))
                        .max_h(
                            u(210.0)
                                .to_pixels(window.rem_size())
                                .min(window.viewport_size().height * 0.3),
                        )
                        .overflow_y_scroll()
                        .track_scroll(&self.pen(pen).preview_scroll)
                        .pr(u(12.0))
                        .children(blocks),
                )
                .child(crate::ui::scroll_bar(
                    &self.pen(pen).preview_scroll,
                    false,
                    cx,
                ))
                .into_any_element()
        });
        let frame = div()
            .relative()
            .rounded(u(theme.metrics.radius))
            .border_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.travertine_hi))
            .shadow(ledge(colors.rule))
            .child(tools)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(u(8.0))
                    .min_h(u(40.0))
                    .pl(u(11.0))
                    .pr(u(6.0))
                    .py(u(6.0))
                    .child(match preview_body {
                        Some(body) => body,
                        None => div()
                            .id(pen.id("composer-input"))
                            .role(Role::TextInput)
                            .aria_label(match pane {
                                Pane::Main => text::MESSAGES,
                                Pane::Thread => text::REPLY_IN_THREAD,
                            })
                            .debug_selector(move || pen.id("composer-input").to_owned())
                            .flex_1()
                            .min_w_0()
                            .text_size(u(14.5))
                            .line_height(u(21.0))
                            .ink(colors.ink)
                            .relative()
                            .on_context_menu(Self::handler(cx, move |this, window, cx| {
                                this.open_composer_menu(pen, window, cx);
                            }))
                            .child(crate::selectable::SelectableText::unobserved(input))
                            .children(self.render_composer_menu(pen, cx))
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .id(pen.id("send-message"))
                            .role(Role::Button)
                            .aria_label(if editing { text::SAVE_EDIT } else { text::SEND })
                            .debug_selector(move || pen.id("send-message").to_owned())
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w(u(36.0))
                            .h(u(28.0))
                            .rounded(u(theme.metrics.radius))
                            .bg(Hsla::from(colors.terracotta))
                            .shadow(ledge(colors.terracotta_deep))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |style| {
                                style.shadow(crate::ui::focus_ring(
                                    colors.terracotta_deep,
                                    ring_width,
                                ))
                            })
                            .tooltip(tooltip(if editing { text::SAVE_EDIT } else { text::SEND }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_message(pen, window, cx);
                            }))
                            .child(icon(
                                if editing { Icon::Check } else { Icon::Send },
                                16.0,
                                colors.on_terracotta,
                            )),
                    ),
            )
            .children(picker)
            .children(emoji_picker);

        div()
            .id(pen.id("composer"))
            .debug_selector(move || pen.id("composer").to_owned())
            .flex_none()
            .pt(u(2.0))
            .px(u(side))
            .pb(u(10.0))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.composer_key(pen, event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            // The text area binds these keys to its actions, and an action is dispatched
            // before a key: the composer takes the action first.
            .capture_action(cx.listener(move |this, _: &input::MoveUp, window, cx| {
                if this.composer_step(pen, Step::Up, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(move |this, _: &input::MoveDown, window, cx| {
                if this.composer_step(pen, Step::Down, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(
                cx.listener(move |this, _: &input::IndentInline, window, cx| {
                    if this.composer_step(pen, Step::Tab, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(cx.listener(move |this, _: &input::Escape, window, cx| {
                if this.composer_step(pen, Step::Escape, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(move |this, _: &input::Paste, _, cx| {
                if this.paste_picture(pen, cx) {
                    cx.stop_propagation();
                }
            }))
            // Enter without Shift sends. The text area passes that key on; it ends here, so
            // that the system does not add a line for a key that nobody took.
            .on_action(|action: &input::Enter, _, cx| {
                if action.shift {
                    cx.propagate();
                }
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                if pen.edits() {
                    this.pen_mut(pen).problem = Some(text::EDIT_TAKES_NO_FILES.to_owned());
                    cx.notify();
                } else {
                    this.attach_paths(pane, paths.paths().to_vec(), cx);
                }
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.bg(Hsla::from(colors.terracotta_wash))
            })
            .when(!pen.edits(), |composer| {
                composer.child(
                    div()
                        .h(u(20.0))
                        .min_w_0()
                        .children(self.render_typing_people(pane, cx)),
                )
            })
            .children(permanence)
            .children(banner)
            .children(files)
            .child(frame)
            .child(status)
            .into_any_element()
    }

    fn render_typing_people(&self, pane: Pane, cx: &mut Context<Self>) -> Option<AnyElement> {
        let feed = self
            .composer_feed(pane)
            .filter(|feed| feed.loaded && feed.failed.is_none())?;
        let (server, place) = (feed.server_id, feed.place);
        let owner = self.state.read(cx).owner(server)?;
        let people = self.state.read(cx).typing_people(server, place);
        if people.is_empty() {
            return None;
        }
        let names: Vec<_> = people.iter().map(|(_, name)| name.clone()).collect();
        let caption = text::typing_people(&names);
        let theme = theme(cx);
        let faces = self.faces(server).for_place(place);
        let mut line = div()
            .id(if pane == Pane::Main {
                "typing-indicator"
            } else {
                "thread-typing-indicator"
            })
            .debug_selector(move || {
                if pane == Pane::Main {
                    "typing-indicator".to_owned()
                } else {
                    "thread-typing-indicator".to_owned()
                }
            })
            .role(Role::Note)
            .aria_label(caption.clone())
            .flex()
            .items_center()
            .min_w_0()
            .truncate()
            .text_size(u(12.0))
            .ink(theme.colors.ink_3);
        if people.len() > 3 {
            return Some(line.child(caption).into_any_element());
        }
        let count = people.len();
        for (index, (account, name)) in people.into_iter().enumerate() {
            if index > 0 {
                line = line.child(text::typing_separator(index, count));
            }
            let presence = faces.presence(account);
            let target = crate::ui::OpenProfile { server, account };
            line = line
                .child(
                    div()
                        .debug_selector(move || format!("typing-presence:{account}:{presence:?}"))
                        .child(crate::ui::PresenceMark::new(presence, 9.0)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .debug_selector(move || format!("typing-person:{account}"))
                        .child(
                            crate::ui::ProfileName::new(
                                ("typing", account.as_uuid().as_u128() as u64),
                                name.clone(),
                                target,
                            )
                            .role_color(faces.color(account))
                            .on_context_menu(super::account_menus::profile_menu(
                                owner,
                                account,
                                name.clone(),
                                super::account_menus::AccountSource::Typing {
                                    pane,
                                    place,
                                    account,
                                },
                            ))
                            .on_open(Self::handler(
                                cx,
                                move |this, window, cx| {
                                    let current = this.composer_feed(pane).is_some_and(|feed| {
                                        feed.server_id == server && feed.place == place
                                    });
                                    if current
                                        && this
                                            .state
                                            .read(cx)
                                            .typing_profile_allowed(owner, place, account)
                                    {
                                        this.show_profile(target, window, cx);
                                    }
                                },
                            )),
                        ),
                );
        }
        Some(line.child(text::typing_suffix(count)).into_any_element())
    }

    /// Follows the text area of the composer: a change of the text, and Enter.
    pub(crate) fn observe_composer(
        pen: Pen,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Subscription {
        cx.subscribe_in(
            input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.composer_changed(pen, cx);
                    this.complete_closed_emoji(pen, window, cx);
                }
                InputEvent::PressEnter { shift: false, .. } => this.submit_message(pen, window, cx),
                InputEvent::Blur => {
                    this.typing_activity(pen, false, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } | InputEvent::Focus => {
                    cx.notify();
                }
            },
        )
    }

    /// Follows every change of the text area of the composer, of its text and of its
    /// selection, to show the formatting of the text (ADR 0740).
    pub(crate) fn observe_formatting(
        pen: Pen,
        input: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Subscription {
        cx.observe_in(input, window, move |this, _, _, cx| {
            this.show_formatting(pen, cx);
        })
    }

    /// Shows the formatting of the text of a composer: the parts are read again after a
    /// change of the text, and their marks are dimmed or not after a move of the selection.
    pub(crate) fn show_formatting(&mut self, pen: impl Into<Pen>, cx: &mut Context<Self>) {
        let pen: Pen = pen.into();
        let colors = theme(cx).colors;
        let pen = self.pen_mut(pen);
        let input = pen.input.read(cx);
        // The tokens without a copy of the text: the input also notifies at each blink of
        // its caret.
        let mentions = mentions_of(input.tokens());
        let selection = input.selected_range();
        let text = input.text().clone();
        if let Some(decorations) = pen.formatting.update(&text, mentions, selection, colors) {
            pen.input
                .update(cx, |input, cx| input.set_text_decorations(decorations, cx));
        }
    }

    /// Moves the keyboard focus into the composer.
    pub fn focus_composer(
        &mut self,
        pen: impl Into<Pen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        self.pen_mut(pen)
            .input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// Puts text into the field that searches the emoji picker, as typing does.
    pub fn find_emoji(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.composer
            .emoji_find
            .update(cx, |find, cx| find.set_value(text, window, cx));
        cx.notify();
    }

    /// Opens a group of the emoji picker by its place in the table, as a click on its tab
    /// does.
    pub fn open_emoji_group(&mut self, group: usize, cx: &mut Context<Self>) {
        self.composer.emoji_group = group;
        self.composer.emoji_scroll = ScrollHandle::new();
        cx.notify();
    }

    /// Puts text into the composer, as typing does.
    pub fn type_message(
        &mut self,
        pen: impl Into<Pen>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pen: Pen = pen.into();
        let text = text.to_owned();
        self.pen_mut(pen).input.update(cx, |input, cx| {
            let end = text.len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
        self.composer_changed(pen, cx);
    }

    /// The text that the composer holds.
    pub fn composer_text(&self, pen: impl Into<Pen>, cx: &gpui::App) -> String {
        let pen: Pen = pen.into();
        self.pen(pen).input.read(cx).value().to_string()
    }

    /// The style that the text area of the composer gives each byte range of its text, as
    /// the formatting of the text sets it (ADR 0740).
    pub fn composer_formatting(
        &self,
        pen: impl Into<Pen>,
        cx: &gpui::App,
    ) -> Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> {
        let pen: Pen = pen.into();
        self.pen(pen)
            .input
            .read(cx)
            .text_decorations()
            .iter()
            .map(|decoration| (decoration.range.clone(), decoration.style))
            .collect()
    }

    /// Why the composer did not send its text.
    pub fn composer_problem(&self, pen: impl Into<Pen>) -> Option<&str> {
        let pen: Pen = pen.into();
        self.pen(pen).problem.as_deref()
    }

    /// The message that the composer answers, and the message that it changes.
    /// The reply that the composer of a pane holds, and the message that the editor of its
    /// rows changes (ADR 0740).
    pub fn compose_state(&self, pane: Pane) -> (Option<MessageId>, Option<MessageId>) {
        (
            self.pen(pane).reply_to,
            self.pen(Pen::Edit(pane))
                .editing
                .as_ref()
                .map(|editing| editing.message_id),
        )
    }

    /// The names of the entries that the mention picker of a pane shows, in their order.
    pub fn mention_names(&self, pen: impl Into<Pen>) -> Vec<String> {
        let pen: Pen = pen.into();
        self.mention_candidates(pen)
            .into_iter()
            .map(|candidate| candidate.name)
            .collect()
    }

    /// The name of the entry of the mention picker that the arrows chose, which Tab and
    /// Enter take.
    pub fn chosen_mention(&self, pen: impl Into<Pen>) -> Option<String> {
        let pen: Pen = pen.into();
        let chosen = self.pen(pen).mention.as_ref()?.chosen;
        let found = self.mention_candidates(pen);
        found
            .get(chosen.min(found.len().saturating_sub(1)))
            .map(|candidate| candidate.name.clone())
    }

    /// Takes the entry of the mention picker with this name.
    pub fn pick_mention(
        &mut self,
        pen: impl Into<Pen>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pen: Pen = pen.into();
        let found = self.mention_candidates(pen);
        match found.iter().find(|candidate| candidate.name == name) {
            Some(candidate) => {
                let candidate = candidate.clone();
                self.take_candidate(pen, &candidate, window, cx);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_starts_at_an_at_sign_after_white_space() {
        assert_eq!(mention_query("@", 1), Some((0, String::new())));
        assert_eq!(mention_query("hello @br", 9), Some((6, "br".to_owned())));
        assert_eq!(
            mention_query("hello @bruno costa", 18),
            Some((6, "bruno costa".to_owned()))
        );
        // An address is no mention.
        assert_eq!(mention_query("mail ana@example", 16), None);
        assert_eq!(mention_query("no sign", 7), None);
        assert_eq!(mention_query("#gen", 4), Some((0, "gen".to_owned())));
        assert_eq!(mention_query("# heading", 9), None);
        assert_eq!(mention_query("@one\n two", 9), None);
        // The cursor stands before the sign.
        assert_eq!(mention_query("ab @c", 2), None);
    }

    #[test]
    fn a_token_names_its_target() {
        let account_id = junto_client_core::protocol::ids::AccountId::generate();
        let role_id = junto_client_core::protocol::ids::WorkspaceRoleId::generate();
        for target in [
            MentionTarget::Account(account_id),
            MentionTarget::Channel(junto_client_core::protocol::ids::ChannelId::generate()),
            MentionTarget::Role(role_id),
            MentionTarget::Everyone,
        ] {
            assert_eq!(token_target(&token_id(target)), Some(target));
        }
        assert_eq!(token_target("account:nothing"), None);
        assert_eq!(token_target("other"), None);
    }

    #[test]
    fn the_emoji_of_the_picker_are_ones_that_the_server_takes() {
        let drawings = crate::emoji::Drawings::default();
        for (index, _) in groups_offered(&drawings) {
            let shown = emoji_shown(index, "", &drawings);
            assert!(!shown.is_empty());
            for emoji in shown {
                assert_eq!(
                    emojis::get(emoji.as_str()).map(|held| held.as_str()),
                    Some(emoji.as_str())
                );
            }
        }
        let found = emoji_shown(0, "thumbs up", &drawings);
        assert!(found.iter().any(|emoji| emoji.as_str() == "\u{1f44d}"));
        assert!(emoji_shown(0, "no such emoji name", &drawings).is_empty());
    }

    #[test]
    fn the_picker_offers_the_table_without_the_emoji_that_are_not_drawn() {
        // Every flag is broken, and so is the first face; the others are drawn.
        let mut table: HashMap<&'static str, Drawing> = crate::emoji::table()
            .map(|emoji| {
                let broken = emoji.group() == emojis::Group::Flags || emoji.as_str() == "\u{1f600}";
                (
                    emoji.as_str(),
                    if broken {
                        Drawing::Broken
                    } else {
                        Drawing::Colour
                    },
                )
            })
            .collect();
        table.insert("\u{1f603}", Drawing::Text);
        let drawings = Drawings::given(table);
        let groups: Vec<emojis::Group> = groups_offered(&drawings)
            .into_iter()
            .map(|(_, group)| group)
            .collect();
        assert!(!groups.contains(&emojis::Group::Flags));
        assert_eq!(groups.len(), 8);
        let expected: Vec<&str> = emojis::Group::SmileysAndEmotion
            .emojis()
            .filter(|emoji| drawings.drawing(emoji) != Drawing::Broken)
            .take(MOST_EMOJI)
            .map(|emoji| emoji.as_str())
            .collect();
        let shown: Vec<&str> = emoji_shown(0, "", &drawings)
            .into_iter()
            .map(|emoji| emoji.as_str())
            .collect();
        assert_eq!(shown, expected);
        assert!(!shown.contains(&"\u{1f600}"));
        // A sign of a font without colour is drawn whole, so it is offered.
        assert!(shown.contains(&"\u{1f603}"));
        assert!(emoji_shown(0, "brazil", &drawings).is_empty());
    }
}
