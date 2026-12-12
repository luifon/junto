//! The rows of the two lists at the left: workspaces in the server book, and channels with
//! the people in voice channels in the channel column.

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};

use super::{
    Avatar, Badge, ContextMenuExt, MENU_ROW, MenuButton, Meter, RecordingMark, StyleExt,
    focus_ring_inside, icon, selection_mark, tooltip, unread_dot,
};
use crate::assets::Icon;
use crate::theme::{theme, u};

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type MenuHandler = std::rc::Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// The menu button at the right end of a row with a menu, over what the row shows there.
fn row_menu_button(
    row: &ElementId,
    open: MenuHandler,
    shown: bool,
    ground: gpui::Rgba,
    dark: bool,
) -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right(u(6.0))
        .flex()
        .items_center()
        .child(
            MenuButton::new("row-menu")
                .selector(format!("menu-button:{row}"))
                .shown(shown)
                .ground(ground)
                .when(dark, MenuButton::dark)
                .on_open(move |window, cx| open(window, cx)),
        )
}

/// One workspace of a server, in the server book or in the menu of a collapsed server.
#[derive(IntoElement)]
pub struct WorkspaceRow {
    id: ElementId,
    name: SharedString,
    seed: u128,
    selected: bool,
    in_menu: bool,
    unread: Option<UnreadSign>,
    selector: Option<&'static str>,
    on_click: Option<ClickHandler>,
    /// The menu of the workspace is open at the row.
    open: bool,
    on_menu: Option<MenuHandler>,
    /// The image of the logo of the workspace (ADR 0122). Without it the row draws the
    /// generated picture of the workspace.
    logo: Option<std::sync::Arc<gpui::RenderImage>>,
}

/// The sign of what a place holds that the person has not read: a count of mentions, or
/// a dot for messages without a mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadSign {
    /// The count of mentions as the sign shows it. Absent: the dot.
    pub mentions: Option<SharedString>,
    /// What the sign states, for the tooltip and the accessibility tree.
    pub label: SharedString,
}

impl UnreadSign {
    fn element(&self, cx: &App) -> AnyElement {
        match &self.mentions {
            Some(count) => Badge::new(count.clone()).into_any_element(),
            None => div()
                .flex_none()
                .mr(u(2.0))
                .child(unread_dot(cx))
                .into_any_element(),
        }
    }
}

