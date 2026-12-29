//! The administration of a server and the settings of a channel (ADR 0761): one layer with
//! a list of pages at the left and the open page at the right. A page shows a form or a
//! question in the row that it belongs to, so no second layer opens above this one.

mod afk;
mod archive;
mod channels;
mod glossary;
mod list;
mod notifications;
pub mod overrides;
mod own_notifications;
mod page_scroll;
pub mod people;
mod person;
pub mod records;
pub mod roles;
pub mod server;
mod sounds;
mod workspaces;

use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, FocusHandle, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder,
};
use gpui_base::FocusTrapElement as _;
use gpui_base::input::InputState;
use junto_client_core::model::{AdminPart, LoadFailure};
use junto_client_core::protocol::ids::{CategoryId, ChannelId, ServerId, SoundId, WorkspaceId};
use junto_client_core::protocol::structure::ChannelKind;

use super::{Layer, Shell};
use crate::assets::Icon;
use crate::state::admin::view::person::{PersonPageView, PersonSettings};
use crate::state::admin::view::{
    AdminView, CategorySettings, ChannelPageView, ChannelSettings, Scope, ServerPage,
};
use crate::state::admin::{AdminOpen, AdminPage, AskKind, ChannelPage, Made, PersonPage};
use crate::text;
use crate::theme::{Theme, theme, u};
use crate::ui::{
    Button, ButtonKind, ChannelRow, Field, FieldEvent, FormSpace, Notice, ScrollArea, SelectBox,
    SideHeader, StyleExt, Tab, UnreadSign, float_shadow, icon,
};

/// The width and the height of the layer in design pixels.
const SURFACE_WIDTH: f32 = 880.0;
const SURFACE_HEIGHT: f32 = 620.0;
const NAV_WIDTH: f32 = 208.0;

/// The row of the structure pages that shows a form or a question in place of its
/// actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    CreateWorkspace,
    RenameWorkspace(WorkspaceId),
    DeleteWorkspace(WorkspaceId),
    CreateCategory,
    RenameCategory(CategoryId),
    DeleteCategory(CategoryId),
    /// A new channel in a category, or among the channels without a category.
    CreateChannel(Option<CategoryId>),
    DeleteChannel(ChannelId),
    ArchiveChannel(ChannelId),
    /// The category that a channel moves into is chosen.
    MoveChannel(ChannelId),
    /// The new name of the channel whose settings are open.
    RenameChannel,
    EditChannelTopic,
    /// A number of days is typed: the archive period or a retention.
    Days(AskKind),
    /// The question before the removal of the logo of the server.
    RemoveLogo,
    /// The question before the removal of the logo of a workspace.
    RemoveWorkspaceLogo(WorkspaceId),
    /// A new term of the glossary (ADR 0616).
    AddTerm,
    /// The new text of the term at this position of the glossary.
    ChangeTerm(u32),
    /// The question before the removal of the term at this position.
    RemoveTerm(u32),
    /// One limit of the files of messages is typed (ADR 0408).
    Limit(server::Limit),
    /// The question before a channel takes the rules of its category again (ADR 0304).
    SyncRules,
    /// The name of a new sound of the soundboard of the server (ADR 0524).
    AddSound,
    /// The emoji of the new sound is chosen in its form.
    AddSoundEmoji,
    RenameSound(SoundId),
    /// The emoji of a sound is chosen in its row (ADR 0709).
    SoundEmoji(SoundId),
    RemoveSound(SoundId),
}

impl Mode {
    /// The result of the request of the form or question (ADR 0730).
    fn done(self) -> &'static str {
        use text::admin::done;
        match self {
            Self::CreateWorkspace => done::WORKSPACE_CREATED,
            Self::RenameWorkspace(_) | Self::RenameCategory(_) | Self::RenameChannel => {
                done::NAME_SAVED
            }
            Self::EditChannelTopic => text::TOPIC_SAVED,
            Self::DeleteWorkspace(_) => done::WORKSPACE_DELETED,
            Self::CreateCategory => done::CATEGORY_CREATED,
            Self::DeleteCategory(_) => done::CATEGORY_DELETED,
            Self::CreateChannel(_) => done::CHANNEL_CREATED,
            Self::DeleteChannel(_) => done::CHANNEL_DELETED,
            Self::ArchiveChannel(_) => done::CHANNEL_ARCHIVED,
            Self::MoveChannel(_) => done::CHANNEL_MOVED,
            Self::Days(_) => done::DAYS_SAVED,
            Self::RemoveLogo | Self::RemoveWorkspaceLogo(_) => done::LOGO_REMOVED,
            Self::AddTerm => done::TERM_ADDED,
            Self::ChangeTerm(_) => done::TERM_SAVED,
            Self::RemoveTerm(_) => done::TERM_REMOVED,
            Self::Limit(_) => done::LIMIT_SAVED,
            Self::SyncRules => done::RULES_SYNCED,
            Self::AddSound | Self::AddSoundEmoji => text::soundboard::admin::SOUND_ADDED,
            Self::RenameSound(_) => text::soundboard::admin::NAME_SAVED,
            Self::SoundEmoji(_) => text::soundboard::admin::EMOJI_SAVED,
            Self::RemoveSound(_) => text::soundboard::admin::SOUND_REMOVED,
        }
    }
}

