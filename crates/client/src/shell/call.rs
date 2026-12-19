//! The call of this device (ADR 0735): the header of its voice channel, the stage with the
//! people, the panel with the chat, the members and the sound settings, and the strip of
//! the person's call above the profile strip.
//!
//! Every function here draws from the derived view and reads no window: the call view can
//! be drawn in a window of its own without a change (ADR 0507).

use std::rc::Rc;

use gpui::{
    AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Subscription, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_base::slider::{SliderEvent, SliderState};
use junto_client_core::protocol::ids::{AccountId, ServerId, WorkspaceId};
use junto_client_core::settings::Panel;
use junto_media::calls::Phase;

use super::channels::occupant_name;
use super::{Layer, Shell};
use crate::assets::Icon;
use crate::state::CameraAction;
use crate::state::view::{
    CallPanel, CallStrip, ChannelRow, Microphone, Occupant, OwnShare, PanelPlace, Presence,
    Relation, ShellView, SoundWarning, VoiceState,
};
use crate::text;
use crate::theme::{Theme, theme, u};
use crate::ui::{
    Button, ButtonKind, Flag, FlagKind, Meter, PersonTile, SectionLabel, StyleExt, Tab, TileMark,
    VolumeSlider, float_shadow, icon, tooltip,
};

/// The width that a panel over the content adds for its close button, in pixels of the
/// design.
pub(crate) const PANEL_CLOSE_WIDTH: f32 = 40.0;

/// The pane of the panel of a call that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallTab {
    #[default]
    Chat,
    Members,
}

/// The kind of a device of a call: a camera, or a sound input or output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Camera,
    Input,
    Output,
}

impl DeviceKind {
    /// The icon of a device of this kind in a list of devices.
    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Camera => Icon::Camera,
            Self::Input => Icon::Microphone,
            Self::Output => Icon::Phones,
        }
    }
}

/// The volume control of one person: its value, its keyboard focus, and the subscription
/// that carries a change to the state of the application.
pub(crate) struct VolumeControl {
    pub(crate) state: Entity<SliderState>,
    pub(crate) focus: FocusHandle,
    pub(crate) _changes: Subscription,
}

/// A person outside the call in the member list of a call, with the line of the state.
/// The people that the member list of a call lists: in the call and outside it.
pub(crate) type CallMemberRows = (Rc<Vec<Occupant>>, Rc<Vec<OutsideRow>>);

/// The server, the account and the workspace of a member list of the panel of a call; no
/// workspace for a direct-message call.
pub(crate) type CallMembersScope = (ServerId, AccountId, Option<WorkspaceId>);

