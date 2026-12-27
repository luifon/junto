//! The page of the archived channels and of the retention of a workspace, and the page of
//! the archive, the export and the deletion of one channel (ADR 0410, ADR 0411, ADR 0409).

use super::list::Row;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, prelude::FluentBuilder,
};
use junto_client_core::model::AdminPart;
use junto_client_core::protocol::ids::{ServerId, WorkspaceId};
use junto_client_core::protocol::structure::ChannelKind;

use super::{
    Form, FormField, Mode, Question, detail_or, group_label, line, line_text, named, page_title,
    refusal, row_action, sentence,
};
use crate::assets::Icon;
use crate::shell::{Pane, Shell};
use crate::state::admin::view::{
    AdminView, ArchivePage, ArchivedLine, ChannelArchivePage, ChannelSettings, Listed, Scope,
    ServerPage,
};
use crate::state::admin::{AdminPage, AskKind, ChannelPage, Made};
use crate::state::view::ArchivedState;
use crate::text;
use crate::theme::{Theme, theme, u};
use crate::ui::{Button, Notice, StyleExt, icon};

/// The smallest number of days of each setting, and the sentence that states its range.
const fn days_range(what: AskKind) -> (u32, &'static str) {
    match what {
        AskKind::ArchivePeriod => (7, text::admin::ARCHIVE_DAYS_RANGE),
        _ => (1, text::admin::RETENTION_DAYS_RANGE),
    }
}

const MOST_DAYS: u32 = 36_500;

/// The days that a person typed, when they are a number in the range of the setting.
fn typed_days(text: &str, what: AskKind) -> Result<u32, &'static str> {
    let (least, range) = days_range(what);
    match text.parse::<u32>() {
        Ok(days) if (least..=MOST_DAYS).contains(&days) => Ok(days),
        _ => Err(range),
    }
}

impl Shell {
    /// The archive state of the channel that the main area shows.
    pub(crate) fn shown_archived(&self) -> Option<ArchivedState> {
        self.view
            .as_ref()
            .and_then(|view| view.workspace())
            .and_then(|workspace| workspace.archived)
    }