impl WorkspaceRow {
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>, seed: u128) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            seed,
            selected: false,
            in_menu: false,
            unread: None,
            selector: None,
            on_click: None,
            open: false,
            on_menu: None,
            logo: None,
        }
    }

    /// The logo of the workspace, drawn in its square in place of the generated picture.
    pub fn logo(mut self, logo: Option<std::sync::Arc<gpui::RenderImage>>) -> Self {
        self.logo = logo;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The menu of the workspace is open at the row.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Opens the menu of the workspace: the secondary press, the menu key, and Shift with
    /// F10.
    pub fn on_menu(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_menu = Some(std::rc::Rc::new(handler));
        self
    }

    /// The row of the menu of a collapsed server: without the tree line.
    pub fn in_menu(mut self) -> Self {
        self.in_menu = true;
        self
    }

    pub fn unread(mut self, sign: Option<UnreadSign>) -> Self {
        self.unread = sign;
        self
    }

    pub fn selector(mut self, selector: &'static str) -> Self {
        self.selector = Some(selector);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for WorkspaceRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = super::reveal::handle(&self.id, window, cx);
        let theme = theme(cx);
        let colors = theme.colors;
        let ring = focus_ring_inside(colors.ochre, theme.metrics.focus_ring);
        let style = if self.selected || self.unread.is_some() {
            theme.types.control_strong
        } else {
            theme.types.control
        };
        let label: SharedString = match &self.unread {
            Some(sign) => format!("{}, {}", self.name, sign.label).into(),
            None => self.name.clone(),
        };
        let sign = self.unread.as_ref().map(|sign| sign.element(cx));
        let id = self.id.clone();
        div()
            .id(self.id)
            .role(Role::ListItem)
            .debug_selector(move || format!("workspace-row-{}", self.seed))
            .aria_label(label)
            .aria_selected(self.selected)
            .when_some(self.selector, |row, selector| {
                row.debug_selector(|| selector.to_owned())
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(8.0))
            .h(u(theme.metrics.workspace_row_height))
            .pl(u(if self.in_menu { 12.0 } else { 60.0 }))
            .pr(u(10.0))
            .typeface(style, &theme)
            .ink(if self.selected || self.unread.is_some() {
                colors.bone_hi
            } else {
                colors.bone_2
            })
            .when(self.selected, |row| {
                row.bg(Hsla::from(colors.basalt_3))
                    .child(selection_mark(cx))
            })
            .when(self.open && !self.selected, |row| {
                row.bg(Hsla::from(colors.basalt_3))
            })
            .when_some(self.on_menu.clone(), |row, open| {
                row.group(MENU_ROW)
                    .on_context_menu(move |window, cx| open(window, cx))
            })
            .when(!self.in_menu, |row| {
                // The branch of the tree line that joins the row to its server.
                row.child(
                    div()
                        .absolute()
                        .left(u(46.0))
                        .top(u(13.0))
                        .w(u(9.0))
                        .h(gpui::px(1.0))
                        .bg(Hsla::from(colors.basalt_rule)),
                )
            })
            .cursor_pointer()
            .track_focus(&focus)
            .children(super::reveal::report(&focus, window))
            .hover(move |style| style.bg(Hsla::from(colors.basalt_3)))
            .focus_visible(move |style| style.shadow(ring))
            .when_some(self.on_click, |row, handler| {
                row.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .child({
                let seed = self.seed;
                let has_logo = self.logo.is_some();
                // The image fills the square and is cut at its edges (`ObjectFit::Cover`
                // paints within the bounds of the element), so a logo of other proportions
                // stays inside it.
                let picture = super::Avatar::new(seed, 15.0)
                    .small_pattern()
                    .radius(2.0)
                    .image(self.logo);
                if has_logo {
                    div()
                        .flex_none()
                        .debug_selector(move || format!("workspace-row-logo-{seed}"))
                        .child(picture)
                        .into_any_element()
                } else {
                    picture.into_any_element()
                }
            })
            .child(div().flex_1().min_w_0().truncate().child(self.name))
            .children(sign)
            .when_some(self.on_menu, |row, open| {
                row.child(row_menu_button(
                    &id,
                    open,
                    self.open || focus.is_focused(window),
                    colors.basalt_3,
                    true,
                ))
            })
    }
}

/// The label above a group of channels.
#[derive(IntoElement)]
pub struct CategoryHeader {
    menu_id: Option<ElementId>,
    actions: Vec<super::RowAction>,
    toggle: Option<(bool, super::RowAction)>,
    create: Option<(SharedString, super::RowAction)>,
    unread: Option<(SharedString, UnreadSign)>,
    name: SharedString,
    first: bool,
    count: Option<SharedString>,
}

impl CategoryHeader {
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self {
            menu_id: None,
            actions: Vec::new(),
            toggle: None,
            create: None,
            unread: None,
            name: name.into(),
            first: false,
            count: None,
        }
    }

    pub fn menu_id(mut self, id: impl Into<ElementId>) -> Self {
        self.menu_id = Some(id.into());
        self
    }

    pub fn action(mut self, action: super::RowAction) -> Self {
        self.actions.push(action);
        self
    }

    pub fn create(mut self, selector: impl Into<SharedString>, action: super::RowAction) -> Self {
        self.actions.push(action.clone());
        self.create = Some((selector.into(), action));
        self
    }

    pub fn toggle(mut self, collapsed: bool, action: super::RowAction) -> Self {
        self.toggle = Some((collapsed, action));
        self
    }

    pub fn unread(mut self, id: impl Into<SharedString>, sign: Option<UnreadSign>) -> Self {
        self.unread = sign.map(|sign| (id.into(), sign));
        self
    }

    /// The count of what waits in the section, drawn after its name.
    pub fn count(mut self, count: Option<SharedString>) -> Self {
        self.count = count;
        self
    }

    /// The first header of a list has less space above it.
    pub fn first(mut self, first: bool) -> Self {
        self.first = first;
        self
    }
}

impl RenderOnce for CategoryHeader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        let ring = focus_ring_inside(theme.colors.terracotta_deep, theme.metrics.focus_ring);
        let id = self
            .menu_id
            .unwrap_or_else(|| format!("section-header:{}", self.name).into());
        let label: SharedString = self.unread.as_ref().map_or_else(
            || self.name.clone(),
            |(_, sign)| format!("{}, {}", self.name, sign.label).into(),
        );
        let copied = self.name.to_string();
        let mut actions = vec![super::RowAction::new(
            crate::text::COPY_NAME,
            move |_, window, cx| {
                window.dispatch_action(
                    Box::new(super::CopyToClipboard {
                        text: copied.clone(),
                    }),
                    cx,
                );
            },
        )];
        if let Some((_, action)) = &self.toggle {
            actions.push(action.clone());
        }
        actions.extend(self.actions);
        let focus = window
            .use_keyed_state((id.clone(), "focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let focused = focus.is_focused(window);
        let frame = div()
            .id(id.clone())
            .relative()
            .role(Role::Group)
            .aria_label(label)
            .track_focus(&focus)
            .focus_visible(move |style| style.shadow(ring))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(7.0))
            .pt(u(if self.first { 10.0 } else { 16.0 }))
            .pb(u(4.0))
            .pl(u(14.0))
            .pr(u(10.0))
            .typeface(theme.types.label, &theme)
            .ink(theme.colors.bronze)
            .when_some(self.toggle, |header, (collapsed, action)| {
                header
                    .role(Role::Button)
                    .aria_expanded(!collapsed)
                    .cursor_pointer()
                    .on_click(move |event, window, cx| {
                        if let Some(handler) = &action.handler {
                            handler(event, window, cx);
                        }
                    })
                    .child(icon(
                        if collapsed {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        },
                        12.0,
                        theme.colors.bronze,
                    ))
            })
            .when_some(self.unread, |header, (id, sign)| {
                header.tooltip(tooltip(sign.label.clone())).child(
                    div()
                        .debug_selector(move || id.to_string())
                        .flex()
                        .items_center()
                        .h(gpui::px(0.0))
                        .child(sign.element(cx)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .max_w(u(170.0))
                    .truncate()
                    .child(self.name),
            )
            // The count, taller than the name, keeps the height of the header: the rows
            // under it do not move when a count appears (ADR 0730).
            .when_some(self.count, |header, count| {
                header.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(gpui::px(0.0))
                        .child(Badge::new(count)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .h(gpui::px(1.0))
                    .bg(Hsla::from(theme.colors.rule)),
            );
        let frame = frame.when_some(self.create, |header, (selector, action)| {
            header.child(
                div().debug_selector(move || selector.to_string()).child(
                    super::Button::new("section-create")
                        .kind(super::ButtonKind::Ghost)
                        .icon(Icon::Plus)
                        .tooltip(action.label.clone())
                        .disabled(action.disabled)
                        .on_click(move |event, window, cx| {
                            cx.stop_propagation();
                            if let Some(handler) = &action.handler {
                                handler(event, window, cx);
                            }
                        }),
                ),
            )
        });
        super::bind_row_action_menu(frame, id, super::RowMenu::end(focused), actions, window, cx)
    }
}

/// A state of a voice channel that its row shows at the right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelState {
    /// The call of the channel is recorded.
    Recording(SharedString),
    /// An icon and a short text: "locked", "in use", "8 / 8 · full".
    Marked {
        icon: Icon,
        text: SharedString,
        strong: bool,
    },
}

/// One channel of the channel column.
#[derive(IntoElement)]
pub struct ChannelRow {
    id: ElementId,
    icon: Icon,
    name: SharedString,
    detail: Option<SharedString>,
    selected: bool,
    states: Vec<ChannelState>,
    unread: Option<UnreadSign>,
    selector: Option<&'static str>,
    on_click: Option<ClickHandler>,
    /// The seed of the avatar that stands in place of the icon.
    avatar: Option<u128>,
    picture: Option<std::sync::Arc<gpui::RenderImage>>,
    presence: Option<junto_client_core::protocol::presence::Presence>,
    profile: Option<super::OpenProfile>,
    name_color: Option<junto_client_core::protocol::appearance::RoleColor>,
    nested: bool,
    muted: bool,
    /// Why the row cannot be used.
    unavailable: Option<SharedString>,
    /// The menu of the row is open.
    open: bool,
    on_menu: Option<MenuHandler>,
    /// A button that removes the row from the list while the pointer is over it, such as the
    /// hiding of a conversation, with its tooltip (ADR 0741).
    on_dismiss: Option<(SharedString, String, MenuHandler)>,
}

impl ChannelRow {
    pub fn new(id: impl Into<ElementId>, icon: Icon, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon,
            name: name.into(),
            detail: None,
            selected: false,
            states: Vec::new(),
            unread: None,
            selector: None,
            on_click: None,
            avatar: None,
            picture: None,
            presence: None,
            profile: None,
            name_color: None,
            nested: false,
            muted: false,
            unavailable: None,
            open: false,
            on_menu: None,
            on_dismiss: None,
        }
    }

    /// A button with an X, shown while the pointer is over the row, that removes the row
    /// from its list, such as "Hide conversation".
    pub fn on_dismiss(
        mut self,
        label: impl Into<SharedString>,
        selector: String,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some((label.into(), selector, std::rc::Rc::new(handler)));
        self
    }

    /// The menu of the row is open: the row is drawn as the one that the menu is about.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// The row opens a menu about its place: with a right click, and from the keyboard
    /// with the Menu key, or Shift and F10. Enter and Space select the row.
    pub fn on_menu(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_menu = Some(std::rc::Rc::new(handler));
        self
    }

    /// The row cannot be used: it takes no click, and tells the reason.
    pub fn unavailable(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        self.unavailable = reason.map(Into::into);
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The row of a person: the avatar of the person stands in place of the icon.
    pub fn avatar(mut self, seed: u128) -> Self {
        self.avatar = Some(seed);
        self
    }

    /// The image of the avatar of the person of the row, when the window holds it.
    pub fn profile(mut self, target: super::OpenProfile) -> Self {
        self.profile = Some(target);
        self
    }

    pub fn name_color(
        mut self,
        color: Option<junto_client_core::protocol::appearance::RoleColor>,
    ) -> Self {
        self.name_color = color;
        self
    }

    pub fn presence(mut self, presence: junto_client_core::protocol::presence::Presence) -> Self {
        self.presence = Some(presence);
        self
    }

    pub fn picture(mut self, picture: Option<std::sync::Arc<gpui::RenderImage>>) -> Self {
        self.picture = picture;
        self
    }

    /// The row of a thread under its channel: lower, and set in from the left.
    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }

    /// The person muted the place: its name is drawn lighter (ADR 0404).
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    pub fn states(mut self, states: Vec<ChannelState>) -> Self {
        self.states = states;
        self
    }

    /// The channel holds messages that the person has not read: its name is bold, and the
    /// sign stands at its end (view A of the design).
    pub fn unread(mut self, sign: Option<UnreadSign>) -> Self {
        self.unread = sign;
        self
    }

    pub fn selector(mut self, selector: &'static str) -> Self {
        self.selector = Some(selector);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ChannelRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = super::reveal::handle(&self.id, window, cx);
        let theme = theme(cx);
        let colors = theme.colors;
        let ring = focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
        let style = if self.selected {
            theme.types.row_selected
        } else {
            theme.types.row
        };
        let unread = self.unread.is_some();
        let label: SharedString = match &self.unread {
            Some(sign) => format!("{}, {}", self.name, sign.label).into(),
            None => self.name.clone(),
        };
        let label: SharedString = match &self.unavailable {
            Some(reason) => format!("{label}, {reason}").into(),
            None => label,
        };
        let label: SharedString = match &self.detail {
            Some(detail) => format!("{label}, {detail}").into(),
            None => label,
        };
        let usable = self.unavailable.is_none();
        let sign = self.unread.as_ref().map(|sign| {
            let label = sign.label.clone();
            div()
                .id("unread-sign")
                .flex()
                .flex_none()
                .items_center()
                .tooltip(tooltip(label.clone()))
                .child(sign.element(cx))
        });
        let states: Vec<AnyElement> = self
            .states
            .into_iter()
            .map(|state| match state {
                ChannelState::Recording(text) => RecordingMark::new(text).into_any_element(),
                ChannelState::Marked {
                    icon: shown,
                    text,
                    strong,
                } => div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(5.0))
                    .typeface(
                        if strong {
                            theme.types.small_strong
                        } else {
                            theme.types.tally
                        },
                        &theme,
                    )
                    .ink(if strong { colors.ink } else { colors.ink_2 })
                    .child(icon(shown, 13.0, colors.bronze))
                    .child(text)
                    .into_any_element(),
            })
            .collect();
        let id = self.id.clone();
        div()
            .id(self.id)
            .role(Role::ListItem)
            .aria_label(label)
            .aria_selected(self.selected)
            .when_some(self.selector, |row, selector| {
                row.debug_selector(|| selector.to_owned())
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(8.0))
            .h(u(if self.detail.is_some() {
                52.0
            } else if self.nested {
                theme.metrics.channel_row_height - 4.0
            } else {
                theme.metrics.channel_row_height
            }))
            .pl(u(if self.nested { 34.0 } else { 14.0 }))
            .pr(u(10.0))
            .typeface(style, &theme)
            .when(self.nested, |row| row.text_size(u(13.0)))
            .when(unread, |row| row.font_weight(gpui::FontWeight::BOLD))
            .ink(if !usable {
                colors.ink_3
            } else if self.selected || unread {
                colors.ink
            } else if self.muted {
                colors.ink_3
            } else {
                colors.ink_2
            })
            .when(self.selected, |row| {
                row.bg(Hsla::from(colors.limestone_lo))
                    .child(selection_mark(cx))
            })
            .track_focus(&focus)
            .children(super::reveal::report(&focus, window))
            .focus_visible(move |style| style.shadow(ring))
            .when_some(self.unavailable, |row, reason| {
                row.cursor_not_allowed().tooltip(tooltip(reason))
            })
            .when(usable, |row| {
                row.cursor_pointer()
                    .when(!self.selected, |row| {
                        row.hover(move |style| style.bg(Hsla::from(colors.limestone_hover)))
                    })
                    .when_some(self.on_click, |row, handler| {
                        row.on_click(move |event, window, cx| handler(event, window, cx))
                    })
            })
            .when(self.open && !self.selected, |row| {
                row.bg(Hsla::from(colors.limestone_hover))
            })
            .when_some(self.on_menu.clone(), |row, open| {
                row.group(MENU_ROW)
                    .on_context_menu(move |window, cx| open(window, cx))
            })
            .child(match self.avatar {
                Some(seed) => Avatar::new(seed, 16.0)
                    .small_pattern()
                    .radius(2.0)
                    .image(self.picture)
                    .when_some(self.presence, |avatar, presence| avatar.presence(presence))
                    .when_some(self.profile, |avatar, profile| avatar.profile(profile))
                    .into_any_element(),
                None => icon(
                    self.icon,
                    if self.nested { 13.0 } else { 15.0 },
                    if self.selected {
                        colors.terracotta_deep
                    } else if unread {
                        colors.ink
                    } else {
                        colors.ink_3
                    },
                )
                .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(match self.profile {
                        Some(target) => super::ProfileName::new("person-name", self.name, target)
                            .role_color(self.name_color)
                            .into_any_element(),
                        None => div().truncate().child(self.name).into_any_element(),
                    })
                    .children(self.detail.map(|detail| {
                        div()
                            .typeface(theme.types.small, &theme)
                            .ink(colors.ink_3)
                            .truncate()
                            .child(detail)
                    })),
            )
            .children(sign)
            .when(!states.is_empty(), |row| {
                row.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(u(8.0))
                        .children(states),
                )
            })
            .when_some(self.on_dismiss, |row, (label, selector, dismiss)| {
                let ground = if self.selected {
                    colors.limestone_lo
                } else {
                    colors.limestone_hover
                };
                row.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(u(32.0))
                        .flex()
                        .items_center()
                        .invisible()
                        .group_hover(MENU_ROW, |style| style.visible())
                        .child({
                            div()
                                .rounded(u(4.0))
                                .bg(Hsla::from(ground))
                                .debug_selector(move || selector)
                                .child(
                                    super::Button::new("row-dismiss")
                                        .kind(super::ButtonKind::Ghost)
                                        .icon(Icon::X)
                                        .tooltip(label.clone())
                                        .accessible_label(label)
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            dismiss(window, cx);
                                        }),
                                )
                        }),
                )
            })
            .when_some(self.on_menu, |row, open| {
                row.child(row_menu_button(
                    &id,
                    open,
                    self.open || focus.is_focused(window),
                    if self.selected {
                        colors.limestone_lo
                    } else {
                        colors.limestone_hover
                    },
                    false,
                ))
            })
    }
}

/// A mark at the right of a person in a voice channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OccupantMark {
    /// The person closed the microphone and can open it.
    MicrophoneOff(SharedString),
    /// A moderator or meeting mode closed the microphone. The person cannot open it.
    MicrophoneHeld(SharedString),
    Sharing(SharedString),
    HandRaised(SharedString),
    SoundOff(SharedString),
    /// The level of an open microphone, as lit segments of five.
    Level {
        lit: usize,
        label: SharedString,
    },
    /// A state in words, such as "reconnecting…".
    Status(SharedString),
    /// The person plays a sound of the soundboard (ADR 0524): its emoji, or the general sign
    /// of a sound. `name` names the mark for a test.
    Sound {
        emoji: Option<SharedString>,
        label: SharedString,
        name: SharedString,
    },
}

