//! The channel column: the selected workspace of the selected server with its channels,
//! the people in its voice channels, and the profile strip of the person.

use gpui::{
    AnyElement, AppContext as _, ClickEvent, Context, Hsla, InteractiveElement, IntoElement,
    ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use junto_client_core::protocol::ids::ServerId;
use junto_client_core::protocol::structure::ChannelKind;

use super::{Layer, Shell};
use crate::assets::Icon;
use crate::state::person_drop::PersonDrag;
use crate::state::view::{
    Microphone, MicrophoneButton, Occupant, Presence, Relation, SectionTitle, SelectedServer,
    ServerLists, ServerStatus, ShellView, VoiceState, WorkspaceView,
};
use crate::text;
use crate::theme::{Theme, theme, u};
use junto_client_core::settings::Panel;

use crate::ui::{
    Avatar, Band, BandKind, Button, ButtonKind, CategoryHeader, ChannelRow, ChannelState,
    OccupantMark, OccupantRow, ScrollArea, StyleExt, icon, tooltip,
};

/// The rows of direct conversations that the channel column shows at once when it has the
/// height. More scroll in their list.
const DIRECT_ROWS: f32 = 5.0;

/// The states that the row of a voice channel shows at its right.
pub(crate) fn channel_states(voice: &VoiceState) -> Vec<ChannelState> {
    let mut states = Vec::new();
    if voice.recording {
        states.push(ChannelState::Recording(text::RECORDING_MARK.into()));
    }
    if voice.locked {
        states.push(ChannelState::Marked {
            icon: Icon::Lock,
            text: text::LOCKED.into(),
            strong: false,
        });
    } else if voice.hidden {
        states.push(ChannelState::Marked {
            icon: Icon::EyeOff,
            text: text::IN_USE.into(),
            strong: false,
        });
    }
    // A request to join that waits keeps a short mark on the row, whatever channel the
    // window shows; its state and its actions are in the header of the channel.
    if matches!(
        voice.entry,
        Some(crate::state::view::EntryState::Asking | crate::state::view::EntryState::Waiting)
    ) {
        states.push(ChannelState::Marked {
            icon: Icon::Clock,
            text: text::ENTRY_WAITING_MARK.into(),
            strong: false,
        });
    }
    // The count against a user limit, also before the channel is full (1 / 2).
    if let (Some(limit), false) = (voice.user_limit, voice.hidden) {
        states.push(ChannelState::Marked {
            icon: Icon::People,
            text: text::occupancy(voice.occupants.len(), limit, voice.full).into(),
            strong: voice.full,
        });
    }
    states
}

/// The marks of a person in a voice channel, in the order of the design: hand, screen,
/// sound, and the microphone last.
pub(crate) fn occupant_marks(occupant: &Occupant) -> Vec<OccupantMark> {
    let mut marks = Vec::new();
    // The sound of the soundboard wins over the mark of speech, which stays (ADR 0524).
    if let Some(sound) = &occupant.sound {
        marks.push(OccupantMark::Sound {
            emoji: sound.emoji.clone().map(SharedString::from),
            label: text::soundboard::plays(sound.emoji.as_deref()).into(),
            name: occupant.account_id.to_string().into(),
        });
    }
    if occupant.hand_raised {
        marks.push(OccupantMark::HandRaised(text::HAND_RAISED.into()));
    }
    if occupant.sharing {
        marks.push(OccupantMark::Sharing(text::SHARING_SCREEN.into()));
    }
    if occupant.sound_off {
        marks.push(OccupantMark::SoundOff(text::SOUND_OFF.into()));
    }
    // The meter shows who speaks only in the call of this device, where the media engine
    // measures the level; outside it an open microphone has no mark (ADR 0513).
    let mark = match (occupant.presence, occupant.microphone, occupant.level) {
        (Presence::Connecting, ..) => Some(OccupantMark::Status(text::STATUS_CONNECTING.into())),
        (Presence::Reconnecting, ..) => {
            Some(OccupantMark::Status(text::STATUS_RECONNECTING.into()))
        }
        (Presence::Here, Microphone::Held(reason), _) => Some(OccupantMark::MicrophoneHeld(
            text::microphone_held(reason).into(),
        )),
        (Presence::Here, Microphone::Closed, _) => {
            Some(OccupantMark::MicrophoneOff(text::MICROPHONE_CLOSED.into()))
        }
        (Presence::Here, Microphone::Open { speaking }, Some(lit)) => Some(OccupantMark::Level {
            lit,
            label: if speaking {
                text::SPEAKING.into()
            } else {
                text::MICROPHONE_OPEN.into()
            },
        }),
        (Presence::Here, Microphone::Open { .. }, None) => None,
    };
    marks.extend(mark);
    marks
}

pub(crate) fn occupant_name(occupant: &Occupant) -> SharedString {
    occupant
        .name
        .clone()
        .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned())
        .into()
}