/// A member list of the panel of a call, which lays out only the rows in view, and the people
/// that it lists.
pub(crate) struct CallMembersList {
    state: gpui::ListState,
    rows: Option<CallMemberRows>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutsideRow {
    account_id: AccountId,
    name: SharedString,
    state: Option<(Icon, SharedString)>,
    /// The person may be invited into the call of a voice channel, with the invitation of
    /// this device that waits.
    invite: Option<Option<junto_client_core::protocol::ids::CallInvitationId>>,
}

/// The room of one control of the row of own controls, in design pixels: its least width
/// and the gap after it.
const OWN_CONTROL_ROOM: f32 = 46.0;

/// The width of the stage beyond the room of the controls of the wide row, in design pixels.
const OWN_CONTROLS_MARGIN: f32 = 106.0;

/// The width of the stage, in design pixels, below which the row of own controls with
/// `controls` controls in its wide form moves its less used controls into its "⋮".
fn own_controls_wide(controls: usize) -> f32 {
    OWN_CONTROLS_MARGIN + OWN_CONTROL_ROOM * controls as f32
}

/// The sound of the soundboard that the person of a tile plays (ADR 0524).
pub(crate) fn tile_sound(occupant: &Occupant) -> Option<crate::ui::TileSound> {
    occupant.sound.as_ref().map(|sound| crate::ui::TileSound {
        emoji: sound.emoji.clone().map(SharedString::from),
        name: occupant.account_id.to_string().into(),
    })
}

/// The marks on the plate of the tile of a person, and the words for them.
pub(crate) fn tile_marks(occupant: &Occupant) -> (Vec<TileMark>, String) {
    let mut marks = Vec::new();
    let mut words = vec![occupant_name(occupant).to_string()];
    if let Some(sound) = &occupant.sound {
        words.push(text::soundboard::plays(sound.emoji.as_deref()));
    }
    if occupant.hand_raised {
        marks.push(TileMark::HandRaised);
        words.push(text::HAND_RAISED.to_owned());
    }
    if occupant.sharing {
        marks.push(TileMark::Sharing);
        words.push(text::SHARING_SCREEN.to_owned());
    }
    if occupant.sound_off {
        marks.push(TileMark::SoundOff);
        words.push(text::SOUND_OFF.to_owned());
    }
    match occupant.microphone {
        Microphone::Held(reason) => {
            marks.push(TileMark::MicrophoneHeld);
            words.push(text::microphone_held(reason).to_owned());
        }
        Microphone::Closed => {
            marks.push(TileMark::MicrophoneOff);
            words.push(text::MICROPHONE_CLOSED.to_owned());
        }
        Microphone::Open { speaking } => {
            marks.push(TileMark::Level(occupant.level.unwrap_or(0)));
            words.push(
                if speaking {
                    text::SPEAKING
                } else {
                    text::MICROPHONE_OPEN
                }
                .to_owned(),
            );
        }
    }
    (marks, words.join(", "))
}

/// The line of the state of a person in the member list of a call: only the states that
/// the marks at the end of the row do not show (ADR 0735).
fn member_states(occupant: &Occupant) -> Vec<(Icon, SharedString)> {
    let mut states: Vec<(Icon, SharedString)> = Vec::new();
    match occupant.presence {
        Presence::Connecting => states.push((Icon::Retry, text::CALL_CONNECTING.into())),
        Presence::Reconnecting => states.push((Icon::Retry, text::CALL_RECONNECTING.into())),
        Presence::Here => {}
    }
    if occupant.hand_raised {
        states.push((Icon::Hand, text::HAND_RAISED.into()));
    }
    if occupant.sharing {
        states.push((Icon::Screen, text::SHARING_SCREEN.into()));
    }
    states
}

/// The counts of the tabs of the panel of a call (ADR 0761): the unread messages of the
/// chat of the call, and on Members the requests to enter that wait and, for a person who
/// may lower them, the raised hands.
pub(crate) fn call_tab_counts(view: &ShellView, panel: &CallPanel) -> (u64, u64) {
    let chat = view
        .lists()
        .and_then(|lists| lists.feed.as_ref())
        .map_or(0, |feed| feed.unread);
    let lowers_hands = panel.room().is_some_and(|room| {
        room.allowed.mute || room.meeting.as_ref().is_some_and(|meeting| meeting.by_self)
    });
    let hands = if lowers_hands {
        panel
            .people
            .iter()
            .filter(|person| person.hand_raised && !person.is_self)
            .count()
    } else {
        0
    };
    (chat, (view.entry_prompts.len() + hands) as u64)
}

impl Shell {
    /// The volume control of one person of the call. A control is made when its person is
    /// drawn first and follows the stored volume when that changes elsewhere.
    pub(crate) fn volume_control(
        &mut self,
        server_id: ServerId,
        account_id: AccountId,
        percent: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<SliderState>, FocusHandle) {
        let key = (server_id, account_id);
        let control = self.volumes.entry(key).or_insert_with(|| {
            let state = cx.new(|_| VolumeSlider::state(percent));
            let changes = cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
                let (value, release) = match event {
                    SliderEvent::Change(value) => (value.end(), false),
                    SliderEvent::Release(value) => (value.end(), true),
                };
                let percent = value.round().clamp(0.0, 200.0) as u16;
                this.state.update(cx, |state, cx| {
                    state.set_volume(server_id, account_id, percent, cx);
                    if release {
                        state.store_volume(server_id, account_id, cx);
                    }
                });
            });
            VolumeControl {
                state,
                focus: cx.focus_handle(),
                _changes: changes,
            }
        });
        let shown = control.state.read(cx).value().end().round() as u16;
        if shown != percent {
            control.state.update(cx, |state, cx| {
                state.set_value(f32::from(percent), window, cx)
            });
        }
        (control.state.clone(), control.focus.clone())
    }

    /// What the header of a voice channel shows after its title, for a channel that this
    /// device is not in: the place that the states of its call follow, and the action that
    /// enters the call: "Join call" with the arrow of the device check, or "Ask to join"
    /// with the state of the request while the room is locked or full for the person
    /// (ADR 0735, ADR 0739).
    pub(crate) fn render_voice_entry(
        &mut self,
        view: &ShellView,
        channel: &ChannelRow,
        voice: &VoiceState,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = theme.colors;
        let (Some(server), Some(workspace)) = (&view.selected, view.workspace()) else {
            return Vec::new();
        };
        let (server_id, workspace_id, channel_id) = (server.id, workspace.id, channel.id);
        let mut parts = vec![
            div()
                .flex_none()
                .w(px(1.0))
                .h(u(20.0))
                .bg(Hsla::from(colors.rule))
                .into_any_element(),
            div().flex_1().into_any_element(),
        ];
        // Without "connect" the server gives no place and takes no request, and the
        // channel offers neither (ADR 0790). A request of the person stays shown.
        if !channel.allowed.connect && voice.entry.is_none() {
            return parts;
        }
        if voice.relation == Relation::Outside && (voice.closed.is_some() || voice.entry.is_some())
        {
            parts.extend(self.render_entry_request(server_id, channel, voice, theme, cx));
            return parts;
        }
        let joining = voice.relation == Relation::Joining;
        let join = Button::new("join-call")
            .kind(ButtonKind::Green)
            .icon(Icon::Speaker)
            .label(if joining {
                text::JOINING_CALL
            } else {
                text::JOIN_CALL
            })
            .tooltip(text::ENTER_VOICE_CHANNEL)
            .accessible_label(text::JOIN_CALL)
            .disabled(joining)
            .selector("join-call")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state.update(cx, |state, cx| {
                    state.join_call(server_id, workspace_id, channel_id, cx);
                });
            }));
        parts.push(if joining {
            join.into_any_element()
        } else {
            self.join_control(
                join,
                ButtonKind::Green,
                super::device_checks::JoinCheck {
                    target: junto_media::calls::CallTarget {
                        server_id,
                        place: junto_client_core::protocol::call::CallPlace::Channel {
                            workspace_id,
                            channel_id,
                        },
                    },
                    invitation: None,
                    arrow: "join-call-check",
                },
                cx,
            )
        });
        parts
    }

    /// What the header of the voice channel of the call shows in place of the room
    /// controls while the call is restored.
    pub(crate) fn render_call_interruption(theme: &Theme) -> Vec<AnyElement> {
        vec![
            div()
                .id("call-reconnecting")
                .role(Role::Status)
                .aria_label(text::CALL_RECONNECTING)
                .debug_selector(|| "call-reconnecting".to_owned())
                .flex_none()
                .child(Flag::new(FlagKind::Warning, text::CALL_RECONNECTING).icon(Icon::Retry))
                .into_any_element(),
            div()
                .min_w_0()
                .truncate()
                .typeface(theme.types.small, theme)
                .text_size(u(13.0))
                .ink(theme.colors.ink_2)
                .child(text::ROOM_CONTROLS_RETURN)
                .into_any_element(),
        ]
    }

    /// The button of the header of a call that opens the settings of the application at
    /// "Voice and video", in the main window and in the call window (ADR 0735).
    /// The buttons of the header that open the panel of the call at one tab, in a narrow
    /// window and in the call window, with the counts of the tabs.
    pub(crate) fn render_call_panel_buttons(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (chat_waits, members_wait) = self
            .view
            .as_ref()
            .and_then(|view| Some((view, view.lists()?.call.as_ref()?)))
            .map_or((0, 0), |(view, panel)| call_tab_counts(view, panel));
        [
            (CallTab::Chat, Icon::Chat, text::CHAT, "open-call-chat"),
            (
                CallTab::Members,
                Icon::People,
                text::IN_THE_CALL,
                "open-call-members",
            ),
        ]
        .into_iter()
        .map(|(tab, shown, label, selector)| {
            let waits = match tab {
                CallTab::Chat => chat_waits,
                CallTab::Members => members_wait,
            };
            Button::new(selector)
                .icon(shown)
                .tooltip(label)
                .accessible_label(match tab {
                    CallTab::Chat if waits > 0 => {
                        SharedString::from(format!("{label}, {}", text::unread_messages(waits)))
                    }
                    CallTab::Members if waits > 0 => {
                        SharedString::from(format!("{label}, {}", text::members_waiting(waits)))
                    }
                    _ => SharedString::from(label),
                })
                .count((waits > 0).then(|| text::unread_count(waits)))
                .selector(selector)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_call_tab(tab, cx);
                    this.open_call_panel(cx);
                }))
                .into_any_element()
        })
        .collect()
    }

    /// The button of the call window, which has no channel column, that opens the panel of
    /// the call at the notices of the server of the call, with the count of those that the
    /// person has not read (ADR 0742). It is drawn also while the panel waits for the
    /// conversation of a direct-message call.
    pub(crate) fn render_call_notices_button(
        &mut self,
        view: &ShellView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unread = view.lists().map_or(0, |lists| lists.unread_notices);
        let label: SharedString = if unread > 0 {
            format!("{}, {}", text::ACTIVITY, text::unread_notices(unread)).into()
        } else {
            text::ACTIVITY.into()
        };
        Button::new("open-call-notices")
            .icon(Icon::Bell)
            .tooltip(text::ACTIVITY)
            .accessible_label(label)
            .count((unread > 0).then(|| text::unread_count(unread as u64)))
            .selector("open-call-notices")
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_call_notices(cx);
                this.open_call_panel(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Shows the notices of the server of the call in the panel of the call.
    pub(crate) fn open_call_notices(&mut self, cx: &mut Context<Self>) {
        if self.detached {
            self.state
                .update(cx, |state, cx| state.show_call_window_notices(true, cx));
            return;
        }
        let server_id = self
            .view
            .as_ref()
            .and_then(|view| view.selected.as_ref())
            .map(|server| server.id);
        if let Some(server_id) = server_id {
            self.members_open = false;
            self.state
                .update(cx, |state, cx| state.open_notices(server_id, cx));
        }
    }

    /// The panel of the call shows the notices of the server of the call.
    pub(crate) fn call_notices_open(&self, cx: &gpui::App) -> bool {
        self.state
            .read(cx)
            .view()
            .lists()
            .is_some_and(|lists| lists.notices.is_some())
    }

    /// The panel of the call shows a tab again in place of the notices.
    pub(crate) fn close_call_notices(&mut self, cx: &mut Context<Self>) {
        if self.detached {
            self.state
                .update(cx, |state, cx| state.show_call_window_notices(false, cx));
            return;
        }
        let in_call_with_notices = self
            .view
            .as_ref()
            .and_then(|view| view.lists())
            .is_some_and(|lists| lists.call.is_some() && lists.notices.is_some());
        if in_call_with_notices {
            self.state.update(cx, |state, cx| state.close_notices(cx));
        }
    }

    pub(crate) fn show_call_tab(&mut self, tab: CallTab, cx: &mut Context<Self>) {
        self.close_call_notices(cx);
        self.call_tab = tab;
        cx.notify();
    }

    /// The tile of a person on the stage: at `size`, or in the strip under the focused tile
    /// `focus`.
    fn stage_tile(
        &self,
        index: usize,
        occupant: &Occupant,
        focus: Option<junto_client_core::protocol::ids::AccountId>,
        size: (f32, f32),
        faces: &crate::state::people::ServerFaces,
        cx: &gpui::App,
    ) -> PersonTile {
        let (marks, label) = tile_marks(occupant);
        let name: SharedString = if occupant.is_self {
            format!("{} ({})", occupant_name(occupant), text::YOU).into()
        } else {
            occupant_name(occupant)
        };
        let focused = focus == Some(occupant.account_id);
        PersonTile::new(
            ("tile", index),
            name,
            occupant.account_id.as_uuid().as_u128(),
            label,
        )
        .map(|tile| {
            if focus.is_some() && !focused {
                tile.in_strip()
            } else {
                tile.size(size)
            }
        })
        .focused(focused)
        .picture(faces.image(occupant.account_id))
        .presence(faces.presence(occupant.account_id))
        .name_color(faces.color(occupant.account_id))
        .when_some(faces.server_id(), |tile, server| {
            tile.profile(crate::ui::OpenProfile {
                server,
                account: occupant.account_id,
            })
        })
        .camera_view(self.camera_request(occupant, cx))
        .camera_picture(self.camera_image(occupant))
        .speaking(matches!(
            occupant.microphone,
            Microphone::Open { speaking: true }
        ))
        .sound(tile_sound(occupant))
        .marks(marks)
        .when_some(self.call_menu_trigger(occupant, cx), |tile, open| {
            tile.on_menu(open)
        })
        .selector(format!("call-tile:{}", occupant.account_id))
    }

    /// The stage of the call: the people as tiles, or what the call waits for.
    pub(crate) fn render_stage(
        &self,
        panel: &CallPanel,
        theme: &Theme,
        shell: gpui::WeakEntity<Self>,
        cx: &gpui::App,
    ) -> AnyElement {
        let colors = theme.colors;
        let faces = self.shown_faces().in_workspace(
            self.view
                .as_ref()
                .and_then(|view| view.call.as_ref())
                .and_then(|call| call.workspace_id),
        );
        let people = panel.people.as_slice();
        // A direct-message call rings until the other person takes a place in it.
        let ringing = panel.direct().filter(|direct| !direct.joined);
        let waiting = |title: &'static str, sentence: String, selector: &'static str| {
            div()
                .id(selector)
                .role(Role::Status)
                .aria_label(title)
                .debug_selector(move || selector.to_owned())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .w_full()
                .max_w(u(784.0))
                .h_full()
                .max_h(u(490.0))
                .px(u(24.0))
                .rounded(u(theme.metrics.radius_small))
                .border_1()
                .border_color(Hsla::from(colors.basalt_rule))
                .bg(Hsla::from(colors.basalt_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(10.0))
                        .typeface(theme.types.state_title, theme)
                        .ink(colors.bone)
                        .child(icon(Icon::Retry, 22.0, colors.ochre))
                        .child(title),
                )
                .child(
                    div()
                        .mt(u(8.0))
                        .max_w(u(620.0))
                        .typeface(theme.types.notice, theme)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .ink(colors.bone_2)
                        .text_center()
                        .child(sentence),
                )
        };
        let viewport = div()
            .id("camera-viewport")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_start()
            .overflow_y_scroll()
            .p(u(12.0));
        let note = |sentence: String| {
            div()
                .typeface(theme.types.small, theme)
                .text_size(u(13.0))
                .line_height(u(18.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .ink(colors.bone_2)
                .child(sentence)
        };
        let body = match panel.phase {
            Phase::Entering => viewport.justify_center().child(waiting(
                text::CALL_ENTERING,
                text::CALL_ENTERING_HELP.to_owned(),
                "call-entering",
            )),
            Phase::Connecting => viewport.justify_center().child(waiting(
                text::CONNECTING_TO_CALL,
                text::CONNECTING_TO_CALL_HELP.to_owned(),
                "call-connecting",
            )),
            Phase::Reconnecting => viewport.justify_center().child(waiting(
                text::CALL_RECONNECTING,
                text::connection_dropped(
                    panel.interrupted_at,
                    panel.place_name(),
                    self.state.read(cx).hour_cycle(),
                ),
                "call-lost",
            )),
            Phase::Connected => {
                let ids: Vec<_> = people.iter().map(|p| p.account_id).collect();
                let cameras: Vec<_> = people
                    .iter()
                    .filter(|p| self.camera_image(p).is_some())
                    .map(|p| p.account_id)
                    .collect();
                let pinned = self.state.read(cx).pinned_call_person();
                let hidden: Vec<_> = super::camera::hidden_people(
                    &ids,
                    &self.people_with_video(people, cx),
                    panel.hide_without_video,
                )
                .into_iter()
                .filter(|person| Some(*person) != pinned)
                .collect();
                let speakers: Vec<_> = people
                    .iter()
                    .filter(|p| matches!(p.microphone, Microphone::Open { speaking: true }))
                    .map(|p| p.account_id)
                    .collect();
                let focus = if pinned.is_some() {
                    pinned
                } else if self.camera_focus {
                    super::camera::focused_camera(self.focused_camera.get(), &cameras, &speakers)
                } else {
                    None
                };
                self.focused_camera.set(focus);
                let shown: Vec<&Occupant> = people
                    .iter()
                    .filter(|p| !hidden.contains(&p.account_id))
                    .collect();
                let area = self.stage_area.get().unwrap_or((
                    crate::ui::tile::TILE_SIZE.0 * 2.0 + crate::ui::tile::TILE_GAP,
                    crate::ui::tile::TILE_SIZE.1,
                ));
                // The focused tile fills the stage above the rows of the strip: the strip
                // wraps when its tiles do not fit across the stage.
                let others = shown.len().saturating_sub(usize::from(focus.is_some()));
                let (columns, size) = match focus {
                    Some(_) if others > 0 => crate::ui::tile::grid(
                        1,
                        (
                            area.0,
                            area.1 - crate::ui::tile::strip_height(others, area.0),
                        ),
                    ),
                    Some(_) => crate::ui::tile::grid(1, area),
                    None => crate::ui::tile::grid(shown.len(), area),
                };
                let (large, strip): (Vec<_>, Vec<_>) = shown
                    .iter()
                    .enumerate()
                    .partition(|(_, p)| focus.is_none() || focus == Some(p.account_id));
                let width = match focus {
                    Some(_) => size.0,
                    None => {
                        columns as f32 * size.0
                            + crate::ui::tile::TILE_GAP * columns.saturating_sub(1) as f32
                    }
                };
                // A call of many people builds only the lines of tiles in view of the stage:
                // the rows of the grid, or the rows of the strip under a focused tile
                // (ADR 0735).
                let gap = crate::ui::tile::TILE_GAP;
                let lines = |id: &'static str,
                             tiles: Vec<(usize, Occupant)>,
                             across: usize,
                             height: f32| {
                    let across = across.max(1);
                    let heights = vec![height; tiles.len().div_ceil(across)];
                    let shell = shell.clone();
                    let faces = faces.clone();
                    crate::ui::in_view::in_view(id, heights, gap, move |range, _, cx| {
                        let Some(shell) = shell.upgrade() else {
                            return Vec::new();
                        };
                        let this = shell.read(cx);
                        tiles
                            .chunks(across)
                            .skip(range.start)
                            .take(range.len())
                            .map(|row| {
                                div()
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .gap(u(gap))
                                    .w_full()
                                    .children(row.iter().map(|(index, person)| {
                                        let id = person.account_id;
                                        div()
                                            .when(focus == Some(id), |tile| {
                                                tile.debug_selector(move || {
                                                    format!("person-stage:{id}")
                                                })
                                            })
                                            .child(this.stage_tile(
                                                *index, person, focus, size, &faces, cx,
                                            ))
                                    }))
                                    .into_any_element()
                            })
                            .collect()
                    })
                };
                let owned = |tiles: Vec<(usize, &&Occupant)>| {
                    tiles
                        .into_iter()
                        .map(|(index, person)| (index, (*person).clone()))
                        .collect::<Vec<_>>()
                };
                let large_lines = lines(
                    "call-grid",
                    owned(large),
                    if focus.is_some() { 1 } else { columns },
                    size.1,
                );
                let has_strip = !strip.is_empty();
                let strip_lines = lines(
                    "call-strip",
                    owned(strip),
                    crate::ui::tile::strip_across(area.0),
                    crate::ui::tile::STRIP_TILE_SIZE.1,
                );
                let measured = self.stage_area.clone();
                let shell = shell.clone();
                // The size of the free area of the stage, in design pixels: a new size draws
                // the tiles again at the size that fills it.
                let measure = gpui::canvas(
                    move |bounds, window, cx| {
                        let scale = f32::from(window.rem_size()) / 16.0;
                        let size = (
                            (f32::from(bounds.size.width) / scale).floor(),
                            (f32::from(bounds.size.height) / scale).floor(),
                        );
                        if size.0 <= 0.0 || measured.get() == Some(size) {
                            return;
                        }
                        measured.set(Some(size));
                        window.defer(cx, move |_, cx| {
                            let _ = shell.update(cx, |_, cx| cx.notify());
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full();
                viewport.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .items_center()
                        .child(
                            div()
                                .id("call-area")
                                .debug_selector(|| "call-area".to_owned())
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_y_scroll()
                                // A stage whose people are all hidden shows no tile, only
                                // the note under it.
                                .when(!shown.is_empty(), |stage| {
                                    stage.child(crate::ui::area(crate::ui::CENTRED))
                                })
                                .child(measure)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_none()
                                        .min_h_full()
                                        .w_full()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .id("call-people")
                                                .role(Role::List)
                                                .aria_label(text::IN_THE_CALL)
                                                .debug_selector(|| "call-people".to_owned())
                                                .relative()
                                                .flex()
                                                .flex_col()
                                                .w(u(width))
                                                .max_w_full()
                                                .flex_none()
                                                .child(large_lines)
                                                .child(self.stage_controls.mark()),
                                        )
                                        .when(has_strip, |area| {
                                            area.child(
                                                div()
                                                    .debug_selector(|| {
                                                        "call-focus-strip".to_owned()
                                                    })
                                                    .relative()
                                                    .flex()
                                                    .flex_col()
                                                    .mt(u(crate::ui::tile::TILE_GAP))
                                                    .w_full()
                                                    .flex_none()
                                                    .child(strip_lines)
                                                    .child(self.stage_controls.mark()),
                                            )
                                        }),
                                ),
                        )
                        .when_some(ringing, |viewport, direct| {
                            viewport.child(
                                div()
                                    .debug_selector(|| "direct-call-ringing".to_owned())
                                    .mt(u(14.0))
                                    .child({
                                        let name =
                                            direct.name.as_deref().unwrap_or(text::UNKNOWN_PERSON);
                                        let line = text::calling(Some(name));
                                        let end = line.len().saturating_sub('…'.len_utf8());
                                        let label = super::people::name_in_sentence(
                                            line,
                                            end.saturating_sub(name.len())..end,
                                            direct.other.and_then(|account| faces.color(account)),
                                            colors.travertine,
                                            false,
                                        );
                                        match direct.other {
                                            Some(account) => super::people::person_element(
                                                &faces,
                                                account,
                                                name,
                                                "ringing-person",
                                                label,
                                            ),
                                            None => label.into_any_element(),
                                        }
                                    }),
                            )
                        })
                        .when(ringing.is_none() && people.len() < 2, |viewport| {
                            viewport.child(
                                div()
                                    .debug_selector(|| "alone-in-call".to_owned())
                                    .mt(u(14.0))
                                    .child(note(text::ALONE_IN_CALL.to_owned())),
                            )
                        })
                        .children(
                            self.hidden_note(people, &hidden, theme, cx)
                                .map(|note| note.mt(u(14.0))),
                        ),
                )
            }
        };
        div()
            .id("call-stage")
            .relative()
            .overflow_hidden()
            .debug_selector(|| "call-stage".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(Hsla::from(colors.stage))
            .child(body)
            .when(panel.phase == Phase::Reconnecting, |stage| {
                stage.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(u(106.0))
                        .px(u(12.0))
                        .pb(u(14.0))
                        .border_t_1()
                        .border_color(Hsla::from(colors.basalt_rule))
                        .bg(Hsla::from(colors.basalt_deep))
                        .child(note(text::SOUND_RETURNS.to_owned())),
                )
            })
            .into_any_element()
    }

    /// The panel of a call, with the row of its two tabs.
    pub(crate) fn render_call_panel(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &theme(cx);
        let colors = theme.colors;
        // The notices of the server of the call take the place of the tab that is shown
        // (ADR 0742).
        let notices = view
            .lists()
            .and_then(|lists| lists.notices.as_ref())
            .zip(view.selected.as_ref().map(|server| server.id));
        let (chat_waits, members_wait) = call_tab_counts(view, panel);
        let tab = |tab: CallTab,
                   shown: Icon,
                   label: &'static str,
                   selector: &'static str,
                   cx: &mut Context<Self>| {
            let open = self.call_tab == tab && notices.is_none();
            let waits = match tab {
                CallTab::Chat => chat_waits,
                CallTab::Members => members_wait,
            };
            Tab::new(selector, shown, label)
                .on(open)
                .count((waits > 0 && !open).then(|| text::unread_count(waits)))
                .selector(selector)
                .on_click(cx.listener(move |this, _, _, cx| this.show_call_tab(tab, cx)))
        };
        let tabs = div()
            .id("call-tabs")
            .debug_selector(|| "call-tabs".to_owned())
            .role(Role::TabList)
            .aria_label(SharedString::from(panel.place_name().to_owned()))
            .flex()
            .flex_none()
            .items_stretch()
            .h(u(42.0))
            .px(u(8.0))
            .border_b_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.limestone))
            // The tabs give up their width before the close button does: the button
            // stays inside the panel.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_stretch()
                    .overflow_hidden()
                    .child(tab(
                        CallTab::Chat,
                        Icon::Chat,
                        text::CHAT,
                        "call-tab-chat",
                        cx,
                    ))
                    .child(tab(
                        CallTab::Members,
                        Icon::People,
                        text::IN_THE_CALL,
                        "call-tab-members",
                        cx,
                    )),
            )
            // The panel closes in every window, as the server book does; the stage then
            // takes its width (round 2 item 16).
            .child(
                div().flex().flex_none().items_center().child(
                    Button::new("close-call-panel")
                        .kind(ButtonKind::Ghost)
                        .icon(if narrow { Icon::X } else { Icon::CollapseRight })
                        .tooltip(text::CLOSE_PANEL)
                        .selector("close-call-panel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_call_panel(cx);
                            this.focus.focus(window, cx);
                        })),
                ),
            );
        // Pins, Search and the bell stand in a row of their own under the tabs: beside them
        // the labels of the tabs and their counts did not fit whole in the column (ADR 0742).
        let toolbar = self.render_call_column_icons(view, panel, cx).map(|icons| {
            div()
                .id("call-toolbar")
                .debug_selector(|| "call-toolbar".to_owned())
                .flex()
                .flex_none()
                .items_center()
                .justify_end()
                .h(u(34.0))
                .px(u(8.0))
                .border_b_1()
                .border_color(Hsla::from(colors.rule))
                .bg(Hsla::from(colors.limestone))
                .child(icons)
        });
        // A thread, the pin list or the transcript of a recording of the channel of the
        // call opens over its chat, with a way back to the chat (ADR 0741).
        // They belong to the Chat tab: "In the call" shows the people whatever is open.
        let pane = match (&notices, self.call_tab) {
            (Some((shown, server_id)), _) => self.render_notices_panel(*server_id, shown, true, cx),
            (None, CallTab::Chat) => {
                match self.render_call_column_view(view, panel, theme, window, cx) {
                    Some(over) => over,
                    None => self.render_call_chat(view, panel, theme, window, cx),
                }
            }
            (None, CallTab::Members) => self.render_call_members(view, panel, theme, window, cx),
        };
        let search = self
            .call_search_open
            .then(|| self.render_search_field(true, cx))
            .map(|field| {
                div()
                    .flex_none()
                    .px(u(10.0))
                    .py(u(6.0))
                    .border_b_1()
                    .border_color(Hsla::from(colors.rule))
                    .child(field)
            });
        div()
            .id("call-panel")
            .role(Role::Complementary)
            .aria_label(SharedString::from(panel.place_name().to_owned()))
            .debug_selector(|| "call-panel".to_owned())
            .flex()
            .flex_col()
            .flex_none()
            // A panel over the content also holds its close button beside the tabs.
            .w(u(
                self.call_panel_width(cx) + if narrow { PANEL_CLOSE_WIDTH } else { 0.0 }
            ))
            .h_full()
            .bg(Hsla::from(colors.plaster))
            .border_l_1()
            .border_color(Hsla::from(colors.rule))
            .child(tabs)
            .children(toolbar)
            .children(search)
            .child(pane)
            .into_any_element()
    }

    /// The channel of the call of a voice channel, when the window shows that channel: its
    /// thread, pins and transcripts belong to the right column of the call.
    fn call_channel_shown<'a>(
        view: &'a ShellView,
        panel: &CallPanel,
    ) -> Option<&'a crate::state::view::WorkspaceView> {
        let channel_id = view.call.as_ref()?.channel_id?;
        panel.channel()?;
        view.workspace()
            .filter(|workspace| workspace.channel.as_ref().map(|row| row.id) == Some(channel_id))
    }

    /// Pins and Search of the channel of the call, and Activity, as icons in the row under the
    /// tabs of the right column (ADR 0741, ADR 0742).
    fn render_call_column_icons(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let channel_tools = self.render_call_channel_tools(view, panel, cx);
        // The activity of the server of the call opens in place of the tab (ADR 0742), also
        // in a call without a channel.
        let activity = view
            .lists()
            .map(|lists| self.render_activity_button(lists, true, cx));
        if channel_tools.is_none() && activity.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(u(2.0))
                .children(channel_tools.into_iter().flatten())
                .children(activity)
                .into_any_element(),
        )
    }

    /// Pins and Search of the channel of the call, while the column shows it.
    fn render_call_channel_tools(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        cx: &mut Context<Self>,
    ) -> Option<Vec<AnyElement>> {
        let workspace = Self::call_channel_shown(view, panel)?;
        let channel = workspace.channel.as_ref()?;
        let server_id = view.selected.as_ref()?.id;
        let channel_id = channel.id;
        let pins_open = workspace.pins.is_some();
        let searching = self.call_search_open;
        // The pinned messages are read from the history (ADR 0790).
        let pins = channel.allowed.read_history.then(|| {
            Button::new("call-pins")
                .kind(ButtonKind::Ghost)
                .icon(Icon::Pin)
                .tooltip(if pins_open {
                    text::CLOSE_PINS
                } else {
                    text::SHOW_PINS
                })
                .accessible_label(text::PINS)
                .selected(pins_open)
                .selector("call-pins")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if pins_open {
                        this.close_side_view(cx);
                    } else {
                        this.show_call_tab(CallTab::Chat, cx);
                        this.open_pins(server_id, channel_id, cx);
                    }
                }))
                .into_any_element()
        });
        let search = Button::new("call-search")
            .kind(ButtonKind::Ghost)
            .icon(Icon::Search)
            .tooltip(text::SEARCH)
            .accessible_label(text::SEARCH)
            .selected(searching)
            .selector("call-search")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.call_search_open = !searching;
                if this.call_search_open {
                    let field = this.search_field.clone();
                    this.focus_field(&field, window, cx);
                }
                cx.notify();
            }))
            .into_any_element();
        Some(pins.into_iter().chain([search]).collect())
    }

    /// A thread, the pin list or the transcript of a recording of the channel of the call,
    /// over the chat of the right column, under a row that goes back to the chat.
    fn render_call_column_view(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let workspace = Self::call_channel_shown(view, panel)?;
        let server_id = view.selected.as_ref()?.id;
        let feed = view.lists().and_then(|lists| lists.feed.as_ref());
        let body = if let Some(thread) = &workspace.thread {
            self.render_thread_panel(thread, window, cx)
        } else if let Some(pins) = &workspace.pins {
            self.render_pins_panel(pins, feed, window, cx)
        } else if let Some(transcript) = &workspace.transcript {
            self.render_transcript_panel(server_id, transcript, window, cx)
        } else {
            return None;
        };
        let colors = theme.colors;
        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(u(6.0))
                        .py(u(4.0))
                        .border_b_1()
                        .border_color(Hsla::from(colors.rule_soft))
                        .child(
                            Button::new("call-back-to-chat")
                                .kind(ButtonKind::Ghost)
                                .icon(Icon::ChevronLeft)
                                .label(text::CHAT)
                                .tooltip(text::BACK_TO_CHAT)
                                .accessible_label(text::BACK_TO_CHAT)
                                .selector("call-back-to-chat")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_side_view(cx);
                                    this.show_call_tab(CallTab::Chat, cx);
                                })),
                        ),
                )
                .child(div().flex().flex_col().flex_1().min_h_0().child(body))
                .into_any_element(),
        )
    }

    /// The notices of the server of the call in the place of the panel of the call, while
    /// the call window has no panel: before the state holds the conversation of a
    /// direct-message call. Absent while the notices are not open.
    pub(crate) fn render_call_notices_alone(
        &mut self,
        view: &ShellView,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = view.lists()?.notices.as_ref()?;
        let server_id = view.selected.as_ref()?.id;
        let theme = theme(cx);
        let colors = theme.colors;
        let list = self.render_notices_panel(server_id, shown, true, cx);
        Some(
            div()
                .id("call-panel")
                .role(Role::Complementary)
                .aria_label(text::ACTIVITY)
                .debug_selector(|| "call-panel".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .w(u(self.call_panel_width(cx)))
                .h_full()
                .bg(Hsla::from(colors.plaster))
                .border_l_1()
                .border_color(Hsla::from(colors.rule))
                .child(list)
                .into_any_element(),
        )
    }

    /// The chat of the call in the panel of the call: the messages of the voice channel, or
    /// of the direct conversation of a direct-message call, and the composer.
    fn render_call_chat(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let feed = match view.lists() {
            Some(lists) => self.render_feed(lists, true, Vec::new(), window, cx),
            None => div().flex_1().into_any_element(),
        };
        div()
            .id("call-chat")
            .debug_selector(|| "call-chat".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(8.0))
                    .h(u(38.0))
                    .pl(u(14.0))
                    .pr(u(10.0))
                    .border_b_1()
                    .border_color(Hsla::from(colors.rule_soft))
                    .typeface(theme.types.small, theme)
                    .text_size(u(13.0))
                    .ink(colors.ink_2)
                    .child(
                        div()
                            .flex_none()
                            .max_w(u(180.0))
                            .truncate()
                            .typeface(theme.types.name, theme)
                            .ink(colors.ink)
                            .child(panel.place_name().to_owned()),
                    )
                    .child(match panel.place {
                        PanelPlace::Channel(_) => text::VOICE_CHANNEL_CHAT,
                        PanelPlace::Direct(_) => text::DIRECT_CALL_CHAT,
                    }),
            )
            .child(feed)
            .into_any_element()
    }

    fn render_call_members(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let server_id = view.selected.as_ref().map(|server| server.id);
        let people: Rc<Vec<Occupant>> = Rc::new(panel.people.clone());
        // Outside the call: the members of the workspace, or the other person of a
        // direct-message call while it rings.
        // The field at the top of the list finds people by their name.
        let wanted = self.invite_find.read(cx).value().trim().to_lowercase();
        let found = |name: &str| wanted.is_empty() || name.to_lowercase().contains(&wanted);
        let people: Rc<Vec<Occupant>> = Rc::new(
            people
                .iter()
                .filter(|person| found(&occupant_name(person)))
                .cloned()
                .collect(),
        );
        let outside: Rc<Vec<OutsideRow>> = Rc::new(match &panel.place {
            PanelPlace::Channel(channel) => channel
                .outside
                .iter()
                .filter(|member| found(&member.name))
                .map(|member| OutsideRow {
                    account_id: member.account_id,
                    name: member.name.clone().into(),
                    state: member
                        .place
                        .as_ref()
                        .map(|place| (Icon::Speaker, text::in_channel(place).into())),
                    invite: channel.room.ready.then_some(member.invitation),
                })
                .collect(),
            PanelPlace::Direct(direct) if !direct.joined => direct
                .other
                .map(|other| {
                    vec![OutsideRow {
                        account_id: other,
                        name: panel.place_name().to_owned().into(),
                        state: Some((Icon::PhoneOutgoing, text::CALLING.into())),
                        invite: None,
                    }]
                })
                .unwrap_or_default(),
            PanelPlace::Direct(_) => Vec::new(),
        });
        // The list lays out only the rows in view: a call in a workspace of hundreds of
        // members lists all of them outside the call. Each workspace has a
        // list of its own, so another one does not open at the scroll position of the last.
        // A list of another server, account or workspace keeps only its scroll position; the
        // list of a server whose account changed, and of a workspace that the server does not
        // list any more, goes.
        let state = self.state.read(cx);
        let scope = server_id
            .zip(view.person.account_id)
            .map(|(server, account)| {
                (
                    server,
                    account,
                    panel.channel().and(view.workspace().map(|shown| shown.id)),
                )
            });
        self.call_members
            .retain(|(server, account, workspace), list| {
                let held = state
                    .server(*server)
                    .filter(|held| held.owner().map(|owner| owner.account_id) == Some(*account));
                let listed = held.is_some_and(|held| {
                    workspace.is_none_or(|workspace| {
                        held.live()
                            .view()
                            .model
                            .is_some_and(|model| model.workspace(workspace).is_some())
                    })
                });
                if Some((*server, *account, *workspace)) != scope {
                    list.rows = None;
                }
                listed
            });
        let list = match scope {
            Some(scope) => self
                .call_members
                .entry(scope)
                .or_insert_with(|| CallMembersList {
                    state: gpui::ListState::new(0, gpui::ListAlignment::Top, gpui::px(400.0)),
                    rows: None,
                }),
            None => return div().into_any_element(),
        };
        let shape = (people.clone(), outside.clone());
        if list.rows.as_ref() != Some(&shape) {
            let count = 1 + people.len() + usize::from(!outside.is_empty()) + outside.len() + 1;
            super::changed_rows(&list.state, count);
            list.rows = Some(shape);
        }
        let state = list.state.clone();
        let render = cx.processor(move |this: &mut Self, index: usize, _, cx| {
            div()
                .w_full()
                .child(this.call_member_item(index, &people, &outside, cx))
                .into_any_element()
        });
        let list = div()
            .id("call-members")
            .debug_selector(|| "call-members".to_owned())
            .role(Role::List)
            .aria_label(text::IN_THE_CALL)
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(gpui::list(state.clone(), render).size_full())
            .child(crate::ui::area("call-members"))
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
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div().flex_none().px(u(12.0)).pt(u(10.0)).pb(u(4.0)).child(
                    crate::ui::Field::new(&self.invite_find, text::FIND_A_MEMBER)
                        .kind(crate::ui::FieldKind::Find)
                        .selector("call-members-find"),
                ),
            )
            .child(list)
            .into_any_element()
    }

    /// One item of the member list of a call: the label of the people in the call, a
    /// person in the call, the label of the people outside it, a person outside, or the
    /// space at the end.
    fn call_member_item(
        &mut self,
        index: usize,
        people: &[Occupant],
        outside: &[OutsideRow],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let faces = self.shown_faces().in_workspace(
            self.view
                .as_ref()
                .and_then(|view| view.call.as_ref())
                .and_then(|call| call.workspace_id),
        );
        let state_line = |states: Vec<(Icon, SharedString)>| {
            let mut line = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(5.0))
                .typeface(theme.types.small, &theme)
                .line_height(u(18.0))
                .ink(colors.ink_2);
            for (index, (shown, label)) in states.into_iter().enumerate() {
                if index > 0 {
                    line = line.child(
                        div()
                            .flex_none()
                            .w(px(1.0))
                            .h(u(10.0))
                            .mx(u(3.0))
                            .bg(Hsla::from(colors.rule)),
                    );
                }
                line = line.child(icon(shown, 13.0, colors.ink_3)).child(label);
            }
            line
        };
        let row = |index: usize, account_id: AccountId, label: SharedString| {
            div()
                .id(("call-member", account_id.as_uuid().as_u128() as u64))
                .role(Role::ListItem)
                .aria_label(label)
                .debug_selector(move || format!("call-member:{account_id}"))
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
                .child(
                    div()
                        .mt(u(2.0))
                        .child(super::people::avatar(&faces, account_id, 30.0)),
                )
        };
        let name_line =
            |name: SharedString, account: AccountId, is_self: bool, camera: Option<AccountId>| {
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
                                account,
                                name,
                                "call-person-name",
                            )),
                    )
                    .when_some(camera, |line, account| {
                        line.child(
                            div()
                                .id(format!("member-camera:{account}"))
                                .debug_selector(move || format!("member-camera:{account}"))
                                .tooltip(tooltip(text::CAMERA_ON))
                                .child(icon(Icon::Camera, 14.0, colors.ink_2)),
                        )
                    })
                    .when(is_self, |line| {
                        line.child(
                            div()
                                .flex_none()
                                .typeface(theme.types.small, &theme)
                                .ink(colors.ink_2)
                                .child(text::YOU),
                        )
                    })
            };
        if index == 0 {
            return SectionLabel::new(text::IN_THE_CALL)
                .count(people.len())
                .into_any_element();
        }
        if let Some(occupant) = people.get(index - 1) {
            let index = index - 1;
            let name = occupant_name(occupant);
            let (_, label) = tile_marks(occupant);
            let mark: AnyElement = match occupant.microphone {
                Microphone::Held(_) => {
                    icon(Icon::MicrophoneHeld, 14.0, colors.terracotta_deep).into_any_element()
                }
                Microphone::Closed => {
                    icon(Icon::MicrophoneOff, 14.0, colors.terracotta_deep).into_any_element()
                }
                Microphone::Open { .. } => {
                    Meter::new(occupant.level.unwrap_or(0)).into_any_element()
                }
            };
            let camera = self
                .camera_request(occupant, cx)
                .map(|_| occupant.account_id);
            let states = member_states(occupant);
            let item = row(index, occupant.account_id, label.into())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            name_line(name, occupant.account_id, occupant.is_self, camera)
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(u(6.0))
                                        .when(occupant.sound_off, |marks| {
                                            marks.child(icon(
                                                Icon::PhonesOff,
                                                14.0,
                                                colors.terracotta_deep,
                                            ))
                                        })
                                        .child(mark),
                                ),
                        )
                        .when(!states.is_empty(), |column| {
                            column.child(state_line(states))
                        }),
                )
                .into_any_element();
            return self.call_member_target(
                occupant.account_id,
                occupant_name(occupant).to_string(),
                true,
                item,
                cx,
            );
        }
        let rest = index - 1 - people.len();
        if outside.is_empty() {
            return div().h(u(4.0)).into_any_element();
        }
        if rest == 0 {
            return SectionLabel::new(text::NOT_IN_THE_CALL)
                .count(outside.len())
                .into_any_element();
        }
        match outside.get(rest - 1) {
            Some(OutsideRow {
                account_id,
                name,
                state,
                invite,
            }) => {
                let action =
                    invite.map(|invitation| self.invite_action(*account_id, invitation, cx));
                self.call_member_target(
                    *account_id,
                    name.to_string(),
                    false,
                    row(people.len() + rest - 1, *account_id, name.clone())
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(name_line(name.clone(), *account_id, false, None))
                                .when_some(state.clone(), |column, state| {
                                    column.child(state_line(vec![state]))
                                }),
                        )
                        .children(action)
                        .into_any_element(),
                    cx,
                )
            }
            None => div().h(u(4.0)).into_any_element(),
        }
    }

    /// "Invite" on the row of a person outside the call, or "Invited" with the button that
    /// cancels the invitation (ADR 0739). The press acts alone: the row is not selected and
    /// its menu does not open.
    fn invite_action(
        &self,
        account_id: AccountId,
        invitation: Option<junto_client_core::protocol::ids::CallInvitationId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match invitation {
            Some(invitation_id) => {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(2.0))
                    .child(
                        Button::new(SharedString::from(format!("invited:{account_id}")))
                            .label(text::INVITED)
                            .disabled(true)
                            .h(u(26.0)),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("withdraw-invitation:{account_id}"))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "withdraw-invitation:{account_id}"
                                )))
                                .kind(ButtonKind::Ghost)
                                .icon(Icon::X)
                                .tooltip(text::WITHDRAW_INVITATION)
                                .accessible_label(text::WITHDRAW_INVITATION)
                                .on_click(self.call_listener(cx, move |this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.withdraw_invitation(invitation_id, cx);
                                    });
                                })),
                            ),
                    )
                    .into_any_element()
            }
            None => div()
                .flex_none()
                .debug_selector(move || format!("invite:{account_id}"))
                .child(
                    Button::new(SharedString::from(format!("invite:{account_id}")))
                        .label(text::INVITE)
                        .tooltip(text::INVITE_HELP)
                        .h(u(26.0))
                        .on_click(self.call_listener(cx, move |this, _, _, cx| {
                            this.state
                                .update(cx, |state, cx| state.invite(account_id, cx));
                        })),
                )
                .into_any_element(),
        }
    }

    /// The strip of the person's call, above the profile strip. It is drawn while this
    /// device is in a call, whatever server and channel the window shows.
    pub(crate) fn render_call_strip(
        &mut self,
        strip: &CallStrip,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let name: SharedString = strip
            .name
            .clone()
            .unwrap_or_else(|| text::A_VOICE_CHANNEL.to_owned())
            .into();
        let interrupted = strip.phase == Phase::Reconnecting;
        // The input mode is stated while it is push to talk: the microphone sends nothing
        // until the key is held.
        // The keys of push to talk as they work now: the binding of the person, or the key
        // of the sound settings (ADR 0777).
        let push_to_talk = {
            let state = self.state.read(cx);
            // The permissions of the channel of the call can require it (ADR 0790).
            (!interrupted
                && (state.voice().input_mode == junto_client_core::voice::InputMode::PushToTalk
                    || strip.withheld.voice_activity))
                .then(|| state.talk_keys())
                .flatten()
        };
        let (ground, ink) = if interrupted {
            (colors.ochre, colors.ink)
        } else {
            (colors.cypress, colors.call_text)
        };
        let leave = |cx: &mut Context<Self>| {
            Button::new("leave-call")
                .kind(ButtonKind::CallLeave)
                .icon(Icon::PhoneOff)
                .tooltip(text::LEAVE_CALL)
                .accessible_label(text::LEAVE_CALL)
                .selector("leave-call")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.update(cx, |state, cx| state.leave_call(cx));
                }))
        };
        let state_word = match strip.phase {
            Phase::Connected => text::IN_CALL,
            Phase::Connecting => text::CALL_CONNECTING,
            Phase::Entering => text::CALL_ENTERING,
            Phase::Reconnecting => text::CALL_RECONNECTING,
        };
        // The state in strong type and the name of the voice channel, as one line of text
        // that is cut at the width of the strip.
        let line = format!("{state_word} · {name}");
        let strong = if interrupted {
            0..state_word.len()
        } else {
            line.len() - name.len()..line.len()
        };
        let label = line.clone();
        let first = div()
            .flex()
            .items_center()
            .gap(u(7.0))
            .typeface(theme.types.control, theme)
            .text_size(u(13.5))
            .line_height(u(18.0))
            .child(icon(
                if interrupted {
                    Icon::Retry
                } else if strip.channel_id.is_some() {
                    Icon::Speaker
                } else {
                    // A direct or group call has no voice channel.
                    Icon::Phone
                },
                15.0,
                ink,
            ))
            .child(
                div()
                    .id("show-call")
                    .role(Role::Button)
                    .aria_label(label)
                    .debug_selector(|| "show-call".to_owned())
                    .tooltip(tooltip(text::SHOW_CALL))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |style| {
                        style.shadow(crate::ui::focus_ring(colors.ochre, 2.0))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| state.show_call(cx));
                    }))
                    .child(StyledText::new(line).with_highlights([(
                        strong,
                        gpui::HighlightStyle {
                            font_weight: Some(gpui::FontWeight::BOLD),
                            ..gpui::HighlightStyle::default()
                        },
                    )])),
            )
            .when_some(
                strip.elapsed.filter(|_| strip.phase == Phase::Connected),
                |line, elapsed| {
                    line.child(
                        div()
                            .id("call-time")
                            .debug_selector(|| "call-time".to_owned())
                            .tooltip(tooltip(text::CALL_TIME))
                            .flex_none()
                            .typeface(theme.types.mono_field, theme)
                            .text_size(u(13.5))
                            .ink(colors.call_text_hi)
                            .child(text::call_time(elapsed)),
                    )
                },
            );
        let second = if interrupted {
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .mt(u(7.0))
                .typeface(theme.types.small, theme)
                .line_height(u(16.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(div().flex_1().min_w_0().child(text::MICROPHONE_PAUSED))
                .child(leave(cx))
        } else {
            // The hand of the person. A direct-message call has no meeting mode and no
            // hand (ADR 0505).
            let hand = strip.hand_raised.map(|raised| {
                Button::new("call-hand")
                    .kind(if raised {
                        ButtonKind::CallOn
                    } else {
                        ButtonKind::Call
                    })
                    .icon(Icon::Hand)
                    .tooltip(if raised {
                        text::LOWER_HAND
                    } else {
                        text::RAISE_HAND
                    })
                    .selector("call-hand")
                    .on_click(self.call_listener(cx, move |this, _, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.set_hand(!raised, cx));
                    }))
            });
            // A source that the permissions of the channel do not allow has no control
            // (ADR 0790). The calls have stopped it already.
            let share_refused = strip.withheld.share && strip.share == OwnShare::Off;
            let share = match (strip.can_share, strip.share) {
                (false, _) => Button::new("call-share")
                    .kind(ButtonKind::Call)
                    .icon(Icon::Screen)
                    .tooltip(text::SHARE_NOT_ON_THIS_SYSTEM)
                    .disabled(true),
                (true, OwnShare::Off) => Button::new("call-share")
                    .kind(ButtonKind::Call)
                    .icon(Icon::Screen)
                    .tooltip(text::SHARE_SCREEN)
                    .accessible_label(text::SHARE_SCREEN),
                (true, OwnShare::Starting) => Button::new("call-share")
                    .kind(ButtonKind::CallOn)
                    .icon(Icon::ScreenOff)
                    .tooltip(text::SHARE_STARTING)
                    .accessible_label(text::SHARE_STARTING),
                (true, OwnShare::Running) => Button::new("call-share")
                    .kind(ButtonKind::CallOn)
                    .icon(Icon::ScreenOff)
                    .tooltip(text::SHARE_RUNS)
                    .accessible_label(text::SHARE_RUNS),
            }
            .selector("call-share")
            .on_click(cx.listener(|this, _, window, cx| {
                this.share_menu_in_row = false;
                this.toggle_share(window, cx);
            }));
            let camera_refused = strip.withheld.camera;
            let share_menu = (matches!(self.layer, Layer::ShareMenu) && !self.share_menu_in_row)
                .then(|| self.render_share_menu(&strip.own_shares, strip.share_limit, cx));
            let share = (!share_refused).then(|| {
                div()
                    .relative()
                    .flex_none()
                    .child(share)
                    .children(share_menu)
            });
            // One reading of the calls gives the look of the camera control and what it
            // does: the control does what it shows, also when the call is another one at
            // the click (ADR 0788).
            let camera_call = self.state.read(cx).media_calls().call;
            let camera = camera_call.as_ref().map(CameraAction::drawn_for);
            let camera_on = camera == Some(CameraAction::Stop);
            let camera_usable = camera_on
                || camera_call
                    .as_ref()
                    .is_some_and(|call| call.phase == junto_media::calls::Phase::Connected);
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(5.0))
                .mt(u(7.0))
                .when(!camera_refused, |row| {
                    row.child(
                        Button::new("call-camera")
                            .kind(if camera_on {
                                ButtonKind::CallOn
                            } else {
                                ButtonKind::Call
                            })
                            .icon(if camera_on {
                                Icon::Camera
                            } else {
                                Icon::CameraOff
                            })
                            .tooltip(if camera_on {
                                text::TURN_OFF_CAMERA
                            } else {
                                text::TURN_ON_CAMERA
                            })
                            .accessible_label(if camera_on {
                                text::TURN_OFF_CAMERA
                            } else {
                                text::TURN_ON_CAMERA
                            })
                            .selector("call-camera")
                            .disabled(!camera_usable)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(action) = &camera {
                                    this.state
                                        .update(cx, |state, cx| state.use_camera(action, cx));
                                }
                            })),
                    )
                })
                .children(self.render_own_camera_view_button(cx))
                .child(
                    Button::new("camera-focus")
                        .disabled(self.state.read(cx).pinned_call_person().is_some())
                        .kind(if self.camera_focus {
                            ButtonKind::CallOn
                        } else {
                            ButtonKind::Call
                        })
                        // The icon shows the layout that the stage has now.
                        .icon(if self.camera_focus {
                            Icon::SpeakerView
                        } else {
                            Icon::LayoutGrid
                        })
                        .selector("camera-focus")
                        .tooltip(if self.state.read(cx).pinned_call_person().is_some() {
                            text::call_pin::LAYOUT_HELP
                        } else if self.camera_focus {
                            text::SHOW_GRID
                        } else {
                            text::FOCUS_SPEAKER
                        })
                        .accessible_label(if self.camera_focus {
                            text::SHOW_GRID
                        } else {
                            text::FOCUS_SPEAKER
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.camera_focus = !this.camera_focus;
                            cx.notify();
                        })),
                )
                .children(share)
                .when(
                    !self.detached && !self.state.read(cx).is_call_detached(),
                    |row| {
                        row.child(
                            Button::new("detach-call")
                                .kind(ButtonKind::Call)
                                .icon(Icon::Detach)
                                .accessible_label(text::DETACH_CALL)
                                .tooltip(text::DETACH_CALL)
                                .selector("detach-call")
                                .on_click(cx.listener(|this, _, _, cx| this.detach_call(cx))),
                        )
                    },
                )
                .children(hand)
                .children(self.render_room_settings_button(theme, cx))
                .child(div().flex_1())
                .child(leave(cx))
        };
        div()
            .id("call-strip")
            .role(Role::Group)
            .aria_label(text::IN_CALL)
            .debug_selector(|| "call-strip".to_owned())
            .flex_none()
            .pt(u(8.0))
            .pb(u(10.0))
            .pl(u(12.0))
            .pr(u(10.0))
            .bg(Hsla::from(ground))
            .ink(ink)
            .child(first)
            .when_some(push_to_talk, |strip, key| {
                strip.child(
                    div()
                        .id("input-mode-mark")
                        .role(Role::Status)
                        .aria_label(text::push_to_talk_mark(&key))
                        .debug_selector(|| "input-mode-mark".to_owned())
                        .tooltip(tooltip(text::PUSH_TO_TALK_MARK_HELP))
                        .flex()
                        .items_center()
                        .gap(u(6.0))
                        .mt(u(5.0))
                        .typeface(theme.types.small, theme)
                        .line_height(u(16.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(icon(Icon::MicrophoneHeld, 13.0, ink))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(text::push_to_talk_mark(&key)),
                        ),
                )
            })
            .child(second)
            .into_any_element()
    }

    /// The row of the person's own controls under the stage of the call, in the main
    /// window and in the call window (ADR 0735, ADR 0772): microphone, sound, camera,
    /// share, raise hand, View, the devices, the separate window or its return, and Leave.
    /// On a narrow stage, and always for the window controls of the call window, the less
    /// used ones are in "⋮" at the end of the row, in a fixed order.
    pub(crate) fn render_own_controls(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.view.clone()?;
        let strip = view.call.clone()?;
        let controls = view.controls.clone();
        let microphone = match controls.microphone {
            crate::state::view::MicrophoneButton::Open => Button::new("own-microphone")
                .kind(ButtonKind::CallOn)
                .icon(Icon::Microphone)
                .tooltip(text::CLOSE_MICROPHONE),
            crate::state::view::MicrophoneButton::Muted => Button::new("own-microphone")
                .kind(ButtonKind::Call)
                .icon(Icon::MicrophoneOff)
                .tooltip(text::OPEN_MICROPHONE),
            crate::state::view::MicrophoneButton::Held => Button::new("own-microphone")
                .kind(ButtonKind::SquareHeld)
                .icon(Icon::MicrophoneHeld)
                .tooltip(text::MICROPHONE_HELD),
            crate::state::view::MicrophoneButton::NotPermitted => Button::new("own-microphone")
                .kind(ButtonKind::SquareHeld)
                .icon(Icon::MicrophoneHeld)
                .tooltip(text::MICROPHONE_CLOSED_IN_CALL)
                .disabled(true),
        }
        .selector("own-microphone")
        .on_click({
            // The control does what it shows now (ADR 0788).
            let action = controls.microphone_action.clone();
            cx.listener(move |this, _, _, cx| {
                this.state
                    .update(cx, |state, _| state.use_microphone(&action));
            })
        });
        let sound_off = controls.sound_off;
        let sound = Button::new("own-sound")
            .kind(if sound_off {
                ButtonKind::Call
            } else {
                ButtonKind::CallOn
            })
            .icon(if sound_off {
                Icon::PhonesOff
            } else {
                Icon::Phones
            })
            .tooltip(if sound_off {
                text::SOUND_OUTPUT_OFF
            } else {
                text::SOUND_OUTPUT_ON
            })
            .selector("own-sound")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state
                    .update(cx, |state, _| state.set_sound_off(!sound_off));
            }));
        let camera_call = self.state.read(cx).media_calls().call;
        let camera = camera_call.as_ref().map(CameraAction::drawn_for);
        let camera_on = camera == Some(CameraAction::Stop);
        let camera_usable = camera_on
            || camera_call
                .as_ref()
                .is_some_and(|call| call.phase == junto_media::calls::Phase::Connected);
        let camera = (!strip.withheld.camera).then(|| {
            let label = if camera_on {
                text::TURN_OFF_CAMERA
            } else {
                text::TURN_ON_CAMERA
            };
            Button::new("own-camera")
                .kind(if camera_on {
                    ButtonKind::CallOn
                } else {
                    ButtonKind::Call
                })
                .icon(if camera_on {
                    Icon::Camera
                } else {
                    Icon::CameraOff
                })
                .tooltip(label)
                .accessible_label(label)
                .selector("own-camera")
                .disabled(!camera_usable)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(action) = &camera {
                        this.state
                            .update(cx, |state, cx| state.use_camera(action, cx));
                    }
                }))
        });
        let share_refused = strip.withheld.share && strip.share == OwnShare::Off;
        let share = (!share_refused).then(|| {
            let (kind, shown, label) = match (strip.can_share, strip.share) {
                (false, _) => (
                    ButtonKind::Call,
                    Icon::Screen,
                    text::SHARE_NOT_ON_THIS_SYSTEM,
                ),
                (true, OwnShare::Off) => (ButtonKind::Call, Icon::Screen, text::SHARE_SCREEN),
                (true, OwnShare::Starting) => {
                    (ButtonKind::CallOn, Icon::ScreenOff, text::SHARE_STARTING)
                }
                (true, OwnShare::Running) => {
                    (ButtonKind::CallOn, Icon::ScreenOff, text::SHARE_RUNS)
                }
            };
            let menu = (matches!(self.layer, Layer::ShareMenu) && self.share_menu_in_row)
                .then(|| self.render_share_menu(&strip.own_shares, strip.share_limit, cx));
            div()
                .relative()
                .flex_none()
                .child(
                    Button::new("own-share")
                        .kind(kind)
                        .icon(shown)
                        .tooltip(label)
                        .accessible_label(label)
                        .disabled(!strip.can_share)
                        .selector("own-share")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.share_menu_in_row = true;
                            this.toggle_share(window, cx);
                        })),
                )
                .children(menu)
        });
        let soundboard = self.render_soundboard_control(&strip, theme, cx);
        let hand = strip.hand_raised.map(|raised| {
            Button::new("own-hand")
                .kind(if raised {
                    ButtonKind::CallOn
                } else {
                    ButtonKind::Call
                })
                .icon(Icon::Hand)
                .tooltip(if raised {
                    text::LOWER_HAND
                } else {
                    text::RAISE_HAND
                })
                .selector("own-hand")
                .on_click(self.call_listener(cx, move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.set_hand(!raised, cx));
                }))
        });
        // Microphone, sound, the soundboard and the others of the wide row, with View, the
        // devices, the separate window and Leave.
        let wide = 6
            + usize::from(camera.is_some())
            + usize::from(share.is_some())
            + usize::from(soundboard.is_some())
            + usize::from(hand.is_some());
        let narrow = self
            .own_controls_width
            .get()
            .is_some_and(|width| width < own_controls_wide(wide));
        // The View menu opens at its button, or at "⋮" when a narrow stage put View there.
        let view_menu =
            (matches!(self.layer, Layer::ViewMenu) && !narrow).then(|| self.render_view_menu(cx));
        let view_button = div()
            .relative()
            .flex_none()
            .child(
                Button::new("own-view")
                    .kind(ButtonKind::Call)
                    .icon(if self.camera_focus {
                        Icon::SpeakerView
                    } else {
                        Icon::LayoutGrid
                    })
                    .tooltip(text::VIEW)
                    .accessible_label(text::VIEW)
                    .selector("own-view")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_own_controls_menu(Layer::ViewMenu, window, cx);
                    })),
            )
            .children(view_menu);
        let devices = Button::new("own-devices")
            .kind(ButtonKind::Call)
            .icon(Icon::Sliders)
            .tooltip(text::YOUR_DEVICES)
            .accessible_label(text::YOUR_DEVICES)
            .selector("own-devices")
            .on_click(cx.listener(|this, _, window, cx| this.open_voice_settings(window, cx)));
        let separate = if self.detached {
            Button::new("own-return")
                .kind(ButtonKind::Call)
                .icon(Icon::Detach)
                .tooltip(text::RETURN_CALL)
                .accessible_label(text::RETURN_CALL)
                .selector("own-return")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.hand_over_drafts(super::composer::HandTo::Main, cx);
                    this.state
                        .update(cx, |state, cx| state.call_window_returned(cx));
                    window.remove_window();
                }))
        } else {
            Button::new("own-detach")
                .kind(ButtonKind::Call)
                .icon(Icon::Detach)
                .tooltip(text::DETACH_CALL)
                .accessible_label(text::DETACH_CALL)
                .selector("own-detach")
                .on_click(cx.listener(|this, _, _, cx| this.detach_call(cx)))
        };
        let leave = Button::new("own-leave")
            .kind(ButtonKind::CallLeave)
            .icon(Icon::PhoneOff)
            .tooltip(text::LEAVE_CALL)
            .accessible_label(text::LEAVE_CALL)
            .selector("own-leave")
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |state, cx| state.leave_call(cx));
            }));
        // Microphone, sound, camera, share and Leave stay in view; the others move into
        // "⋮" on a narrow stage. The call window keeps its window controls there.
        let more = (narrow || self.detached).then(|| {
            let menu = match self.layer {
                Layer::OwnControlsMore => {
                    Some(self.render_own_controls_more(narrow, strip.hand_raised, cx))
                }
                Layer::ViewMenu if narrow => Some(self.render_view_menu(cx)),
                _ => None,
            };
            div()
                .relative()
                .flex_none()
                .child(
                    Button::new("own-more")
                        .kind(ButtonKind::Call)
                        .icon(Icon::Dots)
                        .tooltip(text::MORE_CALL_CONTROLS)
                        .accessible_label(text::MORE_CALL_CONTROLS)
                        .selector("own-more")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_own_controls_menu(Layer::OwnControlsMore, window, cx);
                        })),
                )
                .children(menu)
        });
        let colors = theme.colors;
        Some(
            div()
                .id("own-controls")
                .role(Role::Toolbar)
                .aria_label(text::YOUR_CALL_CONTROLS)
                .debug_selector(|| "own-controls".to_owned())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap(u(8.0))
                .py(u(8.0))
                .px(u(10.0))
                .bg(Hsla::from(colors.basalt))
                .child(microphone)
                .child(sound)
                .children(camera)
                .children(share)
                .children(soundboard)
                .when(!narrow, |row| {
                    row.children(hand)
                        .child(view_button)
                        .child(devices)
                        .child(separate)
                })
                .children(more)
                .child(leave)
                .into_any_element(),
        )
    }

    /// A press on a button of the taskbar preview of the main window (ADR 0755): it does what
    /// the same control of the window does with the controls that the window drew last.
    #[cfg(windows)]
    pub(crate) fn thumb_press(
        &mut self,
        press: junto_client_core::taskbar::thumb::ThumbPress,
        cx: &mut Context<Self>,
    ) {
        use junto_client_core::taskbar::thumb::ThumbPress;
        let Some(view) = self.view.as_ref().filter(|view| view.call.is_some()) else {
            return;
        };
        let controls = view.controls.clone();
        self.state.update(cx, |state, cx| match press {
            ThumbPress::Microphone => state.use_microphone(&controls.microphone_action),
            ThumbPress::Sound => state.set_sound_off(!controls.sound_off),
            ThumbPress::Leave => state.leave_call(cx),
        });
    }

    /// Opens a menu of the row of own controls; a press on the button of the open menu
    /// closes it and does not open it again.
    pub(super) fn open_own_controls_menu(
        &mut self,
        layer: Layer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.own_menu_closed_by_press) {
            return;
        }
        self.open_layer(layer, window, cx);
    }

    /// A menu above a button of the row of own controls.
    fn own_controls_menu(
        &self,
        id: &'static str,
        label: &'static str,
        items: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .absolute()
            .left_0()
            .bottom(u(40.0))
            .child(gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(
                        crate::ui::Menu::new(id, label, self.layer_focus())
                            .width(260.0)
                            .selector(id)
                            .on_close(Self::handler(cx, |this, window, cx| {
                                this.own_menu_closed_by_press = !window.last_input_was_keyboard();
                                this.close_layer(window, cx);
                            }))
                            .children(items)
                            .child(div().h(u(4.0))),
                    ),
            ))
            .into_any_element()
    }

    /// "View": the grid or the person who speaks in a large tile, and the two settings of
    /// "Your view" (ADR 0735), which this menu reads and writes.
    fn render_view_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let voice = self.state.read(cx).voice().clone();
        let pinned = self.state.read(cx).pinned_call_person().is_some();
        let camera_runs = self.state.read(cx).media_calls().call.is_some_and(|call| {
            matches!(
                call.camera,
                junto_media::camera::CameraState::Starting
                    | junto_media::camera::CameraState::Running
            )
        });
        let check = |on: bool, item: crate::ui::MenuItem| {
            if on { item.end_icon(Icon::Check) } else { item }
        };
        let focus = self.camera_focus;
        let hide_without_video = voice.hide_people_without_video;
        let hide_own = voice.hide_own_camera;
        let mut items = vec![
            check(
                !focus,
                crate::ui::MenuItem::new("view-grid", text::VIEW_GRID)
                    .icon(Icon::LayoutGrid)
                    .selector("view-grid")
                    .disabled(pinned)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.camera_focus = false;
                        this.close_layer(window, cx);
                    })),
            )
            .into_any_element(),
            check(
                focus,
                crate::ui::MenuItem::new("view-speaker", text::VIEW_SPEAKER)
                    .icon(Icon::SpeakerView)
                    .selector("view-speaker")
                    .disabled(pinned)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.camera_focus = true;
                        this.close_layer(window, cx);
                    })),
            )
            .into_any_element(),
            crate::ui::menu_separator(cx).into_any_element(),
            check(
                hide_without_video,
                crate::ui::MenuItem::new("view-hide-without-video", text::HIDE_WITHOUT_VIDEO)
                    .icon(Icon::CameraOff)
                    .selector("view-hide-without-video")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.state.update(cx, |state, cx| {
                            state.set_hide_without_video(!hide_without_video, cx)
                        });
                        this.close_layer(window, cx);
                    })),
            )
            .into_any_element(),
        ];
        let own = crate::ui::MenuItem::new("view-hide-my-tile", text::HIDE_MY_TILE)
            .icon(Icon::EyeOff)
            .selector("view-hide-my-tile")
            .disabled(!camera_runs)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.state
                    .update(cx, |state, cx| state.set_hide_own_camera(!hide_own, cx));
                this.close_layer(window, cx);
            }));
        let own = if camera_runs {
            own
        } else {
            own.detail(text::HIDE_MY_TILE_CAMERA_OFF)
        };
        items.push(check(hide_own, own).into_any_element());
        if pinned {
            items.insert(
                0,
                div()
                    .px(u(12.0))
                    .py(u(4.0))
                    .typeface(theme(cx).types.small, &theme(cx))
                    .child(text::call_pin::LAYOUT_HELP)
                    .into_any_element(),
            );
        }
        self.own_controls_menu("view-menu", text::VIEW, items, cx)
    }

    /// "⋮" of the row of own controls: the controls that a narrow stage leaves out, in the
    /// order of the row, and in the call window "Keep on top" and "Full screen".
    fn render_own_controls_more(
        &mut self,
        narrow: bool,
        hand_raised: Option<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut items: Vec<AnyElement> = Vec::new();
        if narrow {
            if let Some(raised) = hand_raised {
                items.push(
                    crate::ui::MenuItem::new(
                        "more-hand",
                        if raised {
                            text::LOWER_HAND
                        } else {
                            text::RAISE_HAND
                        },
                    )
                    .icon(Icon::Hand)
                    .selector("more-hand")
                    .on_click(self.call_listener(cx, move |this, _, window, cx| {
                        this.close_layer(window, cx);
                        this.state
                            .update(cx, |state, cx| state.set_hand(!raised, cx));
                    }))
                    .into_any_element(),
                );
            }
            items.push(
                crate::ui::MenuItem::new("more-view", text::VIEW)
                    .icon(Icon::LayoutGrid)
                    .selector("more-view")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_layer(Layer::ViewMenu, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                crate::ui::MenuItem::new("more-devices", text::YOUR_DEVICES)
                    .icon(Icon::Sliders)
                    .shortcut(junto_client_core::keybinds::KeyAction::OpenSettings)
                    .selector("more-devices")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_layer(window, cx);
                        this.open_voice_settings(window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(if self.detached {
                crate::ui::MenuItem::new("more-return", text::RETURN_CALL)
                    .icon(Icon::Detach)
                    .selector("more-return")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_layer(window, cx);
                        this.hand_over_drafts(super::composer::HandTo::Main, cx);
                        this.state
                            .update(cx, |state, cx| state.call_window_returned(cx));
                        window.remove_window();
                    }))
                    .into_any_element()
            } else {
                crate::ui::MenuItem::new("more-detach", text::DETACH_CALL)
                    .icon(Icon::Detach)
                    .selector("more-detach")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_layer(window, cx);
                        this.detach_call(cx);
                    }))
                    .into_any_element()
            });
        }
        if self.detached {
            items.extend(self.call_window_menu_items(cx));
        }
        self.own_controls_menu("own-more-menu", text::MORE_CALL_CONTROLS, items, cx)
    }

    /// The window controls of the call window, as items of its "⋮" (ADR 0772).
    fn call_window_menu_items(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if crate::window_level::offered(cx) {
            let top = self.state.read(cx).call_window_settings().keep_on_top;
            let item = crate::ui::MenuItem::new("more-on-top", text::KEEP_ON_TOP)
                .icon(Icon::Pin)
                .selector("more-on-top")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_layer(window, cx);
                    this.toggle_call_on_top(top, window, cx);
                }));
            items.push(
                if top {
                    item.end_icon(Icon::Check)
                } else {
                    item
                }
                .into_any_element(),
            );
        }
        items.push(
            crate::ui::MenuItem::new("more-fullscreen", text::FULLSCREEN)
                .icon(Icon::FullScreen)
                .selector("more-fullscreen")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_layer(window, cx);
                    window.toggle_fullscreen();
                }))
                .into_any_element(),
        );
        items
    }

    /// "Room settings" on the call bar of a call of a voice channel, and the window of the
    /// four settings of the room attached to it (ADR 0739). Every person in the call sees
    /// them; a setting that the person may not change is disabled.
    fn render_room_settings_button(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = theme.colors;
        let room = match self.view.as_ref().and_then(|view| view.call_room.clone()) {
            Some(crate::state::view::CallRoom::Channel(room)) => room,
            _ => return None,
        };
        let open = matches!(self.layer, Layer::RoomSettings);
        let button = Button::new("room-settings-open")
            .kind(if open {
                ButtonKind::CallOn
            } else {
                ButtonKind::Call
            })
            .icon(Icon::Door)
            .tooltip(text::ROOM_SETTINGS)
            .accessible_label(text::ROOM_SETTINGS)
            .selector("room-settings-open")
            .on_click(cx.listener(|this, _, window, cx| {
                // A click on the button of the open window closes it: the press closed it,
                // and the click does not open it again.
                if std::mem::take(&mut this.room_settings_closed_by_press) {
                    return;
                }
                this.open(super::Open::RoomSettings, window, cx);
            }));
        let window = open.then(|| {
            let close = cx.listener(|this, _: &(), window, cx| {
                this.room_settings_closed_by_press = !window.last_input_was_keyboard();
                this.close_layer(window, cx);
            });
            let close = std::rc::Rc::new(close);
            let (outside, escape) = (close.clone(), close);
            div()
                .absolute()
                .left_0()
                .bottom(u(34.0))
                .child(gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .id("room-settings")
                                .role(Role::Dialog)
                                .aria_label(text::ROOM_SETTINGS)
                                .debug_selector(|| "room-settings".to_owned())
                                .track_focus(self.layer_focus())
                                .occlude()
                                .flex()
                                .flex_col()
                                .w(u(320.0))
                                .pt(u(10.0))
                                .px(u(14.0))
                                .pb(u(8.0))
                                .rounded(u(theme.metrics.radius))
                                .border_1()
                                .border_color(Hsla::from(colors.rule))
                                .bg(Hsla::from(colors.travertine_hi))
                                .shadow(float_shadow(colors.shadow, 6.0, 16.0))
                                .ink(colors.ink)
                                .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        escape(&(), window, cx);
                                        cx.stop_propagation();
                                    }
                                })
                                .on_mouse_down_out(move |_, window, cx| outside(&(), window, cx))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .typeface(theme.types.control_strong, theme)
                                        .child(text::ROOM_SETTINGS),
                                )
                                .child(
                                    div()
                                        .typeface(theme.types.small, theme)
                                        .ink(colors.ink_2)
                                        .child(text::ROOM_SETTINGS_FOR_EVERYONE),
                                )
                                .child(
                                    div()
                                        .mt(u(4.0))
                                        .flex()
                                        .flex_col()
                                        .children(self.render_room_settings(&room, theme, cx)),
                                ),
                        ),
                ))
        });
        Some(
            div()
                .relative()
                .flex_none()
                .child(button)
                .children(window)
                .into_any_element(),
        )
    }

    pub(crate) fn render_camera_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.state
            .read(cx)
            .media_calls()
            .call
            .and_then(|call| {
                super::camera::failure(&call.camera).map(|line| {
                    let refused = matches!(
                        call.camera,
                        junto_media::camera::CameraState::Failed(
                            junto_media::camera::CameraError::NoPermission(_)
                        )
                    );
                    (line, refused)
                })
            })
            .map(|(line, refused)| {
                // A refusal of the system has the page of its settings (ADR 0708).
                let permission = if refused {
                    self.permission_button(
                        "camera-permission-action",
                        crate::permissions::Permission::Camera,
                        cx,
                    )
                } else {
                    None
                };
                crate::ui::Notice::new(line)
                    .selector("camera-failed")
                    .stacked()
                    .action(
                        div()
                            .flex()
                            .gap(u(6.0))
                            .children(permission)
                            .child(
                                Button::new("camera-settings")
                                    .label(text::SETTINGS)
                                    .selector("camera-settings")
                                    // The camera is chosen in the settings of the
                                    // application, at "Voice and video".
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_voice_settings(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("camera-dismiss")
                                    .label(text::DISMISS)
                                    .selector("camera-dismiss")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.read(cx).calls().stop_camera();
                                    })),
                            ),
                    )
            })
            .map(IntoElement::into_any_element)
    }

    pub(crate) fn render_own_camera_view_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let state = self.state.read(cx);
        let call = state.media_calls().call?;
        if !matches!(
            call.camera,
            junto_media::camera::CameraState::Starting | junto_media::camera::CameraState::Running
        ) {
            return None;
        }
        let hidden = state.voice().hide_own_camera;
        let label = if hidden {
            text::SHOW_OWN_CAMERA
        } else {
            text::HIDE_OWN_CAMERA
        };
        Some(
            Button::new("toggle-own-camera-view")
                .kind(if hidden {
                    ButtonKind::CallOn
                } else {
                    ButtonKind::Call
                })
                .icon(Icon::EyeOff)
                .tooltip(label)
                .accessible_label(label)
                .selected(hidden)
                .selector("toggle-own-camera-view")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.set_hide_own_camera(!hidden, cx))
                })),
        )
    }

    fn render_own_camera_hidden_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.read(cx);
        if !state.own_camera_hidden() {
            return None;
        }
        let running = state.media_calls().call.is_some_and(|call| {
            call.phase == Phase::Connected
                && !call.withheld.camera
                && call.camera == junto_media::camera::CameraState::Running
        });
        Some(
            crate::ui::Notice::new(if running {
                text::OWN_CAMERA_HIDDEN
            } else {
                text::OWN_CAMERA_VIEW_HIDDEN
            })
            .selector("own-camera-hidden")
            .action(
                Button::new("show-own-camera")
                    .label(text::SHOW_OWN_CAMERA)
                    .selector("show-own-camera")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.set_hide_own_camera(false, cx))
                    })),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn render_muted_speech(
        &self,
        controls: &crate::state::view::Controls,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = controls.muted_speech?;
        let state = self.state.read(cx);
        let held = state.holds_mute();
        let ptt = state.voice().input_mode == junto_client_core::voice::InputMode::PushToTalk
            || state
                .media_calls()
                .call
                .is_some_and(|call| call.withheld.voice_activity);
        let hint = if held {
            text::MUTED_SPEECH_HOLD
        } else if ptt {
            text::MUTED_SPEECH_PTT
        } else {
            ""
        };
        let label = if hint.is_empty() {
            text::YOU_ARE_MUTED.to_owned()
        } else {
            format!("{}. {hint}", text::YOU_ARE_MUTED)
        };
        let action = crate::state::view::MicrophoneAction::Open(controls.seat.clone());
        let notice = crate::ui::Notice::new(label)
            .selector("muted-speech")
            .action(
                Button::new("unmute-muted-speech")
                    .label(text::UNMUTE)
                    .selector("unmute-muted-speech")
                    .disabled(held)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.update(cx, |state, _| {
                            if !state.holds_mute() {
                                state.use_microphone(&action);
                            }
                        });
                    })),
            )
            .below(
                div().pt(u(4.0)).child(
                    crate::ui::CheckBox::new(
                        "muted-speech-setting",
                        text::MUTED_SPEECH_SETTING,
                        !shown.turned_off,
                    )
                    .focus(&self.muted_speech_focus)
                    .selector("muted-speech-setting")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let on = shown.turned_off;
                        this.state
                            .update(cx, |state, cx| state.set_muted_speech_notice(on, cx));
                    })),
                ),
            )
            .when(shown.turned_off, |notice| {
                notice.below(
                    div()
                        .debug_selector(|| "muted-speech-turned-off".to_owned())
                        .child(text::MUTED_SPEECH_TURNED_OFF),
                )
            });
        let hold = cx.listener(move |this, hovered: &bool, _, cx| {
            this.hold_muted_speech(Some(*hovered), None, cx);
        });
        let frame = div()
            .id("muted-speech-frame")
            .on_hover(move |hovered, window, cx| hold(hovered, window, cx))
            .child(notice);
        Some(if shown.fading {
            frame
                .with_animation(
                    "muted-speech-fade",
                    gpui::Animation::new(crate::state::muted_speech::FADE),
                    |frame, delta| frame.opacity(1.0 - delta),
                )
                .into_any_element()
        } else {
            frame.into_any_element()
        })
    }

    /// The pointer came over the notice of speech while muted or left it, or its check box
    /// took or lost the focus. The app state holds the notice while either holds.
    pub(crate) fn hold_muted_speech(
        &mut self,
        hovered: Option<bool>,
        focused: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let (was_hovered, was_focused) = self.muted_speech_held;
        self.muted_speech_held = (
            hovered.unwrap_or(was_hovered),
            focused.unwrap_or(was_focused),
        );
        let held = self.muted_speech_held.0 || self.muted_speech_held.1;
        let window = cx.entity_id();
        self.state
            .update(cx, |state, cx| state.hold_muted_speech(window, held, cx));
    }

    /// The line above the profile strip about the sound of this device.
    pub(crate) fn render_sound_warning(
        &mut self,
        warning: &SoundWarning,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let (strong, rest) = text::sound_warning(warning);
        let label = format!("{strong}{rest}");
        let retry = matches!(
            warning,
            SoundWarning::NoMicrophoneAccess | SoundWarning::MicrophoneFailed
        );
        let seat = self.drawn_seat();
        let shown = match warning {
            SoundWarning::MicrophoneHeld { .. } => Icon::MicrophoneHeld,
            SoundWarning::NoMicrophoneAccess | SoundWarning::MicrophoneFailed => {
                Icon::MicrophoneOff
            }
            SoundWarning::SoundHeld { .. } | SoundWarning::OutputFailed => Icon::PhonesOff,
            SoundWarning::PushToTalkRequired => Icon::Microphone,
        };
        let permission = if matches!(warning, SoundWarning::NoMicrophoneAccess) {
            self.permission_button(
                "warning-microphone-permission-action",
                crate::permissions::Permission::Microphone,
                cx,
            )
        } else {
            None
        };
        div()
            .id("sound-warning")
            .role(Role::Status)
            .aria_label(label.clone())
            .debug_selector(|| "sound-warning".to_owned())
            .flex()
            .flex_none()
            .items_start()
            .gap(u(8.0))
            .pt(u(7.0))
            .pb(u(8.0))
            .pl(u(12.0))
            .pr(u(10.0))
            .bg(Hsla::from(colors.terracotta_wash))
            .border_t_1()
            .border_color(Hsla::from(colors.terracotta_wash_rule))
            .typeface(theme.types.small, theme)
            .text_size(u(13.0))
            .line_height(u(18.0))
            .ink(colors.ink)
            .child(
                div()
                    .mt(u(1.0))
                    .child(icon(shown, 15.0, colors.terracotta_deep)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(StyledText::new(label).with_highlights([(
                        0..strong.len(),
                        gpui::HighlightStyle {
                            font_weight: Some(gpui::FontWeight::BOLD),
                            ..gpui::HighlightStyle::default()
                        },
                    )]))
                    .when(retry, |column| {
                        column.child(
                            div()
                                .flex()
                                .gap(u(6.0))
                                .mt(u(6.0))
                                .children(permission)
                                .child(
                                    Button::new("warning-retry-microphone")
                                        .label(text::TRY_AGAIN)
                                        .icon(Icon::Retry)
                                        .selector("warning-retry-microphone")
                                        .on_click({
                                            let seat = seat.clone();
                                            cx.listener(move |this, _, _, cx| {
                                                this.state.update(cx, |state, cx| {
                                                    state.retry_microphone(seat.as_ref(), cx);
                                                });
                                            })
                                        }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The call in the main area: the stage, and the panel beside it or over it.
    pub(crate) fn render_call(
        &mut self,
        view: &ShellView,
        panel: &CallPanel,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<(Panel, AnyElement)>) {
        let theme = theme(cx);
        self.stage_controls.clear();
        let stage = if self.state.read(cx).is_call_detached() && !self.detached {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    crate::ui::Notice::new(text::CALL_SEPARATE).selector("call-in-separate-window"),
                )
                .child(self.return_call_button(cx))
                .into_any_element()
        } else {
            self.render_call_stage(panel, &theme, window, cx)
        };
        self.call_panel_overlay = narrow;
        let side = self.call_panel_shown(narrow, cx).then(|| {
            (
                Panel::Call,
                self.render_call_panel(view, panel, narrow, window, cx),
            )
        });
        (stage, side)
    }

    /// The panel of the call is drawn: beside the stage unless the person closed it (kept in
    /// the settings), or over the stage of a narrow window while it is open.
    pub(crate) fn call_panel_shown(&self, overlay: bool, cx: &App) -> bool {
        if overlay {
            self.call_panel_open
        } else {
            !self.state.read(cx).call_panel_closed(self.detached)
        }
    }

    /// Opens the panel of the call of this window.
    pub(crate) fn open_call_panel(&mut self, cx: &mut Context<Self>) {
        self.call_panel_open = true;
        let detached = self.detached;
        self.state.update(cx, |state, cx| {
            state.set_call_panel_closed(detached, false, cx)
        });
        cx.notify();
    }

    /// Closes the panel of the call of this window; beside the stage the choice is kept.
    pub(crate) fn close_call_panel(&mut self, cx: &mut Context<Self>) {
        if self.call_panel_overlay {
            self.call_panel_open = false;
        } else {
            let detached = self.detached;
            self.state.update(cx, |state, cx| {
                state.set_call_panel_closed(detached, true, cx)
            });
        }
        cx.notify();
    }

    /// Closes the panel of the call of this window when it is open and opens it otherwise:
    /// the button of the header and the key of the shortcut list.
    pub fn toggle_call_panel(&mut self, cx: &mut Context<Self>) {
        if self.call_panel_shown(self.call_panel_overlay, cx) {
            self.close_call_panel(cx);
        } else {
            self.open_call_panel(cx);
        }
    }

    /// The panel of the call of this window: the one of the main window or the one of the
    /// separate call window, each with its own width.
    pub(crate) fn call_panel(&self) -> Panel {
        if self.detached {
            Panel::CallWindow
        } else {
            Panel::Call
        }
    }

    /// The width of the panel of the call in pixels of the design.
    pub(crate) fn call_panel_width(&self, cx: &App) -> f32 {
        self.panel_width(self.call_panel(), theme(cx).metrics.call_panel_width, cx)
    }

    /// The stage of a call: its shares while the call is connected and a person shares,
    /// otherwise its people.
    pub(crate) fn render_call_stage(
        &mut self,
        panel: &CallPanel,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hidden = self.state.read(cx).own_camera_hidden();
        let shown = hidden.then(|| {
            let mut shown = panel.clone();
            shown.people.retain(|person| !person.is_self);
            shown
        });
        let panel = shown.as_ref().unwrap_or(panel);
        let pin = self.state.read(cx).pinned_call();
        let body = match &panel.stage {
            Some(shares)
                if share_visible(panel.phase)
                    && shares.watched().is_some()
                    && !pin.as_ref().is_some_and(|pin| pin.show_person) =>
            {
                self.render_share_stage(panel, shares, theme, window, cx)
            }
            _ => {
                let bar = panel
                    .stage
                    .as_ref()
                    .filter(|stage| stage.watched().is_none())
                    .and_then(|stage| self.render_share_bar(stage, theme, cx));
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .children(bar)
                    .child(self.render_stage(panel, theme, cx.weak_entity(), cx))
                    .into_any_element()
            }
        };
        let measured = self.own_controls_width.clone();
        let shell = cx.weak_entity();
        // The width of the stage with its row of own controls, in design pixels: the row
        // turns narrow when its controls do not fit across it.
        let measure = gpui::canvas(
            move |bounds, window, cx| {
                let scale = f32::from(window.rem_size()) / 16.0;
                let width = (f32::from(bounds.size.width) / scale).floor();
                if width <= 0.0 || measured.get() == Some(width) {
                    return;
                }
                measured.set(Some(width));
                window.defer(cx, move |_, cx| {
                    let _ = shell.update(cx, |_, cx| cx.notify());
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(measure)
            .children(self.render_pin_bar(panel, theme, cx))
            .child(body)
            .children(self.render_own_camera_hidden_note(cx))
            .children(self.render_own_controls(theme, cx))
            .into_any_element()
    }

    /// The cover behind a panel that lies over the content in a narrow window.
    pub(crate) fn side_cover(
        theme: &Theme,
        cx: &mut Context<Self>,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id("side-cover")
            .absolute()
            .inset_0()
            .occlude()
            .bg(Hsla::from(theme.colors.scrim_soft))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    close(this, cx);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    pub(crate) fn side_overlay(theme: &Theme, side: AnyElement) -> AnyElement {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .flex()
            .occlude()
            .shadow(float_shadow(theme.colors.shadow_deep, 0.0, 26.0))
            .child(side)
            .into_any_element()
    }
}

/// A share is drawn while the call is connected. A call that is restored keeps the pictures
/// of its shares and does not draw them.
fn share_visible(phase: Phase) -> bool {
    phase == Phase::Connected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reconnecting_call_does_not_show_its_retained_share() {
        assert!(share_visible(Phase::Connected));
        assert!(!share_visible(Phase::Reconnecting));
        assert!(!share_visible(Phase::Connecting));
        assert!(!share_visible(Phase::Entering));
    }
}
