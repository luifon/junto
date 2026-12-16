use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    Point, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div,
    prelude::FluentBuilder,
};
use junto_client_core::{
    Owner,
    protocol::ids::{AccountId, ChannelId, MessageId, ServerId, WorkspaceId},
};

use super::{Layer, Shell};
use crate::{
    text,
    ui::{ContextMenuExt, Menu, MenuItem, menu_label},
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AccountTarget {
    pub account_id: AccountId,
    pub name: String,
    pub departed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CallSurface {
    Hidden,
    Presenter,
    RaisedHand,
    MeetingWaiting,
    Tile,
    Share {
        id: junto_media::engine::ShareId,
        watched: bool,
    },
    Member {
        inside: bool,
    },
    /// The row of a person in the call in the list of channels (ADR 0735).
    Row,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AccountSource {
    Typing {
        pane: super::Pane,
        place: junto_client_core::model::PlaceId,
        account: AccountId,
    },
    Reactor {
        window: gpui::EntityId,
        key: crate::state::reaction_people::Key,
        account: AccountId,
    },
    ForwardAuthor(Box<super::forwarding::ForwardAuthor>),
    GroupMember {
        conversation_id: junto_client_core::protocol::ids::ConversationId,
        account_id: AccountId,
    },
    CallOccupant {
        seat: Box<junto_media::calls::Seat>,
        account_id: AccountId,
        surface: CallSurface,
    },
    ThreadAuthor {
        root: MessageId,
        account: AccountId,
    },
    ReplyAuthor {
        parent: Box<AccountSource>,
        quoted: MessageId,
        account: AccountId,
    },
    Mentions {
        parent: super::feed::DocumentSource,
        document: std::sync::Arc<junto_client_core::protocol::message::Document>,
    },
    Profile,
    MentionCandidate {
        /// The composer or the editor of a row whose mention picker shows the person.
        pen: super::Pen,
        query: String,
        place: junto_client_core::model::PlaceId,
    },
    Transcript {
        recording: junto_client_core::protocol::ids::RecordingId,
        line: u32,
        preview: bool,
    },
    Invitation(junto_client_core::protocol::ids::CallInvitationId),
    Contacts,
    Members(junto_client_core::protocol::ids::WorkspaceId),
    AdminPeople,
    AdminMembers {
        workspace: junto_client_core::protocol::ids::WorkspaceId,
        addable: bool,
    },
    Message(MessageId),
    Pending(u64),
    Search(crate::state::search::ResultTarget),
    Notice(uuid::Uuid),
    VoiceOccupant {
        channel_id: ChannelId,
        account_id: AccountId,
    },
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = accounts, no_json, no_register)]
pub(crate) struct OpenAccountMenu {
    pub owner: Owner,
    pub people: Vec<AccountTarget>,
    pub source: Option<AccountSource>,
    pub position: Point<Pixels>,
}

impl OpenAccountMenu {
    pub(super) fn source_is_present(
        &self,
        view: &crate::state::view::ShellView,
        state: &crate::state::AppState,
    ) -> bool {
        use crate::state::{feed::FeedRow, view::PinsState};
        let Some(source) = &self.source else {
            return true;
        };
        if let Some(present) = self.identity_source_present(view, state) {
            return present;
        }
        match source {
            AccountSource::Typing { place, account, .. } => {
                return self.people.len() == 1
                    && self.people[0].account_id == *account
                    && state.typing_profile_allowed(self.owner, *place, *account);
            }
            AccountSource::Reactor {
                window,
                key,
                account,
            } => {
                return key.owner == self.owner
                    && self.people.len() == 1
                    && self.people[0].account_id == *account
                    && state.reaction_profile_allowed(*window, key, *account);
            }
            AccountSource::ForwardAuthor(source) => {
                return source.owner == self.owner
                    && self.people.len() == 1
                    && self.people[0].account_id == source.account
                    && source.is_readable(state);
            }
            AccountSource::Mentions {
                parent,
                document: shown,
            } => {
                use super::feed::DocumentSource;
                use junto_client_core::protocol::message::{Document, Inline};
                let current = |document: &Document| {
                    document == shown.as_ref()
                        && self.people.iter().all(|person| {
                            document.inlines().any(|(inline, _)| {
                                matches!(inline, Inline::Account { account_id } if *account_id == person.account_id)
                            })
                        })
                };
                if matches!(parent, DocumentSource::Composer(_)) {
                    return view
                        .selected
                        .as_ref()
                        .is_some_and(|server| server.id == self.owner.entry.server_id)
                        && current(shown);
                }
                let message = |row: &crate::state::feed::MessageRow| {
                    matches!(parent, DocumentSource::Message(id) if row.message.id == *id)
                        && !row.message.deleted
                        && row.message.document.as_ref().is_some_and(current)
                };
                let held = |feed: &crate::state::feed::Feed| {
                    feed.server_id == self.owner.entry.server_id && feed.rows.iter().any(|row| match row {
                        FeedRow::Message(row) => message(row),
                        FeedRow::Waiting(row) => matches!(parent, DocumentSource::Pending(id) if row.pending.id == *id) && current(&row.pending.document),
                        _ => false,
                    })
                };
                let workspace = view.workspace();
                let thread = workspace.and_then(|workspace| workspace.thread.as_ref());
                return view.selected.as_ref().is_some_and(|server| server.id == self.owner.entry.server_id)
                    && (view.lists().and_then(|lists| lists.feed.as_ref()).is_some_and(held)
                        || thread.and_then(|thread| thread.feed.as_ref()).is_some_and(held)
                        || thread.and_then(|thread| thread.root.as_ref()).is_some_and(message)
                        || workspace.and_then(|workspace| workspace.pins.as_ref()).is_some_and(|pins| matches!(&pins.state, PinsState::Loaded(rows) if rows.iter().any(message))));
            }
            AccountSource::GroupMember {
                conversation_id,
                account_id,
            } => {
                return self.people.len() == 1
                    && self.people[0].account_id == *account_id
                    && view
                        .selected
                        .as_ref()
                        .is_some_and(|server| server.id == self.owner.entry.server_id)
                    && state
                        .server(self.owner.entry.server_id)
                        .is_some_and(|server| {
                            server.owner() == Some(self.owner)
                                && server.live().view().model.is_some_and(|model| {
                                    model.group_conversations.iter().any(|group| {
                                        group.id == *conversation_id
                                            && group.account_ids.contains(account_id)
                                    })
                                })
                        });
            }
            AccountSource::CallOccupant {
                seat,
                account_id,
                surface,
            } => {
                return self.people.len() == 1
                    && self.people[0].account_id == *account_id
                    && seat.target.server_id == self.owner.entry.server_id
                    && state.own_call().is_some_and(|call| {
                        call.phase == junto_media::calls::Phase::Connected
                            && call.seat() == *seat.as_ref()
                    })
                    && view
                        .lists()
                        .and_then(|lists| lists.call.as_ref())
                        .is_some_and(|panel| match surface {
                            CallSurface::Share { id, watched } => {
                                panel.stage.as_ref().is_some_and(|stage| {
                                    stage.shares.iter().any(|share| {
                                        share.id == *id && share.account_id == *account_id
                                    }) && (!watched
                                        || stage.watched().is_some_and(|share| share.id == *id))
                                })
                            }
                            CallSurface::Member { inside: false } => {
                                panel.channel().is_some_and(|channel| {
                                    channel
                                        .outside
                                        .iter()
                                        .any(|person| person.account_id == *account_id)
                                })
                            }
                            CallSurface::Tile => {
                                !(state.own_camera_hidden() && *account_id == self.owner.account_id)
                                    && panel
                                        .people
                                        .iter()
                                        .any(|person| person.account_id == *account_id)
                            }
                            CallSurface::Hidden
                            | CallSurface::Presenter
                            | CallSurface::RaisedHand
                            | CallSurface::MeetingWaiting => {
                                self.additional_call_present(*surface, panel, *account_id)
                            }
                            _ => panel
                                .people
                                .iter()
                                .any(|person| person.account_id == *account_id),
                        });
            }
            AccountSource::Search(target) => {
                return view
                    .workspace()
                    .and_then(|workspace| workspace.search.as_ref())
                    .or_else(|| view.lists().and_then(|lists| lists.search.as_ref()))
                    .is_some_and(|panel| {
                        panel.server_id == self.owner.entry.server_id
                            && panel.results.iter().any(|row| row.target == *target)
                    });
            }
            AccountSource::Notice(id) => {
                return view
                    .selected
                    .as_ref()
                    .is_some_and(|server| server.id == self.owner.entry.server_id)
                    && view
                        .lists()
                        .and_then(|lists| lists.notices.as_ref())
                        .is_some_and(|panel| panel.rows.iter().any(|row| row.id == *id));
            }
            AccountSource::ThreadAuthor { root, account } => {
                return view.selected.as_ref().is_some_and(|server| server.id == self.owner.entry.server_id)
                    && view.lists().and_then(|lists| lists.feed.as_ref()).is_some_and(|feed| {
                        feed.rows.iter().any(|row| matches!(row, FeedRow::Message(row)
                            if row.message.id == *root && !row.message.deleted && row.thread.as_ref().is_some_and(|mark| {
                                mark.authors.contains(account) || (mark.authors.is_empty() && mark.last.as_ref().is_some_and(|last| last.author_id == Some(*account)))
                            })))
                    });
            }
            AccountSource::ReplyAuthor {
                parent,
                quoted,
                account,
            } => {
                if view
                    .selected
                    .as_ref()
                    .is_none_or(|server| server.id != self.owner.entry.server_id)
                {
                    return false;
                }
                let quote = |quote: &crate::state::feed::Quote| {
                    quote.message_id == *quoted && quote.author_id == Some(*account)
                };
                let message = |row: &crate::state::feed::MessageRow| {
                    matches!(&**parent, AccountSource::Message(id) if row.message.id == *id)
                        && !row.message.deleted
                        && row.reply.as_ref().is_some_and(quote)
                };
                let held = |feed: &crate::state::feed::Feed| {
                    feed.server_id == self.owner.entry.server_id && feed.rows.iter().any(|row| match row {
                    FeedRow::Message(row) => message(row),
                    FeedRow::Waiting(row) => matches!(&**parent, AccountSource::Pending(id) if row.pending.id == *id) && row.reply.as_ref().is_some_and(quote),
                    _ => false,
                })
                };
                let workspace = view.workspace();
                let thread = workspace.and_then(|workspace| workspace.thread.as_ref());
                return view.lists().and_then(|lists| lists.feed.as_ref()).is_some_and(held)
                    || thread.and_then(|thread| thread.feed.as_ref()).is_some_and(held)
                    || thread.and_then(|thread| thread.root.as_ref()).is_some_and(message)
                    || workspace.and_then(|workspace| workspace.pins.as_ref()).is_some_and(|pins| matches!(&pins.state, PinsState::Loaded(rows) if rows.iter().any(message)));
            }
            AccountSource::VoiceOccupant {
                channel_id,
                account_id,
            } => {
                return view
                    .selected
                    .as_ref()
                    .is_some_and(|server| server.id == self.owner.entry.server_id)
                    && view.workspace().is_some_and(|workspace| {
                        workspace
                            .sections
                            .iter()
                            .flat_map(|section| &section.rows)
                            .find(|channel| channel.id == *channel_id)
                            .and_then(|channel| channel.voice.as_ref())
                            .is_some_and(|voice| {
                                voice
                                    .occupants
                                    .iter()
                                    .any(|person| person.account_id == *account_id)
                            })
                    });
            }
            AccountSource::Profile
            | AccountSource::MentionCandidate { .. }
            | AccountSource::Transcript { .. }
            | AccountSource::Invitation(_)
            | AccountSource::Contacts
            | AccountSource::Members(_)
            | AccountSource::AdminPeople
            | AccountSource::AdminMembers { .. } => return false,
            AccountSource::Message(_) | AccountSource::Pending(_) => {}
        }
        let held = |feed: Option<&crate::state::feed::Feed>| {
            feed.is_some_and(|feed| {
                feed.server_id == self.owner.entry.server_id
                    && feed.rows.iter().any(|row| match (source, row) {
                        (AccountSource::Message(id), FeedRow::Message(row)) => {
                            row.message.id == *id && !row.message.deleted
                        }
                        (AccountSource::Pending(id), FeedRow::Waiting(row)) => {
                            row.pending.id == *id
                        }
                        _ => false,
                    })
            })
        };
        let workspace = view.workspace();
        let thread = workspace.and_then(|workspace| workspace.thread.as_ref());
        if held(view.lists().and_then(|lists| lists.feed.as_ref()))
            || held(thread.and_then(|thread| thread.feed.as_ref()))
        {
            return true;
        }
        let AccountSource::Message(id) = source else {
            return false;
        };
        if view
            .selected
            .as_ref()
            .is_none_or(|server| server.id != self.owner.entry.server_id)
        {
            return false;
        }
        thread.and_then(|thread| thread.root.as_ref()).is_some_and(|row| row.message.id == *id && !row.message.deleted)
            || workspace.and_then(|workspace| workspace.pins.as_ref()).is_some_and(|pins| {
                matches!(&pins.state, PinsState::Loaded(rows) if rows.iter().any(|row| row.message.id == *id && !row.message.deleted))
            })
    }
}

pub(super) fn profile_menu(
    owner: Owner,
    account: AccountId,
    name: String,
    source: AccountSource,
) -> impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static {
    move |position, window, cx| {
        window.dispatch_action(
            Box::new(OpenAccountMenu {
                owner,
                people: vec![AccountTarget {
                    account_id: account,
                    name: name.clone(),
                    departed: false,
                }],
                source: Some(source.clone()),
                position,
            }),
            cx,
        );
    }
}

pub(super) fn account_target(
    id: SharedString,
    owner: Option<Owner>,
    target: Option<AccountTarget>,
    source: Option<AccountSource>,
    child: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let (Some(owner), Some(target)) = (owner, target) else {
        return child.into_any_element();
    };
    let label = target.name.clone();
    bind_account_frame(
        div()
            .id(id)
            .relative()
            .min_w_0()
            .role(gpui::Role::Group)
            .aria_label(label)
            .child(child),
        OpenAccountMenu {
            owner,
            people: vec![target],
            source,
            position: Point::default(),
        },
        true,
        cx,
    )
    .into_any_element()
}

fn bind_account_frame(
    frame: gpui::Stateful<gpui::Div>,
    context: OpenAccountMenu,
    activate: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let placed = bounds.clone();
    let open = Rc::new(move |window: &mut Window, cx: &mut App| {
        let position = if window.last_input_was_keyboard() {
            let bounds = bounds.get();
            gpui::point(bounds.left(), bounds.bottom())
        } else {
            window.mouse_position()
        };
        let mut open = context.clone();
        open.position = position;
        window.dispatch_action(Box::new(open), cx);
    });
    let by_key = open.clone();
    let theme = crate::theme::theme(cx);
    let ring = crate::ui::focus_ring_inside(theme.colors.terracotta_deep, theme.metrics.focus_ring);
    frame
        .focusable()
        .tab_stop(true)
        .focus_visible(move |style| style.shadow(ring))
        .on_context_menu(move |window, cx| open(window, cx))
        .when(activate, |frame| {
            frame.on_key_down(move |event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    by_key(window, cx);
                }
            })
        })
        .child(
            canvas(move |value, _, _| placed.set(value), |_, (), _, _| {})
                .absolute()
                .inset_0(),
        )
}

