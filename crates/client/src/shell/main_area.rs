//! The main area: the header of the selected channel, the statement of what this version
//! shows for it, the state of a server that has no lists, the recovery notices, and the
//! side panel with the members of the workspace.

use gpui::{
    AnyElement, App, BoxShadow, Context, Hsla, InteractiveElement, IntoElement, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, StyledText, Window, deferred, div,
    prelude::FluentBuilder, px,
};
use std::rc::Rc;

use junto_client_core::protocol::ids::{AccountId, ServerId};
use junto_client_core::protocol::recording::RecordingService;
use junto_client_core::protocol::structure::ChannelKind;
use junto_client_core::settings::Panel;

use super::edges::Side;

use super::{Layer, Shell};
use crate::assets::Icon;
use junto_media::calls::Phase;

use crate::state::view::{
    CallPanel, ChannelRow, ConversationRefusal, MemberRow, Members, PanelPlace, RecordingControl,
    RecordingShown, Relation, SelectedServer, ServerLists, ServerStatus, ShellView, VoiceState,
};
use crate::text;
use crate::theme::{Theme, theme, u};
use crate::ui::{
    Button, ButtonKind, Flag, FlagKind, Notice, SectionLabel, SideHeader, StatePanel, StyleExt,
    float_shadow, icon, tooltip,
};

/// The time of a recovery as the notice shows it: the date and the time in UTC.
fn recovery_time(
    notice: &junto_client_core::protocol::account::RecoveryNotice,
    cycle: junto_client_core::clock::HourCycle,
) -> String {
    text::account::utc(notice.performed_at, cycle)
}

impl Shell {
    pub(crate) fn render_main(
        &mut self,
        view: &ShellView,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme(cx);
        let lists = view.lists();
        let workspace = view.workspace();
        let channel = workspace.and_then(|workspace| workspace.channel.as_ref());
        // The call of this device, when its voice channel or the direct conversation of its
        // direct-message call is the shown place.
        let call = lists.and_then(|lists| lists.call.as_ref());
        let members_open = self.members_open && lists.is_some() && call.is_none();
        let server_id = view.selected.as_ref().map(|server| server.id);
        // The side panel shows one thing: a thread, the pinned messages, the notices of
        // the server, a search, or the members. Without a workspace only the notices.
        let side_of =
            |this: &mut Self, lists: &ServerLists, window: &mut Window, cx: &mut Context<Self>| {
                let shown = lists.workspace.as_ref();
                if let (Some(shown), Some(server_id)) = (shown, server_id)
                    && shown.thread.is_none()
                    && shown.pins.is_none()
                    && let Some(transcript) = &shown.transcript
                {
                    return Some((
                        Panel::Transcript,
                        this.render_transcript_panel(server_id, transcript, window, cx),
                    ));
                }
                let thread = shown.and_then(|shown| shown.thread.as_ref());
                let pins = shown.and_then(|shown| shown.pins.as_ref());
                // The followed threads of the workspace lie under a thread and the pinned
                // messages, and over the notices and a search (ADR 0741).
                if thread.is_none()
                    && pins.is_none()
                    && let Some(followed) = shown.and_then(|shown| shown.followed.as_ref())
                {
                    return Some((Panel::Notices, this.render_followed_panel(followed, cx)));
                }
                let search = shown
                    .and_then(|shown| shown.search.as_ref())
                    .or(lists.search.as_ref());
                match (thread, pins, &lists.notices, search) {
                    (Some(thread), ..) => {
                        Some((Panel::Thread, this.render_thread_panel(thread, window, cx)))
                    }
                    (None, Some(pins), ..) => Some((
                        Panel::Pins,
                        this.render_pins_panel(pins, lists.feed.as_ref(), window, cx),
                    )),
                    (None, None, Some(notices), _) => server_id.map(|server_id| {
                        (
                            Panel::Notices,
                            this.render_notices_panel(server_id, notices, false, cx),
                        )
                    }),
                    (None, None, None, Some(search)) => {
                        Some((Panel::Search, this.render_search_panel(search, window, cx)))
                    }
                    _ => members_open.then(|| {
                        (
                            Panel::Members,
                            this.render_members(lists, &theme, window, cx),
                        )
                    }),
                }
            };

        // State panels keep their notices below the actions (ADR 0730).
        let mut notices = Some(self.render_notices(view, &theme, cx));
        let stated = |panel: StatePanel, notices: &mut Option<Vec<AnyElement>>| {
            panel
                .after_actions(notices.take().unwrap_or_default())
                .into_any_element()
        };
        let (body, side): (AnyElement, Option<(Panel, AnyElement)>) = match (&view.selected, lists)
        {
            (None, _) => (
                stated(
                    StatePanel::new(text::NO_SERVER_TITLE, text::NO_SERVER).selector("no-server"),
                    &mut notices,
                ),
                None,
            ),
            (Some(server), Some(lists)) => match (call, channel, lists.conversation.as_ref()) {
                (Some(panel), _, _) => {
                    // A panel that does not fit beside the stage lies over it (review M2).
                    let over = narrow || !self.side_fits(Panel::Call, cx);
                    let (body, side) = self.render_call(view, panel, over, window, cx);
                    let files = lists.search.as_ref().map(|search| {
                        (Panel::Search, self.render_search_panel(search, window, cx))
                    });
                    (body, files.or(side))
                }
                (None, Some(_), _) => (
                    self.render_feed(lists, false, notices.take().unwrap_or_default(), window, cx),
                    side_of(self, lists, window, cx),
                ),
                // A direct conversation in place of a channel, also on a server where the
                // account can see no workspace (ADR 0741).
                (None, None, Some(conversation)) => (
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_conversation_call(server.id, conversation, cx))
                        .child(self.render_feed(
                            lists,
                            false,
                            notices.take().unwrap_or_default(),
                            window,
                            cx,
                        ))
                        .into_any_element(),
                    side_of(self, lists, window, cx),
                ),
                (None, None, None) => (
                    stated(
                        match lists.workspace {
                            Some(_) => StatePanel::new(text::NO_CHANNEL_TITLE, text::NO_CHANNELS)
                                .selector("no-channel"),
                            None => StatePanel::new(text::NO_CHANNEL_TITLE, text::NO_WORKSPACES)
                                .selector("no-workspace"),
                        },
                        &mut notices,
                    ),
                    side_of(self, lists, window, cx),
                ),
            },
            // A server that waits for a device link shows its code and the key of this
            // device (ADR 0782).
            (Some(server), None) => (
                stated(
                    match self.render_link_wait_panel(server, cx) {
                        Some(panel) => panel,
                        None => self.render_server_state(server, cx),
                    },
                    &mut notices,
                ),
                None,
            ),
        };

        let in_call = call.is_some();
        let thread_open = workspace.is_some_and(|workspace| workspace.thread.is_some());
        let pins_open = workspace.is_some_and(|workspace| workspace.pins.is_some());
        let notices_open = lists.is_some_and(|lists| lists.notices.is_some());
        let transcript_open = workspace.is_some_and(|workspace| workspace.transcript.is_some());
        let followed_open = workspace.is_some_and(|workspace| workspace.followed.is_some());
        let search_open = workspace.is_some_and(|workspace| workspace.search.is_some())
            || lists.is_some_and(|lists| lists.search.is_some());
        let split = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .child(if in_call {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(body)
                    .child(
                        crate::ui::notice_slot("call-notice-area")
                            .most(128.0)
                            .moves_over(&self.stage_controls)
                            .children(
                                call.and_then(|panel| panel.room())
                                    .and_then(|room| room.meeting.as_ref())
                                    .map(|meeting| self.render_meeting_bar(meeting, &theme, cx)),
                            )
                            .children(notices.take().into_iter().flatten()),
                    )
            } else {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .children(notices.take().into_iter().flatten())
                    .child(body)
            })
            .when_some(side, |split, (panel, side)| {
                let design = if matches!(panel, Panel::Call | Panel::CallWindow) {
                    theme.metrics.call_panel_width
                } else {
                    theme.metrics.side_panel_width
                };
                // A panel that does not fit beside the main area lies over it, as in a narrow
                // window (review M2). A call panel over the content also holds its close
                // button.
                let over = narrow || !self.side_fits(panel, cx);
                let close = if over && panel == Panel::Call {
                    super::call::PANEL_CLOSE_WIDTH
                } else {
                    0.0
                };
                let width = self.panel_width(panel, design, cx) + close;
                let edge = self.panel_edge(panel, Side::Left, width, design, window, cx);
                if over {
                    // The panel lies over the content, with a flat cover behind it.
                    split
                        .child(Self::side_cover(&theme, cx, move |this, cx| {
                            if search_open {
                                this.state.update(cx, |state, cx| state.hide_search(cx));
                            } else if in_call {
                                this.call_panel_open = false;
                            } else if thread_open {
                                this.state.update(cx, |state, cx| state.close_thread(cx));
                            } else if pins_open {
                                this.state.update(cx, |state, cx| state.close_pins(cx));
                            } else if transcript_open {
                                this.state
                                    .update(cx, |state, cx| state.close_transcript(cx));
                            } else if followed_open {
                                this.state
                                    .update(cx, |state, cx| state.close_followed_threads(cx));
                            } else if notices_open {
                                this.state.update(cx, |state, cx| state.close_notices(cx));
                            } else {
                                this.members_open = false;
                            }
                        }))
                        .child(Self::side_overlay(&theme, side))
                        .child(edge)
                } else {
                    split.child(side).child(edge)
                }
            });