/// What the layer of the administration holds of the window itself: the text of its
/// fields, and which row shows a form or a question.
pub(crate) struct AdminUi {
    /// The name of what is created or renamed.
    pub(crate) name: Entity<InputState>,
    /// A number or a code: days, a user limit, an invite code.
    pub(crate) value: Entity<InputState>,
    pub(crate) topic: Entity<gpui_base::input::TextareaState>,
    pub(crate) mode: Option<Mode>,
    /// The second step of "Move to" on the page of the channels: the group whose places
    /// the row offers. Absent while the group is chosen.
    pub(crate) move_group: Option<Option<CategoryId>>,
    /// The kind of the channel that is created.
    pub(crate) new_kind: ChannelKind,
    /// Why the text of a field was not sent.
    pub(crate) invalid: Option<&'static str>,
    /// The request that the open form or question was sent as.
    pub(crate) sent: Option<AskKind>,
    /// The requests of forms of the open page whose answer has not arrived, also after the
    /// form was put away. The other controls of the place of such a request send nothing
    /// until its answer arrives (ADR 0761).
    pub(crate) awaited: Vec<AskKind>,
    /// The term of the glossary whose row shows the open form or question. The form
    /// closes when the list holds another term at its position.
    pub(crate) opened_term: Option<String>,
    /// The space of the rows with a form or a question (ADR 0730).
    pub(crate) space: FormSpace<Mode>,
    pub(crate) nav_scroll: ScrollHandle,
    pub(crate) page_scroll: ScrollHandle,
    /// The choices of the selector of the workspace are open in the list of pages.
    pub(crate) choosing_workspace: bool,
    pub(crate) list: list::PageList,
    pub(crate) overrides: overrides::Ui,
    pub(crate) people: people::Ui,
    pub(crate) records: records::Ui,
    pub(crate) roles: roles::Ui,
}

impl AdminUi {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> (Self, Vec<Subscription>) {
        list::init(cx);
        let name = Field::state(text::admin::NAME_FIELD, window, cx);
        let value = Field::state("", window, cx);
        let topic = gpui::AppContext::new(cx, |cx| {
            gpui_base::input::TextareaState::new(window, cx)
                .context_menu(false)
                .auto_grow(2, 6)
        });
        let mut subscriptions = vec![
            Field::observe(
                &name,
                window,
                cx,
                |this: &mut Shell, event, window, cx| match event {
                    FieldEvent::Changed => this.admin_field_changed(cx),
                    FieldEvent::Submitted => this.submit_admin_form(window, cx),
                },
            ),
            Field::observe(
                &value,
                window,
                cx,
                |this: &mut Shell, event, window, cx| match event {
                    FieldEvent::Changed => this.admin_field_changed(cx),
                    FieldEvent::Submitted => this.submit_admin_form(window, cx),
                },
            ),
        ];
        subscriptions.push(cx.subscribe_in(
            &topic,
            window,
            |this: &mut Shell, _, event: &gpui_base::input::InputEvent, _, cx| {
                if matches!(event, gpui_base::input::InputEvent::Change) {
                    this.admin_field_changed(cx);
                }
            },
        ));
        let (overrides, more) = overrides::Ui::new(window, cx);
        subscriptions.extend(more);
        let (people, more) = people::Ui::new(window, cx);
        subscriptions.extend(more);
        let (records, more) = records::Ui::new(window, cx);
        subscriptions.extend(more);
        let (roles, more) = roles::Ui::new(window, cx);
        subscriptions.extend(more);
        let ui = Self {
            name,
            value,
            topic,
            mode: None,
            move_group: None,
            new_kind: ChannelKind::Text,
            invalid: None,
            sent: None,
            awaited: Vec::new(),
            opened_term: None,
            space: FormSpace::default(),
            choosing_workspace: false,
            nav_scroll: ScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            list: list::PageList::new(cx),
            overrides,
            people,
            records,
            roles,
        };
        (ui, subscriptions)
    }
}

/// A part of the layer with a name that is built from an identifier, so that a test finds
/// the control of one row.
pub(crate) fn named(selector: String, element: impl IntoElement) -> gpui::Div {
    div()
        .flex_none()
        .debug_selector(move || selector)
        .child(element)
}

/// The heading of a page with the sentence that says what the page is for.
pub(crate) fn page_title(
    title: impl Into<SharedString>,
    help: impl Into<SharedString>,
    theme: &Theme,
) -> gpui::Div {
    let title = title.into();
    div()
        .flex_none()
        .mb(u(12.0))
        .child(
            div()
                .id("admin-page-title")
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(title.clone())
                .typeface(theme.types.heading_large, theme)
                .ink(theme.colors.ink)
                .child(title),
        )
        .child(
            div()
                .mt(u(3.0))
                .typeface(theme.types.small, theme)
                .ink(theme.colors.ink_2)
                .child(help.into()),
        )
}

/// The label of a group of rows on a page.
pub(crate) fn group_label(label: impl Into<SharedString>, theme: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .mt(u(14.0))
        .mb(u(4.0))
        .typeface(theme.types.label, theme)
        .ink(theme.colors.bronze)
        .child(label.into())
}

/// One row of a page: its content at the left, and its actions at the right.
pub(crate) fn line(theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(u(8.0))
        .min_h(u(40.0))
        .py(u(5.0))
        .border_b_1()
        .border_color(Hsla::from(theme.colors.rule_soft))
}

/// The name of a row with a second line under it. Both are cut at the width of the row.
pub(crate) fn line_text(
    name: impl Into<SharedString>,
    detail: Option<SharedString>,
    theme: &Theme,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .typeface(theme.types.control_strong, theme)
                .ink(theme.colors.ink)
                .truncate()
                .child(crate::ui::paint_text(name.into(), None)),
        )
        .when_some(detail, |column, detail| {
            column.child(
                div()
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .truncate()
                    .child(crate::ui::paint_text(detail, None)),
            )
        })
}

pub(crate) fn line_identity(
    name: impl IntoElement,
    detail: Option<SharedString>,
    theme: &Theme,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .typeface(theme.types.control_strong, theme)
                .ink(theme.colors.ink)
                .child(name),
        )
        .when_some(detail, |column, detail| {
            column.child(
                div()
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .truncate()
                    .child(crate::ui::paint_text(detail, None)),
            )
        })
}
pub(crate) fn line_person(
    faces: &crate::state::people::ServerFaces,
    account: junto_client_core::protocol::ids::AccountId,
    name: impl Into<SharedString>,
    detail: Option<SharedString>,
    theme: &Theme,
) -> gpui::Div {
    line_identity(
        crate::shell::people::person_name(faces, account, name, "admin-person-name"),
        detail,
        theme,
    )
}