    /// The statement in place of the composer of an archived channel: nobody can write
    /// in it, when the server deletes it, and the restore for a person who may do it.
    pub(crate) fn render_archived_bar(
        &mut self,
        pane: Pane,
        archived: ArchivedState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let target = self.view.as_ref().and_then(|view| {
            let server_id = view.selected.as_ref()?.id;
            let channel_id = view.workspace()?.channel.as_ref()?.id;
            Some((server_id, channel_id))
        });
        let restore = target
            .filter(|_| archived.may_restore && pane == Pane::Main)
            .map(|(server_id, channel_id)| {
                Button::new("archived-restore")
                    .label(text::admin::RESTORE)
                    .tooltip(text::admin::RESTORE_HELP)
                    .selector("archived-restore")
                    .h(u(28.0))
                    .px(u(10.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            state.restore_channel(server_id, channel_id, cx);
                        });
                    }))
            });
        div()
            .id(pane.id("archived-bar"))
            .debug_selector(move || pane.id("archived-bar").to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(u(10.0))
            .min_h(u(44.0))
            .py(u(8.0))
            .px(u(16.0))
            .border_t_1()
            .border_color(gpui::Hsla::from(colors.rule))
            .bg(gpui::Hsla::from(colors.limestone))
            .child(icon(Icon::Archive, 16.0, colors.bronze))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .typeface(theme.types.control_strong, &theme)
                            .ink(colors.ink)
                            .child(text::admin::ARCHIVED_COMPOSER),
                    )
                    .child(sentence(
                        format!(
                            "{} {}",
                            text::admin::archived_since(archived.archived_at),
                            text::admin::deletes_at(archived.deletes_at)
                        ),
                        &theme,
                    )),
            )
            .children(restore)
            .into_any_element()
    }

    /// Asks for an export of a direct or group conversation, and opens the page of the
    /// exports, which shows its state (ADR 0411).
    pub(crate) fn export_conversation(
        &mut self,
        server_id: ServerId,
        conversation_id: junto_client_core::protocol::ids::ConversationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .view
            .as_ref()
            .and_then(|view| view.selected.as_ref())
            .map(|server| server.id)
            != Some(server_id)
        {
            return;
        }
        self.open_server_admin(AdminPage::Exports, window, cx);
        self.state.update(cx, |state, cx| {
            state.export_conversation(server_id, conversation_id, cx);
        });
    }

    /// The question before the export of a conversation: what the file holds and where it
    /// will be.
    pub(crate) fn render_confirm_export(
        &mut self,
        server_id: ServerId,
        conversation_id: junto_client_core::protocol::ids::ConversationId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = crate::theme::theme(cx);
        crate::ui::Dialog::new(text::conversations::EXPORT_TITLE, self.layer_focus())
            .selector("confirm-export")
            .on_close(Self::handler(cx, |this, window, cx| {
                this.close_layer(window, cx)
            }))
            .child(
                div()
                    .typeface(theme.types.notice, &theme)
                    .ink(theme.colors.ink_2)
                    .child(text::conversations::EXPORT_ABOUT),
            )
            .child(crate::ui::dialog_footer([
                Button::new("cancel-export")
                    .label(text::CANCEL)
                    .selector("cancel-export")
                    .on_click(cx.listener(|this, _, window, cx| this.close_layer(window, cx)))
                    .into_any_element(),
                Button::new("start-export")
                    .kind(crate::ui::ButtonKind::Primary)
                    .label(text::conversations::EXPORT_START)
                    .selector("start-export")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_layer(window, cx);
                        this.export_conversation(server_id, conversation_id, window, cx);
                    }))
                    .into_any_element(),
            ]))
            .into_any_element()
    }

    fn send_days(
        &mut self,
        server_id: ServerId,
        workspace_id: Option<WorkspaceId>,
        what: AskKind,
        days: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        self.admin_sent(what);
        self.state
            .update(cx, |state, cx| match (what, workspace_id) {
                (AskKind::ArchivePeriod, Some(workspace_id)) => {
                    state.set_archive_period(server_id, workspace_id, days, cx);
                }
                (AskKind::FileRetention, Some(workspace_id)) => {
                    state.set_file_retention(server_id, workspace_id, days, cx);
                }
                (AskKind::RecordingRetention, Some(workspace_id)) => {
                    state.set_recording_retention(server_id, workspace_id, days, cx);
                }
                (AskKind::DirectRetention, _) => state.set_direct_retention(server_id, days, cx),
                _ => {}
            });
    }

    fn archive_workspace(view: &AdminView) -> Option<WorkspaceId> {
        match &view.scope {
            Scope::Server {
                page: ServerPage::Archive(page),
                ..
            } => Some(page.workspace_id),
            _ => None,
        }
    }

    /// Sends the number of days of the open row.
    pub(crate) fn submit_days(
        &mut self,
        view: &AdminView,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Mode::Days(what)) = self.admin.mode else {
            return;
        };
        match typed_days(&self.admin_value(cx), what) {
            Ok(days) => {
                let workspace_id = Self::archive_workspace(view);
                if let (AskKind::RecordingRetention, Some(workspace_id)) = (what, workspace_id) {
                    self.admin_sent(what);
                    self.state.update(cx, |state, cx| {
                        state.ask_recording_retention(view.server_id, workspace_id, days, cx);
                    });
                } else {
                    self.send_days(view.server_id, workspace_id, what, Some(days), cx);
                }
            }
            Err(range) => self.admin.invalid = Some(range),
        }
        cx.notify();
    }

    /// One setting of days: its name, its value, and the form that changes it.
    #[allow(clippy::too_many_arguments)]
    fn render_days(
        &mut self,
        view: &AdminView,
        workspace_id: Option<WorkspaceId>,
        what: AskKind,
        title: &'static str,
        help: &'static str,
        selector: &'static str,
        value: Option<u32>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let server_id = view.server_id;
        let to_delete = view.made.iter().find_map(|made| match made {
            Made::RecordingsToDelete { days, count } if what == AskKind::RecordingRetention => {
                Some((*days, *count))
            }
            _ => None,
        });
        let content: AnyElement = match (self.admin.mode, to_delete) {
            (Some(Mode::Days(open)), Some((days, count))) if open == what => self
                .render_row_question(
                    Question {
                        sentence: text::admin::recordings_to_delete(days, count).into(),
                        confirm: text::admin::DELETE_AND_SAVE,
                        confirm_selector: "retention-delete-confirm",
                        cancel_selector: "retention-delete-cancel",
                        sending: view.sending(what),
                    },
                    theme,
                    cx,
                    move |this, _, cx| {
                        this.send_days(server_id, workspace_id, what, Some(days), cx);
                    },
                )
                .into_any_element(),
            (Some(Mode::Days(open)), _) if open == what => {
                let never = Button::new("days-never")
                    .label(text::admin::NEVER)
                    .selector("days-never")
                    .disabled(view.sending(what))
                    .h(u(30.0))
                    .px(u(10.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_days(server_id, workspace_id, what, None, cx);
                    }));
                self.render_form(
                    Form {
                        field: FormField::Value,
                        label: text::admin::DAYS_FIELD,
                        field_selector: "days-field",
                        send: text::SAVE,
                        sending: view.sending(what),
                        help: Some(help),
                        held: None,
                        extra: vec![never.into_any_element()],
                    },
                    theme,
                    cx,
                )
                .into_any_element()
            }
            _ => div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(u(8.0))
                .child(line_text(
                    title,
                    Some(SharedString::from(text::admin::days(value))),
                    theme,
                ))
                .child(row_action(
                    selector,
                    text::admin::CHANGE,
                    selector.to_owned(),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.set_admin_mode(Some(Mode::Days(what)), "", window, cx);
                    }),
                ))
                .into_any_element(),
        };
        // Each number of days has an element id of its own, so the places of their
        // refusals keep their own heights (ADR 0730).
        div()
            .id(SharedString::from(format!("days-{what:?}")))
            .flex()
            .flex_col()
            .flex_none()
            .child(self.mode_row(&[Mode::Days(what)], line(theme).child(content)))
            .children(refusal(view.refused(what), "days-refused"))
            .into_any_element()
    }

    fn render_archived_row(
        &mut self,
        view: &AdminView,
        page: &ArchivePage,
        row: &ArchivedLine,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (server_id, workspace_id, channel_id) = (view.server_id, page.workspace_id, row.id);
        let number = channel_id.as_uuid().as_u128() as u64;
        let detail = format!(
            "{} {}",
            text::admin::archived_since(row.archived_at),
            text::admin::deletes_at(row.deletes_at)
        );
        let glyph = match row.kind {
            ChannelKind::Text => Icon::Hash,
            ChannelKind::Voice => Icon::Speaker,
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(named(
                format!("archived-row-{channel_id}"),
                line(theme)
                    .child(icon(glyph, 15.0, theme.colors.ink_2))
                    .child(line_text(row.name.clone(), Some(detail.into()), theme))
                    .child(row_action(
                        ("archived-open", number),
                        text::admin::OPEN,
                        format!("archived-open-{channel_id}"),
                        None,
                        cx.listener(move |this, _, window, cx| {
                            this.state.update(cx, |state, cx| {
                                state.select_channel(workspace_id, channel_id, cx);
                            });
                            this.close_layer(window, cx);
                        }),
                    ))
                    .when(page.may_manage, |line| {
                        line.child(row_action(
                            ("archived-restore", number),
                            text::admin::RESTORE,
                            format!("archived-restore-{channel_id}"),
                            view.sending(AskKind::RestoreChannel(channel_id))
                                .then_some(text::admin::SENDING),
                            cx.listener(move |this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.restore_channel(server_id, channel_id, cx);
                                });
                            }),
                        ))
                    })
                    .child(row_action(
                        ("archived-settings", number),
                        text::admin::SETTINGS,
                        format!("archived-settings-{channel_id}"),
                        None,
                        cx.listener(move |this, _, window, cx| {
                            this.open_channel_settings(
                                workspace_id,
                                channel_id,
                                ChannelPage::Archive,
                                window,
                                cx,
                            );
                        }),
                    )),
            ))
            .children(refusal(
                view.refused(AskKind::RestoreChannel(channel_id)),
                "archived-refused",
            ))
            .into_any_element()
    }

    pub(crate) fn render_archive_page(
        &mut self,
        view: &AdminView,
        page: &ArchivePage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = page.channels.loaded().cloned().unwrap_or_default();
        // "Open" and "Settings" of an archived channel take the focus whatever the
        // permission; "Restore" is the only action that needs "manage channel".
        let list = std::iter::once(Row::part(
            "archive-header",
            matches!(page.channels, Listed::Failed(_)),
        ))
        .chain(
            rows.iter()
                .map(|row| Row::item(format!("archived-{}", row.id), true, row.name.clone())),
        )
        .chain(std::iter::once(Row::part(
            "archive-footer",
            page.settings
                .as_ref()
                .is_some_and(|days| !matches!(days, Listed::Loading)),
        )))
        .collect();
        self.admin.list.take(Some(view), list, window, cx);
        let view = view.clone();
        let page = page.clone();
        self.render_admin_list(
            move |this, index, window, cx| {
                if index == 0 {
                    return this.render_archive_header(&view, &page, window, cx);
                }
                if let Some(row) = rows.get(index - 1) {
                    return this.render_archived_row(&view, &page, row, &theme(cx), cx);
                }
                this.render_archive_footer(&view, &page, cx)
            },
            window,
            cx,
        )
    }

    fn render_archive_footer(
        &mut self,
        view: &AdminView,
        page: &ArchivePage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let (server_id, workspace_id) = (view.server_id, page.workspace_id);
        let mut column = div().flex().flex_col();
        if !page.may_manage && page.channels.loaded().is_some_and(|rows| !rows.is_empty()) {
            column = column.child(sentence(text::admin::RESTORE_NEEDS, &theme).mt(u(6.0)));
        }
        if let Some(settings) = &page.settings {
            column = column.child(group_label(text::admin::RETENTION, &theme));
            let part = AdminPart::WorkspaceSettings(workspace_id);
            match settings {
                Listed::Loading => {
                    column = column.child(self.render_reading(server_id, part, None, &theme, cx));
                }
                Listed::Failed(failure) => {
                    column = column.child(self.render_reading(
                        server_id,
                        part,
                        Some(*failure),
                        &theme,
                        cx,
                    ));
                }
                Listed::Loaded(days) => {
                    for (what, title, help, selector, value) in [
                        (
                            AskKind::ArchivePeriod,
                            text::admin::ARCHIVE_PERIOD,
                            text::admin::ARCHIVE_PERIOD_HELP,
                            "days-archive-period",
                            days.archive_period,
                        ),
                        (
                            AskKind::FileRetention,
                            text::admin::FILE_RETENTION,
                            text::admin::FILE_RETENTION_HELP,
                            "days-file-retention",
                            days.file_retention,
                        ),
                        (
                            AskKind::RecordingRetention,
                            text::admin::RECORDING_RETENTION,
                            text::admin::RECORDING_RETENTION_HELP,
                            "days-recording-retention",
                            days.recording_retention,
                        ),
                    ] {
                        column = column.child(self.render_days(
                            view,
                            Some(workspace_id),
                            what,
                            title,
                            help,
                            selector,
                            value,
                            &theme,
                            cx,
                        ));
                    }
                }
            }
        }
        column.into_any_element()
    }

    /// The retention of the files of direct messages, which holds for the whole server
    /// (ADR 0406): a row of the overview of the server.
    pub(super) fn render_direct_retention(
        &mut self,
        view: &AdminView,
        direct: &Listed<Option<u32>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let server_id = view.server_id;
        let part = AdminPart::DirectRetention;
        match direct {
            Listed::Loading => self.render_reading(server_id, part, None, &theme, cx),
            Listed::Failed(failure) => {
                self.render_reading(server_id, part, Some(*failure), &theme, cx)
            }
            Listed::Loaded(value) => self.render_days(
                view,
                None,
                AskKind::DirectRetention,
                text::admin::DIRECT_RETENTION,
                text::admin::DIRECT_RETENTION_HELP,
                "days-direct-retention",
                *value,
                &theme,
                cx,
            ),
        }
    }

    fn render_archive_header(
        &mut self,
        view: &AdminView,
        page: &ArchivePage,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let (server_id, workspace_id) = (view.server_id, page.workspace_id);
        let mut column = div()
            .flex()
            .flex_col()
            .child(page_title(
                text::admin::page_name(AdminPage::Archive),
                text::admin::ARCHIVE_PAGE_HELP,
                &theme,
            ))
            .child(group_label(text::admin::ARCHIVED_CHANNELS, &theme));
        match &page.channels {
            Listed::Loading => {
                let part = AdminPart::Archived(workspace_id);
                column = column.child(self.render_reading(server_id, part, None, &theme, cx));
            }
            Listed::Failed(failure) => {
                let part = AdminPart::Archived(workspace_id);
                column =
                    column.child(self.render_reading(server_id, part, Some(*failure), &theme, cx));
            }
            Listed::Loaded(rows) if rows.is_empty() => {
                column = column.child(
                    sentence(text::admin::NO_ARCHIVED, &theme)
                        .py(u(6.0))
                        .debug_selector(|| "no-archived".to_owned()),
                );
            }
            Listed::Loaded(_) => {}
        }
        column.into_any_element()
    }

    /// Archive, export and deletion of one channel.
    pub(crate) fn render_channel_archive(
        &mut self,
        view: &AdminView,
        settings: &ChannelSettings,
        page: &ChannelArchivePage,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let (server_id, channel_id) = (view.server_id, settings.channel_id);
        // The list of an archived channel is read by itself: until it arrives nothing is
        // offered, and the reason is that read, not a missing permission.
        let manage = (!settings.permissions_read).then_some(text::admin::READING);
        // An action that the permissions of the channel do not allow is absent (ADR 0790).
        let manages = !settings.permissions_read || settings.may_manage;
        let mut column = div().flex().flex_col().child(page_title(
            text::admin::channel_page_name(ChannelPage::Archive),
            text::admin::CHANNEL_ARCHIVE_HELP,
            &theme,
        ));
        // Archive or restore.
        column = match page.archived {
            _ if !manages => column,
            Some((archived_at, deletes_at)) => column
                .child(
                    div().flex_none().mb(u(6.0)).child(
                        Notice::new(format!(
                            "{} {}",
                            text::admin::archived_since(archived_at),
                            text::admin::deletes_at(deletes_at)
                        ))
                        .selector("channel-archived-state"),
                    ),
                )
                .child(
                    line(&theme)
                        .child(line_text(
                            text::admin::RESTORE,
                            detail_or(manage, text::admin::RESTORE_HELP),
                            &theme,
                        ))
                        .child(row_action(
                            "channel-restore",
                            text::admin::RESTORE,
                            "channel-restore".to_owned(),
                            manage.or(view
                                .sending(AskKind::RestoreChannel(channel_id))
                                .then_some(text::admin::SENDING)),
                            cx.listener(move |this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.restore_channel(server_id, channel_id, cx);
                                });
                            }),
                        )),
                ),
            None => {
                let archive_line = match self.admin.mode {
                    Some(Mode::ArchiveChannel(id)) if id == channel_id => {
                        line(&theme).child(self.render_row_question(
                            Question {
                                sentence:
                                    text::admin::archive_channel_question(&settings.name).into(),
                                confirm: text::admin::ARCHIVE,
                                confirm_selector: "channel-archive-confirm",
                                cancel_selector: "channel-archive-cancel",
                                sending: view.sending(AskKind::ArchiveChannel(channel_id)),
                            },
                            &theme,
                            cx,
                            move |this, _, cx| {
                                this.admin_sent(AskKind::ArchiveChannel(channel_id));
                                this.state.update(cx, |state, cx| {
                                    state.archive_channel(server_id, channel_id, cx);
                                });
                            },
                        ))
                    }
                    _ => line(&theme)
                        .child(line_text(
                            text::admin::ARCHIVE,
                            detail_or(manage, text::admin::ARCHIVE_HELP),
                            &theme,
                        ))
                        .child(row_action(
                            "channel-archive",
                            text::admin::ARCHIVE,
                            "channel-archive".to_owned(),
                            manage,
                            cx.listener(move |this, _, window, cx| {
                                this.set_admin_mode(
                                    Some(Mode::ArchiveChannel(channel_id)),
                                    "",
                                    window,
                                    cx,
                                );
                            }),
                        )),
                };
                column.child(self.mode_row(&[Mode::ArchiveChannel(channel_id)], archive_line))
            }
        };
        column = column.children(refusal(
            view.refused(AskKind::ArchiveChannel(channel_id))
                .or(view.refused(AskKind::RestoreChannel(channel_id))),
            "channel-archive-refused",
        ));
        // The export.
        column = column.when(page.export_needs.is_none(), |column| {
            column.child(
                line(&theme)
                    .child(line_text(
                        text::admin::EXPORT,
                        Some(text::admin::EXPORT_HELP.into()),
                        &theme,
                    ))
                    .child(row_action(
                        "channel-export",
                        text::admin::EXPORT,
                        "channel-export".to_owned(),
                        view.sending(AskKind::RequestExport)
                            .then_some(text::admin::SENDING),
                        cx.listener(move |this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.export_channel(server_id, channel_id, cx);
                            });
                        }),
                    )),
            )
        });
        let mut result = crate::ui::notice_slot("channel-export-result-slot");
        if view.made.iter().any(|made| matches!(made, Made::Export(_))) {
            result = result.child(
                div().flex_none().mt(u(6.0)).child(
                    Notice::new(text::admin::EXPORT_ASKED)
                        .selector("export-asked")
                        .action(
                            Button::new("show-exports")
                                .label(text::admin::SHOW_EXPORTS)
                                .selector("show-exports")
                                .h(u(28.0))
                                .px(u(10.0))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_server_admin(AdminPage::Exports, window, cx);
                                })),
                        ),
                ),
            );
        }
        column = column.child(result);
        column = column.children(refusal(
            view.refused(AskKind::RequestExport),
            "channel-export-refused",
        ));
        // The deletion. Only the owner deletes a channel with permanent messages.
        if !manages || (page.permanent && !page.is_owner) {
            return column.into_any_element();
        }
        let delete_line = match self.admin.mode {
            Some(Mode::DeleteChannel(id)) if id == channel_id => line(&theme).child(
                self.render_row_question(
                    Question {
                        sentence: text::admin::delete_channel_question(
                            &settings.name,
                            page.permanent,
                        )
                        .into(),
                        confirm: text::admin::DELETE,
                        confirm_selector: "channel-delete-confirm",
                        cancel_selector: "channel-delete-cancel",
                        sending: view.sending(AskKind::DeleteChannel(channel_id)),
                    },
                    &theme,
                    cx,
                    move |this, _, cx| {
                        this.admin_sent(AskKind::DeleteChannel(channel_id));
                        this.state.update(cx, |state, cx| {
                            state.delete_channel(server_id, channel_id, cx);
                        });
                    },
                ),
            ),
            _ => line(&theme)
                .child(line_text(
                    text::admin::DELETE_CHANNEL,
                    detail_or(manage, text::admin::DELETE_CHANNEL_HELP),
                    &theme,
                ))
                .child(row_action(
                    "channel-delete",
                    text::admin::DELETE,
                    "channel-delete".to_owned(),
                    manage,
                    cx.listener(move |this, _, window, cx| {
                        this.set_admin_mode(Some(Mode::DeleteChannel(channel_id)), "", window, cx);
                    }),
                )),
        };
        column
            .child(self.mode_row(&[Mode::DeleteChannel(channel_id)], delete_line))
            .children(refusal(
                view.refused(AskKind::DeleteChannel(channel_id)),
                "channel-delete-refused",
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::typed_days;
    use crate::state::admin::AskKind;
    use crate::text;

    #[test]
    fn typed_days_are_a_number_in_the_range_of_the_setting() {
        assert_eq!(typed_days("7", AskKind::ArchivePeriod), Ok(7));
        assert_eq!(typed_days("36500", AskKind::ArchivePeriod), Ok(36_500));
        for refused in ["6", "36501", "", "ten", "-7", "7.5"] {
            assert_eq!(
                typed_days(refused, AskKind::ArchivePeriod),
                Err(text::admin::ARCHIVE_DAYS_RANGE),
                "{refused}"
            );
        }
        assert_eq!(typed_days("1", AskKind::FileRetention), Ok(1));
        assert_eq!(
            typed_days("0", AskKind::DirectRetention),
            Err(text::admin::RETENTION_DAYS_RANGE)
        );
    }
}