impl Shell {
    pub(crate) fn render_channel_column(
        &mut self,
        view: &ShellView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme(cx);
        let colors = theme.colors;
        let workspace = view.workspace();
        // The name of the server stands above its own lists, the notices and the direct
        // messages, as a small heading (ADR 0730).
        let title: SharedString = match (&view.selected, workspace) {
            (Some(_), Some(workspace)) => workspace.name.clone().into(),
            (Some(server), None) => server.name.clone().into(),
            (None, _) => SharedString::default(),
        };
        let header = super::title_bar::header_zone(div())
            .flex()
            .flex_none()
            .items_center()
            .h(u(theme.metrics.header_height))
            .pl(u(14.0))
            .pr(u(12.0))
            .child(
                div().flex_1().min_w_0().child(
                    div()
                        .id("workspace-title")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label(title.clone())
                        .debug_selector(|| "workspace-title".to_owned())
                        .typeface(theme.types.title, &theme)
                        .ink(colors.ink)
                        .truncate()
                        .child(title)
                        .map(|frame| self.bind_workspace_title_context(frame, view, window, cx)),
                ),
            )
            .when(view.selected.is_some(), |header| {
                // The arrow opens the menu of the shown workspace, and the menu of the server
                // while the server shows no workspace (ADR 0780).
                let (label, selector) = if view.workspace().is_some() {
                    (text::book::WORKSPACE_MENU_BUTTON, "workspace-menu-button")
                } else {
                    (text::SERVER_MENU, "server-menu-button")
                };
                header.child(
                    Button::new("header-menu")
                        .kind(ButtonKind::Ghost)
                        .icon(Icon::ChevronDown)
                        .tooltip(label)
                        .accessible_label(label)
                        .selector(selector)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_header_menu(window, cx);
                        })),
                )
            });

        let list: AnyElement = match (&view.selected, view.lists()) {
            (Some(server), Some(lists)) => self
                .render_channel_list(view, server, lists, &theme, window, cx)
                .into_any_element(),
            // Without the lists of a server the column says why it lists nothing.
            (selected, _) => div()
                .relative()
                .flex_1()
                .px(u(14.0))
                .pt(u(12.0))
                .typeface(theme.types.small, &theme)
                .ink(colors.ink_2)
                .debug_selector(|| "no-channel-list".to_owned())
                .child(if selected.is_some() {
                    text::CHANNELS_AFTER_ANSWER
                } else {
                    text::NO_SERVER_CHANNELS
                })
                .child(crate::ui::area("channel-column-empty"))
                .into_any_element(),
        };
        let stale = view
            .selected
            .as_ref()
            .is_some_and(|server| server.status == ServerStatus::Reconnecting);

        div()
            .id("channel-column")
            .debug_selector(|| "channel-column".to_owned())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(u(self.panel_width(
                Panel::Channels,
                theme.metrics.channel_column_width,
                cx,
            )))
            .h_full()
            .bg(Hsla::from(colors.limestone))
            .border_r_1()
            .border_color(Hsla::from(colors.rule))
            .child(header)
            .child(Band::new(BandKind::Tessera))
            .child(list)
            .when(stale, |column| {
                column.child(
                    div()
                        .id("stale-state")
                        .role(Role::Status)
                        .aria_label(text::STATE_STALE)
                        .debug_selector(|| "stale-state".to_owned())
                        .tooltip(tooltip(text::STATE_STALE))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(7.0))
                        .h(u(30.0))
                        .mx(u(8.0))
                        .mb(u(8.0))
                        .px(u(9.0))
                        .rounded(u(theme.metrics.radius))
                        .bg(Hsla::from(colors.ochre))
                        .typeface(theme.types.control_strong, &theme)
                        .text_size(u(13.0))
                        .ink(colors.ink)
                        .child(icon(Icon::Retry, 14.0, colors.ink))
                        .child(text::STATUS_RECONNECTING),
                )
            })
            .when_some(view.controls.warning.as_ref(), |column, warning| {
                column.child(self.render_sound_warning(warning, &theme, cx))
            })
            .children(self.render_muted_speech(&view.controls, cx))
            .children(self.render_camera_notice(cx))
            .when_some(view.call.as_ref(), |column, strip| {
                column.child(self.render_call_strip(strip, &theme, cx))
            })
            .child(self.render_profile_strip(view, &theme, window, cx))
    }

    /// The lists of the selected server: the entry of its notices, the channels of the
    /// shown workspace, and its direct conversations. Without a workspace the column
    /// states that the account sees none, and keeps the notices and the direct
    /// conversations (ADR 0741).
    fn render_channel_list(
        &mut self,
        view: &ShellView,
        server: &SelectedServer,
        lists: &ServerLists,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = theme.colors;
        let workspace = lists.workspace.as_ref();
        let channels = match workspace {
            Some(workspace) => self.channel_rows(view, workspace, theme, window, cx),
            None => vec![
                div()
                    .flex_none()
                    .px(u(14.0))
                    .pt(u(12.0))
                    .typeface(theme.types.small, theme)
                    .ink(colors.ink_2)
                    .debug_selector(|| "no-workspace-note".to_owned())
                    .child(text::NO_WORKSPACES)
                    .into_any_element(),
            ],
        };
        let label: SharedString = match workspace {
            Some(workspace) => workspace.name.clone().into(),
            None => server.name.clone().into(),
        };
        // The part of the server, the notices and the direct conversations, has a height of
        // its own at the top of the column, and the lists of the workspace take the rest.
        // A change of the workspaces or of the channels moves none of its controls, and a
        // conversation that arrives moves no channel. In a short column its list of
        // conversations gives up rows down to one, and the channels keep one row too
        // (ADR 0730).
        let row = theme.metrics.channel_row_height;
        let server_part = div()
            .id("server-lists")
            .debug_selector(|| "server-lists".to_owned())
            .flex()
            .flex_col()
            .flex_grow_0()
            .flex_shrink_1()
            .pt(u(6.0))
            .pb(u(4.0))
            .border_b_1()
            .border_color(Hsla::from(colors.rule))
            // "Threads" belongs to a workspace. Without one its height stays, so that the
            // direct part does not move when the last workspace goes (ADR 0730).
            .child(match lists.workspace.as_ref() {
                Some(workspace) => self.render_threads_row(workspace, cx),
                None => div().flex_none().h(u(row)).into_any_element(),
            })
            .child(self.render_server_heading(
                server.id,
                server.name.clone().into(),
                theme,
                window,
                cx,
            ))
            .children(self.direct_rows(server.id, lists, theme, cx));
        let list = div().flex().flex_col().flex_1().min_h(u(row)).child(
            ScrollArea::new("channel-list", &self.channels_scroll, label)
                .selector("channel-list")
                .children(channels)
                .child(div().flex_none().h(u(8.0))),
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(server_part)
            .child(list)
    }

    fn open_channel_creation(
        &mut self,
        owner: junto_client_core::Owner,
        workspace: junto_client_core::protocol::ids::WorkspaceId,
        category: Option<junto_client_core::protocol::ids::CategoryId>,
        kind: ChannelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let view = state.view();
        if !state
            .server(owner.entry.server_id)
            .is_some_and(|server| server.owner() == Some(owner))
            || view
                .selected
                .as_ref()
                .is_none_or(|server| server.id != owner.entry.server_id)
            || !view.workspace().is_some_and(|shown| {
                shown.id == workspace
                    && shown
                        .sections
                        .iter()
                        .any(|section| section.category_id == category && section.may_create)
            })
        {
            return;
        }
        // The page of the channels holds the form in the group of the category; a person who
        // manages the category and not the workspace has no such page, and gets the form in
        // the settings of the category, whose scope decides the creation (ADR 0761).
        let manages_workspace = self
            .state
            .read(cx)
            .client()
            .server(owner.entry.server_id)
            .and_then(|server| server.live().view().model)
            .and_then(|model| {
                model.workspace(workspace).map(|held| {
                    held.holds(junto_client_core::protocol::WorkspacePermission::ManageChannel)
                })
            })
            .unwrap_or(false);
        let open = match category {
            Some(category_id) if !manages_workspace => crate::state::admin::AdminOpen::Category {
                server_id: owner.entry.server_id,
                workspace_id: workspace,
                category_id,
            },
            _ => crate::state::admin::AdminOpen::Server {
                server_id: owner.entry.server_id,
                page: crate::state::admin::AdminPage::Channels,
            },
        };
        self.open_admin(open, window, cx);
        self.admin.new_kind = kind;
        self.set_admin_mode(
            Some(super::admin::Mode::CreateChannel(category)),
            "",
            window,
            cx,
        );
    }

    /// "New category" at the end of the channel list: the form of Administration → Channels
    /// that creates a server category of the workspace (ADR 0775).
    pub(super) fn open_category_creation(
        &mut self,
        owner: junto_client_core::Owner,
        workspace: junto_client_core::protocol::ids::WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let view = state.view();
        if !state
            .server(owner.entry.server_id)
            .is_some_and(|server| server.owner() == Some(owner))
            || view
                .selected
                .as_ref()
                .is_none_or(|server| server.id != owner.entry.server_id)
            || !view
                .workspace()
                .is_some_and(|shown| shown.id == workspace && shown.may_create_category)
        {
            return;
        }
        self.open_admin(
            crate::state::admin::AdminOpen::Server {
                server_id: owner.entry.server_id,
                page: crate::state::admin::AdminPage::Channels,
            },
            window,
            cx,
        );
        self.set_admin_mode(Some(super::admin::Mode::CreateCategory), "", window, cx);
    }

    /// The sections of the channels of a workspace with their threads and the people in
    /// their voice channels, and the entry boxes of its voice channels.
    fn channel_rows(
        &mut self,
        view: &ShellView,
        workspace: &WorkspaceView,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = theme.colors;
        let workspace_id = workspace.id;
        let server_id = view.selected.as_ref().map(|server| server.id);
        let account_owner = server_id.and_then(|id| self.state.read(cx).server(id)?.owner());
        let faces = self.shown_faces();
        // The person whose menu is open, and the menu.
        let open_menu = match &self.layer {
            Layer::PersonMenu(open) => view
                .person_menu(open.channel_id, open.account_id)
                .map(|menu| (menu, open.moving)),
            _ => None,
        };
        // The channel whose menu is open.
        let channel_menu = match &self.layer {
            Layer::ChannelMenu(channel_id) => Some(*channel_id),
            _ => None,
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut channel_index = 0usize;
        for (position, section) in workspace.sections.iter().enumerate() {
            let title: SharedString = match &section.title {
                SectionTitle::TextChannels => text::TEXT_CHANNELS.into(),
                SectionTitle::VoiceChannels => text::VOICE_CHANNELS.into(),
                SectionTitle::Category(name) => name.clone().into(),
                SectionTitle::Favourites => text::FAVOURITES.into(),
            };
            let key: SharedString = format!(
                "section-menu:{account_owner:?}:{workspace_id}:{:?}",
                section
                    .personal
                    .map(|location| format!("personal:{location:?}"))
                    .or_else(|| section.category_id.map(|id| id.to_string()))
                    .unwrap_or_else(|| format!("{:?}", section.title))
            )
            .into();
            let selector = match section.personal {
                Some(junto_client_core::arrangement::channels::Location::Favourites) => {
                    "personal-favourites-header".to_owned()
                }
                _ => section
                    .category_id
                    .map(|id| format!("category-header:{id}"))
                    .unwrap_or_else(|| format!("section-header:{workspace_id}:{position}")),
            };
            let header = CategoryHeader::new(title)
                .first(position == 0)
                .menu_id(key.clone())
                .when_some(
                    section.category_id.zip(account_owner),
                    |header, (category_id, owner)| {
                        header.action(crate::ui::RowAction::new(
                            text::CATEGORY_SETTINGS,
                            cx.listener(move |this, _, window, cx| {
                                if this
                                    .state
                                    .read(cx)
                                    .server(owner.entry.server_id)
                                    .is_some_and(|server| server.owner() == Some(owner))
                                {
                                    this.open_admin(
                                        crate::state::admin::AdminOpen::Category {
                                            server_id: owner.entry.server_id,
                                            workspace_id,
                                            category_id,
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            }),
                        ))
                    },
                )
                .when_some(
                    account_owner.filter(|_| !section.rows.is_empty()),
                    |header, owner| {
                        let places: Vec<_> = section
                            .rows
                            .iter()
                            .flat_map(|row| {
                                std::iter::once(junto_client_core::model::PlaceId::Channel(row.id))
                                    .chain(row.threads.iter().map(move |thread| {
                                        junto_client_core::model::PlaceId::Thread {
                                            channel_id: row.id,
                                            root_id: thread.root_id,
                                        }
                                    }))
                            })
                            .collect();
                        let mut action = crate::ui::RowAction::new(
                            text::MARK_AS_READ,
                            cx.listener(move |this, _, _, cx| {
                                if this
                                    .state
                                    .read(cx)
                                    .server(owner.entry.server_id)
                                    .is_some_and(|server| server.owner() == Some(owner))
                                {
                                    this.state.update(cx, |state, _| {
                                        for place in &places {
                                            state.mark_place_as_read(owner.entry.server_id, *place);
                                        }
                                    });
                                }
                            }),
                        );
                        action.disabled = section.rows.iter().all(|row| {
                            row.unread.messages == 0
                                && row.unread.mentions == 0
                                && row
                                    .threads
                                    .iter()
                                    .all(|thread| thread.unread == 0 && thread.mentions == 0)
                        });
                        header.action(action)
                    },
                );
            let header = header.when_some(
                section.category_id.zip(account_owner),
                |header, (category, owner)| {
                    let collapsed = section.collapsed;
                    let unread = super::personal::collapsed_unread(section);
                    header
                        .toggle(
                            collapsed,
                            crate::ui::RowAction::new(
                                if collapsed {
                                    text::EXPAND_CATEGORY
                                } else {
                                    text::COLLAPSE_CATEGORY
                                },
                                cx.listener(move |this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.collapse_category(owner, category, !collapsed, cx)
                                    })
                                }),
                            ),
                        )
                        .unread(
                            format!("category-unread:{category}"),
                            collapsed.then_some(unread).flatten(),
                        )
                },
            );
            let header = header.when_some(
                account_owner.filter(|_| section.may_create),
                |header, owner| {
                    let category = section.category_id;
                    let kind = if section.title == SectionTitle::VoiceChannels {
                        ChannelKind::Voice
                    } else {
                        ChannelKind::Text
                    };
                    let create_selector = category
                        .map(|id| format!("category-create:{id}"))
                        .unwrap_or_else(|| {
                            format!(
                                "section-create:{workspace_id}:{}",
                                if kind == ChannelKind::Voice {
                                    "voice"
                                } else {
                                    "text"
                                }
                            )
                        });
                    header.create(
                        create_selector,
                        crate::ui::RowAction::new(
                            text::admin::NEW_CHANNEL,
                            cx.listener(move |this, _, window, cx| {
                                this.open_channel_creation(
                                    owner,
                                    workspace_id,
                                    category,
                                    kind,
                                    window,
                                    cx,
                                )
                            }),
                        ),
                    )
                },
            );
            let header = match account_owner {
                Some(owner) => self.personal_header(header, owner, workspace_id, section, cx),
                None => header,
            };
            let frame = div()
                .id(SharedString::from(format!("section-drop:{key}")))
                .debug_selector(move || selector)
                .flex_none()
                .child(header);
            let frame = match section.personal.zip(account_owner) {
                Some((location, owner)) => {
                    self.personal_drop(frame, owner, workspace_id, location, None, cx)
                }
                None => frame,
            };
            rows.push(frame.into_any_element());
            let mut after_occupants = false;
            for channel in section
                .rows
                .iter()
                .filter(|row| !section.collapsed || row.selected)
            {
                let channel_id = channel.id;
                let index = channel_index;
                channel_index += 1;
                // A double click on a voice channel that this device is not in also enters its
                // call, as the button of its header does; its first click selects it.
                let enters = channel.voice.as_ref().is_some_and(|voice| {
                    !matches!(voice.relation, Relation::Inside | Relation::Joining)
                });
                let has_draft = server_id.is_some_and(|server| {
                    !self
                        .draft_mark(
                            server,
                            junto_client_core::model::PlaceId::Channel(channel_id),
                            cx,
                        )
                        .is_empty()
                });
                let row = ChannelRow::new(
                    SharedString::from(format!("channel:{channel_id}")),
                    match channel.kind {
                        ChannelKind::Text => Icon::Hash,
                        ChannelKind::Voice => Icon::Speaker,
                    },
                    channel.name.clone(),
                )
                .selected(channel.selected)
                .unread(unread_sign(channel.unread))
                .muted(channel.unread.muted || channel.mute.is_on())
                .open(channel_menu == Some(channel_id))
                .on_menu(Self::handler(cx, move |this, window, cx| {
                    this.open_channel_menu(channel_id, window, cx);
                }))
                .states(
                    channel
                        .voice
                        .as_ref()
                        .map(channel_states)
                        .unwrap_or_default()
                        .into_iter()
                        .chain(server_id.into_iter().flat_map(|server| {
                            self.draft_mark(
                                server,
                                junto_client_core::model::PlaceId::Channel(channel_id),
                                cx,
                            )
                        }))
                        .collect(),
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.state.update(cx, |state, cx| {
                        state.select_channel(workspace_id, channel_id, cx);
                        if let Some(server_id) = server_id
                            && enters
                            && event.click_count() == 2
                        {
                            state.join_call(server_id, workspace_id, channel_id, cx);
                        }
                    });
                }));
                let menu =
                    server_id
                        .filter(|_| channel_menu == Some(channel_id))
                        .map(|server_id| {
                            self.render_channel_menu(server_id, workspace_id, channel, cx)
                        });
                let held = self.state.clone();
                let hover = self.state.clone();
                let drag_name: SharedString = channel.name.clone().into();
                let status = server_id
                    .and_then(|server| self.voice_status_row(server, channel, theme, window, cx));
                let frame = div()
                    .id(SharedString::from(format!("channel-drop:{channel_id}")))
                    .relative()
                    .flex_none()
                    .can_drop(move |value, _, cx| {
                        value.downcast_ref::<PersonDrag>().is_some_and(|person| {
                            held.read(cx)
                                .view()
                                .person_drop(*person, channel_id)
                                .is_some()
                        })
                    })
                    .drag_over::<PersonDrag>(move |style, person, _, cx| {
                        if hover
                            .read(cx)
                            .view()
                            .person_drop(*person, channel_id)
                            .is_some()
                        {
                            style.bg(Hsla::from(colors.limestone_hover))
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener(move |this, person: &PersonDrag, _, cx| {
                        this.drop_person(*person, channel_id, cx)
                    }))
                    .when(after_occupants, |wrapper| wrapper.mt(u(4.0)))
                    // The identifier and not the name: a name comes from the server
                    // and need not be the only one.
                    .debug_selector(move || format!("channel-row:{channel_id}"))
                    .child(
                        div()
                            .debug_selector(move || {
                                if has_draft {
                                    format!("draft-channel:{channel_id}")
                                } else {
                                    format!("channel-content:{channel_id}")
                                }
                            })
                            .child(row),
                    )
                    .children(status)
                    .children(menu)
                    .when_some(account_owner, |frame, owner| {
                        frame.on_drag(
                            super::personal::ChannelDrag {
                                owner,
                                workspace: workspace_id,
                                channel: channel_id,
                            },
                            move |_, _, _, cx| {
                                cx.new(|_| super::person_drag::DragLabel(drag_name.clone()))
                            },
                        )
                    });
                let frame = match section.personal.zip(account_owner) {
                    Some((location, owner)) => {
                        // Keep both accepted drag types: moving a person into a call and arranging a channel.
                        let arranged = self.personal_drop(
                            frame,
                            owner,
                            workspace_id,
                            location,
                            Some(channel_id),
                            cx,
                        );
                        let state = self.state.clone();
                        arranged.can_drop(move |value, _, cx| {
                            if let Some(drag) = value.downcast_ref::<super::personal::ChannelDrag>()
                            {
                                return drag.owner == owner && drag.workspace == workspace_id;
                            }
                            value.downcast_ref::<PersonDrag>().is_some_and(|person| {
                                state
                                    .read(cx)
                                    .view()
                                    .person_drop(*person, channel_id)
                                    .is_some()
                            })
                        })
                    }
                    None => frame,
                };
                rows.push(frame.into_any_element());
                // The threads of the channel that hold something unread, and the thread
                // of the side panel.
                for (place, entry) in channel.threads.iter().enumerate() {
                    let root_id = entry.root_id;
                    let title: SharedString = entry
                        .title
                        .clone()
                        .unwrap_or_else(|| text::THREAD.to_owned())
                        .into();
                    let sign =
                        (entry.unread > 0 || entry.mentions > 0).then(|| crate::ui::UnreadSign {
                            mentions: (entry.mentions > 0)
                                .then(|| text::mention_badge(entry.mentions).into()),
                            label: text::unread_tooltip(entry.unread, entry.mentions).into(),
                        });
                    let thread_draft = server_id.is_some_and(|server| {
                        !self
                            .draft_mark(
                                server,
                                junto_client_core::model::PlaceId::Thread {
                                    channel_id,
                                    root_id,
                                },
                                cx,
                            )
                            .is_empty()
                    });
                    let row = ChannelRow::new(("thread", index * 1000 + place), Icon::Chat, title)
                        .nested()
                        .states(
                            server_id
                                .map(|server| {
                                    self.draft_mark(
                                        server,
                                        junto_client_core::model::PlaceId::Thread {
                                            channel_id,
                                            root_id,
                                        },
                                        cx,
                                    )
                                })
                                .unwrap_or_default(),
                        )
                        .selected(entry.open)
                        .unread(sign)
                        .open(matches!(&self.layer, Layer::ThreadMenu(open) if open.followed() && open.root_id == root_id))
                        .when_some(account_owner, |row, owner| row.on_menu(Self::handler(cx, move |this, window, cx| {
                            this.open_thread_menu(owner, workspace_id, channel_id, root_id, window, cx);
                        })))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(server_id) = server_id else {
                                return;
                            };
                            this.state.update(cx, |state, cx| {
                                state.select_channel(workspace_id, channel_id, cx);
                            });
                            this.open_thread(server_id, channel_id, root_id, window, cx);
                        }));
                    let menu = match self.layer {
                        Layer::ThreadMenu(open) if open.followed() && open.root_id == root_id => {
                            Some(self.render_thread_menu(open, entry, cx))
                        }
                        _ => None,
                    };
                    rows.push(
                        div()
                            .relative()
                            .flex_none()
                            .debug_selector(move || format!("thread-row:{root_id}"))
                            .child(
                                div()
                                    .debug_selector(move || {
                                        if thread_draft {
                                            format!("draft-thread:{root_id}")
                                        } else {
                                            format!("thread-content:{root_id}")
                                        }
                                    })
                                    .child(row),
                            )
                            .children(menu)
                            .into_any_element(),
                    );
                }
                let draft_threads = server_id
                    .map(|server| self.state.read(cx).draft_threads(server, channel_id))
                    .unwrap_or_default();
                for (root_id, title) in draft_threads
                    .into_iter()
                    .filter(|(root, _)| !channel.threads.iter().any(|entry| entry.root_id == *root))
                {
                    let Some(server_id) = server_id else {
                        continue;
                    };
                    let place = junto_client_core::model::PlaceId::Thread {
                        channel_id,
                        root_id,
                    };
                    rows.push(
                        div()
                            .flex_none()
                            .debug_selector(move || format!("draft-thread:{root_id}"))
                            .child(
                                ChannelRow::new(
                                    format!("thread-draft:{root_id}"),
                                    Icon::Chat,
                                    title,
                                )
                                .nested()
                                .states(self.draft_mark(server_id, place, cx))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.state.update(cx, |state, cx| {
                                            state.select_channel(workspace_id, channel_id, cx)
                                        });
                                        this.open_thread(
                                            server_id, channel_id, root_id, window, cx,
                                        );
                                    },
                                )),
                            )
                            .into_any_element(),
                    );
                }
                let occupants = channel
                    .voice
                    .as_ref()
                    .map(|voice| voice.occupants.as_slice())
                    .unwrap_or_default();
                after_occupants = !occupants.is_empty();
                // The people of a call of hundreds build only the rows in view of the channel
                // list (ADR 0735).
                if !occupants.is_empty() {
                    let occupants = occupants.to_vec();
                    let faces = faces.clone();
                    let open_menu = open_menu.clone();
                    let shell = cx.weak_entity();
                    // A person with a status text has a second line (ADR 0401).
                    let heights = occupants
                        .iter()
                        .map(|occupant| {
                            theme.metrics.occupant_row_height
                                + if faces.status_text(occupant.account_id).is_some() {
                                    crate::ui::OCCUPANT_STATUS_LINE
                                } else {
                                    0.0
                                }
                        })
                        .collect();
                    rows.push(
                        crate::ui::in_view::in_view(
                            ("occupants", index),
                            heights,
                            0.0,
                            move |range, window, cx| {
                                shell
                                    .update(cx, |this, cx| {
                                        range
                                            .map(|seat| {
                                                this.occupant_row(
                                                    &occupants[seat],
                                                    OccupantPlace {
                                                        channel_id,
                                                        index,
                                                        seat,
                                                        server_id,
                                                        account_owner,
                                                    },
                                                    &faces,
                                                    open_menu.as_ref(),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            },
                        )
                        .into_any_element(),
                    );
                }
            }
        }
        if channel_index == 0 {
            rows.push(
                div()
                    .px(u(14.0))
                    .pt(u(12.0))
                    .typeface(theme.types.small, theme)
                    .ink(colors.ink_2)
                    .child(text::NO_CHANNELS)
                    .into_any_element(),
            );
        }
        if let Some(owner) = account_owner {
            if workspace.may_create_category {
                rows.push(
                    div()
                        .px(u(14.0))
                        .py(u(8.0))
                        .child(
                            Button::new("channel-list-new-category")
                                .kind(ButtonKind::Ghost)
                                .icon(Icon::Plus)
                                .label(text::admin::NEW_CATEGORY)
                                .selector("channel-list-new-category")
                                .w_full()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_category_creation(owner, workspace_id, window, cx)
                                })),
                        )
                        .into_any_element(),
                );
            }
            if cx.has_active_drag() {
                let target = div()
                    .id("personal-return-target")
                    .debug_selector(|| "personal-return-target".to_owned())
                    .mx(u(14.0))
                    .py(u(10.0))
                    .child(text::RETURN_TO_CHANNEL_LIST);
                rows.push(
                    self.personal_drop(
                        target,
                        owner,
                        workspace_id,
                        junto_client_core::arrangement::channels::Location::Default,
                        None,
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        rows
    }

    /// The row of a person in a voice channel of the channel list, at the place `seat` of
    /// the channel `index` of the list.
    fn occupant_row(
        &mut self,
        occupant: &Occupant,
        place: OccupantPlace,
        faces: &crate::state::people::ServerFaces,
        open_menu: Option<&(crate::state::view::PersonMenu, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let OccupantPlace {
            channel_id,
            index,
            seat,
            server_id,
            account_owner,
        } = place;
        let account_id = occupant.account_id;
        let menu = open_menu
            .filter(|(menu, _)| menu.channel_id == channel_id && menu.account_id == account_id)
            .map(|(menu, moving)| self.render_person_menu(menu, *moving, window, cx));
        let row = OccupantRow::new(
            ("occupant", index * 1000 + seat),
            occupant_name(occupant),
            account_id.as_uuid().as_u128(),
        )
        .picture(faces.image(account_id))
        .presence(faces.presence(account_id))
        .status_text(
            faces
                .status_text(account_id)
                .map(|status| text::label(status).into()),
            format!("occupant-status-text:{account_id}"),
        )
        .name_color(faces.color(account_id))
        .when_some(faces.server_id(), |row, server| {
            row.profile(crate::ui::OpenProfile {
                server,
                account: account_id,
            })
        })
        .marks(occupant_marks(occupant))
        .selector(format!("occupant:{account_id}"))
        .open(menu.is_some());
        // Other people keep the volume and moderation menu.
        let row = if occupant.is_self {
            row
        } else {
            row.on_menu(Self::handler(cx, move |this, window, cx| {
                this.open_person_menu(channel_id, account_id, window, cx);
            }))
        };
        let dragged = (!occupant.is_self)
            .then_some(server_id)
            .flatten()
            .map(|server_id| PersonDrag {
                server_id,
                channel_id,
                account_id,
            });
        let name = occupant_name(occupant);
        div()
            .id(("person-drag", index * 1000 + seat))
            .relative()
            .flex_none()
            .when_some(dragged, |row, person| {
                row.on_drag(person, move |_, _, _, cx| {
                    cx.new(|_| super::person_drag::DragLabel(name.clone()))
                })
            })
            .child(if occupant.is_self {
                super::account_menus::account_target(
                    SharedString::from(format!("own-occupant:{channel_id}:{account_id}")),
                    account_owner,
                    Some(super::account_menus::AccountTarget {
                        account_id,
                        name: occupant_name(occupant).to_string(),
                        departed: false,
                    }),
                    Some(super::account_menus::AccountSource::VoiceOccupant {
                        channel_id,
                        account_id,
                    }),
                    row,
                    cx,
                )
            } else {
                row.into_any_element()
            })
            .children(menu)
            .into_any_element()
    }

    /// The name of the server as a small heading above its direct messages: the lists under
    /// it belong to the server, and the channel list below to the shown workspace. Its menu is
    /// the menu of the server (ADR 0780).
    fn render_server_heading(
        &mut self,
        server_id: ServerId,
        name: SharedString,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let heading = div()
            .id("server-title")
            .role(Role::Heading)
            .aria_level(2)
            .aria_label(name.clone())
            .focus_visible({
                let ring =
                    crate::ui::focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
                move |style| style.shadow(ring)
            })
            .debug_selector(|| "server-title".to_owned())
            .mx(u(14.0))
            .mt(u(8.0))
            .mb(u(2.0))
            .typeface(theme.types.overline, theme)
            .ink(colors.bronze)
            .truncate()
            .child(name);
        self.bind_server_context(heading, "server-title", server_id, window, cx)
            .into_any_element()
    }

    /// The section of the direct conversations of the server: its title, "New direct
    /// message", and the conversations in a list of a fixed height.
    fn direct_rows(
        &mut self,
        server_id: ServerId,
        lists: &ServerLists,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let faces = self.shown_faces();
        // The conversation whose menu is open.
        let direct_menu = match &self.layer {
            Layer::DirectMenu(conversation_id) => Some(*conversation_id),
            _ => None,
        };
        // The heading counts the unread messages of the conversations that are not muted,
        // as Discord and Slack count them (ADR 0741).
        let waiting: u64 = lists
            .directs
            .iter()
            .filter(|direct| direct.unread.any() && !direct.mute.is_on())
            .map(|direct| direct.unread.messages.max(direct.unread.mentions))
            .sum();
        // Collapsed, the group keeps the open conversation and its heading shows what the
        // other conversations hold unread, as a collapsed category does (ADR 0775).
        let collapsed = lists.directs_collapsed;
        let owner = self
            .state
            .read(cx)
            .server(server_id)
            .and_then(|server| server.owner());
        let header = CategoryHeader::new(text::DIRECT_MESSAGES)
            .menu_id(format!("directs-menu:{owner:?}"))
            .action(crate::ui::RowAction::new(
                text::NEW_DIRECT,
                cx.listener(move |this, _, window, cx| this.open_new_direct(server_id, window, cx)),
            ))
            .when_some(owner, |header, owner| {
                header.toggle(
                    collapsed,
                    crate::ui::RowAction::new(
                        if collapsed {
                            text::EXPAND_DIRECTS
                        } else {
                            text::COLLAPSE_DIRECTS
                        },
                        cx.listener(move |this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.collapse_directs(owner, !collapsed, cx)
                            })
                        }),
                    ),
                )
            });
        let header = if collapsed {
            header.unread("directs-unread", hidden_directs_sign(&lists.directs))
        } else {
            header.count((waiting > 0).then(|| text::unread_count(waiting).into()))
        };
        let mut rows = vec![
            div()
                .debug_selector(|| "directs-heading".to_owned())
                .child(header)
                .into_any_element(),
        ];
        // A new conversation, with an account that the server lists for the person
        // (ADR 0307). It stands before the conversations, so that a conversation that
        // arrives does not move it. Collapsed, the menu of the heading holds it.
        if !collapsed {
            rows.push(
                ChannelRow::new("new-direct", Icon::Plus, text::NEW_DIRECT)
                    .selector("new-direct")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_new_direct(server_id, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let mut conversations: Vec<AnyElement> = Vec::new();
        for (index, direct) in lists
            .directs
            .iter()
            .enumerate()
            .filter(|(_, direct)| !collapsed || direct.selected)
        {
            let conversation_id = direct.id;
            let name: SharedString = direct
                .name
                .clone()
                .unwrap_or_else(|| text::UNKNOWN_PERSON.to_owned())
                .into();
            let mut row = ChannelRow::new(
                ("direct", index),
                if direct.account_id.is_some() {
                    Icon::Person
                } else {
                    Icon::Chat
                },
                name,
            );
            if let Some(account_id) = direct.account_id {
                row = row
                    .avatar(account_id.as_uuid().as_u128())
                    .presence(faces.presence(account_id))
                    .name_color(faces.color(account_id))
                    .when_some(faces.server_id(), |row, server| {
                        row.profile(crate::ui::OpenProfile {
                            server,
                            account: account_id,
                        })
                    })
                    .picture(faces.image(account_id));
            }
            let row = row
                .states(self.draft_mark(
                    server_id,
                    junto_client_core::model::PlaceId::Direct(conversation_id),
                    cx,
                ))
                .selected(direct.selected)
                .unread(direct_sign(direct.unread))
                .muted(direct.unread.muted || direct.mute.is_on())
                .open(direct_menu == Some(conversation_id))
                .on_menu(Self::handler(cx, move |this, window, cx| {
                    this.open_direct_menu(conversation_id, window, cx);
                }))
                // A press on the X hides the conversation (ADR 0741).
                .when_some(owner, |row, owner| {
                    row.on_dismiss(
                        text::conversations::HIDE,
                        format!("hide-direct:{conversation_id}"),
                        Self::handler(cx, move |this, _, cx| {
                            if this
                                .state
                                .read(cx)
                                .server(server_id)
                                .and_then(|server| server.owner())
                                == Some(owner)
                            {
                                this.state.update(cx, |state, cx| {
                                    state.hide_conversation(owner, conversation_id, cx)
                                });
                            }
                        }),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state.update(cx, |state, cx| {
                        state.select_conversation(server_id, conversation_id, cx);
                    });
                }));
            let menu = (direct_menu == Some(conversation_id))
                .then(|| self.render_direct_menu(server_id, direct, cx));
            conversations.push(
                div()
                    .relative()
                    .flex_none()
                    .debug_selector(move || format!("direct-row:{conversation_id}"))
                    .child(row)
                    .children(menu)
                    .into_any_element(),
            );
        }
        if conversations.is_empty() && collapsed {
            return rows;
        }
        if conversations.is_empty() {
            conversations.push(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(u(theme.metrics.channel_row_height))
                    .px(u(14.0))
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_3)
                    .debug_selector(|| "no-direct-conversations".to_owned())
                    .child(text::NO_DIRECT_CONVERSATIONS)
                    .into_any_element(),
            );
        }
        // The list has the height of its rows up to five, and scrolls beyond them. A
        // conversation that arrives makes it taller when the pointer is not on a control
        // that it moves (ADR 0730).
        rows.push(
            crate::ui::held("direct-list-part")
                .scroll(&self.directs_scroll)
                .label(text::DIRECT_MESSAGES)
                .selector("direct-list")
                .most(u(theme.metrics.channel_row_height * DIRECT_ROWS))
                .flex_shrink_1()
                .min_h(u(theme.metrics.channel_row_height))
                .children(conversations)
                .child(crate::ui::area("direct-list"))
                .into_any_element(),
        );
        rows
    }

    fn render_profile_strip(
        &mut self,
        view: &ShellView,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = theme.colors;
        let name: SharedString = if view.person.name.is_empty() {
            text::NO_NAME_YET.into()
        } else {
            view.person.name.clone().into()
        };
        let seed = view
            .person
            .account_id
            .map_or_else(|| name_seed(&view.person.name), |id| id.as_uuid().as_u128());
        // An account shows its avatar on the selected server. Without an account the
        // person is shown as the profile preset describes them.
        let picture = match view.person.account_id {
            Some(account_id) => self.shown_faces().image(account_id),
            None => view.preset_picture.clone(),
        };
        // The own menu of the status and the status text (ADR 0401), for an account on a
        // server that tells presence.
        // The presence of a server is held for the current account of this device only.
        let menu_owner = view.selected.as_ref().and_then(|server| {
            self.state
                .read(cx)
                .presence_server(server.id)
                .map(crate::state::presence::ServerPresence::owner)
        });
        let status_line: Option<SharedString> = menu_owner.map(|owner| {
            let state = self.state.read(cx);
            let server = owner.entry.server_id;
            match state.status_text(server, owner.account_id) {
                Some(status) => state.status_text_words(status).into(),
                None => text::presence::label(state.presence(server, owner.account_id)).into(),
            }
        });
        let identity = div()
            .id("profile-identity")
            .debug_selector(|| "profile-identity".to_owned())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(u(9.0))
            .child(
                Avatar::new(seed, 30.0)
                    .image(picture)
                    .when_some(view.person.account_id, |avatar, account| {
                        avatar.presence(self.shown_faces().presence(account))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("profile-name")
                            .debug_selector(|| "profile-name".to_owned())
                            .aria_label(name.clone())
                            .typeface(theme.types.name, theme)
                            .ink(colors.ink)
                            .truncate()
                            .child(name.clone()),
                    )
                    .when_some(status_line, |column, line| {
                        column.child(
                            div()
                                .debug_selector(|| "own-status-line".to_owned())
                                .typeface(theme.types.small, theme)
                                .ink(colors.ink_2)
                                .truncate()
                                .child(line),
                        )
                    }),
            )
            .when_some(menu_owner, |identity, owner| {
                identity
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_layer(super::Layer::Presence(owner), window, cx);
                    }))
            });
        let owner = view
            .selected
            .as_ref()
            .and_then(|server| self.state.read(cx).server(server.id)?.owner());
        let identity = if let Some(owner) = owner {
            let open = self.identity_context(
                owner,
                super::account_menus::AccountTarget {
                    account_id: owner.account_id,
                    name: view.person.name.clone(),
                    departed: false,
                },
                super::account_menus::AccountSource::Profile,
            );
            let ring =
                crate::ui::focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
            self.bind_identity_context(
                identity
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |style| style.shadow(ring)),
                "profile",
                open,
                window,
                cx,
            )
        } else {
            self.bind_preset_profile_context(identity, view.person.name.clone(), window, cx)
        };
        div()
            .id("profile-strip")
            .debug_selector(|| "profile-strip".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(u(9.0))
            .h(u(theme.metrics.profile_strip_height))
            .pl(u(12.0))
            .pr(u(8.0))
            .bg(Hsla::from(colors.limestone_lo))
            .border_t_1()
            .border_color(Hsla::from(colors.rule))
            .child(identity)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(u(4.0))
                    .child(
                        match view.controls.microphone {
                            MicrophoneButton::Open => Button::new("microphone")
                                .kind(ButtonKind::Square)
                                .icon(Icon::Microphone)
                                .tooltip(text::CLOSE_MICROPHONE),
                            MicrophoneButton::Muted => Button::new("microphone")
                                .kind(ButtonKind::SquareOff)
                                .icon(Icon::MicrophoneOff)
                                .tooltip(text::OPEN_MICROPHONE),
                            MicrophoneButton::Held => Button::new("microphone")
                                .kind(ButtonKind::SquareHeld)
                                .icon(Icon::MicrophoneHeld)
                                .tooltip(text::MICROPHONE_HELD),
                            MicrophoneButton::NotPermitted => Button::new("microphone")
                                .kind(ButtonKind::SquareHeld)
                                .icon(Icon::MicrophoneHeld)
                                .tooltip(text::MICROPHONE_CLOSED_IN_CALL)
                                .disabled(true),
                        }
                        .selector("microphone")
                        .on_click({
                            // The control does what it shows now, also when the call
                            // is another one at the click (ADR 0788).
                            let action = view.controls.microphone_action.clone();
                            cx.listener(move |this, _, _, cx| {
                                this.state
                                    .update(cx, |state, _| state.use_microphone(&action));
                            })
                        }),
                    )
                    .child(
                        if view.controls.sound_off {
                            Button::new("sound-output")
                                .kind(ButtonKind::SquareOff)
                                .icon(Icon::PhonesOff)
                                .tooltip(text::SOUND_OUTPUT_OFF)
                        } else {
                            Button::new("sound-output")
                                .kind(ButtonKind::Square)
                                .icon(Icon::Phones)
                                .tooltip(text::SOUND_OUTPUT_ON)
                        }
                        .selector("sound-output")
                        .on_click({
                            let off = !view.controls.sound_off;
                            cx.listener(move |this, _, _, cx| {
                                this.state.update(cx, |state, _| state.set_sound_off(off));
                            })
                        }),
                    )
                    .child(
                        Button::new("app-settings")
                            .kind(ButtonKind::Square)
                            .icon(Icon::Gear)
                            .tooltip(text::APP_SETTINGS)
                            .selector("app-settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                            })),
                    ),
            )
    }
}