impl OccupantMark {
    pub fn label(&self) -> &SharedString {
        match self {
            Self::MicrophoneOff(label)
            | Self::MicrophoneHeld(label)
            | Self::Sharing(label)
            | Self::HandRaised(label)
            | Self::SoundOff(label)
            | Self::Status(label)
            | Self::Level { label, .. }
            | Self::Sound { label, .. } => label,
        }
    }
}

/// The height of the line of a status text under the name of a person in a voice channel,
/// in design pixels.
pub const OCCUPANT_STATUS_LINE: f32 = 15.0;

/// One person in a voice channel.
#[derive(IntoElement)]
pub struct OccupantRow {
    id: ElementId,
    name: SharedString,
    /// The status text of the person, under the name, with the selector of its line.
    status: Option<(SharedString, SharedString)>,
    seed: u128,
    picture: Option<std::sync::Arc<gpui::RenderImage>>,
    presence: Option<junto_client_core::protocol::presence::Presence>,
    profile: Option<super::OpenProfile>,
    name_color: Option<junto_client_core::protocol::appearance::RoleColor>,
    marks: Vec<OccupantMark>,
    selector: Option<SharedString>,
    /// The menu of the person is open.
    open: bool,
    on_menu: Option<MenuHandler>,
}

impl OccupantRow {
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>, seed: u128) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            status: None,
            seed,
            picture: None,
            presence: None,
            profile: None,
            name_color: None,
            marks: Vec::new(),
            selector: None,
            open: false,
            on_menu: None,
        }
    }

    /// The image of the avatar of the person, when the window holds it.
    pub fn picture(mut self, picture: Option<std::sync::Arc<gpui::RenderImage>>) -> Self {
        self.picture = picture;
        self
    }

    pub fn profile(mut self, target: super::OpenProfile) -> Self {
        self.profile = Some(target);
        self
    }

    pub fn name_color(
        mut self,
        color: Option<junto_client_core::protocol::appearance::RoleColor>,
    ) -> Self {
        self.name_color = color;
        self
    }

    pub fn presence(mut self, presence: junto_client_core::protocol::presence::Presence) -> Self {
        self.presence = Some(presence);
        self
    }

    /// The status text of the person, as a second line of [`OCCUPANT_STATUS_LINE`] under
    /// the name (ADR 0401).
    pub fn status_text(
        mut self,
        status: Option<SharedString>,
        selector: impl Into<SharedString>,
    ) -> Self {
        self.status = status.map(|status| (status, selector.into()));
        self
    }

    pub fn marks(mut self, marks: Vec<OccupantMark>) -> Self {
        self.marks = marks;
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// The menu of the person is open: the row is drawn as the one that the menu is about.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// The row opens a menu about its person: with a right click, and from the keyboard
    /// with the Menu key, Shift and F10, Enter or Space. The row is a tab stop then.
    pub fn on_menu(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_menu = Some(std::rc::Rc::new(handler));
        self
    }
}