/// The second line of a row with one action: why the action cannot be used now, and
/// otherwise what it does. A disabled control states its reason without a pointer.
pub(crate) fn detail_or(held: Option<&'static str>, help: &'static str) -> Option<SharedString> {
    Some(held.unwrap_or(help).into())
}

/// A sentence of a page: help under a control, or the statement of an empty list.
pub(crate) fn sentence(text: impl Into<SharedString>, theme: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .typeface(theme.types.small, theme)
        .ink(theme.colors.ink_2)
        .child(text.into())
}

/// An action of a row. `selector` names it for one row.
pub(crate) fn row_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selector: String,
    disabled: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    let button = Button::new(id)
        .label(label)
        .h(u(28.0))
        .px(u(10.0))
        .disabled(disabled.is_some())
        .on_click(on_click);
    named(
        selector,
        match disabled {
            Some(reason) => button.tooltip(reason),
            None => button,
        },
    )
}

/// An action of a row whose list shows the menu button (`Row::with_menu`): an item of the
/// menu of the row, with its reason as its second line while it does nothing now. It draws
/// nothing in the row.
pub(crate) fn menu_action(
    label: impl Into<SharedString>,
    selector: String,
    disabled: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) {
    crate::ui::RowAction::new(label, on_click)
        .disabled_because(disabled)
        .selector(selector)
        .register();
}

/// The statement of a refusal under the control that asked.
pub(crate) fn refusal(reason: Option<&str>, selector: &'static str) -> Option<AnyElement> {
    Some(
        crate::ui::notice_slot(selector)
            .children(reason.map(|reason| Notice::error(reason.to_owned()).selector(selector)))
            .into_any_element(),
    )
}

/// A question in the row that it is about: the sentence, and the two answers.
pub(crate) struct Question {
    pub sentence: SharedString,
    /// The label of the button that confirms.
    pub confirm: &'static str,
    /// The names of the two buttons for a test.
    pub confirm_selector: &'static str,
    pub cancel_selector: &'static str,
    /// The request is on its way.
    pub sending: bool,
}

/// Which field of the layer a form uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormField {
    Name,
    Value,
}

/// A form in a row.
pub(crate) struct Form {
    pub field: FormField,
    /// The label of the field.
    pub label: &'static str,
    pub field_selector: &'static str,
    /// The label of the button that sends the form.
    pub send: &'static str,
    pub sending: bool,
    /// Why the form takes no send now, such as a permission that was lost while it was
    /// open: its button is disabled, and the reason stands in the slot of the form.
    pub held: Option<&'static str>,
    pub help: Option<&'static str>,
    /// Controls between the field and the buttons.
    pub extra: Vec<AnyElement>,
}

impl Shell {
    /// Opens the administration at a page.
    pub fn open_admin(&mut self, open: AdminOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_admin_with(open, None, window, cx);
    }

    /// Opens a page of the layer, with a workspace chosen in its selector when one is given.
    fn open_admin_with(
        &mut self,
        open: AdminOpen,
        workspace_id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The page that is shown does not open again: its forms and the requests that they
        // sent stay, and an answer finds its form (ADR 0730).
        if matches!(self.layer, Layer::Admin)
            && self.state.read(cx).admin_open() == Some(open)
            && workspace_id.is_none_or(|id| self.state.read(cx).admin_workspace() == Some(id))
        {
            return;
        }
        self.reset_admin_ui(window, cx);
        self.admin.choosing_workspace = false;
        self.state.update(cx, |state, cx| match workspace_id {
            Some(workspace_id) => state.open_admin_in_workspace(open, workspace_id, cx),
            None => state.open_admin(open, cx),
        });
        if let AdminOpen::Server { page, .. } = open
            && page.account_page().is_some()
        {
            self.ready_account_page(window, cx);
        }
        match self.layer {
            Layer::Admin => {}
            Layer::None => self.open_layer(Layer::Admin, window, cx),
            // The layer takes the place of the menu that opened it; the focus returns
            // to where it was before that menu.
            _ => {
                if matches!(self.layer, Layer::Soundboard) {
                    self.state.update(cx, |state, _| state.close_soundboard());
                }
                self.layer = Layer::Admin;
                self.layer_focus().clone().focus(window, cx);
            }
        }
        cx.notify();
    }

    /// Opens Server settings of a server at the page "Notifications" of the group "Your
    /// account" (ADR 0742).
    pub(crate) fn open_own_notifications(
        &mut self,
        server_id: ServerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = AdminPage::OwnNotifications;
        self.open_admin(AdminOpen::Server { server_id, page }, window, cx);
    }

    /// Opens the administration of the selected server at its first page.
    pub(crate) fn open_server_admin(
        &mut self,
        page: AdminPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.state.read(cx).view().selected.map(|server| server.id);
        if let Some(server_id) = server_id {
            self.open_admin(AdminOpen::Server { server_id, page }, window, cx);
        }
    }

    /// Opens Server settings with a workspace chosen in its selector, at the first page of
    /// that workspace that the person may use. The workspace that the main window shows does
    /// not change (ADR 0761).
    pub(crate) fn open_workspace_settings(
        &mut self,
        server_id: ServerId,
        workspace_id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .update(cx, |state, cx| state.select_server(server_id, cx));
        self.open_admin_with(
            AdminOpen::Server {
                server_id,
                page: AdminPage::WorkspaceOverview,
            },
            Some(workspace_id),
            window,
            cx,
        );
    }