        div()
            .id("main")
            .role(Role::Main)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_main_header(
                view,
                call,
                narrow || (call.is_some() && !self.side_fits(Panel::Call, cx)),
                &theme,
                window,
                cx,
            ))
            .child(split)
    }

    fn topic_source_current(
        &self,
        owner: junto_client_core::Owner,
        channel: junto_client_core::protocol::ids::ChannelId,
        cx: &gpui::App,
    ) -> bool {
        self.state
            .read(cx)
            .server(owner.entry.server_id)
            .is_some_and(|server| server.owner() == Some(owner))
            && self
                .state
                .read(cx)
                .view()
                .workspace()
                .and_then(|workspace| workspace.channel.as_ref())
                .is_some_and(|row| row.id == channel)
    }

    fn channel_topic_header(
        &mut self,
        view: &ShellView,
        channel: &ChannelRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if channel.topic.is_empty() {
            return None;
        }
        let server = view.selected.as_ref()?.id;
        let owner = self.state.read(cx).server(server)?.owner()?;
        let (id, workspace) = (channel.id, view.workspace()?.id);
        let copied = channel.topic.clone();
        let mut actions = vec![crate::ui::RowAction::new(
            text::COPY_TOPIC,
            cx.listener(move |this, _, _, cx| {
                if this.topic_source_current(owner, id, cx) {
                    this.copy_text(copied.clone(), cx);
                }
            }),
        )];
        if channel.allowed.manage
            && view.workspace()?.archived.is_none()
            && self.state.read(cx).channel_topics_supported(server)
        {
            let topic = channel.topic.clone();
            actions.push(crate::ui::RowAction::new(
                text::EDIT_TOPIC,
                cx.listener(move |this, _, window, cx| {
                    if this.topic_source_current(owner, id, cx)
                        && this
                            .state
                            .read(cx)
                            .view()
                            .workspace()
                            .is_some_and(|workspace| {
                                workspace.archived.is_none()
                                    && workspace
                                        .channel
                                        .as_ref()
                                        .is_some_and(|row| row.allowed.manage)
                            })
                    {
                        this.open_admin(
                            crate::state::admin::AdminOpen::Channel {
                                server_id: server,
                                workspace_id: workspace,
                                channel_id: id,
                                page: crate::state::admin::ChannelPage::Overview,
                            },
                            window,
                            cx,
                        );
                        this.set_admin_mode(
                            Some(super::admin::Mode::EditChannelTopic),
                            &topic,
                            window,
                            cx,
                        );
                    }
                }),
            ));
        }
        let theme = theme(cx);
        let ring =
            crate::ui::focus_ring_inside(theme.colors.terracotta_deep, theme.metrics.focus_ring);
        let frame = div()
            .id("channel-topic")
            .debug_selector(|| "channel-topic".to_owned())
            .relative()
            .role(Role::Group)
            .aria_label(channel.topic.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(move |style| style.shadow(ring))
            .tooltip(tooltip(channel.topic.clone()))
            .typeface(theme.types.small, &theme)
            .ink(theme.colors.ink_2)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(channel.topic.replace(['\n', '\t'], " ")),
            );
        Some(
            crate::ui::bind_action_menu(
                frame,
                gpui::SharedString::from(format!("channel-topic-menu:{owner:?}:{id}")),
                actions,
                window,
                cx,
            )
            .into_any_element(),
        )
    }

    fn render_main_header(
        &mut self,
        view: &ShellView,
        call: Option<&CallPanel>,
        narrow: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let channel = view
            .workspace()
            .and_then(|workspace| workspace.channel.as_ref());
        let topic = channel
            .filter(|_| {
                view.lists()
                    .is_some_and(|lists| lists.conversation.is_none())
            })
            .and_then(|channel| self.channel_topic_header(view, channel, window, cx));
        let colors = theme.colors;
        let members_open = self.members_open && call.is_none();
        // The buttons show their icons alone where their labels do not fit (ADR 0730).
        let fit = self.header_fit.clone();
        let compact = fit.compact();
        let conversation = view.lists().and_then(|lists| lists.conversation.as_ref());
        let title: Option<(Icon, SharedString)> = match (conversation, channel) {
            (Some(conversation), _) => Some((
                Icon::Person,
                conversation
                    .name
                    .clone()
                    .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned())
                    .into(),
            )),
            (None, Some(channel)) => Some((
                match channel.kind {
                    ChannelKind::Text => Icon::Hash,
                    ChannelKind::Voice => Icon::Speaker,
                },
                channel.name.clone().into(),
            )),
            (None, None) => None,
        };
        let server_id = view.selected.as_ref().map(|server| server.id);
        let pins_open = view
            .workspace()
            .is_some_and(|workspace| workspace.pins.is_some());
        let permanent = channel.is_some_and(|channel| channel.permanent) && call.is_none();
        let voice = channel.and_then(|channel| channel.voice.as_ref());
        // What follows the title: for a voice channel that this device is not in, the
        // line about its chat and the action that enters the call; for the call of this
        // device, its state.
        let mut after: Vec<AnyElement> = Vec::new();
        let outside = voice.filter(|voice| voice.relation != Relation::Inside);
        if let (Some(channel), Some(voice)) = (channel, outside) {
            // The divider and the line about the chat, the states of the call, and the
            // action that enters it.
            let mut entry = self
                .render_voice_entry(view, channel, voice, theme, cx)
                .into_iter();
            after.extend(entry.by_ref().take(2));
            after.extend(voice_header_states(voice, theme));
            after.extend(entry);
        } else if let Some(panel) = call {
            if matches!(panel.phase, Phase::Connecting | Phase::Entering) {
                after.push(div().child(text::CALL_ENTERING_HELP).into_any_element());
                after.push(div().flex_1().into_any_element());
            } else if panel.phase == Phase::Reconnecting {
                after.extend(Self::render_call_interruption(theme));
                after.push(div().flex_1().into_any_element());
            } else {
                after.push(
                    div()
                        .flex_none()
                        .w(px(1.0))
                        .h(u(20.0))
                        .bg(Hsla::from(colors.rule))
                        .into_any_element(),
                );
                match &panel.place {
                    // The recording of the call, and then the state of the room.
                    PanelPlace::Channel(channel) => {
                        let recording = &channel.recording;
                        after.extend(self.render_recording_control(recording, theme, compact, cx));
                        after.push(div().flex_1().into_any_element());
                        after.extend(self.render_room_controls(&channel.room, theme, compact, cx));
                    }
                    // Whether the other person has taken a place in the call.
                    PanelPlace::Direct(direct) => {
                        let (label, selector) = if direct.joined {
                            (text::DIRECT_CALL, "active-direct-call")
                        } else {
                            (text::CALLING, "outgoing-direct-call")
                        };
                        after.push(
                            div()
                                .id(selector)
                                .role(Role::Status)
                                .aria_label(label)
                                .debug_selector(move || selector.to_owned())
                                .flex_none()
                                .map(|state| {
                                    if direct.joined {
                                        state.child(crate::ui::Chip::new(label).icon(Icon::Phone))
                                    } else {
                                        state.child(
                                            Flag::new(FlagKind::Warning, label)
                                                .icon(Icon::PhoneOutgoing),
                                        )
                                    }
                                })
                                .into_any_element(),
                        );
                        after.push(div().flex_1().into_any_element());
                    }
                }
            }
            // The buttons that open the panel of the call: over the stage of a narrow
            // window, and in a wide window while the person closed it.
            // The activity is in the toolbar row of that panel only, never in the header of
            // the call (ADR 0742).
            if narrow || !self.call_panel_shown(false, cx) {
                after.extend(self.render_call_panel_buttons(cx));
            }
        } else {
            if permanent {
                after.push(Self::render_permanent_marker(theme));
            }
            if self.shown_archived().is_some() {
                after.push(
                    div()
                        .flex_none()
                        .debug_selector(|| "archived-mark".to_owned())
                        .child(crate::ui::Chip::new(text::admin::ARCHIVED_MARK).icon(Icon::Archive))
                        .into_any_element(),
                );
            }
            after.push(div().flex_1().into_any_element());
        }
        // The header of a call in a narrow window holds the controls of the room and the
        // buttons of the panel: its parts stand closer.
        let gap = u(if narrow && call.is_some() { 6.0 } else { 10.0 });
        let right = u(if narrow && call.is_some() { 8.0 } else { 14.0 });
        super::title_bar::header_zone(div())
            .id("main-header")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(gap)
            .map(|header| {
                if compact {
                    // The short form wraps where even it does not fit.
                    header
                        .flex_wrap()
                        .min_h(u(theme.metrics.header_height))
                        .py(u(7.0))
                } else {
                    header.h(u(theme.metrics.header_height))
                }
            })
            .pl(u(16.0))
            .pr(right)
            .child(fit.row(right, gap))
            .bg(Hsla::from(colors.travertine))
            .border_b_1()
            .border_color(Hsla::from(colors.rule))
            // The double line under the header.
            .shadow(vec![
                BoxShadow::new(px(0.0), px(3.0), colors.rule_soft.into()),
                BoxShadow::new(px(0.0), px(2.0), colors.travertine.into()),
            ])
            .when_some(title, |header, (shown, name)| {
                header.child(
                    div()
                        .id("channel-title")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label(name.clone())
                        .debug_selector(|| "channel-title".to_owned())
                        .flex()
                        .items_center()
                        .gap(u(7.0))
                        .max_w(u(420.0))
                        .map(|title| {
                            if compact {
                                title.flex_shrink_1().min_w_0()
                            } else {
                                title.flex_none()
                            }
                        })
                        .typeface(theme.types.title, theme)
                        .ink(colors.ink)
                        .child(icon(shown, 17.0, colors.terracotta_deep))
                        .when_some(
                            conversation
                                .and_then(|person| person.account_id)
                                .zip(server_id),
                            |title, (account, server)| {
                                title.child(
                                    div()
                                        .debug_selector(|| "direct-header-presence".to_owned())
                                        .child(crate::ui::PresenceMark::new(
                                            self.faces(server).presence(account),
                                            12.,
                                        )),
                                )
                            },
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(match conversation.and_then(|person| person.account_id) {
                                    Some(account) => super::people::person_name(
                                        &self.shown_faces(),
                                        account,
                                        name,
                                        "conversation-name",
                                    ),
                                    None => {
                                        div().min_w_0().truncate().child(name).into_any_element()
                                    }
                                })
                                .children(topic),
                        )
                        .map(|frame| self.bind_main_title_context(frame, view, window, cx)),
                )
            })
            .children(after)
            .when_some(
                view.lists()
                    .and_then(|lists| lists.feed.as_ref())
                    .map(|feed| (feed.server_id, feed.place)),
                |header, (server_id, place)| {
                    // The files are read from the history (ADR 0790).
                    let refused = channel.is_some_and(|channel| !channel.allowed.read_history);
                    header.when(!refused, |header| {
                        header.child(
                            Button::new("place-files")
                                .icon(Icon::FolderOpen)
                                .tooltip(text::FILES)
                                .selector("place-files")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.show_place_files(server_id, place, window, cx)
                                })),
                        )
                    })
                },
            )
            .when_some(
                server_id
                    .zip(channel.map(|channel| channel.id))
                    .filter(|_| call.is_none()),
                |header, (server_id, channel_id)| {
                    // The pinned messages are read from the history (ADR 0790).
                    let refused = channel.is_some_and(|channel| !channel.allowed.read_history);
                    header.when(!refused, |header| {
                        header.child(
                            Button::new("pins")
                                .icon(Icon::Pin)
                                .tooltip(if pins_open {
                                    text::CLOSE_PINS
                                } else {
                                    text::SHOW_PINS
                                })
                                .accessible_label(text::PINS)
                                .selector("pins-button")
                                .when(pins_open, |button| {
                                    button.bg(Hsla::from(colors.limestone_lo)).shadow_none()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if pins_open {
                                        this.state.update(cx, |state, cx| state.close_pins(cx));
                                    } else {
                                        this.open_pins(server_id, channel_id, cx);
                                    }
                                })),
                        )
                    })
                },
            )
            .when_some(
                conversation.zip(server_id).filter(|_| call.is_none()),
                |header, (conversation, server_id)| {
                    header.children(self.render_conversation_buttons(
                        view,
                        server_id,
                        conversation,
                        members_open,
                        cx,
                    ))
                },
            )
            .when(
                view.lists().is_some() && conversation.is_none() && call.is_none(),
                |header| {
                    header.child(
                        Button::new("members")
                            .icon(Icon::People)
                            .tooltip(if members_open {
                                text::CLOSE_MEMBERS
                            } else {
                                text::SHOW_MEMBERS
                            })
                            .accessible_label(text::MEMBERS)
                            .selector("members-button")
                            .when(members_open, |button| {
                                button.bg(Hsla::from(colors.limestone_lo)).shadow_none()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.members_open = !this.members_open;
                                if this.members_open {
                                    // The side panel shows one thing.
                                    this.state.update(cx, |state, cx| {
                                        state.close_thread(cx);
                                        state.close_pins(cx);
                                        state.close_notices(cx);
                                        state.hide_search(cx);
                                        state.close_transcript(cx);
                                        state.close_followed_threads(cx);
                                        // A member is not told of every rule that lets
                                        // another person see the channel: the list is read
                                        // again each time it opens (ADR 0790).
                                        state.channel_viewers_shown(cx);
                                    });
                                }
                                cx.notify();
                            })),
                    )
                },
            )
            // The activity of the server, beside the search of the server (ADR 0742).
            .when_some(view.lists().filter(|_| call.is_none()), |header, lists| {
                header.child(self.render_activity_button(lists, false, cx))
            })
            .when(view.lists().is_some() && call.is_none(), |header| {
                header.child(self.render_search_field(compact, cx))
            })
            .when(!compact, |header| header.child(fit.end()))
    }

    /// The marker of a channel whose messages are permanent, with its explanation on
    /// hover and on focus (view J of the design, ADR 0402).
    fn render_permanent_marker(theme: &Theme) -> AnyElement {
        let colors = theme.colors;
        let ring = crate::ui::focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
        let about: SharedString = format!("{}{}", text::PERMANENT_ON, text::PERMANENT_ABOUT).into();
        div()
            .id("permanent-marker")
            .role(Role::Note)
            .aria_label(about.clone())
            .debug_selector(|| "permanent-marker".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(u(6.0))
            .h(u(26.0))
            .px(u(8.0))
            .rounded(u(theme.metrics.radius))
            .border_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.plaster))
            .typeface(theme.types.control_strong, theme)
            .text_size(u(13.0))
            .ink(colors.ink)
            .whitespace_nowrap()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |style| style.shadow(ring))
            .tooltip(tooltip(about))
            .child(icon(Icon::EditOff, 14.0, colors.terracotta_deep))
            .child(text::PERMANENT_MESSAGES)
            .into_any_element()
    }

    /// The recording of the call of this device in the header of its voice channel
    /// (ADR 0738): the mark with its time and the action that stops it, the action that
    /// starts one, and what happened to the last one. The `compact` form of the call
    /// window draws each action as an icon with its tooltip, and shortens the words of the
    /// mark, the flag of a failure and the sentence of a missing permission with an
    /// ellipsis where the place is too narrow (ADR 0772).
    pub(crate) fn render_recording_control(
        &mut self,
        control: &RecordingControl,
        theme: &Theme,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = theme.colors;
        let labelled = |button: Button, label: &'static str| {
            if compact { button } else { button.label(label) }
        };
        // "Record" starts at once in the spoken language that the server sets for its
        // recordings; the arrow beside it opens the languages for this recording
        // (ADR 0616).
        let offers_record = control.may_record
            && control.service != RecordingService::Unavailable
            && control.service != RecordingService::NoRecorder
            && matches!(
                control.state,
                RecordingShown::None | RecordingShown::Failed(_)
            );
        if matches!(self.layer, Layer::RecordLanguage) && (!offers_record || control.busy) {
            self.layer = Layer::None;
        }
        let languages = (matches!(self.layer, Layer::RecordLanguage) && offers_record)
            .then(|| self.render_record_languages(cx));
        let record = |title: &'static str, cx: &mut Context<Self>| {
            div()
                .relative()
                .flex()
                .flex_none()
                .gap(px(1.0))
                .child(
                    labelled(Button::new("start-recording"), text::RECORD)
                        .icon(Icon::Record)
                        .icon_colour(colors.cinnabar)
                        .tooltip(title)
                        .accessible_label(title)
                        .disabled(control.busy)
                        .selector("start-recording")
                        .on_click(self.call_listener(cx, |this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.start_recording(
                                    Some(
                                        junto_client_core::protocol::recording::DEFAULT_LANGUAGE
                                            .to_owned(),
                                    ),
                                    cx,
                                )
                            });
                        })),
                )
                .child(
                    Button::new("record-language")
                        .icon(Icon::ChevronDown)
                        .tooltip(text::transcripts::RECORD_IN_ANOTHER_LANGUAGE)
                        .accessible_label(text::transcripts::RECORD_IN_ANOTHER_LANGUAGE)
                        .disabled(control.busy)
                        .selector("record-language")
                        .px(u(6.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_record_languages(window, cx);
                        })),
                )
                .children(languages)
                .into_any_element()
        };
        // The record control is the same for every person in the call: disabled without
        // "record calls", without a sentence about the permission (ADR 0790).
        let forbidden = || {
            vec![
                labelled(Button::new("start-recording"), text::RECORD)
                    .icon(Icon::Record)
                    .tooltip(text::START_RECORDING)
                    .offer(&crate::ui::Offer::same_for_everyone(false))
                    .selector("start-recording")
                    .into_any_element(),
            ]
        };
        let away = || {
            vec![
                labelled(Button::new("start-recording"), text::RECORD)
                    .icon(Icon::Record)
                    .tooltip(text::RECORDINGS_AWAY)
                    .accessible_label(text::RECORDINGS_AWAY)
                    .disabled(true)
                    .selector("start-recording")
                    .into_any_element(),
            ]
        };
        match &control.state {
            RecordingShown::None if control.service == RecordingService::NoRecorder => Vec::new(),
            RecordingShown::None
                if control.may_record && control.service == RecordingService::Unavailable =>
            {
                away()
            }
            RecordingShown::None if control.may_record => vec![record(text::START_RECORDING, cx)],
            RecordingShown::None => forbidden(),
            // The mark keeps one width while the recording starts and runs, so the button
            // after it stays in place when "Cancel" becomes "Stop" (ADR 0730).
            RecordingShown::Starting => {
                let mut shown = vec![recording_mark_reserved(
                    format!("{} {}", text::RECORDING_MARK, text::RECORDING_STARTS).into(),
                    compact,
                    theme,
                )];
                // The control looks the same for everyone in the call and acts for a
                // person with "record calls" (ADR 0735).
                shown.push(
                    labelled(
                        Button::new("cancel-recording"),
                        text::transcripts::CANCEL_RECORDING,
                    )
                    .icon(Icon::Stop)
                    .icon_colour(colors.cinnabar)
                    .tooltip(text::transcripts::CANCEL_RECORDING_HELP)
                    .accessible_label(text::transcripts::CANCEL_RECORDING_HELP)
                    .disabled(control.busy || !control.may_record)
                    .selector("cancel-recording")
                    .on_click(self.call_listener(cx, |this, _, _, cx| {
                        this.state.update(cx, |state, cx| state.stop_recording(cx));
                    }))
                    .into_any_element(),
                );
                shown
            }
            RecordingShown::Running { elapsed, stopping } => {
                let mark: SharedString = match elapsed {
                    Some(elapsed) => text::recording_time(*elapsed).into(),
                    None => text::RECORDING_MARK.into(),
                };
                let mut shown = vec![recording_mark_reserved(mark, compact, theme)];
                let (label, help) = stop_action(*stopping);
                shown.push(
                    labelled(Button::new("stop-recording"), label)
                        .icon(Icon::Stop)
                        .icon_colour(colors.cinnabar)
                        .tooltip(help)
                        .accessible_label(help)
                        .disabled(*stopping || control.busy || !control.may_record)
                        .selector("stop-recording")
                        .on_click(self.call_listener(cx, |this, _, _, cx| {
                            this.state.update(cx, |state, cx| state.stop_recording(cx));
                        }))
                        .into_any_element(),
                );
                shown
            }
            RecordingShown::Failed(problem) => {
                let (strong, rest) =
                    text::recording_details(problem, self.state.read(cx).hour_cycle());
                let open = self.recording_details_open;
                let details = div()
                    .relative()
                    .flex()
                    .flex_none()
                    .child(
                        Button::new("recording-details")
                            .label(text::DETAILS)
                            .tooltip(text::RECORDING_DETAILS)
                            .selector("recording-details")
                            .on_click(cx.listener(|this, _, _, cx| {
                                // A click on the button of open details closes them: the
                                // press closed them, and the click does not open them.
                                if std::mem::take(&mut this.recording_details_closed_by_press) {
                                    return;
                                }
                                this.recording_details_open = !this.recording_details_open;
                                cx.notify();
                            })),
                    )
                    .when(open, |details| {
                        let line = format!("{strong}{rest}");
                        let copy = Self::value_copy_button(
                            "copy-recording-details",
                            text::COPY_DETAILS,
                            line.clone(),
                            cx,
                        );
                        details.child(
                            // The details stay inside the window at its least width
                            // (ADR 0731).
                            div().absolute().left_0().top(u(32.0)).child(deferred(
                                gpui::anchored().snap_to_window_with_margin(px(8.0)).child(
                                    div()
                                        .id("recording-details-text")
                                        .role(Role::Status)
                                        .aria_label(line.clone())
                                        .debug_selector(|| "recording-details-text".to_owned())
                                        .occlude()
                                        .w(u(340.0))
                                        .pt(u(8.0))
                                        .px(u(10.0))
                                        .pb(u(9.0))
                                        .rounded(u(theme.metrics.radius))
                                        .border_1()
                                        .border_color(Hsla::from(colors.rule))
                                        .bg(Hsla::from(colors.travertine_hi))
                                        .shadow(float_shadow(colors.shadow, 6.0, 16.0))
                                        .typeface(theme.types.small, theme)
                                        .line_height(u(17.0))
                                        .font_weight(gpui::FontWeight::NORMAL)
                                        .ink(colors.ink_2)
                                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                            this.recording_details_open = false;
                                            this.recording_details_closed_by_press = true;
                                            cx.notify();
                                        }))
                                        .flex()
                                        .items_start()
                                        .gap(u(6.0))
                                        .child(div().flex_1().min_w_0().child(
                                            StyledText::new(line).with_highlights([(
                                                0..strong.len(),
                                                gpui::HighlightStyle {
                                                    font_weight: Some(gpui::FontWeight::BOLD),
                                                    color: Some(Hsla::from(colors.ink)),
                                                    ..gpui::HighlightStyle::default()
                                                },
                                            )]),
                                        ))
                                        .child(
                                            div()
                                                .flex_none()
                                                .debug_selector(|| {
                                                    "copy-recording-details".to_owned()
                                                })
                                                .child(copy),
                                        ),
                                ),
                            )),
                        )
                    })
                    .into_any_element();
                let mut shown = vec![
                    div()
                        .id("recording-failed")
                        .role(Role::Status)
                        .aria_label(text::recording_flag(problem))
                        .debug_selector(|| "recording-failed".to_owned())
                        .map(|failed| {
                            if compact {
                                failed.flex().min_w_0()
                            } else {
                                failed.flex_none()
                            }
                        })
                        .child(
                            Flag::new(FlagKind::Error, text::recording_flag(problem))
                                .icon(Icon::Warning)
                                .when(compact, Flag::shrinks),
                        )
                        .into_any_element(),
                    details,
                ];
                match control.service {
                    RecordingService::NoRecorder => {}
                    RecordingService::Unavailable if control.may_record => shown.extend(away()),
                    _ if control.may_record => {
                        shown.push(record(text::START_NEW_RECORDING, cx));
                    }
                    _ => {}
                }
                shown
            }
        }
    }

    /// The notices about the one call of this client: the rules of the call, how the last
    /// join or call ended, a share that ended by itself, and a request for a recording
    /// that the server did not take. The main window and the call window draw them.
    pub(crate) fn render_call_notices(
        &mut self,
        view: &ShellView,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // How the last join or call ended. The notice concerns the one call of this
        // client, so it is shown whatever server is selected.
        let call_notice = view.call_notice.as_ref().map(|notice| {
            div()
                .flex_none()
                .px(u(16.0))
                .pt(u(10.0))
                .child(
                    Notice::new(text::call_notice(notice))
                        .icon(Icon::Warning)
                        .selector("call-notice")
                        .action(
                            Button::new("dismiss-call-notice")
                                .label(text::DISMISS)
                                .selector("dismiss-call-notice")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.state
                                        .update(cx, |state, _| state.dismiss_call_notice());
                                })),
                        ),
                )
                .into_any_element()
        });
        // The share of this device that ended by itself, and a request for a recording that
        // the server did not take. Both concern the one call of this client.
        let share_notice = view.share_notice.as_ref().map(|notice| {
            let generation = notice.generation;
            div()
                .flex_none()
                .px(u(16.0))
                .pt(u(10.0))
                .child(
                    Notice::new(text::capture_notice(
                        notice,
                        view.call
                            .as_ref()
                            .map_or(junto_client_core::protocol::call::MAX_SHARES, |call| {
                                call.share_limit
                            }),
                    ))
                    .icon(Icon::Warning)
                    .selector("share-notice")
                    .action(
                        Button::new("dismiss-share-notice")
                            .label(text::DISMISS)
                            .selector("dismiss-share-notice")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.dismiss_share_notice(generation, cx)
                                });
                            })),
                    ),
                )
                .into_any_element()
        });
        let pending = self.state.read(cx).pending().clone();
        let recording_notice = pending.recording_failed.as_ref().map(|reason| {
            div()
                .flex_none()
                .px(u(16.0))
                .pt(u(10.0))
                .child(
                    Notice::error(text::recording_request_failed(reason))
                        .selector("recording-error")
                        .action(
                            Button::new("dismiss-recording-error")
                                .label(text::DISMISS)
                                .selector("dismiss-recording-error")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.state
                                        .update(cx, |state, cx| state.dismiss_recording_error(cx));
                                })),
                        ),
                )
                .into_any_element()
        });
        let rules = self.render_call_rule_notices(view, cx);
        let about_call = || {
            rules
                .into_iter()
                .chain(call_notice)
                .chain(share_notice)
                .chain(recording_notice)
        };
        about_call().collect()
    }

    /// The notices above the content: how the last call ended, and the recoveries that
    /// this device has not acknowledged (ADR 0118). A recovery notice goes only when the
    /// person presses its button.
    fn render_notices(
        &mut self,
        view: &ShellView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut notices = self.render_call_notices(view, cx);
        if let Some(refusal) = self.state.read(cx).message_link_refusal() {
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(
                        Notice::error(refusal)
                            .selector("message-link-unavailable")
                            .action(
                                Button::new("dismiss-message-link")
                                    .label(text::CLOSE)
                                    .selector("dismiss-message-link")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.update(cx, |state, cx| {
                                            state.dismiss_message_link_refusal(cx)
                                        })
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let pending = self.state.read(cx).pending().clone();
        let Some(server) = &view.selected else {
            return notices;
        };
        let server_id = server.id;
        let owner = self.state.read(cx).owner(server_id);
        notices.extend(
            server
                .recoveries
                .iter()
                .enumerate()
                .map(|(index, recovery)| {
                    let recovery_id = recovery.id;
                    let sending = pending.acknowledges(owner, recovery_id);
                    div()
                        .flex_none()
                        .px(u(16.0))
                        .pt(u(10.0))
                        .child(
                            Notice::new(text::recovery(
                                &server.name,
                                &recovery_time(recovery, self.state.read(cx).hour_cycle()),
                                recovery.performed_by.is_none(),
                            ))
                            .icon(Icon::Warning)
                            .selector("recovery-notice")
                            .action(
                                Button::new(("recovery-seen", index))
                                    .kind(ButtonKind::Primary)
                                    .label(if sending {
                                        text::RECOVERY_SENDING
                                    } else {
                                        text::RECOVERY_SEEN
                                    })
                                    .disabled(sending)
                                    .selector("recovery-seen")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.state.update(cx, |state, cx| {
                                            state.acknowledge_recovery(server_id, recovery_id, cx);
                                        });
                                    })),
                            ),
                        )
                        .into_any_element()
                }),
        );
        // The private moderation notices of the account (ADR 0120).
        notices.extend(server.moderation.iter().map(|line| {
            let notice_id = line.id;
            let mut notice = Notice::new(text::moderation_notice(line))
                .icon(Icon::Warning)
                .selector("moderation-notice");
            if line.dismissable {
                notice = notice.action(
                    Button::new(("moderation-seen", notice_id.as_u128() as u64))
                        .label(text::DISMISS)
                        .selector("moderation-seen")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.put_moderation_notice_away(server_id, notice_id, cx);
                            });
                        })),
                );
            }
            div()
                .flex_none()
                .px(u(16.0))
                .pt(u(10.0))
                .debug_selector(move || format!("moderation-notice:{notice_id}"))
                .child(notice)
                .into_any_element()
        }));
        if let Some(error) = &server.moderation_failed {
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(Notice::error(error.clone()).selector("moderation-away-failed"))
                    .into_any_element(),
            );
        }
        if let Some(error) = pending
            .remove_failed
            .get(&server_id)
            .filter(|_| view.workspace().is_some())
        {
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(Notice::error(error.clone()).selector("remove-error"))
                    .into_any_element(),
            );
        }
        if server.account_changed {
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(
                        Notice::new(text::ACCOUNT_CHANGED)
                            .icon(Icon::Warning)
                            .selector("account-changed"),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = pending.acknowledge_failure(owner) {
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(Notice::error(error.to_owned()).selector("recovery-error"))
                    .into_any_element(),
            );
        }
        let _ = theme;
        // A direct conversation that the server did not open, unless the member list
        // beside the conversation states it at the member (ADR 0741). It comes after the
        // other notices, so that its arrival and its end move none of them (ADR 0730).
        if let Some(lists) = view.lists()
            && let Some(refusal) = &lists.conversation_refused
            && !self.refusal_at_member(view, refusal.account_id)
        {
            let account_id = refusal.account_id;
            let asked = lists.conversation_asked == Some(account_id);
            notices.push(
                div()
                    .flex_none()
                    .px(u(16.0))
                    .pt(u(10.0))
                    .child(
                        Notice::error(text::conversation_not_opened(
                            refusal.name.as_deref().unwrap_or(text::UNKNOWN_PERSON),
                            &refusal.reason,
                        ))
                        .selector("conversation-refused-notice")
                        .action(
                            div()
                                .flex()
                                .gap(u(6.0))
                                .child(
                                    Button::new("conversation-retry")
                                        .label(text::TRY_AGAIN)
                                        .icon(Icon::Retry)
                                        .disabled(asked)
                                        .selector("conversation-retry")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.state.update(cx, |state, cx| {
                                                state.open_conversation(server_id, account_id, cx);
                                            });
                                        })),
                                )
                                .child(
                                    Button::new("conversation-refusal-close")
                                        .kind(ButtonKind::Ghost)
                                        .label(text::DISMISS)
                                        .disabled(asked)
                                        .selector("conversation-refusal-close")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.state.update(cx, |state, cx| {
                                                state.dismiss_conversation_refusal(cx);
                                            });
                                        })),
                                ),
                        ),
                    )
                    .into_any_element(),
            );
        }
        notices
    }

    /// The state of a server that shows no lists, with the actions that the state accepts.
    fn render_server_state(
        &mut self,
        server: &SelectedServer,
        cx: &mut Context<Self>,
    ) -> StatePanel {
        let server_id = server.id;
        let busy = server.busy || self.state.read(cx).cancels_request(server_id);
        let error: Option<SharedString> = server
            .error
            .as_ref()
            .map(|error| text::flow_error(error).into())
            .or_else(|| {
                self.state
                    .read(cx)
                    .pending()
                    .remove_failed
                    .get(&server_id)
                    .cloned()
                    .map(SharedString::from)
            });
        let check = |label: &'static str, cx: &mut Context<Self>| {
            Button::new("check-server")
                .label(label)
                .icon(Icon::Retry)
                .disabled(busy)
                .selector("check-server")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.connect(server_id, cx));
                }))
        };
        let remove = |cx: &mut Context<Self>| {
            Button::new("remove-server")
                .label(text::REMOVE_SERVER)
                .icon(Icon::Trash)
                .selector("remove-server")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_layer(Layer::ConfirmRemove(server_id), window, cx);
                }))
        };
        let forget = |cx: &mut Context<Self>| {
            Button::new("forget-account")
                .label(text::FORGET_ACCOUNT)
                .selector("forget-account")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_layer(Layer::ConfirmForget(server_id), window, cx);
                }))
        };
        let panel = match &server.status {
            ServerStatus::Ready
            | ServerStatus::Reconnecting
            | ServerStatus::Standby
            | ServerStatus::Connecting => {
                StatePanel::new(text::CONNECTING_TITLE, text::CONNECTING).selector("connecting")
            }
            ServerStatus::Unreachable => {
                // macOS refused the connection to a server on the local network (ADR 0708).
                let local = self
                    .state
                    .read(cx)
                    .client()
                    .server(server_id)
                    .is_some_and(|handle| handle.local_network_refused());
                let permission = if local {
                    self.permission_button(
                        "server-local-network-permission-action",
                        crate::permissions::Permission::LocalNetwork,
                        cx,
                    )
                } else {
                    None
                };
                let sentence: SharedString = if local {
                    let system = self.state.read(cx).permission_system();
                    crate::text::permissions::state(
                        system,
                        crate::permissions::Permission::LocalNetwork,
                        crate::permissions::Access::Refused,
                    )
                    .into()
                } else {
                    text::UNREACHABLE.into()
                };
                let panel = StatePanel::new(text::UNREACHABLE_TITLE, sentence)
                    .icon(Icon::Warning)
                    .selector("unreachable");
                match permission {
                    Some(button) => panel.action(button),
                    None => panel,
                }
                .action(check(text::TRY_AGAIN, cx))
                .action(remove(cx))
            }
            ServerStatus::LoggedOut => StatePanel::new(text::LOGGED_OUT_TITLE, text::LOGGED_OUT)
                .icon(Icon::Warning)
                .selector("logged-out")
                .action(check(text::TRY_AGAIN, cx))
                .action(remove(cx)),
            ServerStatus::LoggedOutByPerson => {
                StatePanel::new(text::LOGGED_OUT_BY_PERSON_TITLE, text::LOGGED_OUT_BY_PERSON)
                    .selector("logged-out-by-person")
                    .action(
                        Button::new("log-in")
                            .kind(ButtonKind::Primary)
                            .label(text::LOG_IN)
                            .selector("log-in")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state
                                    .update(cx, |state, cx| state.log_in(server_id, cx));
                            })),
                    )
                    .action(remove(cx))
            }
            ServerStatus::WaitingForApproval { name } => {
                let panel = StatePanel::new(
                    text::REQUEST_SENT_TITLE,
                    text::request_sent(&server.name, name),
                )
                .icon(Icon::Clock)
                .selector("waiting-for-approval")
                .action(check(text::CHECK_AGAIN, cx))
                .action(
                    Button::new("cancel-request")
                        .label(text::CANCEL_REQUEST)
                        .selector("cancel-request")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state
                                .update(cx, |state, cx| state.cancel_request(server_id, cx));
                        })),
                );
                // A request that the server could not be told to withdraw is given up on
                // this device only when the person asks (ADR 0712).
                if error.is_some() && !busy {
                    panel
                        .after_actions([div()
                            .mt(u(12.0))
                            .child(Notice::new(text::SERVER_NOT_TOLD).selector("server-not-told"))
                            .into_any_element()])
                        .action(
                            Button::new("cancel-request-here")
                                .label(text::CANCEL_REQUEST_HERE)
                                .selector("cancel-request-here")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.cancel_request_here(server_id, cx)
                                    });
                                })),
                        )
                } else {
                    panel
                }
            }
            ServerStatus::WaitingForLink { code } => StatePanel::new(
                text::WAITING_FOR_LINK_TITLE,
                format!("{} {}", text::WAITING_FOR_LINK, text::link_code(code)),
            )
            .icon(Icon::Clock)
            .selector("waiting-for-link")
            .action(check(text::CHECK_AGAIN, cx))
            .action(forget(cx)),
            ServerStatus::NoAccount(notice) => {
                let (title, sentence) = text::no_account(*notice);
                StatePanel::new(title, sentence)
                    .selector("no-account")
                    .action(
                        Button::new("join-server")
                            .kind(ButtonKind::Primary)
                            .label(text::JOIN_THIS_SERVER)
                            .selector("join-server")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_join_for(server_id, window, cx);
                            })),
                    )
                    .action(remove(cx))
            }
            ServerStatus::Banned => StatePanel::new(text::BANNED_TITLE, text::BANNED)
                .icon(Icon::Warning)
                .selector("banned")
                .action(check(text::TRY_AGAIN, cx))
                .action(forget(cx))
                .action(remove(cx)),
            ServerStatus::Inactive => StatePanel::new(text::INACTIVE_TITLE, text::INACTIVE)
                .selector("inactive")
                .action(
                    Button::new("return-to-server")
                        .kind(ButtonKind::Primary)
                        .label(text::RETURN_WITH_CODE)
                        .selector("return-to-server")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_join_for(server_id, window, cx);
                        })),
                )
                .action(remove(cx)),
            ServerStatus::Deleted => StatePanel::new(text::DELETED_TITLE, text::DELETED)
                .icon(Icon::Warning)
                .selector("deleted")
                .action(remove(cx)),
            ServerStatus::Incompatible(reason) => {
                let (title, detail) = text::incompatibility(*reason);
                let detail = self.incompatibility_detail(*reason, detail, cx);
                StatePanel::new(title, detail)
                    .icon(Icon::Warning)
                    .selector("incompatible")
                    .action(check(text::TRY_AGAIN, cx))
                    .action(remove(cx))
            }
            ServerStatus::OtherServer => {
                StatePanel::new(text::OTHER_SERVER_TITLE, text::OTHER_SERVER)
                    .icon(Icon::Warning)
                    .selector("other-server")
                    .action(check(text::TRY_AGAIN, cx))
                    .action(remove(cx))
            }
        };
        // A failure of the last action is shown with every state except a wait that the
        // application repeats by itself.
        let shows_error = !matches!(server.status, ServerStatus::Connecting);
        panel.error(error.filter(|_| shows_error))
    }

    /// The side panel shows the member list with this account, which states the refusal of
    /// its conversation at its row.
    fn refusal_at_member(&self, view: &ShellView, account_id: AccountId) -> bool {
        let Some(lists) = view.lists() else {
            return false;
        };
        let Some(workspace) = &lists.workspace else {
            return false;
        };
        self.members_open
            && lists.call.is_none()
            && lists.notices.is_none()
            && workspace.thread.is_none()
            && workspace.pins.is_none()
            && workspace.transcript.is_none()
            && workspace.search.is_none()
            && matches!(&workspace.members, Members::Loaded(members)
                if members.iter().any(|member| member.account_id == account_id && self.member_search.matches(member)))
    }

    /// The member list of a shown channel asks for the people who can see the channel, which
    /// only the server knows (ADR 0790).
    pub(crate) fn members_follow(&mut self, view: &ShellView, cx: &mut Context<Self>) {
        if !self.members_open
            || view
                .lists()
                .is_some_and(|lists| lists.conversation.is_some())
        {
            return;
        }
        let Some(server_id) = view.selected.as_ref().map(|server| server.id) else {
            return;
        };
        let Some(workspace) = view.workspace() else {
            return;
        };
        let Some(channel_id) = workspace.channel.as_ref().map(|channel| channel.id) else {
            return;
        };
        if workspace.viewers.is_none() || workspace.viewers_stale {
            let state = self.state.clone();
            cx.defer(move |cx| {
                state.update(cx, |state, cx| {
                    state.read_channel_viewers(server_id, channel_id, cx)
                });
            });
        }
    }

    /// The members of the shown workspace in the side panel. Without a workspace the panel
    /// states that there is none, so that the main area keeps its width (ADR 0730).
    fn render_members(
        &mut self,
        lists: &ServerLists,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A group conversation shows its own people (ADR 0741).
        if let Some(group) = lists
            .conversation
            .as_ref()
            .filter(|conversation| conversation.account_id.is_none())
            && let Some(owner) = self
                .view
                .as_ref()
                .and_then(|view| view.selected.as_ref())
                .and_then(|server| self.state.read(cx).server(server.id))
                .and_then(|server| server.owner())
        {
            return self.render_group_people(owner, group.id, window, cx);
        }
        let workspace = lists.workspace.as_ref();
        let colors = theme.colors;
        // In a channel the list holds the people who can see the channel (ADR 0790).
        let channel = workspace
            .filter(|_| lists.conversation.is_none())
            .and_then(|workspace| workspace.channel.as_ref());
        // Until the server listed them, the list of a channel is being read.
        let viewers = channel.map(|_| {
            workspace
                .and_then(|workspace| workspace.viewers.clone())
                .unwrap_or(crate::state::view::Viewers::Reading)
        });
        let title: SharedString = match channel {
            Some(channel) => text::members_of(&channel.name).into(),
            None => text::MEMBERS.into(),
        };
        let header = SideHeader::new(title)
            .title_bar()
            .icon(Icon::People)
            .note(
                workspace
                    .map(|workspace| workspace.name.clone())
                    .unwrap_or_default(),
            )
            .trailing(
                Button::new("close-members")
                    .kind(ButtonKind::Ghost)
                    .icon(Icon::X)
                    .tooltip(text::CLOSE_MEMBERS)
                    .selector("close-members")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.members_open = false;
                        cx.notify();
                    })),
            );
        let note = |text: &'static str| {
            div()
                .px(u(14.0))
                .pt(u(12.0))
                .typeface(theme.types.small, theme)
                .ink(colors.ink_2)
                .child(text)
        };
        let Some(members) = workspace.map(|workspace| &workspace.members) else {
            return self.side_panel(
                header,
                note(text::NO_WORKSPACE_MEMBERS)
                    .debug_selector(|| "no-workspace-members".to_owned())
                    .into_any_element(),
                theme,
                cx,
            );
        };
        let body: AnyElement = match (members, viewers.as_ref()) {
            (_, Some(crate::state::view::Viewers::Failed)) => div()
                .flex()
                .flex_col()
                .gap(u(8.0))
                .px(u(14.0))
                .pt(u(12.0))
                .child(Notice::error(text::VIEWERS_FAILED).selector("viewers-failed"))
                .child(
                    div().flex().child(
                        Button::new("reload-viewers")
                            .label(text::TRY_AGAIN)
                            .icon(Icon::Retry)
                            .selector("reload-viewers")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let view = this.state.read(cx).view();
                                let target = view.selected.as_ref().map(|server| server.id).zip(
                                    view.workspace()
                                        .and_then(|workspace| workspace.channel.as_ref())
                                        .map(|channel| channel.id),
                                );
                                if let Some((server_id, channel_id)) = target {
                                    this.state.update(cx, |state, cx| {
                                        state.read_channel_viewers(server_id, channel_id, cx)
                                    });
                                }
                            })),
                    ),
                )
                .into_any_element(),
            (Members::NotLoaded | Members::Loading, _)
            | (_, Some(crate::state::view::Viewers::Reading)) => {
                note(text::MEMBERS_LOADING).into_any_element()
            }
            (Members::Failed, _) => div()
                .flex()
                .flex_col()
                .gap(u(8.0))
                .px(u(14.0))
                .pt(u(12.0))
                .child(Notice::error(text::MEMBERS_FAILED).selector("members-failed"))
                .child(
                    div().flex().child(
                        Button::new("reload-members")
                            .label(text::TRY_AGAIN)
                            .icon(Icon::Retry)
                            .selector("reload-members")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.reload_members(cx));
                            })),
                    ),
                )
                .into_any_element(),
            (Members::Loaded(members), seeing) => {
                let seeing = match seeing {
                    Some(crate::state::view::Viewers::Read(seeing)) => Some(seeing.clone()),
                    _ => None,
                };
                let shown: Rc<Vec<_>> = Rc::new(
                    members
                        .iter()
                        .filter(|member| {
                            seeing
                                .as_ref()
                                .is_none_or(|seeing| seeing.contains(&member.account_id))
                        })
                        .filter(|member| self.member_search.matches(member))
                        .cloned()
                        .collect(),
                );
                if shown.is_empty() && self.member_search.active() {
                    note(text::NO_MEMBER_FOUND)
                        .debug_selector(|| "member-search-empty".to_owned())
                        .into_any_element()
                } else {
                    self.member_list(shown, lists, cx)
                }
            }
        };
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex_none()
                    .px(u(14.))
                    .pt(u(12.))
                    .pb(u(8.))
                    .child(self.member_search_field(cx)),
            )
            .child(body)
            .into_any_element();
        self.side_panel(header, body, theme, cx)
    }

    /// The member list of the side panel. It lays out only the rows in view, so a
    /// workspace of hundreds of members costs no more per frame than a few (before,
    /// 601 members took 181 ms of each frame).
    fn member_list(
        &mut self,
        rows: Rc<Vec<MemberRow>>,
        lists: &ServerLists,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme(cx).colors;
        let mut sections: Vec<(
            Option<crate::state::role_appearance::MemberGroup>,
            Vec<usize>,
        )> = Vec::new();
        for (index, member) in rows.iter().enumerate() {
            if sections
                .last()
                .is_none_or(|(group, _)| group != &member.group)
            {
                sections.push((member.group.clone(), Vec::new()));
            }
            if let Some((_, members)) = sections.last_mut() {
                members.push(index);
            }
        }
        if sections.is_empty() {
            sections.push((None, Vec::new()));
        }
        let mut entries = Vec::new();
        for (group, members) in sections {
            entries.push(Err((group, members.len())));
            entries.extend(members.into_iter().map(Ok));
        }
        if self.member_rows.as_ref() != Some(&rows) {
            super::changed_rows(&self.members_list, entries.len() + 1);
            self.member_rows = Some(rows.clone());
        }
        if self.member_search.take_scroll_reset() {
            self.members_list.scroll_to(gpui::ListOffset::default());
        }
        let server_id = self
            .view
            .as_ref()
            .and_then(|view| view.selected.as_ref())
            .map(|server| server.id);
        let refused = lists.conversation_refused.clone();
        let asked = lists.conversation_asked;
        let render = cx.processor(move |this: &mut Self, index: usize, window, cx| {
            match entries.get(index) {
                Some(Err((group, count))) => {
                    let label = group
                        .as_ref()
                        .map_or_else(|| text::MEMBERS.to_owned(), |group| group.name.clone());
                    div()
                        .w_full()
                        .debug_selector(move || format!("member-group:{label}"))
                        .child(
                            SectionLabel::new(group.as_ref().map_or_else(
                                || text::MEMBERS.to_owned(),
                                |group| group.name.clone(),
                            ))
                            .count(*count)
                            .role_color(group.as_ref().and_then(|group| group.color)),
                        )
                        .into_any_element()
                }
                Some(Ok(member_index)) => div()
                    .w_full()
                    .child(this.member_row(
                        *member_index,
                        &rows[*member_index],
                        server_id,
                        (refused.as_ref(), asked),
                        window,
                        cx,
                    ))
                    .into_any_element(),
                None => div().w_full().h(u(4.0)).into_any_element(),
            }
        });
        let state = self.members_list.clone();
        div()
            .id("member-list")
            .debug_selector(|| "member-list".to_owned())
            .role(Role::List)
            .aria_label(text::MEMBERS)
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(gpui::list(state.clone(), render).size_full())
            .child(crate::ui::area("member-list"))
            .child(
                div().absolute().inset_0().child(
                    gpui_base::Scrollbar::vertical(&state)
                        .viewport_from_layout()
                        .mode(gpui_base::ScrollbarMode::Always)
                        .styles(move |styles| {
                            let thumb = Hsla::from(colors.rule);
                            let held = Hsla::from(colors.ink_3);
                            styles
                                .track(|track| track.bg(gpui::transparent_black()).width(px(10.0)))
                                .track_hover(|track| track.bg(gpui::transparent_black()))
                                .track_active(|track| track.bg(gpui::transparent_black()))
                                .thumb(|bar| {
                                    bar.bg(thumb).width(px(4.0)).radius(px(2.0)).inset(px(3.0))
                                })
                                .thumb_hover(|bar| bar.bg(held))
                                .thumb_active(|bar| bar.bg(held))
                        }),
                ),
            )
            .into_any_element()
    }

    /// One row of the member list.
    fn member_row(
        &mut self,
        index: usize,
        member: &MemberRow,
        server_id: Option<ServerId>,
        conversation: (Option<&ConversationRefusal>, Option<AccountId>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (refused, asked) = conversation;
        let theme = theme(cx);
        let colors = theme.colors;
        let faces = self.shown_faces();
        let detail: SharedString = member.roles.join(" · ").into();
        let mut offset = 0;
        let role_marks: Vec<_> = member
            .roles
            .iter()
            .zip(&member.role_colors)
            .filter_map(|(name, color)| {
                let start = offset;
                offset += name.len() + " · ".len();
                color.map(|color| {
                    (
                        start..start + name.len(),
                        gpui::HighlightStyle {
                            color: Some(crate::theme::role_name_ink(color, &theme).into()),
                            ..Default::default()
                        },
                    )
                })
            })
            .collect();
        let account_id = member.account_id;
        let owner = server_id.and_then(|id| self.state.read(cx).server(id)?.owner());
        let context = owner
            .zip(
                self.view
                    .as_ref()
                    .and_then(|view| view.workspace())
                    .map(|workspace| workspace.id),
            )
            .map(|(owner, workspace)| {
                self.identity_context(
                    owner,
                    super::account_menus::AccountTarget {
                        account_id,
                        name: member.name.clone(),
                        departed: false,
                    },
                    super::account_menus::AccountSource::Members(workspace),
                )
            });
        let focus = crate::ui::row_focus(
            SharedString::from(format!("member-actions:{owner:?}:{account_id}")),
            window,
            cx,
        );
        let focused = focus.is_focused(window);
        let (row, mut actions) = crate::ui::collect_actions(|| {
            if let Some(open) = &context {
                self.register_identity_actions(open, cx);
            }
            let write = (!member.is_self).then(|| {
                div()
                    .flex_none()
                    .debug_selector(move || format!("message-member:{account_id}"))
                    .child(
                        Button::new(SharedString::from(format!(
                            "message-member:{owner:?}:{account_id}"
                        )))
                        .kind(ButtonKind::Ghost)
                        .icon(Icon::Chat)
                        .tooltip(text::MESSAGE_PERSON)
                        .accessible_label(text::MESSAGE_PERSON)
                        .disabled(asked == Some(account_id))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(server_id) = server_id else {
                                return;
                            };
                            this.state.update(cx, |state, cx| {
                                if owner.is_some() && state.owner(server_id) == owner {
                                    state.open_conversation(server_id, account_id, cx);
                                }
                            });
                        })),
                    )
            });
            let refusal = refused
                .filter(|refusal| refusal.account_id == account_id)
                .map(|refusal| {
                    div()
                        .debug_selector(|| "conversation-refused".to_owned())
                        .typeface(theme.types.small, &theme)
                        .line_height(u(17.0))
                        .ink(colors.cinnabar_ink)
                        .child(SharedString::from(refusal.reason.clone()))
                });
            div()
                .id(SharedString::from(format!("member:{owner:?}:{account_id}")))
                .role(Role::ListItem)
                .aria_label(member.name.clone())
                .debug_selector(move || format!("member-row:{account_id}"))
                .flex()
                .flex_none()
                .gap(u(10.0))
                .pt(u(7.0))
                .pb(u(8.0))
                .pl(u(14.0))
                .pr(u(12.0))
                .when(index > 0, |row| {
                    row.border_t_1().border_color(Hsla::from(colors.rule_soft))
                })
                .child(div().mt(u(2.0)).child(super::people::avatar_of(
                    &faces,
                    member.account_id,
                    &member.name,
                    member.pictured,
                    30.0,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(7.0))
                                .line_height(u(19.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .typeface(theme.types.name, &theme)
                                        .line_height(u(19.0))
                                        .ink(colors.ink)
                                        .child(super::people::person_name(
                                            &faces,
                                            account_id,
                                            member.name.clone(),
                                            "member-name",
                                        )),
                                )
                                .when(member.is_self, |line| {
                                    line.child(
                                        div()
                                            .flex_none()
                                            .typeface(theme.types.small, &theme)
                                            .ink(colors.ink_2)
                                            .child(text::YOU),
                                    )
                                }),
                        )
                        // The status text of the person, with the status (ADR 0401).
                        .when_some(
                            faces.status_text(account_id).map(text::label),
                            |column, status| {
                                column.child(
                                    div()
                                        .debug_selector(move || {
                                            format!("member-status-text:{account_id}")
                                        })
                                        .typeface(theme.types.small, &theme)
                                        .line_height(u(18.0))
                                        .ink(colors.ink)
                                        .truncate()
                                        .child(status),
                                )
                            },
                        )
                        .when(!detail.is_empty(), |column| {
                            column.child(
                                div()
                                    .typeface(theme.types.small, &theme)
                                    .line_height(u(18.0))
                                    .ink(colors.ink_2)
                                    .truncate()
                                    .child(
                                        gpui::StyledText::new(detail).with_highlights(role_marks),
                                    ),
                            )
                        })
                        .children(refusal),
                )
                .children(write)
        });
        let mut labels = std::collections::HashSet::new();
        actions.retain(|action| labels.insert(action.label.clone()));
        if let Some(open) = context {
            self.guard_identity_actions(open, &mut actions, cx);
        } else {
            actions.clear();
        }
        let ring = crate::ui::focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
        let row = row
            .track_focus(&focus)
            .focus_visible(move |style| style.shadow(ring));
        crate::ui::bind_row_action_menu(
            row,
            SharedString::from(format!("member-actions:{owner:?}:{account_id}")),
            crate::ui::RowMenu::end(focused),
            actions,
            window,
            cx,
        )
        .into_any_element()
    }

    /// The side panel of the members with its header and its body.
    fn side_panel(
        &self,
        header: SideHeader,
        body: AnyElement,
        theme: &Theme,
        cx: &App,
    ) -> AnyElement {
        let colors = theme.colors;
        let width = self.panel_width(Panel::Members, theme.metrics.side_panel_width, cx);
        div()
            .id("side-panel")
            .role(Role::Complementary)
            .aria_label(text::MEMBERS)
            .debug_selector(|| "side-panel".to_owned())
            .flex()
            .flex_col()
            .flex_none()
            .w(u(width))
            .h_full()
            .bg(Hsla::from(colors.plaster))
            .border_l_1()
            .border_color(Hsla::from(colors.rule))
            .child(header)
            .child(body)
            .into_any_element()
    }
}

