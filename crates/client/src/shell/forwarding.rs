use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div,
};
use gpui_base::input::InputState;
use junto_client_core::Owner;
use junto_client_core::address::ServerAddress;
use junto_client_core::links::{self, AppLink};
use junto_client_core::model::PlaceId;
use junto_client_core::protocol::ids::{AccountId, MessageId, ServerId};
use junto_client_core::protocol::message::{Block, Document};
use junto_client_core::protocol::origin::Origin;

use super::{Layer, Shell, feed::DocumentSource};
use crate::{
    assets::Icon,
    state::{
        feed::Names,
        forwarding::{Destination, Preview},
    },
    text,
    theme::{theme, u},
    ui::{
        Button, ButtonKind, ChannelRow, Dialog, Field, Notice, ScrollArea, StyleExt, dialog_footer,
    },
};

pub(crate) struct ForwardDialog {
    pub server_id: ServerId,
    pub owner: Owner,
    origin: Origin,
    message: MessageId,
    find: Entity<InputState>,
    /// The comment that the forward carries (ADR 0408).
    comment: Entity<gpui_base::input::TextareaState>,
    /// The message link of the find field that was resolved last.
    resolved: Option<String>,
    selected: Option<Destination>,
    request: Option<Task<()>>,
    error: Option<String>,
    scroll: ScrollHandle,
    /// The screen tool opened the dialog without a server of the client core.
    fixture: bool,
    _find: Subscription,
}