    /// Opens the settings of a channel of the selected server.
    pub(crate) fn open_channel_settings(
        &mut self,
        workspace_id: WorkspaceId,
        channel_id: ChannelId,
        page: ChannelPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.state.read(cx).view().selected.map(|server| server.id);
        if let Some(server_id) = server_id {
            let open = AdminOpen::Channel {
                server_id,
                workspace_id,
                channel_id,
                page,
            };
            self.open_admin(open, window, cx);
        }
    }

    /// Opens the settings of a channel from the channel list, at the first page that the
    /// person may use. Every entry of the channel list that opens them calls this function.
    pub(crate) fn open_settings_of_channel(
        &mut self,
        server_id: ServerId,
        workspace_id: WorkspaceId,
        channel_id: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = AdminOpen::Channel {
            server_id,
            workspace_id,
            channel_id,
            page: ChannelPage::Overview,
        };
        self.open_admin(open, window, cx);
    }

    /// The fields and the open forms of the layer belong to the page that was shown.
    pub(crate) fn reset_admin_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.admin.list = list::PageList::new(cx);
        self.admin.mode = None;
        self.admin.move_group = None;
        self.admin.invalid = None;
        self.admin.sent = None;
        self.admin.opened_term = None;
        self.admin.space.release();
        self.admin.list.state.remeasure();
        for field in [self.admin.name.clone(), self.admin.value.clone()] {
            field.update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.reset_overrides_ui(window, cx);
        self.reset_people_ui(window, cx);
        self.reset_records_ui(window, cx);
        self.reset_roles_ui(window, cx);
    }

    /// Shows a form or a question in a row, with the fields empty or holding `name`.
    pub fn set_admin_mode(
        &mut self,
        mode: Option<Mode>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.admin.mode = mode;
        self.state.update(cx, |state, cx| {
            state.dismiss_admin_made(AskKind::RecordingRetention, cx);
        });
        self.admin.move_group = None;
        self.admin.invalid = None;
        self.admin.sent = None;
        self.admin.opened_term = None;
        self.admin.space.release();
        self.admin.list.state.remeasure();
        let topic = if mode == Some(Mode::EditChannelTopic) {
            name.to_owned()
        } else {
            String::new()
        };
        self.admin
            .topic
            .update(cx, |field, cx| field.set_value(topic, window, cx));
        let name = if mode == Some(Mode::EditChannelTopic) {
            String::new()
        } else {
            name.to_owned()
        };
        self.admin
            .name
            .update(cx, |field, cx| field.set_value(name, window, cx));
        self.admin
            .value
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.state
            .update(cx, |state, cx| state.dismiss_admin_ask(cx));
        self.see_admin_sound(mode, cx);
        match mode {
            Some(
                Mode::CreateWorkspace
                | Mode::RenameWorkspace(_)
                | Mode::CreateCategory
                | Mode::RenameCategory(_)
                | Mode::CreateChannel(_)
                | Mode::RenameChannel
                | Mode::AddTerm
                | Mode::ChangeTerm(_)
                | Mode::AddSound
                | Mode::RenameSound(_),
            ) => self.focus_field(&self.admin.name.clone(), window, cx),
            Some(Mode::SoundEmoji(_) | Mode::AddSoundEmoji) => {
                self.reset_emoji_choices(window, cx);
            }
            Some(Mode::EditChannelTopic) => self
                .admin
                .topic
                .update(cx, |field, cx| field.focus(window, cx)),
            Some(Mode::Days(_) | Mode::Limit(_)) => {
                self.focus_field(&self.admin.value.clone(), window, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn admin_field_changed(&mut self, cx: &mut Context<Self>) {
        self.admin.invalid = None;
        cx.notify();
    }

    /// The text of the name field, without the spaces around it.
    pub fn admin_name(&self, cx: &App) -> String {
        self.admin.name.read(cx).value().trim().to_owned()
    }

    /// Why the form refused its text before a request, as it states it.
    pub fn admin_invalid(&self) -> Option<&'static str> {
        self.admin.invalid
    }

    pub(crate) fn admin_value(&self, cx: &App) -> String {
        self.admin.value.read(cx).value().trim().to_owned()
    }

    /// Puts text into the name field of the layer, as typing does.
    pub fn type_admin_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        self.admin
            .name
            .update(cx, |field, cx| field.set_value(name, window, cx));
    }

    /// Puts text into the field of the layer for a number or a code, as typing does.
    pub fn type_admin_value(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = value.to_owned();
        self.admin
            .value
            .update(cx, |field, cx| field.set_value(value, window, cx));
    }

    /// Enter in a field of the layer sends the form of the open row.
    pub fn submit_admin_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A form whose request is on its way is not sent a second time.
        if self.admin.sent.is_some() {
            return;
        }
        let Some(view) = self.state.read(cx).admin_view() else {
            return;
        };
        match self.admin.mode {
            Some(Mode::CreateWorkspace | Mode::RenameWorkspace(_)) => {
                self.submit_workspace_form(&view, window, cx)
            }
            Some(
                Mode::CreateCategory
                | Mode::RenameCategory(_)
                | Mode::CreateChannel(_)
                | Mode::RenameChannel
                | Mode::EditChannelTopic,
            ) => self.submit_channel_form(&view, window, cx),
            Some(Mode::Days(_)) => self.submit_days(&view, window, cx),
            Some(Mode::AddTerm | Mode::ChangeTerm(_)) => {
                self.submit_glossary_form(&view, window, cx);
            }
            Some(Mode::Limit(_)) => self.submit_limit(&view, cx),
            Some(Mode::AddSound | Mode::RenameSound(_)) => self.submit_sound_form(&view, cx),
            _ => {}
        }
    }

    /// States that the form or the question of the open row was sent as the request
    /// `what`. The row shows its actions again when the server did it; a refusal keeps the
    /// form, with the reason.
    pub(crate) fn admin_sent(&mut self, what: AskKind) {
        self.admin.sent = Some(what);
        self.await_admin_form(what);
    }

    /// Holds the request of a form until its answer arrives: a Cancel, Escape or another
    /// form does not end it.
    pub(crate) fn await_admin_form(&mut self, what: AskKind) {
        if !self.admin.awaited.contains(&what) {
            self.admin.awaited.push(what);
        }
    }

    /// Whether the request of a form of the open page waits for its answer: the other
    /// controls of its place are then disabled (ADR 0761).
    #[cfg(feature = "test-support")]
    pub fn admin_form_waits(&self, what: AskKind) -> bool {
        self.admin.awaited.contains(&what)
    }

    /// Whether the request of a form at this place is on its way.
    pub(crate) fn admin_form_awaited(&self, view: &AdminView, what: AskKind) -> bool {
        self.admin.awaited.contains(&what) && view.sending(what)
    }

    fn settle_admin_form(&mut self, view: &AdminView, window: &mut Window, cx: &mut Context<Self>) {
        let Some(what) = self.admin.sent else {
            return;
        };
        match view.asked(what) {
            Some(crate::state::admin::AskState::Sending) => {}
            // A refused move stays drawn with its refusal in its row until the person acts
            // (ADR 0761): the form of "Move to" closes, and its row keeps the height that it
            // had with the form.
            Some(crate::state::admin::AskState::Refused(_))
                if matches!(what, AskKind::MoveChannels(_))
                    && matches!(self.admin.mode, Some(Mode::MoveChannel(_))) =>
            {
                self.admin.sent = None;
                if let Some(mode) = self.admin.mode.take() {
                    self.admin
                        .space
                        .keep(mode, text::admin::done::CHANNEL_NOT_MOVED);
                }
                self.admin.move_group = None;
            }
            Some(crate::state::admin::AskState::Refused(_)) => self.admin.sent = None,
            // The answer is a question, which takes the place of the form (ADR 0617).
            None if view
                .made
                .iter()
                .any(|made| matches!(made, Made::RecordingsToDelete { .. }))
                && what == AskKind::RecordingRetention =>
            {
                self.admin.sent = None;
            }
            None => {
                self.admin.sent = None;
                // The answer arrives while the person can be pointing at a control under
                // the row: the row keeps the height of its form.
                if let Some(mode) = self.admin.mode.take() {
                    self.admin.space.keep(mode, mode.done());
                }
                self.admin.opened_term = None;
                self.admin.invalid = None;
                for field in [self.admin.name.clone(), self.admin.value.clone()] {
                    field.update(cx, |field, cx| field.set_value("", window, cx));
                }
            }
        }
    }

    pub(crate) fn reload_admin_part(
        &mut self,
        server_id: ServerId,
        part: AdminPart,
        cx: &mut Context<Self>,
    ) {
        self.state
            .update(cx, |state, _| state.reload_admin(server_id, part));
    }

    /// A collection that is on its way or was not read, in place of its rows.
    pub(crate) fn render_reading(
        &mut self,
        server_id: ServerId,
        part: AdminPart,
        failure: Option<LoadFailure>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match failure {
            None => sentence(text::admin::READING, theme)
                .py(u(10.0))
                .debug_selector(|| "admin-reading".to_owned())
                .into_any_element(),
            Some(failure) => div()
                .flex_none()
                .py(u(8.0))
                .child(
                    Notice::error(text::admin::load_failure(failure))
                        .selector("admin-read-failed")
                        .action(
                            Button::new("admin-read-again")
                                .label(text::TRY_AGAIN)
                                .selector("admin-read-again")
                                .h(u(28.0))
                                .px(u(10.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reload_admin_part(server_id, part, cx);
                                })),
                        ),
                )
                .into_any_element(),
        }
    }