/// The mark of a recording that runs: the mark with its time on cinnabar, and beside it the
/// statement that every person in the call sees it (ADR 0601).
fn recording_mark(mark: SharedString, theme: &Theme) -> AnyElement {
    recording_mark_in(mark, false, false, theme)
}

/// The Stop action of a running recording: its label in the wide form, and the text of its
/// tooltip and accessible label. While the recording is stopping, the disabled action states it.
fn stop_action(stopping: bool) -> (&'static str, &'static str) {
    if stopping {
        (text::STOPPING, text::RECORDING_STOPS)
    } else {
        (text::STOP_RECORDING, text::STOP_RECORDING)
    }
}

/// The mark of the recording of the call of this device. Its time part is as wide as the
/// widest text that it shows, "REC starting…" or "REC 00:00:00", in the type of the mark:
/// both texts are laid out in it without height.
/// With `shrinks` the words after the time end with an ellipsis where the place is too
/// narrow, and the time keeps its width.
fn recording_mark_reserved(mark: SharedString, shrinks: bool, theme: &Theme) -> AnyElement {
    recording_mark_in(mark, true, shrinks, theme)
}

fn recording_mark_in(
    mark: SharedString,
    reserved: bool,
    shrinks: bool,
    theme: &Theme,
) -> AnyElement {
    let colors = theme.colors;
    let widths = [
        format!("{} {}", text::RECORDING_MARK, text::RECORDING_STARTS),
        text::recording_time(std::time::Duration::ZERO),
    ];
    let text = div().flex().flex_col().child(mark).when(reserved, |text| {
        text.children(
            widths
                .into_iter()
                .map(|width| div().h_0().overflow_hidden().child(width)),
        )
    });
    div()
        .id("recording-indicator")
        .role(Role::Status)
        .aria_label(text::RECORDING_RUNS)
        .debug_selector(|| "recording-indicator".to_owned())
        .tooltip(tooltip(text::RECORDING_TIME))
        .flex()
        .map(|indicator| {
            if shrinks {
                indicator.min_w_0()
            } else {
                indicator.flex_none()
            }
        })
        .items_center()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(u(7.0))
                .h(u(28.0))
                .pl(u(8.0))
                .pr(u(9.0))
                .rounded_l(u(theme.metrics.radius))
                .bg(Hsla::from(colors.cinnabar))
                .typeface(theme.types.mono_mark, theme)
                .text_size(u(13.0))
                .ink(colors.on_terracotta)
                .whitespace_nowrap()
                .child(
                    div()
                        .size(u(9.0))
                        .rounded_full()
                        .bg(Hsla::from(colors.on_terracotta)),
                )
                .child(text),
        )
        .child(
            div()
                .flex()
                .items_center()
                .h(u(28.0))
                .px(u(9.0))
                .rounded_r(u(theme.metrics.radius))
                .border_1()
                .border_l_0()
                .border_color(Hsla::from(colors.cinnabar_wash_rule))
                .bg(Hsla::from(colors.cinnabar_wash))
                .typeface(theme.types.small, theme)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .ink(colors.cinnabar_ink)
                .whitespace_nowrap()
                .map(|words| {
                    if shrinks {
                        words
                            .min_w_0()
                            .overflow_hidden()
                            .child(div().min_w_0().truncate().child(text::RECORDING_VISIBLE))
                    } else {
                        words.child(text::RECORDING_VISIBLE)
                    }
                }),
        )
        .into_any_element()
}