/// The seed of the avatar of a person who has no account yet: from the name.
pub(crate) fn name_seed(name: &str) -> u128 {
    name.bytes().fold(0x6a75_6e74_6f00_u128, |seed, byte| {
        seed.rotate_left(8) ^ u128::from(byte)
    })
}

/// What the conversations that a collapsed group of direct messages hides hold unread: the
/// conversations that are not open and not muted.
fn hidden_directs_sign(directs: &[crate::state::view::DirectRow]) -> Option<crate::ui::UnreadSign> {
    let hidden = directs
        .iter()
        .filter(|direct| !direct.selected && direct.unread.any() && !direct.mute.is_on())
        .fold(crate::state::view::Unread::default(), |held, direct| {
            crate::state::view::Unread {
                messages: held.messages.saturating_add(direct.unread.messages),
                mentions: held.mentions.saturating_add(direct.unread.mentions),
                sign: true,
                muted: false,
            }
        });
    direct_sign(hidden)
}

/// The sign of a channel, a workspace or a server that holds what the person has not read.
/// The sign of a direct conversation: the count of its unread messages, each of which is
/// for the person alone, as Discord and Slack count them.
pub(crate) fn direct_sign(unread: crate::state::view::Unread) -> Option<crate::ui::UnreadSign> {
    unread.any().then(|| crate::ui::UnreadSign {
        mentions: Some(text::unread_count(unread.messages.max(unread.mentions).max(1)).into()),
        label: text::unread_tooltip(unread.messages, unread.mentions).into(),
    })
}