impl Shell {
    pub(super) fn call_menu_trigger(
        &self,
        person: &crate::state::view::Occupant,
        cx: &App,
    ) -> Option<impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static> {
        let open = self.call_account_menu(
            person.account_id,
            super::channels::occupant_name(person).to_string(),
            CallSurface::Tile,
            cx,
        )?;
        Some(move |position, window: &mut Window, cx: &mut App| {
            let mut open = open.clone();
            open.position = position;
            window.dispatch_action(Box::new(open), cx);
        })
    }

    pub(super) fn call_account_menu(
        &self,
        account_id: AccountId,
        name: String,
        surface: CallSurface,
        cx: &App,
    ) -> Option<OpenAccountMenu> {
        let state = self.state.read(cx);
        let call = state.shown_calls().call?;
        let owner = state.server_owner(call.target.server_id)?;
        Some(OpenAccountMenu {
            owner,
            people: vec![AccountTarget {
                account_id,
                name,
                departed: false,
            }],
            source: Some(AccountSource::CallOccupant {
                seat: Box::new(call.seat()),
                account_id,
                surface,
            }),
            position: Point::default(),
        })
    }

    pub(super) fn call_share_frame(
        &self,
        frame: gpui::Stateful<gpui::Div>,
        share: &crate::state::view::ShareCard,
        watched: bool,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        let Some(open) = self.call_account_menu(
            share.account_id,
            share
                .name
                .clone()
                .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned()),
            CallSurface::Share {
                id: share.id,
                watched,
            },
            cx,
        ) else {
            return frame;
        };
        let theme = crate::theme::theme(cx);
        let ring = crate::ui::focus_ring(theme.colors.ochre, theme.metrics.focus_ring);
        bind_account_frame(frame, open, watched, cx).focus_visible(move |style| style.shadow(ring))
    }

    pub(super) fn call_member_target(
        &self,
        account: AccountId,
        name: String,
        inside: bool,
        child: impl IntoElement,
        cx: &App,
    ) -> AnyElement {
        let Some(open) = self.call_account_menu(account, name, CallSurface::Member { inside }, cx)
        else {
            return child.into_any_element();
        };
        account_target(
            format!("call-member-target:{account}").into(),
            Some(open.owner),
            open.people.into_iter().next(),
            open.source,
            child,
            cx,
        )
    }

    pub(super) fn account_source_visible(
        &self,
        open: &OpenAccountMenu,
        view: &crate::state::view::ShellView,
        cx: &App,
    ) -> bool {
        let feed = |pane| match pane {
            super::Pane::Main => view.lists().and_then(|lists| lists.feed.as_ref()),
            super::Pane::Thread => view
                .workspace()
                .and_then(|workspace| workspace.thread.as_ref())
                .and_then(|thread| thread.feed.as_ref()),
        };
        match &open.source {
            Some(AccountSource::Mentions {
                parent: super::feed::DocumentSource::Composer(pane),
                document,
            }) => {
                return feed(*pane).is_some_and(|feed| {
                    feed.server_id == open.owner.entry.server_id
                        && feed.loaded
                        && feed.failed.is_none()
                        && self
                            .composer_feed(*pane)
                            .is_some_and(|held| held.place == feed.place)
                }) && self
                    .composer_preview_document(*pane, cx)
                    .is_some_and(|current| current == **document);
            }
            Some(AccountSource::Typing { pane, place, .. }) => {
                return feed(*pane).is_some_and(|feed| {
                    feed.server_id == open.owner.entry.server_id
                        && feed.place == *place
                        && feed.loaded
                        && feed.failed.is_none()
                });
            }
            Some(AccountSource::ForwardAuthor(source)) => return source.is_present(self, cx),
            Some(AccountSource::Reactor { key, .. }) => {
                return self
                    .reaction_menu
                    .as_ref()
                    .is_some_and(|parent| parent.people.key == *key)
                    || matches!(&self.layer, Layer::ReactionPeople(people) if people.key == *key);
            }
            _ => {}
        }
        let Some(AccountSource::CallOccupant {
            account_id,
            surface,
            ..
        }) = &open.source
        else {
            return true;
        };
        let Some(lists) = view.lists() else {
            return false;
        };
        let Some(panel) = &lists.call else {
            return false;
        };
        if let Some(visible) = self.additional_call_visible(*surface, *account_id, view, cx) {
            return visible;
        }
        match surface {
            CallSurface::Share { .. } => self.detached || !self.state.read(cx).is_call_detached(),
            CallSurface::Tile => {
                (self.detached || !self.state.read(cx).is_call_detached())
                    && (!panel.hide_without_video
                        || self.state.read(cx).pinned_call_person() == Some(*account_id)
                        || self
                            .people_with_video(&panel.people, cx)
                            .contains(account_id))
            }
            CallSurface::Member { .. } => {
                self.call_tab == super::call::CallTab::Members
                    && lists.notices.is_none()
                    && self.call_panel_shown(self.call_panel_overlay, cx)
            }
            // The list of channels shows the row while the call is drawn.
            CallSurface::Row => true,
            _ => false,
        }
    }

    pub(super) fn drop_hidden_account_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = match &self.layer {
            Layer::AccountMenu(open) | Layer::CallMoveMenu(open) => self
                .view
                .as_ref()
                .is_some_and(|view| !self.account_source_visible(open, view, cx)),
            _ => false,
        };
        if hidden {
            self.close_layer(window, cx);
        }
    }

    pub(super) fn open_account_menu(
        &mut self,
        mut open: OpenAccountMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut accounts = std::collections::HashSet::new();
        open.people
            .retain(|person| accounts.insert(person.account_id));
        if !open.people.is_empty() && self.account_context_current(&open, cx) {
            self.open_layer(Layer::AccountMenu(Box::new(open.clone())), window, cx);
            self.start_call_menu_volume(&open, cx);
        }
    }

    pub(super) fn account_menu_current(
        &self,
        owner: Owner,
        person: &AccountTarget,
        cx: &App,
    ) -> bool {
        matches!(&self.layer, Layer::AccountMenu(open) if open.owner == owner && open.people.contains(person)
            && self.account_context_current(open, cx))
    }

    pub(super) fn account_context_current(&self, open: &OpenAccountMenu, cx: &App) -> bool {
        let state = self.state.read(cx);
        if state.server_owner(open.owner.entry.server_id) != Some(open.owner) {
            return false;
        }
        let view = if self.detached {
            state.call_view()
        } else {
            state.view()
        };
        open.source_is_present(&view, state)
            && self.identity_source_visible(open, &view, cx)
            && self.account_source_visible(open, &view, cx)
    }

    pub(super) fn render_account_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Layer::AccountMenu(open) = &self.layer else {
            return div().into_any_element();
        };
        let open = open.as_ref().clone();
        let mut items: Vec<_> = self
            .call_volume_row(&open, window, cx)
            .into_iter()
            .collect();
        let participant = self.participant_controls(&open, cx);
        items.extend(self.pin_call_controls(&open, cx));
        items.extend(participant.sounds);
        items.extend(self.share_call_controls(&open, cx));
        items.extend(self.own_call_controls(&open, cx));
        items.extend(participant.others);
        for (index, person) in open.people.iter().enumerate() {
            let account = person.account_id;
            let owner = open.owner;
            items.push(menu_label(text::label(&person.name), false, cx).into_any_element());
            for (id, action) in self.identity_actions(&open, person, cx) {
                let selector = format!("{id}:{account}");
                let shell = cx.entity().downgrade();
                let person = person.clone();
                let handler = action.handler.clone();
                items.push(
                    div()
                        .debug_selector(move || selector)
                        .child(MenuItem::new((id, index), action.label).on_click(
                            move |event, window, cx| {
                                if shell.upgrade().is_some_and(|shell| {
                                    shell.read(cx).account_menu_current(owner, &person, cx)
                                }) && let Some(handler) = &handler
                                {
                                    handler(event, window, cx);
                                }
                            },
                        ))
                        .into_any_element(),
                );
            }
        }
        items.extend(self.manage_items(&open, cx));
        let close = Self::handler(cx, |this, window, cx| this.close_layer(window, cx));
        Menu::new("account-menu", text::ACCOUNT_ACTIONS, self.layer_focus())
            .selector("account-menu")
            .on_close(move |window, cx| close(window, cx))
            .children(items)
            .popup_at_stable(open.position, self.account_menu_placement.clone())
    }

    /// The group "Manage" of the menu of one person on the selected server, each item only
    /// with its permission (ADR 0761): the roles of the person in the shown workspace
    /// ("manage roles"), the removal from that workspace (an administrator), and the ban
    /// from the server ("ban members"). Each opens Server settings at the question or the
    /// choices of the page, with the same words.
    fn manage_items(&mut self, open: &OpenAccountMenu, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let [person] = open.people.as_slice() else {
            return Vec::new();
        };
        let account_id = person.account_id;
        let server_id = open.owner.entry.server_id;
        let view = self.state.read(cx).view();
        if view.selected.as_ref().map(|server| server.id) != Some(server_id)
            || account_id == open.owner.account_id
            || person.departed
        {
            return Vec::new();
        }
        let Some(model) = self
            .state
            .read(cx)
            .client()
            .server(server_id)
            .and_then(|server| server.live().view().model)
        else {
            return Vec::new();
        };
        let Some(workspace) = view.workspace().and_then(|shown| model.workspace(shown.id)) else {
            return Vec::new();
        };
        let workspace_id = workspace.workspace.id;
        let workspace_name = workspace.workspace.name.clone();
        let member = workspace
            .members
            .loaded()
            .is_none_or(|members| members.iter().any(|held| held.account_id == account_id));
        let mut entries: Vec<(&'static str, String, Manage)> = Vec::new();
        if member && workspace.holds(junto_client_core::protocol::WorkspacePermission::ManageRoles)
        {
            entries.push((
                "manage-roles",
                text::admin::people::roles_in(&workspace_name),
                Manage::Roles,
            ));
        }
        if member && model.is_administrator() {
            entries.push((
                "manage-remove",
                text::admin::people::remove_from(&workspace_name),
                Manage::Remove,
            ));
        }
        if crate::state::admin::view::holds_server(
            &model,
            junto_client_core::protocol::ServerPermission::BanMembers,
        ) {
            entries.push((
                "manage-ban",
                text::admin::people::BAN_FROM_SERVER.to_owned(),
                Manage::Ban,
            ));
        }
        if entries.is_empty() {
            return Vec::new();
        }
        let mut items = vec![menu_label(text::admin::people::MANAGE, false, cx).into_any_element()];
        for (id, label, action) in entries {
            let selector = format!("{id}:{account_id}");
            items.push(
                div()
                    .debug_selector(move || selector)
                    .child(MenuItem::new(id, label).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.manage_person(
                                server_id,
                                workspace_id,
                                account_id,
                                action,
                                window,
                                cx,
                            );
                        },
                    )))
                    .into_any_element(),
            );
        }
        items
    }

    fn manage_person(
        &mut self,
        server_id: ServerId,
        workspace_id: WorkspaceId,
        account_id: AccountId,
        action: Manage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = match action {
            Manage::Roles | Manage::Remove => crate::state::admin::AdminPage::Members,
            Manage::Ban => crate::state::admin::AdminPage::People,
        };
        self.close_layer(window, cx);
        self.open_admin(
            crate::state::admin::AdminOpen::Server { server_id, page },
            window,
            cx,
        );
        if page == crate::state::admin::AdminPage::Members {
            self.choose_admin_workspace(workspace_id, window, cx);
            self.open_server_admin(page, window, cx);
        }
        match action {
            Manage::Roles => self.show_account_roles(Some(account_id), cx),
            Manage::Remove => self.set_people_open(
                Some(super::admin::people::Open::RemoveMember(account_id)),
                window,
                cx,
            ),
            Manage::Ban => self.set_people_open(
                Some(super::admin::people::Open::BanAccount(account_id)),
                window,
                cx,
            ),
        }
    }
}

/// An item of the group "Manage" of the menu of a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manage {
    Roles,
    Remove,
    Ban,
}