/// The state of the call of a voice channel in the header of the main area, for a person
/// outside the call: recording, meeting mode, the lock and the count.
fn voice_header_states(voice: &VoiceState, theme: &Theme) -> Vec<AnyElement> {
    let mut states = Vec::new();
    if voice.recording {
        states.push(recording_mark(text::RECORDING_MARK.into(), theme));
    }
    states.extend(voice_room_states(voice, theme));
    states
}

/// The state of the room of a voice channel: meeting mode, the lock and the count.
fn voice_room_states(voice: &VoiceState, theme: &Theme) -> Vec<AnyElement> {
    let colors = theme.colors;
    let state = |shown: Icon, label: SharedString| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(6.0))
            .h(u(28.0))
            .px(u(4.0))
            .typeface(theme.types.control_strong, theme)
            .ink(colors.ink)
            .whitespace_nowrap()
            .child(icon(shown, 15.0, colors.ink_2))
            .child(label)
            .into_any_element()
    };
    let mut states = Vec::new();
    if voice.meeting {
        states.push(state(Icon::Hand, text::MEETING_MODE.into()));
    }
    if voice.locked {
        states.push(state(Icon::Lock, text::LOCKED_STATE.into()));
    }
    if let (Some(limit), false) = (voice.user_limit, voice.hidden) {
        states.push(state(
            Icon::People,
            text::occupancy(voice.occupants.len(), limit, voice.full).into(),
        ));
    }
    states
}