pub(crate) fn unread_sign(unread: crate::state::view::Unread) -> Option<crate::ui::UnreadSign> {
    unread.any().then(|| crate::ui::UnreadSign {
        mentions: (unread.mentions > 0).then(|| text::mention_badge(unread.mentions).into()),
        label: text::unread_tooltip(unread.messages, unread.mentions).into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_limit_is_shown_whenever_it_is_set() {
        let people = |count: usize| {
            vec![
                Occupant {
                    account_id: junto_client_core::protocol::ids::AccountId::generate(),
                    name: None,
                    is_self: false,
                    microphone: Microphone::Closed,
                    held_by: None,
                    sharing: false,
                    hand_raised: false,
                    sound_off: false,
                    sound_blocked: false,
                    level: None,
                    presence: Presence::Here,
                    volume: 100,
                    sound: None,
                };
                count
            ]
        };
        let count = |voice: &VoiceState| {
            channel_states(voice)
                .into_iter()
                .find_map(|state| match state {
                    ChannelState::Marked {
                        icon: Icon::People,
                        text,
                        strong,
                    } => Some((text.to_string(), strong)),
                    _ => None,
                })
        };
        let mut voice = VoiceState {
            user_limit: Some(2),
            occupants: people(1),
            ..VoiceState::default()
        };
        assert_eq!(count(&voice), Some(("1 / 2".to_owned(), false)));
        voice.occupants = people(2);
        voice.full = true;
        assert_eq!(count(&voice), Some(("2 / 2 · full".to_owned(), true)));
        // A locked room shows the count next to the lock.
        voice.locked = true;
        assert!(count(&voice).is_some());
        // Without a limit, and while the room hides who is inside, no count.
        voice.user_limit = None;
        assert_eq!(count(&voice), None);
        voice.user_limit = Some(2);
        voice.hidden = true;
        voice.locked = false;
        assert_eq!(count(&voice), None);
    }

    #[test]
    fn the_level_meter_is_drawn_only_for_the_people_of_the_call_of_this_device() {
        let person = |level: Option<usize>, speaking: bool| Occupant {
            account_id: junto_client_core::protocol::ids::AccountId::generate(),
            name: None,
            is_self: false,
            microphone: Microphone::Open { speaking },
            held_by: None,
            sharing: true,
            hand_raised: false,
            sound_off: false,
            sound_blocked: false,
            level,
            presence: Presence::Here,
            volume: 100,
            sound: None,
        };
        let meters = |occupant: &Occupant| {
            occupant_marks(occupant)
                .into_iter()
                .filter(|mark| matches!(mark, OccupantMark::Level { .. }))
                .count()
        };
        // Outside the call of this device: the other marks and no meter, also for a
        // person marked as speaking.
        for speaking in [false, true] {
            let outside = person(None, speaking);
            assert_eq!(meters(&outside), 0);
            assert!(
                occupant_marks(&outside)
                    .iter()
                    .any(|mark| matches!(mark, OccupantMark::Sharing(_)))
            );
        }
        // In the call of this device: the measured level.
        assert!(matches!(
            occupant_marks(&person(Some(4), true)).last(),
            Some(OccupantMark::Level { lit: 4, .. })
        ));
        assert_eq!(meters(&person(Some(0), false)), 1);
    }
}

/// The place of a row of a person in the channel list (`Shell::occupant_row`).
#[derive(Clone, Copy)]
struct OccupantPlace {
    channel_id: junto_client_core::protocol::ids::ChannelId,
    index: usize,
    seat: usize,
    server_id: Option<junto_client_core::protocol::ids::ServerId>,
    account_owner: Option<junto_client_core::book::Owner>,
}
