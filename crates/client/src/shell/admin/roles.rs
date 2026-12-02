//! The pages of the roles (ADR 0301, ADR 0309): the roles of the server or of the shown
//! workspace in their order, with a new role, a new name, the permissions, the deletion
//! and the move of a role; and the roles of one account in the lists of people. A role
//! that the person cannot act on states why in its row.

use super::list::Row;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, canvas, div, prelude::FluentBuilder, px,
};
use gpui_base::input::InputState;
use junto_client_core::model::AdminPart;
use junto_client_core::protocol::appearance::RoleColor;
use junto_client_core::protocol::ids::{AccountId, ServerId};

use super::{line, line_text, menu_action, named, page_title, refusal, row_action, sentence};
use crate::assets::Icon;
use crate::shell::Shell;
use crate::state::admin::view::roles::{
    Locked, NoDeletion, PermissionSwitch, RoleChoice, RoleRow, RolesPage,
};
use crate::state::admin::view::{AdminView, Listed, Scope, ServerPage};
use crate::state::admin::{AdminPage, AskKind, AskState, RoleRef};
use crate::text;
use crate::text::admin::roles as txt;
use crate::theme::{Theme, theme, u};
use crate::ui::{
    Button, ButtonKind, Chip, Field, FieldEvent, FormSpace, Notice, StyleExt, Toggle, icon,
};

/// What the page of the roles shows in place of the actions of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// The form of a new role.
    Create,
    /// The form of a new name.
    Rename(RoleRef),
    /// The question before a deletion.
    Delete(RoleRef),
}

impl Open {
    /// The result of the request of the form or question (ADR 0730).
    pub(crate) fn done(self) -> &'static str {
        match self {
            Self::Create => text::admin::done::ROLE_CREATED,
            Self::Rename(_) => text::admin::done::NAME_SAVED,
            Self::Delete(_) => text::admin::done::ROLE_DELETED,
        }
    }
}

/// What the pages of the roles hold of the window itself.
pub(crate) struct Ui {
    /// The name of a new role, or the new name of a role.
    pub(crate) name: Entity<InputState>,
    color: Entity<InputState>,
    /// The form of the tab "Appearance" of the role that the page shows.
    appearance: Option<AppearanceForm>,
    /// The space of that form when a change of the state puts it away (ADR 0730).
    appearance_space: FormSpace<RoleRef>,
    /// The role whose tab "Appearance" was opened and whose form was not drawn since.
    reveal: Option<RoleRef>,
    pub(crate) open: Option<Open>,
    /// The role that the page shows with its tabs.
    pub(crate) expanded: Option<RoleRef>,
    /// The tab of the role that the page shows.
    pub(crate) tab: RoleTab,
    /// The search of the tab "Members" for a person to give the role.
    pub(crate) member_search: Entity<InputState>,
    /// The account whose roles a list of people shows.
    pub(crate) account: Option<AccountId>,
    /// Why the text of the field was not sent.
    pub(crate) invalid: Option<&'static str>,
    /// The request that the open form or question was sent as.
    pub(crate) sent: Option<AskKind>,
    /// The space of the rows with a form or a question (ADR 0730).
    pub(crate) space: FormSpace<Open>,
}

impl Ui {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> (Self, Vec<Subscription>) {
        let name = Field::state(text::admin::NAME_FIELD, window, cx);
        let color = Field::state(txt::COLOR, window, cx);
        let mut subscriptions = vec![Field::observe(
            &name,
            window,
            cx,
            |this: &mut Shell, event, window, cx| match event {
                FieldEvent::Changed => {
                    this.admin.roles.invalid = None;
                    cx.notify();
                }
                FieldEvent::Submitted => this.submit_role_form(window, cx),
            },
        )];
        subscriptions.push(Field::observe(
            &color,
            window,
            cx,
            |this: &mut Shell, event, _, cx| match event {
                FieldEvent::Changed => this.role_appearance_changed(cx),
                FieldEvent::Submitted => this.submit_role_appearance(cx),
            },
        ));
        let member_search = Field::state(txt::ADD_MEMBERS_HELP, window, cx);
        subscriptions.push(Field::observe(
            &member_search,
            window,
            cx,
            |_: &mut Shell, event, _, cx| {
                if event == FieldEvent::Changed {
                    cx.notify();
                }
            },
        ));
        let ui = Self {
            name,
            color,
            appearance: None,
            appearance_space: FormSpace::default(),
            reveal: None,
            open: None,
            expanded: None,
            tab: RoleTab::Permissions,
            member_search,
            account: None,
            invalid: None,
            sent: None,
            space: FormSpace::default(),
        };
        (ui, subscriptions)
    }
}

/// The colour and the separate group of a role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Appearance {
    color: Option<RoleColor>,
    hoist: bool,
}

impl Appearance {
    fn of(row: &RoleRow) -> Self {
        Self {
            color: row.color,
            hoist: row.hoist,
        }
    }
}

/// The form of the tab "Appearance", whose colour is in the field of [`Ui`].
struct AppearanceForm {
    role: RoleRef,
    hoist: bool,
    /// The values that the form was filled with, or that the server saved from it. A form
    /// that still holds them follows the state.
    filled: Appearance,
    /// The values that the state held at the last drawing.
    stored: Appearance,
    sent: Option<SentAppearance>,
    /// The server saved the values that the form holds.
    saved: bool,
    /// Why the colour of the field was not sent.
    invalid: Option<&'static str>,
}

struct SentAppearance {
    values: Appearance,
    /// The values that the state held when they were sent.
    over: Appearance,
}

/// A tab of the role that the page shows (ADR 0791).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleTab {
    Appearance,
    Permissions,
    Members,
}

/// A role that the person drags to another place of the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleDrag {
    pub server_id: ServerId,
    pub role: RoleRef,
}

/// What follows the pointer while a role or a channel is dragged: its name.
pub(super) struct DragLabel(pub(super) SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .px(u(10.0))
            .py(u(6.0))
            .rounded(u(theme.metrics.radius))
            .border_1()
            .border_color(Hsla::from(theme.colors.rule))
            .bg(Hsla::from(theme.colors.limestone))
            .typeface(theme.types.name, &theme)
            .ink(theme.colors.ink)
            .child(self.0.clone())
    }
}