impl ForwardDialog {
    /// The dialog belongs to the saved account that opened it, or the screen tool drew it.
    pub(super) fn is_current(&self, state: &crate::state::AppState) -> bool {
        self.fixture || state.owner(self.server_id) == Some(self.owner)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ForwardAuthor {
    pub(super) owner: Owner,
    parent: DocumentSource,
    origin: Origin,
    message: MessageId,
    pub(super) account: AccountId,
}

impl ForwardAuthor {
    fn contains(&self, document: &Document) -> bool {
        document.blocks.iter().any(|block| matches!(block,
            Block::Forward { server, message_id, verified: true } if server == &self.origin && *message_id == self.message))
    }

    pub(super) fn is_readable(&self, state: &crate::state::AppState) -> bool {
        state.owner(self.owner.entry.server_id) == Some(self.owner)
            && matches!(state.forward_preview(&self.origin, self.message), Preview::Read(source) if source.message.author_id == Some(self.account))
    }

    pub(super) fn is_present(&self, shell: &Shell, cx: &App) -> bool {
        use crate::state::{feed::FeedRow, view::PinsState};
        let state = shell.state.read(cx);
        if !self.is_readable(state) {
            return false;
        }
        let Some(view) = shell.view.as_ref().filter(|view| {
            view.selected
                .as_ref()
                .is_some_and(|server| server.id == self.owner.entry.server_id)
        }) else {
            return false;
        };
        if let DocumentSource::Composer(pane) = self.parent {
            return shell
                .composer_preview_document(pane, cx)
                .is_some_and(|document| self.contains(&document));
        }
        let message = |row: &crate::state::feed::MessageRow| {
            self.parent == DocumentSource::Message(row.message.id)
                && !row.message.deleted
                && row
                    .message
                    .document
                    .as_ref()
                    .is_some_and(|document| self.contains(document))
        };
        let held = |feed: &crate::state::feed::Feed| {
            feed.server_id == self.owner.entry.server_id
                && feed.rows.iter().any(|row| match row {
                    FeedRow::Message(row) => message(row),
                    FeedRow::Waiting(row) => {
                        self.parent == DocumentSource::Pending(row.pending.id)
                            && self.contains(&row.pending.document)
                    }
                    _ => false,
                })
        };
        let workspace = view.workspace();
        let thread = workspace.and_then(|workspace| workspace.thread.as_ref());
        view.lists().and_then(|lists| lists.feed.as_ref()).is_some_and(held)
            || thread.and_then(|thread| thread.feed.as_ref()).is_some_and(held)
            || thread.and_then(|thread| thread.root.as_ref()).is_some_and(message)
            || workspace.and_then(|workspace| workspace.pins.as_ref()).is_some_and(|pins| matches!(&pins.state, PinsState::Loaded(rows) if rows.iter().any(message)))
    }
}

fn uri(origin: &Origin, message_id: MessageId) -> Option<String> {
    Some(links::format(&AppLink::Message {
        server: ServerAddress::parse(origin.as_str()).ok()?,
        id: message_id,
    }))
}

impl Shell {
    /// Opens the forward dialog of a message of the selected server, as Forward of the
    /// message does.
    pub fn open_forward_of(
        &mut self,
        message: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(server_id) = self.state.read(cx).view().selected.map(|server| server.id) {
            self.open_forward(server_id, message, window, cx);
        }
    }

    pub(super) fn open_forward(
        &mut self,
        server_id: ServerId,
        message: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.state.read(cx).server(server_id) else {
            return;
        };
        let Some(owner) = server.owner() else {
            return;
        };
        let origin = server.entry().address.origin().clone();
        self.open_forward_dialog(owner, origin, message, false, window, cx);
    }

    /// Opens the forward dialog of a message of a server that the screen tool draws without
    /// a server of the client core.
    #[cfg(feature = "test-support")]
    pub fn open_forward_fixture(
        &mut self,
        owner: Owner,
        origin: Origin,
        message: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_forward_dialog(owner, origin, message, true, window, cx);
    }

    fn open_forward_dialog(
        &mut self,
        owner: Owner,
        origin: Origin,
        message: MessageId,
        fixture: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = owner.entry.server_id;
        let find = Field::state(text::FORWARD_FIND, window, cx);
        // A pasted message link chooses the thread or the place of that message at once.
        let subscription = Field::observe(&find, window, cx, |this: &mut Self, _, window, cx| {
            this.resolve_forward_link(window, cx);
            cx.notify();
        });
        let comment = gpui::AppContext::new(cx, |cx| {
            gpui_base::input::TextareaState::new(window, cx)
                .placeholder(text::FORWARD_COMMENT)
                .auto_grow(2, 5)
        });
        let dialog = ForwardDialog {
            server_id,
            owner,
            origin,
            message,
            find: find.clone(),
            comment,
            resolved: None,
            selected: None,
            request: None,
            error: None,
            scroll: ScrollHandle::new(),
            fixture,
            _find: subscription,
        };
        self.open_layer(Layer::Forward(Box::new(dialog)), window, cx);
        // The dialog offers the followed threads of the workspaces of the server of the
        // message (ADR 0740).
        self.state.update(cx, |state, cx| {
            state.show_forward_threads(Some(server_id), cx)
        });
        self.focus_field(&find, window, cx);
    }

    pub(super) fn render_forward_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Layer::Forward(dialog) = &self.layer else {
            return div().into_any_element();
        };
        let find = dialog.find.clone();
        let query = find.read(cx).value().to_lowercase();
        let selected_target = dialog
            .selected
            .clone()
            .filter(|target| self.state.read(cx).forward_destination_allowed(target))
            .map(|mut target| {
                target.label = self.state.read(cx).forward_destination_label(&target);
                target
            });
        let selected = selected_target
            .as_ref()
            .map(|target| (target.server_id, target.place));
        let waiting = dialog.request.is_some();
        let error = dialog.error.clone();
        let threads_failed = self.state.read(cx).forward_threads_failure()
            == Some(crate::state::followed::ListFailure::Failed);
        let scroll = dialog.scroll.clone();
        let mut targets = self.state.read(cx).forward_destinations(dialog.owner);
        if let Some(target) = selected_target
            && !targets
                .iter()
                .any(|row| row.server_id == target.server_id && row.place == target.place)
        {
            targets.push(target);
        }
        let comment = dialog.comment.clone();
        let theme = theme(cx);
        let height = (window.viewport_size().height - u(376.0).to_pixels(window.rem_size())).clamp(
            u(80.0).to_pixels(window.rem_size()),
            u(260.0).to_pixels(window.rem_size()),
        );
        let mut choices = ScrollArea::new("forward-destinations", &scroll, text::FORWARD_FIND)
            .selector("forward-destinations");
        let mut count = 0;
        for target in targets.into_iter().filter(|target| {
            target.label.to_lowercase().contains(&query)
                || selected == Some((target.server_id, target.place))
        }) {
            let selector = target.selector();
            let element_id = gpui::ElementId::Name(selector.clone().into());
            let chosen = selected == Some((target.server_id, target.place));
            let icon = match target.place {
                PlaceId::Channel(_) => Icon::Hash,
                PlaceId::Direct(_) => Icon::Person,
                PlaceId::Thread { .. } => Icon::Chat,
            };
            choices = choices.child(
                div().debug_selector(move || selector.clone()).child(
                    ChannelRow::new(element_id, icon, target.label.clone())
                        .selected(chosen)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Layer::Forward(dialog) = &mut this.layer {
                                dialog.selected = Some(target.clone());
                                dialog.error = None;
                            }
                            cx.notify();
                        })),
                ),
            );
            count += 1;
        }
        if count == 0 {
            choices = choices.child(
                div()
                    .p(u(12.0))
                    .ink(theme.colors.ink_3)
                    .child(text::FORWARD_NONE),
            );
        }
        // A workspace whose server lists more followed threads offers their next page.
        for (workspace_id, name) in self.state.read(cx).forward_threads_with_more() {
            let selector = format!("forward-more-threads:{workspace_id}");
            let element_id = gpui::ElementId::Name(selector.clone().into());
            choices = choices.child(
                div().debug_selector(move || selector.clone()).child(
                    ChannelRow::new(
                        element_id,
                        Icon::ChevronDown,
                        text::forward_more_threads(&name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            state.read_more_forward_threads(workspace_id, cx)
                        });
                    })),
                ),
            );
        }
        Dialog::new(text::FORWARD_MESSAGE, self.layer_focus())
            .selector("forward-dialog")
            .on_close(Self::handler(cx, |this, window, cx| {
                this.close_layer(window, cx)
            }))
            .child(Field::new(&find, text::FORWARD_FIND).selector("forward-find"))
            .child(
                div()
                    .h(height)
                    .my(u(8.0))
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(gpui::Hsla::from(theme.colors.rule))
                    .bg(gpui::Hsla::from(theme.colors.travertine_hi))
                    .child(choices),
            )
            .child(
                div()
                    .id("forward-comment")
                    .debug_selector(|| "forward-comment".to_owned())
                    .role(gpui::Role::TextInput)
                    .aria_label(text::FORWARD_COMMENT)
                    .min_w_0()
                    .p(u(8.0))
                    .border_1()
                    .border_color(gpui::Hsla::from(theme.colors.rule))
                    .bg(gpui::Hsla::from(theme.colors.travertine_hi))
                    .child(crate::ui::InputMenu::new(
                        &comment,
                        gpui_base::input::Textarea::new(&comment),
                    )),
            )
            // The followed threads that could not be read are told, with a read again, so
            // that a missing destination is not silent (ADR 0740).
            .children(threads_failed.then(|| {
                Notice::error(text::FORWARD_THREADS_FAILED)
                    .selector("forward-threads-failed")
                    .action(
                        Button::new("forward-threads-retry")
                            .label(text::TRY_AGAIN)
                            .selector("forward-threads-retry")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state
                                    .update(cx, |state, cx| state.retry_forward_threads(cx));
                            })),
                    )
            }))
            .child(
                crate::ui::notice_slot("forward-error-slot")
                    .centred()
                    .children(error.map(|error| Notice::error(error).selector("forward-error"))),
            )
            .child(dialog_footer([
                Button::new("forward-cancel")
                    .label(text::CANCEL)
                    .on_click(cx.listener(|this, _, window, cx| this.close_layer(window, cx)))
                    .into_any_element(),
                Button::new("forward-send")
                    .label(text::FORWARD_SEND)
                    .selector("forward-send")
                    .kind(ButtonKind::Primary)
                    .disabled(waiting || selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.send_forward(window, cx)))
                    .into_any_element(),
            ]))
            .into_any_element()
    }

    fn send_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Layer::Forward(dialog) = &self.layer else {
            return;
        };
        if dialog.request.is_some() {
            return;
        }
        let Some(target) = dialog.selected.clone() else {
            return;
        };
        let (origin, id) = (dialog.origin.clone(), dialog.message);
        let written = dialog.comment.read(cx).value().to_string();
        let comment = (!written.trim().is_empty()).then(|| crate::compose::parse(&written, &[]));
        let receive = self.state.update(cx, |state, cx| {
            state.forward_message(origin, id, target, comment, cx)
        });
        self.forward_request(
            async move {
                receive
                    .await
                    .unwrap_or_else(|_| Err(text::FORWARD_UNAVAILABLE.to_owned()))
                    .map(|()| None)
            },
            window,
            cx,
        );
    }

    /// Shows the forward dialog after a link of another server was pasted into its find
    /// field, for the screen tool.
    #[cfg(feature = "test-support")]
    pub fn forward_link_refused_fixture(
        &mut self,
        link: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Layer::Forward(dialog) = &mut self.layer else {
            return;
        };
        dialog.resolved = Some(link.to_owned());
        dialog.error = Some(text::FORWARD_OTHER_SERVER.to_owned());
        let find = dialog.find.clone();
        find.update(cx, |field, cx| field.set_value(link, window, cx));
    }

    /// Resolves a message link that the find field holds, once per link: the thread of that
    /// message becomes the chosen destination.
    fn resolve_forward_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Layer::Forward(dialog) = &mut self.layer else {
            return;
        };
        let value = dialog.find.read(cx).value().trim().to_owned();
        let Some(AppLink::Message { server, id }) = links::parse(&value) else {
            return;
        };
        if dialog.resolved.as_deref() == Some(value.as_str()) {
            return;
        }
        dialog.resolved = Some(value);
        // A link that is pasted while another is resolved replaces it.
        dialog.request = None;
        let server_id = dialog.server_id;
        let receive = self.state.update(cx, |state, cx| {
            state.resolve_forward_thread(server_id, server, id, cx)
        });
        self.forward_request(
            async move {
                receive
                    .await
                    .unwrap_or_else(|_| Err(text::FORWARD_UNAVAILABLE.to_owned()))
                    .map(Some)
            },
            window,
            cx,
        );
    }

    fn forward_request(
        &mut self,
        future: impl Future<Output = Result<Option<Destination>, String>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Layer::Forward(dialog) = &self.layer else {
            return;
        };
        let opened = dialog.find.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = future.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Layer::Forward(dialog) = &mut this.layer else {
                    return;
                };
                if dialog.find != opened {
                    return;
                }
                match result {
                    Ok(None) => this.close_layer(window, cx),
                    Ok(Some(target)) => {
                        dialog.selected = Some(target);
                        dialog.request = None;
                        dialog.error = None;
                        cx.notify();
                    }
                    Err(error) => {
                        dialog.request = None;
                        dialog.error = Some(error);
                        cx.notify();
                    }
                }
            });
        });
        if let Layer::Forward(dialog) = &mut self.layer {
            dialog.request = Some(task);
        }
        cx.notify();
    }

    pub(super) fn copied_document(
        &self,
        document: &Document,
        names: &Names,
        cx: &Context<Self>,
    ) -> String {
        document
            .blocks
            .iter()
            .map(|block| match block {
                Block::Forward {
                    server,
                    message_id,
                    verified,
                } => match self.state.read(cx).forward_preview(server, *message_id) {
                    Preview::Read(_) => format!(
                        "{}\n{}",
                        if *verified {
                            text::FORWARDED_MESSAGE
                        } else {
                            text::FORWARD_UNVERIFIED
                        },
                        uri(server, *message_id).unwrap_or_default()
                    ),
                    _ => format!(
                        "{} · {}",
                        if *verified {
                            text::FORWARDED_MESSAGE
                        } else {
                            text::FORWARD_UNVERIFIED
                        },
                        text::FORWARD_ORIGIN_UNAVAILABLE
                    ),
                },
                block => crate::state::feed::copy_text(
                    &Document {
                        blocks: vec![block.clone()],
                    },
                    names,
                ),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn render_forward(
        &mut self,
        origin: &Origin,
        id: MessageId,
        verified: bool,
        delivery: (Option<ServerId>, Option<DocumentSource>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (delivery, parent) = delivery;
        let local = delivery
            .and_then(|id| self.state.read(cx).server(id))
            .is_some_and(|server| server.entry().address.origin() == origin);
        let attributed = local && verified;
        // The caption names where the message comes from; the information mark beside it
        // states whether this server confirms the copy (ADR 0740).
        let source_name = self
            .state
            .read(cx)
            .client()
            .servers()
            .into_iter()
            .find(|server| server.entry().address.origin() == origin)
            .map(|server| server.entry().name)
            .unwrap_or_else(|| {
                ServerAddress::parse(origin.as_str())
                    .map(|address| address.host().to_owned())
                    .unwrap_or_else(|_| origin.as_str().to_owned())
            });
        let heading = text::forwarded_from(&source_name);
        let about = if attributed {
            text::FORWARD_VERIFIED_ABOUT
        } else if local {
            text::FORWARD_EDITED_ABOUT
        } else {
            text::FORWARD_REMOTE_ABOUT
        };
        let preview = self.state.read(cx).forward_preview(origin, id);
        let available = matches!(&preview, Preview::Read(_));
        let identity = match &preview {
            Preview::Read(source) if attributed => source
                .message
                .author_id
                .zip(source.message.author_name.clone())
                .map(|(account, name)| {
                    (
                        account,
                        name,
                        source.place.clone(),
                        match source.message.place {
                            junto_client_core::protocol::message::MessagePlace::Channel {
                                workspace_id,
                                ..
                            } => Some(workspace_id),
                            _ => None,
                        },
                    )
                }),
            _ => None,
        };
        let (selector, heading, body) = match preview {
            Preview::Read(source) => {
                let author = source
                    .message
                    .author_name
                    .as_deref()
                    .unwrap_or(text::UNKNOWN_PERSON);
                let heading = if attributed {
                    format!("{} · {author}", text::forwarded_from(&source.place))
                } else {
                    heading.clone()
                };
                (format!("forward-message:{id}"), heading, Vec::new())
            }
            Preview::Reading => (
                format!("forward-reading:{id}"),
                heading.clone(),
                vec![div().child(text::FORWARD_LOADING).into_any_element()],
            ),
            Preview::Unavailable => (
                format!("forward-unavailable:{id}"),
                heading.clone(),
                vec![
                    div()
                        .child(text::FORWARD_ORIGIN_UNAVAILABLE)
                        .into_any_element(),
                ],
            ),
        };
        let address = ServerAddress::parse(origin.as_str()).ok();
        let link = uri(origin, id);
        let mut shown = div().flex_1().min_w_0().truncate().text_size(u(12.5));
        let owned = delivery
            .and_then(|server| self.state.read(cx).owner(server))
            .zip(parent);
        if let Some(((account, name, place, workspace), (owner, parent))) = identity.zip(owned) {
            let faces = self.faces(owner.entry.server_id).in_workspace(workspace);
            let source = ForwardAuthor {
                owner,
                parent,
                origin: origin.clone(),
                message: id,
                account,
            };
            let target = crate::ui::OpenProfile {
                server: owner.entry.server_id,
                account,
            };
            let author_selector = match parent {
                DocumentSource::Composer(_) => format!("forward-preview-author-profile:{id}"),
                DocumentSource::Pending(_) => format!("forward-pending-author-profile:{id}"),
                DocumentSource::Message(_) => format!("forward-author-profile:{id}"),
            };
            shown = shown
                .flex()
                .items_center()
                .gap(u(3.0))
                .child(div().flex_none().child(text::forwarded_from(&place)))
                .child(" · ")
                .child(crate::ui::PresenceMark::new(faces.presence(account), 9.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .debug_selector(move || author_selector)
                        .child(
                            crate::ui::ProfileName::new(
                                ("forward-author", id.as_uuid().as_u128() as u64),
                                name.clone(),
                                target,
                            )
                            .role_color(faces.color(account))
                            .on_context_menu(super::account_menus::profile_menu(
                                owner,
                                account,
                                name,
                                super::account_menus::AccountSource::ForwardAuthor(Box::new(
                                    source.clone(),
                                )),
                            ))
                            .on_open(Self::handler(
                                cx,
                                move |this, window, cx| {
                                    if source.is_present(this, cx) {
                                        this.show_profile(target, window, cx);
                                    }
                                },
                            )),
                        ),
                );
        } else {
            shown = shown.child(heading.clone());
        }
        let caption = shown;
        let open = Button::new(("forward-origin", id.as_uuid().as_u128() as u64))
            .kind(ButtonKind::Ghost)
            .label(text::VIEW_ORIGINAL)
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(address) = &address {
                    let known = this
                        .state
                        .update(cx, |state, cx| state.open_message_link(address, id, cx));
                    if !known && let Some(link) = &link {
                        cx.open_url(link);
                    }
                }
            }));
        div()
            .debug_selector(move || selector.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(caption)
                    .child(
                        div()
                            .id(("forward-about", id.as_uuid().as_u128() as u64))
                            .debug_selector(move || format!("forward-about:{id}"))
                            .flex_none()
                            .tooltip(crate::ui::tooltip(about))
                            .child(crate::ui::icon(Icon::Info, 13.0, theme(cx).colors.ink_2)),
                    )
                    .when(available, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .debug_selector(move || format!("forward-origin:{id}"))
                                .child(open),
                        )
                    }),
            )
            .children(body)
            .into_any_element()
    }
}