    /// A question in a row, with its two answers.
    pub(crate) fn render_row_question(
        &mut self,
        question: Question,
        theme: &Theme,
        cx: &mut Context<Self>,
        confirmed: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Div {
        self.render_row_question_with(
            question,
            theme,
            cx,
            (confirmed, |this, window, cx| {
                this.set_admin_mode(None, "", window, cx);
            }),
        )
    }

    /// A question in a row whose Cancel puts away more than the form of the page.
    pub(crate) fn render_row_question_with(
        &mut self,
        question: Question,
        theme: &Theme,
        cx: &mut Context<Self>,
        (confirmed, cancelled): (
            impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
            impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        ),
    ) -> gpui::Div {
        div()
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
                    .ink(theme.colors.ink)
                    .child(question.sentence),
            )
            .child(
                Button::new("admin-cancel")
                    .label(text::CANCEL)
                    .selector(question.cancel_selector)
                    .h(u(28.0))
                    .px(u(10.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cancelled(this, window, cx);
                    })),
            )
            .child(
                Button::new("admin-confirm")
                    .kind(ButtonKind::Primary)
                    .label(question.confirm)
                    .selector(question.confirm_selector)
                    .disabled(question.sending)
                    .h(u(28.0))
                    .px(u(10.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        confirmed(this, window, cx);
                    })),
            )
    }

    /// The server did the request of the form or question that the administration shows,
    /// while the pointer is on it: the row keeps its height and states the result (ADR
    /// 0730). The screen tool uses it.
    #[cfg(feature = "test-support")]
    pub fn answer_open_admin_form(&mut self, cx: &mut Context<Self>) {
        let view = self.state.read(cx).admin_view();
        if let Some(mode) = self.admin.mode.take() {
            self.admin.space.keep(mode, mode.done());
        }
        if let Some(open) = self.admin.people.open.take() {
            let done = view
                .as_ref()
                .map(|view| open.done(view))
                .unwrap_or_default();
            self.admin.people.space.keep(open, done);
        }
        if let Some(open) = self.admin.roles.open.take() {
            self.admin.roles.space.keep(open, open.done());
        }
        self.answer_role_appearance();
        if let Some(export_id) = self.admin.records.removing.take() {
            self.admin.records.space.keep(
                records::Open::RemoveExport(export_id),
                text::admin::done::EXPORT_REMOVED,
            );
        }
        cx.notify();
    }

    /// A row that shows the form or the question of one of `modes` while it is open.
    pub(crate) fn mode_row(&self, modes: &[Mode], row: impl IntoElement) -> gpui::Div {
        self.admin.space.row(self.admin.mode, modes, row)
    }

    /// A form in a row: one field and the two buttons that send it or put it away.
    /// Enter in the field sends the form.
    pub(crate) fn render_form(
        &mut self,
        form: Form,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let field = match form.field {
            FormField::Name => self.admin.name.clone(),
            FormField::Value => self.admin.value.clone(),
        };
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
                            .child(Field::new(&field, form.label).selector(form.field_selector)),
                    )
                    .children(form.extra)
                    .child(
                        Button::new("admin-form-cancel")
                            .label(text::CANCEL)
                            .selector("admin-form-cancel")
                            .h(u(30.0))
                            .px(u(10.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_admin_mode(None, "", window, cx);
                            })),
                    )
                    .child(
                        Button::new("admin-form-send")
                            .kind(ButtonKind::Primary)
                            .label(form.send)
                            .selector("admin-form-send")
                            .disabled(form.sending || form.held.is_some())
                            .h(u(30.0))
                            .px(u(12.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_admin_form(window, cx);
                            })),
                    ),
            )
            .child(
                crate::ui::notice_slot("admin-form-invalid-slot").children(
                    self.admin
                        .invalid
                        .map(|invalid| Notice::error(invalid).selector("admin-form-invalid"))
                        .or_else(|| {
                            form.held
                                .map(|held| Notice::new(held).selector("admin-form-held"))
                        }),
                ),
            )
            // A refusal that is the help itself is shown once, as the refusal.
            .when_some(
                form.help.filter(|help| self.admin.invalid != Some(*help)),
                |column, help| column.child(sentence(help, theme).mt(u(5.0))),
            )
    }

    pub(crate) fn render_admin(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(view) = self.state.read(cx).admin_view() else {
            return div().into_any_element();
        };
        self.settle_admin_form(&view, window, cx);
        self.admin.awaited.retain(|what| view.sending(*what));
        self.admin.list.drawn = false;
        let theme = theme(cx);
        let colors = theme.colors;
        let focus: FocusHandle = self.layer_focus().clone();
        let by_button = Self::handler(cx, |this, window, cx| this.close_layer(window, cx));
        let by_key = Self::handler(cx, |this, window, cx| this.close_layer(window, cx));
        let by_cover = Self::handler(cx, |this, window, cx| this.close_layer(window, cx));
        let nav = self.render_admin_nav(&view, &theme, cx);
        let (title, note) = (text::admin::TITLE, view.server_name.clone());
        let (trail, page) = match &view.scope {
            Scope::Server { page, .. } => (None, self.render_server_page(&view, page, window, cx)),
            Scope::Channel(settings) => (
                Some(self.render_channel_trail(&view, settings, &theme, cx)),
                self.render_channel_page(&view, settings, window, cx),
            ),
            Scope::Category(settings) => (
                Some(self.render_category_trail(&view, settings, &theme, cx)),
                if self.admin.mode == Some(Mode::CreateChannel(Some(settings.category_id))) {
                    self.render_channel_creation_form(&view, Some(settings.category_id), &theme, cx)
                } else {
                    self.render_category_permissions_page(
                        &view,
                        settings,
                        &settings.page,
                        window,
                        cx,
                    )
                },
            ),
            Scope::Person(settings) => (
                Some(self.render_person_trail(&view, settings, &theme, cx)),
                self.render_person_page(&view, settings, window, cx),
            ),
        };
        let virtual_page = self.admin.list.drawn;
        let page = if virtual_page {
            page
        } else {
            ScrollArea::new("admin-page", &self.admin.page_scroll, title)
                .selector("admin-page")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .pt(u(14.0))
                        .px(u(18.0))
                        .pb(u(18.0))
                        .child(page),
                )
                .into_any_element()
        };
        let header = SideHeader::new(title).icon(Icon::Gear).note(note).trailing(
            Button::new("admin-close")
                .kind(ButtonKind::Ghost)
                .icon(Icon::X)
                .tooltip(text::CLOSE)
                .selector("admin-close")
                .on_click(move |_, window, cx| by_button(window, cx)),
        );
        let panel = div()
            .id("admin")
            .role(Role::Dialog)
            .aria_label(title)
            .debug_selector(|| "admin".to_owned())
            .w(u(SURFACE_WIDTH))
            .h(u(SURFACE_HEIGHT))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(u(theme.metrics.radius_dialog))
            .border_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.travertine))
            .shadow(float_shadow(colors.shadow_deep, 14.0, 40.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    by_key(window, cx);
                    cx.stop_propagation();
                }
            })
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(u(NAV_WIDTH))
                            .h_full()
                            .bg(Hsla::from(colors.limestone))
                            .border_r_1()
                            .border_color(Hsla::from(colors.rule))
                            .child(
                                ScrollArea::new(
                                    "admin-nav",
                                    &self.admin.nav_scroll,
                                    text::admin::PAGES,
                                )
                                .selector("admin-nav")
                                .child(nav),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .children(trail)
                            .child(div().flex().flex_col().flex_1().min_h_0().child(page)),
                    ),
            )
            .focus_trap("admin-trap", &focus);
        div()
            .id("admin-cover")
            .absolute()
            .inset_0()
            .occlude()
            .child(crate::ui::cover())
            .flex()
            .items_center()
            .justify_center()
            .p(u(16.0))
            .pt(u(crate::shell::title_bar::cover_top(window, cx)))
            .bg(Hsla::from(colors.scrim))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| by_cover(window, cx))
            .child(panel)
            .children(crate::shell::title_bar::layer_band(window, cx))
            .into_any_element()
    }

    /// The list of pages in their groups (ADR 0761). The workspace group starts with the
    /// selector of its workspace, whose choices open in the list under it.
    fn render_admin_nav(
        &mut self,
        view: &AdminView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().flex().flex_col().pt(u(6.0)).pb(u(10.0));
        for group in &view.nav {
            column = column.child(
                div()
                    .flex_none()
                    .pt(u(10.0))
                    .px(u(14.0))
                    .pb(u(4.0))
                    .typeface(theme.types.label, theme)
                    .ink(theme.colors.bronze)
                    .truncate()
                    .child(text::admin::nav_title(&group.title)),
            );
            match &group.title {
                crate::state::admin::view::NavTitle::Workspace(name) => {
                    column = column.child(self.render_workspace_selector(view, name, theme, cx));
                }
                crate::state::admin::view::NavTitle::WorkspaceGone => {
                    column = column.child(self.render_workspace_selector(
                        view,
                        text::admin::NO_WORKSPACE_CHOSEN,
                        theme,
                        cx,
                    ));
                }
                _ => {}
            }
            for page in group.pages.iter().copied() {
                let name = text::admin::nav_page_name(page, view.administrator);
                let waiting = group.waiting(page);
                let sign = (waiting > 0).then(|| UnreadSign {
                    mentions: Some(text::unread_count(waiting as u64).into()),
                    label: text::admin::waiting(page, waiting).into(),
                });
                column = column.child(
                    // Two pages can have one name ("Access tokens" of the server and of the
                    // account): the row takes the selector of the page as its id.
                    ChannelRow::new(
                        text::admin::page_selector(page),
                        text::admin::page_icon(page),
                        name,
                    )
                    .selected(page == view.nav_selected)
                    .selector(text::admin::page_selector(page))
                    .unread(sign)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_server_admin(page, window, cx);
                    })),
                );
            }
        }
        column.into_any_element()
    }

    /// The selector of the workspace of the layer: a box with the chosen workspace, and while
    /// it is open, one row for each workspace that the person may choose. A choice changes the
    /// pages of the group in place and leaves the workspace of the main window as it is.
    fn render_workspace_selector(
        &mut self,
        view: &AdminView,
        name: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.admin.choosing_workspace;
        let mut column = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(u(10.0))
            .pb(u(4.0))
            .child(
                SelectBox::new(
                    "admin-workspace",
                    text::admin::WORKSPACE_CHOICE,
                    name.to_owned(),
                )
                .selector("admin-workspace")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.admin.choosing_workspace = !this.admin.choosing_workspace;
                    cx.notify();
                })),
            );
        if open {
            let mut choices = div()
                .flex()
                .flex_col()
                .flex_none()
                .mt(u(4.0))
                .py(u(4.0))
                .rounded(u(theme.metrics.radius))
                .border_1()
                .border_color(Hsla::from(theme.colors.rule))
                .bg(Hsla::from(theme.colors.travertine))
                .debug_selector(|| "admin-workspace-choices".to_owned());
            for choice in &view.workspaces {
                let workspace_id = choice.id;
                choices = choices.child(named(
                    format!("admin-workspace-{workspace_id}"),
                    ChannelRow::new(choice.name.clone(), Icon::Layers, choice.name.clone())
                        .selected(Some(workspace_id) == view.workspace)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_admin_workspace(workspace_id, window, cx);
                        })),
                ));
            }
            column = column.child(choices);
        }
        column.into_any_element()
    }

    /// Chooses the workspace of the workspace group of the layer, as its selector does.
    pub fn choose_admin_workspace(
        &mut self,
        workspace_id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.admin.choosing_workspace = false;
        self.reset_admin_ui(window, cx);
        self.state.update(cx, |state, cx| {
            state.choose_admin_workspace(workspace_id, cx);
        });
        cx.notify();
    }

    /// The line above the settings of a channel, a category or a person: the place of the
    /// settings in the layer, whose page name returns to that page, and under it the tabs of
    /// the settings.
    fn render_settings_trail(
        &mut self,
        back: AdminPage,
        back_selector: &'static str,
        name: AnyElement,
        tabs: Vec<AnyElement>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page_name = text::admin::page_name(back);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .debug_selector(|| "admin-trail".to_owned())
            .gap(u(8.0))
            .pt(u(12.0))
            .px(u(18.0))
            .pb(u(8.0))
            .border_b_1()
            .border_color(Hsla::from(theme.colors.rule_soft))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(6.0))
                    .min_w_0()
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .child(
                        Button::new(back_selector)
                            .kind(ButtonKind::Ghost)
                            .icon(Icon::ChevronLeft)
                            .label(page_name)
                            .accessible_label(text::admin::overrides::back_to(page_name))
                            .selector(back_selector)
                            .h(u(26.0))
                            .px(u(6.0))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_server_admin(back, window, cx);
                            })),
                    )
                    .child(icon(Icon::ChevronRight, 12.0, theme.colors.ink_3))
                    .child(div().min_w_0().truncate().ink(theme.colors.ink).child(name)),
            )
            .when(!tabs.is_empty(), |trail| {
                trail.child(div().flex().flex_wrap().gap(u(6.0)).children(tabs))
            })
            .into_any_element()
    }

    fn render_channel_trail(
        &mut self,
        _view: &AdminView,
        settings: &ChannelSettings,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (workspace_id, channel_id) = (settings.workspace_id, settings.channel_id);
        let tabs = settings
            .pages
            .iter()
            .copied()
            .map(|page| {
                Tab::new(
                    text::admin::channel_page_selector(page),
                    text::admin::channel_page_icon(page),
                    text::admin::channel_page_name(page),
                )
                .on(page == settings.selected)
                .selector(text::admin::channel_page_selector(page))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_channel_settings(workspace_id, channel_id, page, window, cx);
                }))
                .into_any_element()
            })
            .collect();
        let name = text::admin::channel_name(settings.kind, &settings.name);
        self.render_settings_trail(
            settings.listed_on(),
            "channel-nav-back",
            div().child(name).into_any_element(),
            tabs,
            theme,
            cx,
        )
    }

    fn render_category_trail(
        &mut self,
        _view: &AdminView,
        settings: &CategorySettings,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_settings_trail(
            AdminPage::Channels,
            "category-nav-back",
            div().child(settings.name.clone()).into_any_element(),
            Vec::new(),
            theme,
            cx,
        )
    }

    fn render_person_trail(
        &mut self,
        view: &AdminView,
        settings: &PersonSettings,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let server = view.server_id;
        let account_id = settings.account_id;
        let tabs = settings
            .pages
            .iter()
            .copied()
            .map(|page| {
                let selector = text::admin::overrides::person_page_selector(page);
                Tab::new(
                    selector,
                    text::admin::overrides::person_page_icon(page),
                    text::admin::overrides::person_page_name(page),
                )
                .on(page == settings.selected)
                .selector(selector)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_person_settings(account_id, page, window, cx);
                }))
                .into_any_element()
            })
            .collect();
        // The presence of the person stands before the name, as in the rows of people.
        let name = div()
            .flex()
            .items_center()
            .gap(u(6.0))
            .min_w_0()
            .child(crate::ui::PresenceMark::new(
                self.state.read(cx).presence(server, account_id),
                12.,
            ))
            .child(crate::shell::people::person_name(
                &self.faces(server),
                account_id,
                settings.name.clone(),
                "person-settings-name",
            ))
            .into_any_element();
        self.render_settings_trail(
            settings.listed_on(),
            "person-nav-back",
            name,
            tabs,
            theme,
            cx,
        )
    }

    /// Opens the settings of a person of the selected server.
    pub(crate) fn open_person_settings(
        &mut self,
        account_id: junto_client_core::protocol::ids::AccountId,
        page: PersonPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.state.read(cx).view().selected.map(|server| server.id);
        if let Some(server_id) = server_id {
            let open = AdminOpen::Person {
                server_id,
                account_id,
                page,
            };
            self.open_admin(open, window, cx);
        }
    }

    /// Opens the settings of a category of the selected server.
    pub(crate) fn open_category_settings(
        &mut self,
        workspace_id: WorkspaceId,
        category_id: CategoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.state.read(cx).view().selected.map(|server| server.id);
        if let Some(server_id) = server_id {
            let open = AdminOpen::Category {
                server_id,
                workspace_id,
                category_id,
            };
            self.open_admin(open, window, cx);
        }
    }

    fn render_person_page(
        &mut self,
        view: &AdminView,
        settings: &PersonSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &settings.page {
            PersonPageView::Access(page) => {
                self.render_access_page(view, settings, page, window, cx)
            }
            PersonPageView::Server(page) => {
                self.render_server_permissions_page(view, settings, page, window, cx)
            }
        }
    }

    fn render_server_page(
        &mut self,
        view: &AdminView,
        page: &ServerPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match page {
            ServerPage::Workspaces(page) => self.render_workspaces_page(view, page, window, cx),
            ServerPage::Server(page) => self.render_server_settings_page(view, page, window, cx),
            ServerPage::Channels(page) => self.render_channels_page(view, page, window, cx),
            ServerPage::Archive(page) => self.render_archive_page(view, page, window, cx),
            ServerPage::Members(page) => self.render_members_page(view, page, window, cx),
            ServerPage::WorkspaceOverview(page) => {
                self.render_workspace_overview(view, page, window, cx)
            }
            ServerPage::OwnNotifications(page) => {
                self.render_own_notifications_page(view, page, window, cx)
            }
            ServerPage::People(page) => self.render_people_page(view, page, window, cx),
            ServerPage::Invites(page) => self.render_invites_page(view, page, window, cx),
            ServerPage::JoinRequests(page) => self.render_requests_page(view, page, window, cx),
            ServerPage::Tokens(page) => self.render_tokens_page(view, page, window, cx),
            ServerPage::Exports(page) => self.render_exports_page(view, page, window, cx),
            ServerPage::AuditLog(page) => self.render_audit_page(view, page, window, cx),
            ServerPage::Glossary(page) => self.render_glossary_page(view, page, window, cx),
            ServerPage::Roles(page) => self.render_roles_page(view, page, window, cx),
            ServerPage::Soundboard(page) => self.render_sounds_page(view, page, window, cx),
            ServerPage::Account => self.render_account_page(window, cx),
            // The page states that the access ended, without a control (ADR 0761).
            ServerPage::AccessEnded => div()
                .flex()
                .flex_col()
                .debug_selector(|| "admin-access-ended".to_owned())
                .child(page_title(
                    text::admin::ACCESS_ENDED_TITLE,
                    text::admin::ACCESS_ENDED,
                    &theme(cx),
                ))
                .into_any_element(),
        }
    }

    fn render_channel_page(
        &mut self,
        view: &AdminView,
        settings: &ChannelSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &settings.page {
            ChannelPageView::Overview(page) => {
                self.render_channel_overview(view, settings, page, window, cx)
            }
            ChannelPageView::Permissions(page) => {
                self.render_permissions_page(view, settings, page, window, cx)
            }
            ChannelPageView::Archive(page) => {
                self.render_channel_archive(view, settings, page, window, cx)
            }
        }
    }
}

impl Shell {
    /// Opens or closes the choices of the workspace selector of Server settings.
    pub fn show_workspace_choices(&mut self, open: bool, cx: &mut Context<Self>) {
        self.admin.choosing_workspace = open;
        cx.notify();
    }
}