impl Shell {
    /// The call of this device offers "Record" now: a person who may record sees it while
    /// no recording starts or runs.
    pub(crate) fn records_now(&self, view: &ShellView) -> bool {
        view.lists()
            .and_then(|lists| lists.call.as_ref())
            .and_then(|panel| panel.recording())
            .is_some_and(|recording| {
                recording.may_record
                    && !matches!(
                        recording.service,
                        RecordingService::Unavailable | RecordingService::NoRecorder
                    )
                    && !recording.busy
                    && matches!(
                        recording.state,
                        RecordingShown::None | RecordingShown::Failed(_)
                    )
            })
    }

    /// Opens the languages of the speech of a new recording at the button that records.
    pub fn open_record_languages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A click on the button of open languages closes them: the press closed them, and
        // the click must not open them again.
        if std::mem::take(&mut self.record_language_closed_by_press) {
            return;
        }
        self.recording_details_open = false;
        self.open_layer(Layer::RecordLanguage, window, cx);
        let find = self.record_language_find.clone();
        find.update(cx, |find, cx| find.set_value("", window, cx));
        self.focus_field(&find, window, cx);
    }

    /// The languages of the speech of a new recording (ADR 0603): the detection of the
    /// language of each sentence first, then each language that the speech model knows.
    /// A choice starts the recording with it.
    fn render_record_languages(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let choice = |id: (&'static str, usize),
                      title: &'static str,
                      language: Option<&'static str>,
                      selector: String,
                      this: &mut Self,
                      cx: &mut Context<Self>| {
            div()
                .flex_none()
                .debug_selector(move || selector)
                .child(
                    crate::ui::MenuItem::new(id, title).on_click(this.call_listener(
                        cx,
                        move |this, _, window, cx| {
                            this.close_layer(window, cx);
                            let language = language.map(str::to_owned);
                            this.state
                                .update(cx, |state, cx| state.start_recording(language, cx));
                        },
                    )),
                )
                .into_any_element()
        };
        let mut items: Vec<AnyElement> = vec![
            crate::ui::menu_label(text::transcripts::LANGUAGE_MENU, false, cx).into_any_element(),
        ];
        items.push(choice(
            ("record-language", 0),
            text::transcripts::DETECT,
            Some("auto"),
            "record-language:auto".to_owned(),
            self,
            cx,
        ));
        items.push(
            crate::ui::menu_label(text::transcripts::ONE_LANGUAGE, false, cx).into_any_element(),
        );
        items.push(
            div()
                .flex_none()
                .px(u(10.0))
                .pb(u(6.0))
                .child(
                    crate::ui::Field::new(
                        &self.record_language_find,
                        text::transcripts::FIND_LANGUAGE,
                    )
                    .kind(crate::ui::FieldKind::Find)
                    .selector("record-language-find"),
                )
                .into_any_element(),
        );
        let wanted = self
            .record_language_find
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let mut languages: Vec<AnyElement> = Vec::new();
        for (index, (code, name)) in text::transcripts::LANGUAGES.iter().enumerate() {
            if !wanted.is_empty() && !name.to_lowercase().contains(&wanted) {
                continue;
            }
            languages.push(choice(
                ("record-language", index + 1),
                name,
                Some(code),
                format!("record-language:{code}"),
                self,
                cx,
            ));
        }
        items.push(
            div()
                .id("record-languages")
                .debug_selector(|| "record-language-list".to_owned())
                .flex()
                .flex_col()
                .max_h(u(300.0))
                .overflow_y_scroll()
                .children(languages)
                .into_any_element(),
        );
        div()
            .absolute()
            .left_0()
            .top(u(32.0))
            .child(deferred(
                gpui::anchored().snap_to_window().child(
                    crate::ui::Menu::new(
                        "record-language-menu",
                        text::transcripts::LANGUAGE_MENU,
                        self.layer_focus(),
                    )
                    .width(300.0)
                    .selector("record-language-menu")
                    .on_close(Self::handler(cx, |this, window, cx| {
                        this.record_language_closed_by_press = !window.last_input_was_keyboard();
                        this.close_layer(window, cx);
                    }))
                    .children(items)
                    .child(div().h(u(4.0))),
                ),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_action_of_a_stopping_recording_states_that_it_stops() {
        assert_eq!(
            stop_action(false),
            (text::STOP_RECORDING, text::STOP_RECORDING)
        );
        assert_eq!(stop_action(true), (text::STOPPING, text::RECORDING_STOPS));
    }
}