impl RenderOnce for OccupantRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = super::reveal::handle(&self.id, window, cx);
        let theme = theme(cx);
        let colors = theme.colors;
        let mut label = self.name.to_string();
        if let Some((status, _)) = &self.status {
            label.push_str(", ");
            label.push_str(status);
        }
        for mark in &self.marks {
            label.push_str(", ");
            label.push_str(mark.label());
        }
        let marks = self.marks.into_iter().enumerate().map(|(index, mark)| {
            let label = mark.label().clone();
            let drawn = match mark {
                OccupantMark::MicrophoneOff(_) => {
                    icon(Icon::MicrophoneOff, 14.0, colors.terracotta_deep).into_any_element()
                }
                OccupantMark::MicrophoneHeld(_) => {
                    icon(Icon::MicrophoneHeld, 14.0, colors.terracotta_deep).into_any_element()
                }
                OccupantMark::Sharing(_) => {
                    icon(Icon::Screen, 14.0, colors.bronze).into_any_element()
                }
                OccupantMark::HandRaised(_) => {
                    icon(Icon::Hand, 14.0, colors.bronze).into_any_element()
                }
                OccupantMark::SoundOff(_) => {
                    icon(Icon::PhonesOff, 14.0, colors.terracotta_deep).into_any_element()
                }
                OccupantMark::Level { lit, .. } => Meter::new(lit).into_any_element(),
                OccupantMark::Status(text) => div()
                    .typeface(theme.types.small, &theme)
                    .ink(colors.ink_2)
                    .whitespace_nowrap()
                    .child(text)
                    .into_any_element(),
                OccupantMark::Sound { emoji, name, .. } => div()
                    .debug_selector(move || format!("occupant-sound:{name}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(u(20.0))
                    .h(u(18.0))
                    .px(u(3.0))
                    .rounded(u(theme.metrics.radius_small))
                    .border_1()
                    .border_color(Hsla::from(colors.soundboard_edge))
                    .bg(Hsla::from(colors.soundboard))
                    .typeface(theme.types.small, &theme)
                    .map(|mark| match emoji {
                        Some(emoji) => mark.child(
                            crate::emoji::Drawings::current(cx)
                                .shown(&emoji)
                                .styled(Hsla::from(colors.on_soundboard)),
                        ),
                        None => mark.child(icon(Icon::Speaker, 12.0, colors.on_soundboard)),
                    })
                    .into_any_element(),
            };
            div()
                .id(("mark", index))
                .flex()
                .flex_none()
                .items_center()
                .tooltip(tooltip(label))
                .child(drawn)
        });
        let id = self.id.clone();
        div()
            .id(self.id)
            .role(Role::ListItem)
            .aria_label(label)
            .when_some(self.selector, |row, selector| {
                row.debug_selector(move || selector.to_string())
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(8.0))
            .h(u(theme.metrics.occupant_row_height
                + if self.status.is_some() {
                    OCCUPANT_STATUS_LINE
                } else {
                    0.0
                }))
            .pl(u(37.0))
            .pr(u(10.0))
            .typeface(theme.types.control, &theme)
            .font_weight(gpui::FontWeight::NORMAL)
            .ink(colors.ink_2)
            .hover(move |style| style.bg(Hsla::from(colors.limestone_hover)))
            .when(self.open, |row| row.bg(Hsla::from(colors.limestone_hover)))
            .when_some(self.on_menu.clone(), |row, open| {
                let ring = focus_ring_inside(colors.terracotta_deep, theme.metrics.focus_ring);
                let (by_click, by_key) = (open.clone(), open);
                row.group(MENU_ROW)
                    .track_focus(&focus)
                    .children(super::reveal::report(&focus, window))
                    .focus_visible(move |style| style.shadow(ring))
                    .on_context_menu(move |window, cx| by_click(window, cx))
                    .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                        let keys = &event.keystroke;
                        let opens = matches!(keys.key.as_str(), "enter" | "space");
                        if opens {
                            by_key(window, cx);
                            cx.stop_propagation();
                        }
                    })
            })
            .child(
                Avatar::new(self.seed, 20.0)
                    .radius(2.0)
                    .image(self.picture)
                    .when_some(self.presence, |avatar, presence| avatar.presence(presence))
                    .when_some(self.profile, |avatar, profile| avatar.profile(profile)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(match self.profile {
                        Some(target) => super::ProfileName::new("person-name", self.name, target)
                            .role_color(self.name_color)
                            .into_any_element(),
                        None => div().truncate().child(self.name).into_any_element(),
                    })
                    .when_some(self.status, |column, (status, selector)| {
                        column.child(
                            div()
                                .debug_selector(move || selector.to_string())
                                .typeface(theme.types.small, &theme)
                                .line_height(u(OCCUPANT_STATUS_LINE))
                                .ink(colors.ink_2)
                                .truncate()
                                .child(status),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(u(7.0))
                    .children(marks),
            )
            .when_some(self.on_menu, |row, open| {
                row.child(row_menu_button(
                    &id,
                    open,
                    self.open || focus.is_focused(window),
                    colors.limestone_hover,
                    false,
                ))
            })
    }
}