/// The roles page of the open administration, when that is the page.
fn roles_page(view: &AdminView) -> Option<&RolesPage> {
    match &view.scope {
        Scope::Server {
            page: ServerPage::Roles(page),
            ..
        } => Some(page),
        _ => None,
    }
}

impl Shell {
    pub(crate) fn reset_roles_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.admin.roles;
        ui.open = None;
        ui.expanded = None;
        ui.account = None;
        ui.invalid = None;
        ui.sent = None;
        ui.space.release();
        ui.appearance = None;
        ui.appearance_space.release();
        self.admin.list.state.remeasure();
        let field = ui.name.clone();
        field.update(cx, |field, cx| field.set_value("", window, cx));
    }

    /// Shows a form or a question of the roles page, with the field empty or holding
    /// `name`, or the actions of every row again.
    pub fn set_roles_open(
        &mut self,
        open: Option<Open>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.admin.roles.open = open;
        self.admin.roles.invalid = None;
        self.admin.roles.sent = None;
        self.admin.roles.space.release();
        self.admin.roles.appearance_space.release();
        self.admin.list.state.remeasure();
        let name = name.to_owned();
        let field = self.admin.roles.name.clone();
        field.update(cx, |field, cx| field.set_value(name, window, cx));
        self.dismiss_role_refusals(cx);
        if matches!(open, Some(Open::Create | Open::Rename(_))) {
            self.focus_field(&field, window, cx);
        }
        cx.notify();
    }

    /// Puts text into the name field of the roles page, as typing does.
    pub fn type_role_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        self.admin
            .roles
            .name
            .update(cx, |field, cx| field.set_value(name, window, cx));
    }

    /// Shows the permissions of one role under its row, or of none.
    pub fn show_role_permissions(&mut self, role: Option<RoleRef>, cx: &mut Context<Self>) {
        if self.admin.roles.expanded != role {
            self.admin.roles.tab = RoleTab::Permissions;
            self.admin.roles.appearance = None;
            self.admin.roles.appearance_space.release();
        }
        self.admin.roles.expanded = role;
        cx.notify();
    }

    /// Shows a tab of the role that the page shows.
    pub fn show_role_tab(&mut self, tab: RoleTab, window: &mut Window, cx: &mut Context<Self>) {
        self.admin.roles.tab = tab;
        self.admin.roles.reveal = None;
        self.admin.roles.appearance_space.release();
        self.admin.list.state.remeasure();
        if let Some(form) = &mut self.admin.roles.appearance {
            form.saved = false;
        }
        if tab == RoleTab::Appearance {
            self.open_role_appearance(window, cx);
        }
        if tab == RoleTab::Members {
            self.admin
                .roles
                .member_search
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Shows the roles of one account in a list of people, or of none.
    pub fn show_account_roles(&mut self, account: Option<AccountId>, cx: &mut Context<Self>) {
        self.admin.roles.account = account;
        self.state
            .update(cx, |state, cx| state.dismiss_admin_ask(cx));
        cx.notify();
    }

    /// Enter in the name field sends the open form.
    pub fn submit_role_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // A form whose request is on its way is not sent a second time.
        if self.admin.roles.sent.is_some() {
            return;
        }
        let Some(view) = self.state.read(cx).admin_view() else {
            return;
        };
        let Some(page) = roles_page(&view) else {
            return;
        };
        let name = self.admin.roles.name.read(cx).value().trim().to_owned();
        let (server_id, level) = (view.server_id, page.level);
        match self.admin.roles.open {
            Some(Open::Create) => {
                if page.create.is_err() {
                    return;
                }
                if name.is_empty() {
                    self.admin.roles.invalid = Some(text::admin::NAME_EMPTY);
                    cx.notify();
                    return;
                }
                self.admin.roles.sent = Some(AskKind::CreateRole(level));
                self.state.update(cx, |state, cx| {
                    state.create_role(server_id, level, name, cx)
                });
            }
            Some(Open::Rename(role)) => {
                let Some(row) = page.row(role) else {
                    return;
                };
                if row.locked.is_some() || !row.named || view.sending(AskKind::UpdateRole(role)) {
                    return;
                }
                if name.is_empty() {
                    self.admin.roles.invalid = Some(text::admin::NAME_EMPTY);
                    cx.notify();
                    return;
                }
                self.admin.roles.sent = Some(AskKind::UpdateRole(role));
                self.await_admin_form(AskKind::UpdateRole(role));
                self.state
                    .update(cx, |state, cx| state.rename_role(server_id, role, name, cx));
            }
            Some(Open::Delete(_)) | None => {}
        }
        cx.notify();
    }

    /// The form or the question that was sent goes when the server did the request. A
    /// refusal keeps it, with the reason.
    fn settle_roles(&mut self, view: &AdminView, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_role_appearance(view, window, cx);
        let Some(what) = self.admin.roles.sent else {
            return;
        };
        match view.asked(what) {
            Some(AskState::Sending) => {}
            Some(AskState::Refused(_)) => self.admin.roles.sent = None,
            None => {
                self.admin.roles.sent = None;
                // The answer arrives while the person can be pointing at a control under
                // the row: the row keeps the height of its form.
                if let Some(open) = self.admin.roles.open.take() {
                    self.admin.roles.space.keep(open, open.done());
                }
                self.admin.roles.invalid = None;
                let field = self.admin.roles.name.clone();
                field.update(cx, |field, cx| field.set_value("", window, cx));
            }
        }
    }

    /// Puts away the refusals that the page tells. A refused form is not sent any more,
    /// also when no drawing has read its refusal.
    fn dismiss_role_refusals(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.state.read(cx).admin_view() {
            let ui = &mut self.admin.roles;
            if let Some(form) = &mut ui.appearance
                && view.refused(AskKind::UpdateRole(form.role)).is_some()
            {
                form.sent = None;
            }
            if ui.sent.is_some_and(|what| view.refused(what).is_some()) {
                ui.sent = None;
            }
        }
        self.state
            .update(cx, |state, cx| state.dismiss_admin_ask(cx));
    }

    /// The colour and the group that the form of the appearance holds, or None while its
    /// text is no colour.
    fn typed_appearance(&self, cx: &App) -> Option<Appearance> {
        let form = self.admin.roles.appearance.as_ref()?;
        let value = self.admin.roles.color.read(cx).value();
        let color = match value.trim() {
            "" => None,
            value => Some(value.parse().ok()?),
        };
        Some(Appearance {
            color,
            hoist: form.hoist,
        })
    }

    /// The server saved what the form of the appearance holds. The screen tool uses it.
    #[cfg(feature = "test-support")]
    pub(crate) fn answer_role_appearance(&mut self) {
        if let Some(form) = &mut self.admin.roles.appearance {
            form.saved = true;
        }
    }

    /// The text of the colour and the group in the form of the appearance.
    #[cfg(feature = "test-support")]
    pub fn role_appearance_form(&self, cx: &App) -> Option<(String, bool)> {
        let form = self.admin.roles.appearance.as_ref()?;
        let color = self.admin.roles.color.read(cx).value().to_string();
        Some((color, form.hoist))
    }

    fn role_appearance_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.admin.roles.appearance {
            form.saved = false;
            form.invalid = None;
        }
        cx.notify();
    }

    /// Fills the form of the appearance with the values of the state.
    fn fill_role_appearance(
        &mut self,
        role: RoleRef,
        stored: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.admin.roles.appearance = Some(AppearanceForm {
            role,
            hoist: stored.hoist,
            filled: stored,
            stored,
            sent: None,
            saved: false,
            invalid: None,
        });
        let text = stored
            .color
            .map_or_else(String::new, |color| color.to_string());
        self.admin
            .roles
            .color
            .update(cx, |field, cx| field.set_value(text, window, cx));
    }

    /// Cancel of the form of the appearance. A request of the form goes on.
    fn restore_role_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &self.admin.roles.appearance {
            let (role, stored) = (form.role, form.stored);
            self.fill_role_appearance(role, stored, window, cx);
        }
        self.dismiss_role_refusals(cx);
        cx.notify();
    }

    /// The tab "Appearance" was opened: its form has the focus, and the role is at the top
    /// of the list, so that the form fits when the height of the page allows.
    fn open_role_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.state.read(cx).admin_view() else {
            return;
        };
        self.settle_role_appearance(&view, window, cx);
        let Some(role) = self.admin.roles.appearance.as_ref().map(|form| form.role) else {
            return;
        };
        let index = roles_page(&view)
            .and_then(|page| page.roles.loaded()?.iter().position(|row| row.role == role));
        if let Some(index) = index {
            self.admin.list.state.scroll_to(gpui::ListOffset {
                item_ix: index + 1,
                offset_in_item: gpui::px(0.),
            });
            self.admin.roles.reveal = Some(role);
        }
        let field = self.admin.roles.color.clone();
        self.focus_field(&field, window, cx);
    }

    /// After the first drawing of the form of the appearance, whose tabs and form are
    /// `detail`: a form that ends under the page comes into view, as far as the row of tabs
    /// stays in view (ADR 0791).
    fn reveal_role_appearance(&mut self, detail: Bounds<Pixels>, cx: &mut Context<Self>) {
        let viewport = self.admin.list.state.viewport_bounds();
        let distance = (detail.bottom() - viewport.bottom()).min(detail.top() - viewport.top());
        if distance > px(0.) {
            self.admin.list.state.scroll_by(distance);
            cx.notify();
        }
    }

    /// Sends the form of the appearance.
    pub fn submit_role_appearance(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.state.read(cx).admin_view() else {
            return;
        };
        let Some(role) = self.admin.roles.appearance.as_ref().map(|form| form.role) else {
            return;
        };
        let what = AskKind::UpdateRole(role);
        let Some(row) = roles_page(&view).and_then(|page| page.row(role)) else {
            return;
        };
        if row.locked.is_some() || view.sending(what) {
            return;
        }
        let values = self.typed_appearance(cx);
        let Some(form) = &mut self.admin.roles.appearance else {
            return;
        };
        form.saved = false;
        let Some(values) = values else {
            form.invalid = Some(txt::COLOR_INVALID);
            cx.notify();
            return;
        };
        if row.is_everyone && values.hoist {
            return;
        }
        form.sent = Some(SentAppearance {
            values,
            over: Appearance::of(row),
        });
        self.await_admin_form(what);
        let server_id = view.server_id;
        self.state.update(cx, |state, cx| {
            state.set_role_appearance(server_id, role, values.color, values.hoist, cx)
        });
        cx.notify();
    }

    /// Keeps the form of the appearance in step with the role that the page shows: the tab
    /// has its form while the role can be changed, the form takes the answer to its
    /// request, and values that the person did not change follow the state.
    fn settle_role_appearance(
        &mut self,
        view: &AdminView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = roles_page(view) else {
            return;
        };
        let expanded = self.admin.roles.expanded;
        let row = expanded
            .and_then(|role| page.row(role))
            .filter(|row| row.locked.is_none());
        let Some(row) = row else {
            // A role that became locked puts its form away: the tab keeps its height. While
            // the roles are read again, the form stays.
            if page.roles.loaded().is_some()
                && let Some(form) = self.admin.roles.appearance.take()
            {
                self.admin
                    .roles
                    .appearance_space
                    .keep(form.role, text::admin::done::ROLE_CHANGED_ELSEWHERE);
            }
            return;
        };
        let stored = Appearance::of(row);
        let Some(form) = &mut self.admin.roles.appearance else {
            if self.admin.roles.tab == RoleTab::Appearance {
                self.admin.roles.appearance_space.release();
                self.fill_role_appearance(row.role, stored, window, cx);
            }
            return;
        };
        let changed = form.stored != stored;
        form.stored = stored;
        let mut newer = false;
        if let Some(sent) = &form.sent {
            match view.asked(AskKind::UpdateRole(form.role)) {
                Some(AskState::Sending) => {}
                Some(AskState::Refused(_)) => form.sent = None,
                None => {
                    let values = sent.values;
                    // Another change can be in the state before this answer arrives.
                    newer = stored != values && stored != sent.over;
                    form.sent = None;
                    form.filled = values;
                    let saved = self.typed_appearance(cx) == Some(values);
                    if let Some(form) = &mut self.admin.roles.appearance {
                        form.saved = saved;
                    }
                }
            }
        }
        let Some(form) = &self.admin.roles.appearance else {
            return;
        };
        let typed = self.typed_appearance(cx);
        // A form that is sent waits for its answer.
        if (changed || newer)
            && form.sent.is_none()
            && typed == Some(form.filled)
            && form.filled != stored
        {
            let role = form.role;
            self.fill_role_appearance(role, stored, window, cx);
        }
    }

    /// Puts a dragged role at the place of the row that it was dropped on.
    fn drop_role(&mut self, drag: RoleDrag, to: usize, cx: &mut Context<Self>) {
        let naming = self
            .state
            .read(cx)
            .admin_view()
            .is_some_and(|view| self.admin_form_awaited(&view, AskKind::UpdateRole(drag.role)));
        if naming {
            return;
        }
        self.state.update(cx, |state, cx| {
            state.move_role(drag.server_id, drag.role, to, cx);
        });
    }

    /// The name field with the two buttons that send the form or put it away.
    fn render_role_form(
        &mut self,
        send: &'static str,
        sending: bool,
        help: Option<&'static str>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let field = self.admin.roles.name.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Field::new(&field, txt::ROLE_NAME).selector("role-name")),
                    )
                    .child(
                        Button::new("role-form-cancel")
                            .label(text::CANCEL)
                            .selector("role-form-cancel")
                            .h(u(30.0))
                            .px(u(10.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_roles_open(None, "", window, cx);
                            })),
                    )
                    .child(
                        Button::new("role-form-send")
                            .kind(ButtonKind::Primary)
                            .label(send)
                            .selector("role-form-send")
                            .disabled(sending)
                            .h(u(30.0))
                            .px(u(12.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_role_form(window, cx);
                            })),
                    ),
            )
            .child(
                crate::ui::notice_slot("role-form-invalid-slot").children(
                    self.admin
                        .roles
                        .invalid
                        .map(|invalid| Notice::error(invalid).selector("role-form-invalid")),
                ),
            )
            .when_some(help, |column, help| {
                column.child(sentence(help, theme).mt(u(5.0)))
            })
    }

    pub fn type_role_color(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.admin.roles.color.update(cx, |field, cx| {
            field.set_value(value.to_owned(), window, cx)
        });
        self.role_appearance_changed(cx);
    }

    /// The form of the tab "Appearance". A line under its buttons states that the values
    /// are saved; it always has its height, so the answer moves nothing (ADR 0730).
    fn render_role_appearance(
        &mut self,
        row: &RoleRow,
        form: &AppearanceForm,
        sending: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let field = self.admin.roles.color.clone();
        let (on, saved, invalid) = (form.hoist, form.saved, form.invalid);
        let preview = field.read(cx).value().trim().parse().ok();
        let default = Button::new("role-color-default")
            .label(txt::DEFAULT_COLOR)
            .selector("role-color-default")
            .disabled(sending)
            .on_click(cx.listener(|this, _, window, cx| this.type_role_color("", window, cx)));
        let hoist = Toggle::new("role-hoist", txt::HOIST, on, (text::ON, text::OFF))
            .selector("role-hoist")
            .held((sending || row.is_everyone).then_some(if row.is_everyone {
                txt::EVERYONE_NOT_GROUPED
            } else {
                text::admin::SENDING
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(form) = &mut this.admin.roles.appearance {
                    form.hoist = !form.hoist;
                }
                this.role_appearance_changed(cx);
            }));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .mt(u(8.))
            .gap(u(8.))
            .child(
                div()
                    .debug_selector(|| "role-color-preview".to_owned())
                    .typeface(theme.types.control_strong, theme)
                    .ink(preview.map_or(theme.colors.ink, |color| {
                        crate::theme::role_name_ink(color, theme)
                    }))
                    .child(crate::ui::paint_text(row.name.clone().into(), None)),
            )
            .child(sentence(txt::COLOR, theme))
            .child(Field::new(&field, txt::COLOR).selector("role-color"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(6.))
                    .children(txt::COLOR_PRESETS.iter().enumerate().map(
                        |(index, (label, value))| {
                            Button::new(("role-color-preset", index))
                                .label(*label)
                                .disabled(sending)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.type_role_color(value, window, cx)
                                }))
                        },
                    ))
                    .child(default),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(u(120.))
                            .typeface(theme.types.control, theme)
                            .child(txt::HOIST),
                    )
                    .child(hoist),
            )
            .child(sentence(txt::APPEARANCE_HELP, theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(u(4.))
                    .child(
                        div()
                            .flex()
                            .gap(u(8.))
                            .child(
                                Button::new("role-appearance-cancel")
                                    .label(text::CANCEL)
                                    .selector("role-appearance-cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.restore_role_appearance(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("role-appearance-save")
                                    .kind(ButtonKind::Primary)
                                    .label(text::SAVE)
                                    .selector("role-appearance-save")
                                    .disabled(sending)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_role_appearance(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .min_h(u(20.))
                            .when(saved, |place| {
                                place.child(
                                    sentence(txt::APPEARANCE_SAVED, theme)
                                        .ink(theme.colors.cypress_ink)
                                        .debug_selector(|| "role-appearance-saved".to_owned()),
                                )
                            })
                            .child(
                                crate::ui::notice_slot("role-appearance-invalid-slot").children(
                                    invalid.map(|invalid| {
                                        Notice::error(invalid).selector("role-appearance-invalid")
                                    }),
                                ),
                            ),
                    ),
            )
    }

    /// Why the switch of a permission of a role takes no press, or None when a press
    /// changes the permission.
    fn role_permission_hold(
        &self,
        view: &AdminView,
        row: &RoleRow,
        switch: &PermissionSwitch,
    ) -> Option<SharedString> {
        let changing = view.permission_asked(row.role, switch.permission).is_some();
        // While the new name of the role is on its way, its permissions send nothing: a change
        // would replace the state of the request that the form follows (ADR 0761).
        let naming = self.admin_form_awaited(view, AskKind::UpdateRole(row.role));
        row.locked
            .map(|reason| txt::locked(reason).into())
            .or_else(|| beyond_own(switch, switched(view, row, switch)).map(SharedString::from))
            .or_else(|| changing.then(|| text::admin::SENDING.into()))
            .or_else(|| naming.then(|| text::admin::FORM_SENT.into()))
    }

    /// The reason that the switch of `permission` of the role of `row` is drawn with, as the
    /// window draws it now.
    #[cfg(feature = "test-support")]
    pub fn role_permission_held(
        &self,
        view: &AdminView,
        row: &RoleRow,
        permission: crate::state::admin::RolePermission,
    ) -> Option<SharedString> {
        let switch = row
            .permissions
            .iter()
            .find(|switch| switch.permission == permission)?;
        self.role_permission_hold(view, row, switch)
    }

    /// One permission of a role: its name, what it gives, and its switch.
    fn render_role_permission(
        &mut self,
        view: &AdminView,
        row: &RoleRow,
        switch: &PermissionSwitch,
        index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let (server_id, role) = (view.server_id, row.role);
        let (permission, on) = (switch.permission, switched(view, row, switch));
        let beyond = beyond_own(switch, on);
        let held = self.role_permission_hold(view, row, switch);
        let toggle = Toggle::new(
            ("role-permission", index),
            txt::permission_label(permission, &row.name),
            on,
            (text::ON, text::OFF),
        )
        .held(held)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state.update(cx, |state, cx| {
                state.set_role_permission(server_id, role, permission, !on, cx);
            });
        }));
        div()
            .flex()
            .flex_none()
            .items_start()
            .gap(u(10.0))
            .py(u(6.0))
            .border_b_1()
            .border_color(Hsla::from(colors.rule_soft))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeface(theme.types.control_strong, theme)
                            .ink(colors.ink)
                            .child(txt::permission_name(permission)),
                    )
                    .child(
                        div()
                            .typeface(theme.types.small, theme)
                            .ink(colors.ink_2)
                            .child(txt::permission_help(permission)),
                    )
                    .children(beyond.map(|reason| {
                        let selector = format!("role-ceiling-{}", permission.name());
                        sentence(reason, theme)
                            .mt(u(3.0))
                            .ink(colors.ink)
                            .debug_selector(move || selector)
                    })),
            )
            .child(named(
                format!("role-permission-{}", permission.name()),
                toggle,
            ))
            .into_any_element()
    }

    /// The actions of the row of a role.
    /// The items of the menu of a role (ADR 0791): Rename, Delete, Move up and Move down,
    /// each with its reason while it does nothing now. The appearance and the permissions
    /// are tabs of the role that the page shows.
    fn register_role_actions(&mut self, view: &AdminView, row: &RoleRow, cx: &mut Context<Self>) {
        let (server_id, role) = (view.server_id, row.role);
        let written = role.written();
        let moving = view.sending(AskKind::MoveRole(role));
        // While the new name of the role is on its way, also after a Cancel of its form, a
        // move or a deletion would replace the state of the request (ADR 0761).
        let naming = self
            .admin_form_awaited(view, AskKind::UpdateRole(role))
            .then_some(text::admin::FORM_SENT);
        let locked = row.locked.map(txt::locked);
        if row.named {
            let name = row.name.clone();
            menu_action(
                text::admin::RENAME,
                format!("role-rename-{written}"),
                locked,
                cx.listener(move |this, _, window, cx| {
                    this.set_roles_open(Some(Open::Rename(role)), &name, window, cx);
                }),
            );
        }
        for (up, place) in [(true, row.up), (false, row.down)] {
            let held = place
                .err()
                .map(|reason| txt::fixed(reason, up))
                .or(moving.then_some(text::admin::SENDING))
                .or(naming);
            let word = if up { "up" } else { "down" };
            menu_action(
                if up { txt::MOVE_UP } else { txt::MOVE_DOWN },
                format!("role-{word}-{written}"),
                held,
                cx.listener(move |this, _, _, cx| {
                    if let Ok(to) = place {
                        this.state.update(cx, |state, cx| {
                            state.move_role(server_id, role, to, cx);
                        });
                    }
                }),
            );
        }
        if row.named {
            let held = row.deletion().err().map(txt::no_deletion).or(naming);
            menu_action(
                text::admin::DELETE,
                format!("role-delete-{written}"),
                held,
                cx.listener(move |this, _, window, cx| {
                    this.set_roles_open(Some(Open::Delete(role)), "", window, cx);
                }),
            );
        }
    }

    /// The tabs of the role that the page shows, and the content of the open tab.
    fn render_role_detail(
        &mut self,
        view: &AdminView,
        row: &RoleRow,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let role = row.role;
        let written = role.written();
        let open = self.admin.roles.tab;
        let tabs: Vec<crate::ui::Tab> = [
            (
                RoleTab::Appearance,
                Icon::Picture,
                txt::APPEARANCE,
                "role-tab-appearance",
            ),
            (
                RoleTab::Permissions,
                Icon::ShieldCheck,
                txt::PERMISSIONS,
                "role-tab-permissions",
            ),
            (
                RoleTab::Members,
                Icon::People,
                txt::MEMBERS,
                "role-tab-members",
            ),
        ]
        .into_iter()
        .filter(|(tab, ..)| *tab != RoleTab::Members || !row.is_everyone)
        .map(|(tab, icon, label, selector)| {
            crate::ui::Tab::new(selector, icon, label)
                .on(open == tab)
                .selector(selector)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_role_tab(tab, window, cx);
                }))
        })
        .collect();
        let mut column = div()
            .flex()
            .flex_col()
            .flex_none()
            .pl(u(28.0))
            // The form of the appearance ends with the place of its result.
            .when(open != RoleTab::Appearance, |column| column.pb(u(6.0)))
            .debug_selector(move || format!("role-detail-{written}"))
            .child(div().flex_none().mt(u(4.0)).child(crate::ui::TabRow::new(
                "role-tabs",
                txt::ROLE_TABS,
                tabs,
            )));
        match open {
            RoleTab::Appearance => {
                let form = self
                    .admin
                    .roles
                    .appearance
                    .take_if(|form| form.role == role);
                let content = match &form {
                    Some(form) => {
                        let sending = view.sending(AskKind::UpdateRole(role));
                        self.render_role_appearance(row, form, sending, theme, cx)
                            .into_any_element()
                    }
                    None => sentence(txt::locked(row.locked.unwrap_or(Locked::Above)), theme)
                        .mt(u(6.0))
                        .pb(u(6.0))
                        .into_any_element(),
                };
                let shown = form.is_some().then_some(role);
                let reveal = self.admin.roles.reveal.take_if(|reveal| *reveal == role);
                if form.is_some() {
                    self.admin.roles.appearance = form;
                    if reveal.is_some() {
                        let shell = cx.entity().downgrade();
                        column = column.child(
                            canvas(
                                |_, _, _| {},
                                move |detail, (), window, _| {
                                    window.on_next_frame(move |_, cx| {
                                        let _ = shell.update(cx, |this, cx| {
                                            this.reveal_role_appearance(detail, cx)
                                        });
                                    });
                                },
                            )
                            .absolute()
                            .inset_0(),
                        );
                    }
                }
                column = column.child(self.admin.roles.appearance_space.row(
                    shown,
                    &[role],
                    content,
                ));
            }
            RoleTab::Permissions => {
                let mut permissions = div().flex().flex_col().flex_none().mt(u(4.0));
                for (at, switch) in row.permissions.iter().enumerate() {
                    permissions = permissions
                        .child(self.render_role_permission(view, row, switch, at, theme, cx));
                }
                column = column.child(permissions);
            }
            RoleTab::Members => {
                column = column.child(self.render_role_members(view, row, theme, cx))
            }
        }
        column.into_any_element()
    }

    /// The tab "Members" of a role: the people who hold it, each with "Remove", and the
    /// search that adds more (ADR 0791).
    fn render_role_members(
        &mut self,
        view: &AdminView,
        row: &RoleRow,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (server_id, role) = (view.server_id, row.role);
        let written = role.written();
        let Some(members) = &row.members else {
            return sentence(text::admin::READING, theme)
                .mt(u(6.0))
                .into_any_element();
        };
        // The server states apart whether the person gives the role and takes it (ADR 0764).
        let give = row.assignment(true).err().map(txt::no_deletion);
        let take = row.assignment(false).err().map(txt::no_deletion);
        let mut column = div().flex().flex_col().flex_none().mt(u(6.0));
        if give.is_none() {
            column = column.child(
                div().flex_none().child(
                    Field::new(&self.admin.roles.member_search, txt::ADD_MEMBERS)
                        .selector("role-member-search"),
                ),
            );
            let typed = self
                .admin
                .roles
                .member_search
                .read(cx)
                .value()
                .trim()
                .to_owned();
            if !typed.is_empty() {
                let found: Vec<&(AccountId, String)> = members
                    .others
                    .iter()
                    .filter(|(_, name)| {
                        junto_client_core::model::comparable_name(name)
                            .contains(&junto_client_core::model::comparable_name(&typed))
                    })
                    .collect();
                for (account_id, name) in found.iter().take(8) {
                    let account_id = *account_id;
                    let what = AskKind::AssignRole(role, account_id);
                    column = column.child(
                        line(theme)
                            .debug_selector({
                                let selector = format!("role-candidate-{written}-{account_id}");
                                move || selector
                            })
                            .child(line_text(name.clone(), None, theme))
                            .child(row_action(
                                ("role-member-add", account_id.as_uuid().as_u128() as u64),
                                txt::ADD_MEMBER,
                                format!("role-member-add-{written}-{account_id}"),
                                view.sending(what).then_some(text::admin::SENDING),
                                cx.listener(move |this, _, _, cx| {
                                    this.state.update(cx, |state, cx| {
                                        state.assign_role(server_id, role, account_id, true, cx);
                                    });
                                }),
                            )),
                    );
                    // A refused addition is told at the person it was for, who stays among
                    // the candidates.
                    column = column.children(
                        view.refused(what)
                            .and_then(|reason| refusal(Some(reason), "role-member-refused")),
                    );
                }
                if found.is_empty() {
                    column = column.child(sentence(txt::NO_MEMBER_FOUND, theme).py(u(4.0)));
                }
            }
        } else if let Some(reason) = give {
            column = column.child(sentence(reason, theme));
        }
        if members.holders.is_empty() {
            column = column.child(sentence(txt::NO_HOLDER, theme).mt(u(4.0)));
        }
        for (account_id, name) in &members.holders {
            let account_id = *account_id;
            let what = AskKind::AssignRole(role, account_id);
            let selector = format!("role-member-{written}-{account_id}");
            let mut line = line(theme)
                .debug_selector(move || selector)
                .child(line_text(name.clone(), None, theme));
            if take.is_none() {
                line = line.child(row_action(
                    ("role-member-remove", account_id.as_uuid().as_u128() as u64),
                    text::REMOVE,
                    format!("role-member-remove-{written}-{account_id}"),
                    view.sending(what).then_some(text::admin::SENDING),
                    cx.listener(move |this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            state.assign_role(server_id, role, account_id, false, cx);
                        });
                    }),
                ));
            }
            column = column.child(line).children(
                view.refused(what)
                    .and_then(|reason| refusal(Some(reason), "role-member-refused")),
            );
        }
        column.into_any_element()
    }

    /// One role: its row, the reason why the person cannot act on it, and its
    /// permissions while they are shown.
    fn render_role(
        &mut self,
        view: &AdminView,
        page: &Arc<RolesPage>,
        row: &RoleRow,
        index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let (server_id, role) = (view.server_id, row.role);
        let written = role.written();
        let expanded = self.admin.roles.expanded == Some(role);
        // A form or a question of a role that the person cannot change any more is put
        // away for good: it does not return when the role can be changed again.
        let stale = match self.admin.roles.open {
            Some(Open::Rename(of)) if of == role => row.locked.is_some() || !row.named,
            Some(Open::Delete(of)) if of == role => {
                !row.named
                    || row
                        .deletion()
                        .is_err_and(|reason| reason != NoDeletion::Reading)
            }
            _ => false,
        };
        if stale {
            // A change of the state closes the form: the row keeps its height, as after
            // an answer.
            if let Some(open) = self.admin.roles.open.take() {
                self.admin
                    .roles
                    .space
                    .keep(open, text::admin::done::ROLE_CHANGED_ELSEWHERE);
            }
            self.admin.roles.sent = None;
        }
        let content: AnyElement = match self.admin.roles.open {
            // A role that became locked while its form or its question was open shows
            // its row again: nothing is asked about a role that the person cannot change.
            Some(Open::Rename(of)) if of == role && row.locked.is_none() && row.named => self
                .render_role_form(
                    text::admin::RENAME,
                    view.sending(AskKind::UpdateRole(role)),
                    None,
                    theme,
                    cx,
                )
                .into_any_element(),
            Some(Open::Delete(of)) if of == role && row.named => div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(u(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .typeface(theme.types.small, theme)
                        .ink(colors.ink)
                        .child(txt::delete_question(&row.name, page.level)),
                )
                .child(
                    Button::new("role-question-cancel")
                        .label(text::CANCEL)
                        .selector("role-cancel")
                        .h(u(28.0))
                        .px(u(10.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_roles_open(None, "", window, cx);
                        })),
                )
                .child(
                    Button::new("role-question-confirm")
                        .kind(ButtonKind::Primary)
                        .label(text::admin::DELETE)
                        .selector("role-confirm")
                        // While the statement of the server is read again the question
                        // stays and its confirmation waits.
                        .disabled(
                            view.sending(AskKind::DeleteRole(role)) || row.deletion().is_err(),
                        )
                        .h(u(28.0))
                        .px(u(10.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.admin.roles.sent = Some(AskKind::DeleteRole(role));
                            this.state.update(cx, |state, cx| {
                                state.delete_role(server_id, role, cx);
                            });
                        })),
                )
                .into_any_element(),
            _ => {
                // The handle is the place where a drag starts. A role that the person
                // cannot move, or whose new name is on its way, has none.
                let free = row.locked.is_none()
                    && !row.is_everyone
                    && !self.admin_form_awaited(view, AskKind::UpdateRole(role));
                let name: SharedString = row.name.clone().into();
                let handle = div()
                    .id(("role-handle", role.number()))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(u(22.0))
                    .when(free, |handle| {
                        let label = name.clone();
                        handle
                            .cursor_grab()
                            .tooltip(crate::ui::tooltip(txt::HANDLE))
                            .on_drag(RoleDrag { server_id, role }, move |_, _, _, cx| {
                                cx.new(|_| DragLabel(label.clone()))
                            })
                            .child(icon(Icon::Grip, 14.0, colors.ink_2))
                    })
                    .debug_selector({
                        let selector = format!("role-handle-{written}");
                        move || selector
                    });
                let mut content = div()
                    .flex()
                    .flex_wrap()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(u(6.))
                    .child(handle)
                    .child(
                        div()
                            .flex_1()
                            .min_w(u(120.))
                            .child(
                                div()
                                    .typeface(theme.types.control_strong, theme)
                                    .ink(row.color.map_or(colors.ink, |color| {
                                        crate::theme::role_name_ink(color, theme)
                                    }))
                                    .truncate()
                                    .child(crate::ui::paint_text(name.clone(), None)),
                            )
                            .child(
                                div()
                                    .typeface(theme.types.small, theme)
                                    .ink(colors.ink_2)
                                    .truncate()
                                    .child(crate::ui::paint_text(
                                        txt::summary(row.granted()).into(),
                                        None,
                                    )),
                            ),
                    );
                if row.is_everyone {
                    content = content.child(Chip::new(txt::EVERY_MEMBER));
                }
                match row.locked {
                    Some(crate::state::admin::view::roles::Locked::OwnHighest) => {
                        content = content.child(Chip::new(txt::YOUR_HIGHEST).icon(Icon::Lock));
                    }
                    Some(crate::state::admin::view::roles::Locked::Above) => {
                        content = content.child(Chip::new(txt::ABOVE_YOU).icon(Icon::Lock));
                    }
                    None if row.held && !row.is_everyone => {
                        content = content.child(Chip::new(txt::YOU_HOLD));
                    }
                    None => {}
                }
                if let Some(members) = &row.members {
                    content = content.child(Chip::new(txt::member_count(members.holders.len())));
                }
                self.register_role_actions(view, row, cx);
                // The button shows the role with its tabs, or hides it: a tab stop that Enter
                // and Space press. A press elsewhere on the row does the same.
                let opener = Button::new(("role-open", role.number()))
                    .kind(ButtonKind::Ghost)
                    .icon(if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    })
                    .accessible_label(if expanded {
                        txt::hide_role(&row.name)
                    } else {
                        txt::show_role(&row.name)
                    })
                    .h(u(26.0))
                    .px(u(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.show_role_permissions((!expanded).then_some(role), cx);
                    }));
                content = content.child(named(format!("role-select-{written}"), opener));
                div()
                    .id(("role-select", role.number()))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.show_role_permissions((!expanded).then_some(role), cx);
                    }))
                    .child(content)
                    .into_any_element()
            }
        };
        let refused = view
            .refused(AskKind::UpdateRole(role))
            .or(view.refused(AskKind::DeleteRole(role)))
            .or(view.refused(AskKind::MoveRole(role)));
        let accepts = page.clone();
        let hovers = page.clone();
        let mut block = div()
            .id(("role-drop", index))
            .flex()
            .flex_col()
            .flex_none()
            .can_drop(move |value, _, _| {
                value.downcast_ref::<RoleDrag>().is_some_and(|drag| {
                    drag.server_id == server_id && accepts.takes(drag.role, index)
                })
            })
            .drag_over::<RoleDrag>(move |style, drag, _, _| {
                if drag.server_id == server_id && hovers.takes(drag.role, index) {
                    style.bg(Hsla::from(colors.limestone_hover))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &RoleDrag, _, cx| {
                this.drop_role(*drag, index, cx);
            }))
            .child(self.admin.roles.space.row(
                self.admin.roles.open,
                &[Open::Rename(role), Open::Delete(role)],
                named(format!("role-row-{written}"), line(theme).child(content)).flex_1(),
            ));
        if let Some(reason) = row.locked {
            let selector = format!("role-locked-{written}");
            block = block.child(
                sentence(txt::locked(reason), theme)
                    .mt(u(3.0))
                    .mb(u(4.0))
                    .pl(u(28.0))
                    .ink(colors.ink)
                    .debug_selector(move || selector),
            );
        } else if row.is_everyone {
            block = block.child(
                sentence(txt::EVERYONE_STAYS, theme)
                    .mt(u(3.0))
                    .mb(u(4.0))
                    .pl(u(28.0)),
            );
        }
        if expanded {
            block = block.child(self.render_role_detail(view, row, theme, cx));
        }
        block
            .children(refusal(refused, "role-refused"))
            .into_any_element()
    }

    pub(crate) fn render_roles_page(
        &mut self,
        view: &AdminView,
        page: &RolesPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.settle_roles(view, window, cx);
        let rows = page.roles.loaded().cloned().unwrap_or_default();
        let list = std::iter::once(Row::part("roles-header", true))
            .chain(rows.iter().map(|row| {
                Row::item(
                    format!("role-{}", row.role.written()),
                    true,
                    row.name.clone(),
                )
                .with_menu()
            }))
            .collect();
        self.admin.list.take(Some(view), list, window, cx);
        let view = view.clone();
        let page = Arc::new(page.clone());
        self.render_admin_list(
            move |this, index, window, cx| {
                if index == 0 {
                    this.render_roles_header(&view, &page, window, cx)
                } else {
                    this.render_role(&view, &page, &rows[index - 1], index - 1, &theme(cx), cx)
                }
            },
            window,
            cx,
        )
    }

    fn render_roles_header(
        &mut self,
        view: &AdminView,
        page: &RolesPage,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let level = page.level;
        let (title, help): (&'static str, SharedString) = match &page.workspace_name {
            Some(name) => (
                text::admin::page_name(AdminPage::Roles),
                txt::workspace_help(name).into(),
            ),
            None => (
                text::admin::page_name(AdminPage::ServerRoles),
                txt::SERVER_HELP.into(),
            ),
        };
        let mut column = div()
            .flex()
            .flex_col()
            .child(page_title(title, help, &theme))
            .child(sentence(txt::ORDER_HELP, &theme));
        if let Some(standing) = &page.standing {
            column = column.child(
                div().flex_none().mt(u(8.0)).child(
                    Notice::new(txt::standing(standing, level))
                        .icon(Icon::Shield)
                        .selector("role-standing"),
                ),
            );
        }
        // A new role.
        let creating = self.admin.roles.open == Some(Open::Create);
        let create = if creating {
            line(&theme)
                .mt(u(8.0))
                .child(self.render_role_form(
                    text::admin::CREATE,
                    view.sending(AskKind::CreateRole(level)),
                    Some(txt::NEW_ROLE_HELP),
                    &theme,
                    cx,
                ))
                .into_any_element()
        } else {
            let held = page
                .create
                .err()
                .map(|reason| txt::no_creation(reason, level));
            let mut button = Button::new("role-new")
                .icon(Icon::Plus)
                .label(txt::NEW_ROLE)
                .selector("role-new")
                .h(u(30.0))
                .px(u(12.0))
                .disabled(held.is_some());
            if held.is_none() {
                button = button.on_click(cx.listener(|this, _, window, cx| {
                    this.set_roles_open(Some(Open::Create), "", window, cx);
                }));
            }
            let mut row = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(u(10.0))
                .mt(u(10.0))
                .child(button);
            if let Some(reason) = held {
                row = row.child(
                    sentence(reason, &theme)
                        .flex_1()
                        .ink(theme.colors.ink)
                        .debug_selector(|| "role-new-held".to_owned()),
                );
            }
            row.into_any_element()
        };
        let create = self
            .admin
            .roles
            .space
            .row(self.admin.roles.open, &[Open::Create], create);
        column = column.child(create).children(refusal(
            view.refused(AskKind::CreateRole(level)),
            "role-create-refused",
        ));
        let part = AdminPart::ServerRoles;
        let rows = match &page.roles {
            Listed::Loaded(rows) => rows,
            Listed::Loading => {
                return column
                    .child(self.render_reading(view.server_id, part, None, &theme, cx))
                    .into_any_element();
            }
            Listed::Failed(failure) => {
                return column
                    .child(self.render_reading(view.server_id, part, Some(*failure), &theme, cx))
                    .into_any_element();
            }
        };
        column = column.child(sentence(txt::DRAG_HELP, &theme).mt(u(12.0)).mb(u(2.0)));
        if rows.is_empty() {
            column = column.child(
                sentence(txt::NO_ROLES, &theme)
                    .py(u(10.0))
                    .debug_selector(|| "roles-none".to_owned()),
            );
        }
        column.into_any_element()
    }

    /// The roles that an account holds or can be given, one switch each, under the row
    /// of the account in a list of people. `page_held` holds every switch with its
    /// reason, as while a request of the page offers no release (ADR 0730).
    pub(crate) fn render_role_choices(
        &mut self,
        view: &AdminView,
        (account_id, account): (AccountId, &str),
        choices: &[RoleChoice],
        page_held: Option<&'static str>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let server_id = view.server_id;
        let colors = theme.colors;
        let mut column = div()
            .flex()
            .flex_col()
            .flex_none()
            .pl(u(34.0))
            .pb(u(6.0))
            .debug_selector(move || format!("account-roles-{account_id}"))
            .child(sentence(txt::ASSIGN_HELP, theme).mt(u(4.0)).mb(u(2.0)));
        if choices.is_empty() {
            column = column.child(sentence(txt::NO_ROLE_TO_GIVE, theme).py(u(6.0)));
        }
        let mut refused = None;
        for choice in choices {
            let role = choice.role;
            let give = !choice.held;
            let what = AskKind::AssignRole(role, account_id);
            refused = refused.or(view.refused(what));
            let blocked = choice.blocked.map(txt::no_assignment);
            let held: Option<&'static str> = blocked
                .or(view.sending(what).then_some(text::admin::SENDING))
                .or(page_held);
            let toggle = Toggle::new(
                ("account-role", role.number()),
                txt::role_label(&choice.name, account),
                choice.held,
                (text::ON, text::OFF),
            )
            .held(held)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state.update(cx, |state, cx| {
                    state.assign_role(server_id, role, account_id, give, cx);
                });
            }));
            let written = role.written();
            let mut row = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(u(10.0))
                .min_h(u(30.0))
                .child(named(
                    format!("account-role-{account_id}-{written}"),
                    toggle,
                ))
                .child(
                    div()
                        .flex_none()
                        .typeface(theme.types.control, theme)
                        .ink(colors.ink)
                        .child(crate::ui::role_name(
                            choice.name.clone(),
                            choice.color,
                            theme,
                        )),
                );
            if let Some(reason) = blocked {
                let selector = format!("account-role-held-{account_id}-{written}");
                row = row.child(
                    sentence(reason, theme)
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || selector),
                );
            }
            column = column.child(row);
        }
        column
            .children(refusal(refused, "account-role-refused"))
            .into_any_element()
    }
}

/// The state that the switch of a permission shows: the asked state while a change of it
/// is on its way, or the server did it and the state does not hold it yet (ADR 0791,
/// ADR 0311).
fn switched(view: &AdminView, row: &RoleRow, switch: &PermissionSwitch) -> bool {
    view.permission_asked(row.role, switch.permission)
        .unwrap_or(switch.on)
}

/// A permission that the person does not hold cannot be given; taking it needs the managing
/// permission only (ADR 0304).
fn beyond_own(switch: &PermissionSwitch, on: bool) -> Option<String> {
    (!on && switch.beyond_own).then(|| txt::beyond_own(switch.permission))
}
