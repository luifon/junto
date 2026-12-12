//! The page "Soundboard" of the administration (ADR 0524, ADR 0709): the sounds of the
//! server with their name, emoji and length, a new sound from a chosen file, and in the row
//! of a sound its new name, its emoji and the question before its removal.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, PathPromptOptions,
    SharedString, Styled, Window, div,
};
use junto_client_core::protocol::ids::SoundId;
use junto_client_core::protocol::soundboard::ServerSound;

use super::{
    Form, FormField, Mode, Question, group_label, line, named, page_title, refusal, row_action,
    sentence,
};
use crate::shell::Shell;
use crate::shell::board::{ChooseEmoji, EmojiChoice};
use crate::state::admin::sounds::{SoundChange, Sounds};
use crate::state::admin::view::{AdminView, SoundsPage};
use crate::state::admin::{AdminPage, AskKind, AskState};
use crate::state::board::Import;
use crate::text;
use crate::text::soundboard as txt;
use crate::theme::{Theme, theme, u};
use crate::ui::{Button, StyleExt};

/// A request of the page is on its way: each change is made from the list that the one
/// before changed, so the page takes no second one.
fn sending(view: &AdminView) -> bool {
    view.asks.iter().any(|ask| {
        ask.state == AskState::Sending
            && matches!(
                ask.what,
                AskKind::AddSound | AskKind::ChangeSound(_) | AskKind::RemoveSound(_)
            )
    })
}

fn admin_choice() -> ChooseEmoji {
    std::rc::Rc::new(|this: &mut Shell, choice, window, cx| {
        this.choose_admin_emoji(choice, window, cx);
    })
}

fn listed(page: &SoundsPage) -> &[ServerSound] {
    match &page.sounds {
        Sounds::Read(sounds) => sounds,
        Sounds::Reading | Sounds::Failed(_) => &[],
    }
}

impl Shell {
    /// Asks the person for one file, and imports it as a new sound of the server.
    pub(crate) fn choose_server_sound_file(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(file) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.use_server_sound_file(file, cx));
            }
        })
        .detach();
    }

    /// Imports the file at this path as a new sound of the server of the page, as the
    /// file dialog does.
    pub fn use_server_sound_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.board.admin_emoji = None;
        self.board.admin_filled = None;
        self.state
            .update(cx, |state, cx| state.import_server_sound(file, cx));
    }

    /// The form of a new name or the emoji choices of a sound open with `mode`: a change of
    /// the sound replaces the name and the emoji that the row shows now.
    pub(super) fn see_admin_sound(&mut self, mode: Option<Mode>, cx: &mut Context<Self>) {
        let seen = match mode {
            Some(Mode::RenameSound(id) | Mode::SoundEmoji(id)) => Some(id),
            _ => None,
        };
        self.state
            .update(cx, |state, _| state.see_server_sound(seen));
    }

    fn send_sound_change(
        &mut self,
        sound_id: SoundId,
        change: SoundChange,
        cx: &mut Context<Self>,
    ) {
        let sent = self.state.update(cx, |state, cx| {
            state.change_server_sound(sound_id, change, cx)
        });
        match sent {
            Ok(true) => self.admin_sent(AskKind::ChangeSound(sound_id)),
            Ok(false) => {}
            Err(reason) => self.admin.invalid = Some(reason),
        }
        cx.notify();
    }

    /// Sends the form of a new sound or of a new name.
    pub(crate) fn submit_sound_form(&mut self, view: &AdminView, cx: &mut Context<Self>) {
        if sending(view) {
            return;
        }
        let typed = self.admin.name.read(cx).value().to_string();
        match self.admin.mode {
            Some(Mode::AddSound) => {
                let emoji = self.board.admin_emoji.clone();
                let sent = self
                    .state
                    .update(cx, |state, cx| state.add_server_sound(&typed, emoji, cx));
                match sent {
                    Ok(()) => self.admin_sent(AskKind::AddSound),
                    Err(reason) => self.admin.invalid = Some(reason),
                }
                cx.notify();
            }
            Some(Mode::RenameSound(sound_id)) => {
                self.send_sound_change(sound_id, SoundChange::Name(typed), cx);
            }
            _ => {}
        }
    }

    fn choose_admin_emoji(
        &mut self,
        choice: EmojiChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (self.admin.mode, choice) {
            (Some(Mode::AddSoundEmoji), EmojiChoice::Take(sign)) => {
                self.board.admin_emoji = Some(sign.to_owned());
                self.reopen_new_sound(window, cx);
            }
            (Some(Mode::AddSoundEmoji), EmojiChoice::None) => {
                self.board.admin_emoji = None;
                self.reopen_new_sound(window, cx);
            }
            (Some(Mode::AddSoundEmoji), EmojiChoice::Cancel) => self.reopen_new_sound(window, cx),
            (Some(Mode::SoundEmoji(_)), EmojiChoice::Take(_) | EmojiChoice::None)
                if self
                    .state
                    .read(cx)
                    .admin_view()
                    .is_some_and(|view| sending(&view)) => {}
            (Some(Mode::SoundEmoji(sound_id)), EmojiChoice::Take(sign)) => {
                self.state
                    .update(cx, |state, cx| state.remember_emoji(sign, cx));
                self.send_sound_change(sound_id, SoundChange::Emoji(Some(sign.to_owned())), cx);
            }
            (Some(Mode::SoundEmoji(sound_id)), EmojiChoice::None) => {
                self.send_sound_change(sound_id, SoundChange::Emoji(None), cx);
            }
            (_, EmojiChoice::Cancel) => self.set_admin_mode(None, "", window, cx),
            _ => {}
        }
    }

    /// The form of the new sound comes back with the name that it held.
    fn reopen_new_sound(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.admin.name.read(cx).value().to_string();
        self.set_admin_mode(Some(Mode::AddSound), &typed, window, cx);
    }

    pub(crate) fn render_sounds_page(
        &mut self,
        view: &AdminView,
        page: &SoundsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let sounds = listed(page);
        // A form of a sound that the list no longer holds closes; its row keeps no space,
        // because the row is gone.
        if let Some(Mode::RenameSound(id) | Mode::SoundEmoji(id) | Mode::RemoveSound(id)) =
            self.admin.mode
            && matches!(page.sounds, Sounds::Read(_))
            && !sounds.iter().any(|sound| sound.id == id)
            && self.admin.sent.is_none()
        {
            self.admin.mode = None;
            self.admin.invalid = None;
        }
        match &page.import {
            Some(Import::Ready(file)) => {
                let identity = std::sync::Arc::as_ptr(&file.bytes).cast::<u8>() as usize;
                if self.board.admin_filled != Some(identity) {
                    self.board.admin_filled = Some(identity);
                    let suggested = file.suggested.clone();
                    self.set_admin_mode(Some(Mode::AddSound), &suggested, window, cx);
                }
            }
            _ => {
                if matches!(self.admin.mode, Some(Mode::AddSound | Mode::AddSoundEmoji))
                    && self.admin.sent.is_none()
                {
                    self.admin.mode = None;
                }
            }
        }
        let mut column = div()
            .flex()
            .flex_col()
            .debug_selector(|| "admin-soundboard".to_owned())
            .child(page_title(
                text::admin::page_name(AdminPage::Soundboard),
                txt::admin::PAGE_HELP,
                &theme,
            ));
        column = column.child(self.render_new_server_sound(view, page, &theme, cx));
        column = column.child(group_label(txt::admin::SOUNDS, &theme));
        match &page.sounds {
            Sounds::Reading => {
                column = column.child(sentence(txt::READING, &theme).py(u(6.0)));
            }
            Sounds::Failed(reason) => {
                column = column.child(
                    sentence(reason.clone(), &theme)
                        .py(u(6.0))
                        .debug_selector(|| "admin-sounds-failed".to_owned()),
                );
            }
            Sounds::Read(sounds) if sounds.is_empty() => {
                column = column.child(
                    sentence(txt::admin::EMPTY, &theme)
                        .py(u(6.0))
                        .debug_selector(|| "admin-sounds-empty".to_owned()),
                );
            }
            Sounds::Read(sounds) => {
                column = column.child(
                    sentence(txt::admin::count(sounds.len()), &theme)
                        .mb(u(4.0))
                        .debug_selector(|| "admin-sounds-count".to_owned()),
                );
                for sound in sounds.clone() {
                    column = column.child(self.render_server_sound_row(view, &sound, &theme, cx));
                }
            }
        }
        column.into_any_element()
    }

    fn render_new_server_sound(
        &mut self,
        view: &AdminView,
        page: &SoundsPage,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = sending(view);
        let reading = matches!(page.import, Some(Import::Reading));
        let full = listed(page).len() >= junto_client_core::protocol::soundboard::MOST_SOUNDS;
        let held = if busy {
            Some(text::admin::SENDING)
        } else if full {
            Some(txt::admin::FULL)
        } else {
            None
        };
        let mut column = div().flex().flex_col().flex_none();
        column = column.child(group_label(txt::NEW_SOUND, theme));
        let duration = match &page.import {
            Some(Import::Ready(file)) => Some(file.duration_ms),
            _ => None,
        };
        let content: AnyElement = match (self.admin.mode, duration) {
            (Some(Mode::AddSound), Some(duration_ms)) => {
                let emoji = self.board.admin_emoji.clone();
                let extra = vec![
                    div()
                        .flex_none()
                        .typeface(theme.types.small, theme)
                        .ink(theme.colors.ink_2)
                        .debug_selector(|| "admin-sound-new-duration".to_owned())
                        .child(txt::duration(duration_ms))
                        .into_any_element(),
                    Button::new("admin-sound-new-emoji")
                        .label(match &emoji {
                            Some(emoji) => SharedString::from(emoji.clone()),
                            None => SharedString::from(txt::CHOOSE_EMOJI),
                        })
                        .accessible_label(match &emoji {
                            Some(emoji) => format!("{} {emoji}", txt::EMOJI),
                            None => txt::CHOOSE_EMOJI.to_owned(),
                        })
                        .selector("admin-sound-new-emoji")
                        .h(u(30.0))
                        .px(u(10.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let typed = this.admin.name.read(cx).value().to_string();
                            this.set_admin_mode(Some(Mode::AddSoundEmoji), &typed, window, cx);
                        }))
                        .into_any_element(),
                ];
                self.render_form(
                    Form {
                        field: FormField::Name,
                        label: txt::NAME_FIELD,
                        field_selector: "admin-sound-name",
                        send: txt::ADD,
                        sending: view.sending(AskKind::AddSound),
                        help: Some(txt::NAME_HELP),
                        held: full.then_some(txt::admin::FULL),
                        extra,
                    },
                    theme,
                    cx,
                )
                .into_any_element()
            }
            (Some(Mode::AddSoundEmoji), Some(_)) => {
                let has_emoji = self.board.admin_emoji.is_some();
                self.render_emoji_form(has_emoji, admin_choice(), false, theme, cx)
            }
            _ => {
                let button = Button::new("admin-sound-add")
                    .icon(crate::assets::Icon::Plus)
                    .label(if reading {
                        txt::READING_FILE
                    } else {
                        txt::ADD_SOUND
                    })
                    .selector("admin-sound-add")
                    .disabled(held.is_some() || reading)
                    .h(u(30.0))
                    .px(u(12.0))
                    .on_click(cx.listener(|this, _, _, cx| this.choose_server_sound_file(cx)));
                let button = match held {
                    Some(reason) => button.tooltip(reason),
                    None => button,
                };
                div().flex().flex_none().child(button).into_any_element()
            }
        };
        column = column.child(self.mode_row(
            &[Mode::AddSound, Mode::AddSoundEmoji],
            div().flex().flex_col().child(content),
        ));
        column = column.children(refusal(
            page.import_refused
                .as_deref()
                .or(view.refused(AskKind::AddSound)),
            "admin-sound-add-refused",
        ));
        column.into_any_element()
    }

    fn render_server_sound_row(
        &mut self,
        view: &AdminView,
        sound: &ServerSound,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = sound.id;
        let key = id.to_string();
        let held = sending(view).then_some(text::admin::SENDING);
        let content: AnyElement = match self.admin.mode {
            Some(Mode::RenameSound(open)) if open == id => self
                .render_form(
                    Form {
                        field: FormField::Name,
                        label: txt::NAME_FIELD,
                        field_selector: "admin-sound-name",
                        send: text::SAVE,
                        sending: view.sending(AskKind::ChangeSound(id)),
                        help: None,
                        held: None,
                        extra: Vec::new(),
                    },
                    theme,
                    cx,
                )
                .into_any_element(),
            Some(Mode::RemoveSound(open)) if open == id => self
                .render_row_question(
                    Question {
                        sentence: txt::remove_question(&sound.name).into(),
                        confirm: text::REMOVE,
                        confirm_selector: "admin-sound-remove-confirm",
                        cancel_selector: "admin-sound-remove-cancel",
                        sending: view.sending(AskKind::RemoveSound(id)),
                    },
                    theme,
                    cx,
                    move |this, _, cx| {
                        this.admin_sent(AskKind::RemoveSound(id));
                        this.state
                            .update(cx, |state, cx| state.remove_server_sound(id, cx));
                    },
                )
                .into_any_element(),
            _ => {
                let rename_name = sound.name.clone();
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        div()
                            .flex_none()
                            .w(u(24.0))
                            .text_size(u(17.0))
                            .debug_selector({
                                let key = key.clone();
                                move || format!("admin-sound-emoji-shown:{key}")
                            })
                            .child(crate::ui::sound_sign(
                                sound.emoji.clone(),
                                format!("admin-sound-sign:{key}"),
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typeface(theme.types.control_strong, theme)
                            .ink(theme.colors.ink)
                            .truncate()
                            .child(crate::ui::paint_text(sound.name.clone().into(), None)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .typeface(theme.types.small, theme)
                            .ink(theme.colors.ink_2)
                            .child(txt::duration(sound.duration_ms)),
                    )
                    .child(row_action(
                        SharedString::from(format!("admin-sound-rename-{key}")),
                        txt::RENAME,
                        format!("admin-sound-rename:{key}"),
                        held,
                        cx.listener(move |this, _, window, cx| {
                            this.set_admin_mode(
                                Some(Mode::RenameSound(id)),
                                &rename_name,
                                window,
                                cx,
                            );
                        }),
                    ))
                    .child(row_action(
                        SharedString::from(format!("admin-sound-emoji-{key}")),
                        txt::EMOJI,
                        format!("admin-sound-emoji:{key}"),
                        held,
                        cx.listener(move |this, _, window, cx| {
                            this.set_admin_mode(Some(Mode::SoundEmoji(id)), "", window, cx);
                        }),
                    ))
                    .child(row_action(
                        SharedString::from(format!("admin-sound-remove-{key}")),
                        text::REMOVE,
                        format!("admin-sound-remove:{key}"),
                        held,
                        cx.listener(move |this, _, window, cx| {
                            this.set_admin_mode(Some(Mode::RemoveSound(id)), "", window, cx);
                        }),
                    ))
                    .into_any_element()
            }
        };
        let mut row = div().flex().flex_col().flex_none().child(named(
            format!("admin-sound-row:{key}"),
            line(theme).child(content),
        ));
        if self.admin.mode == Some(Mode::SoundEmoji(id)) {
            let has_emoji = sound.emoji.is_some();
            row = row.child(div().mt(u(6.0)).child(self.render_emoji_form(
                has_emoji,
                admin_choice(),
                sending(view),
                theme,
                cx,
            )));
        }
        let refused = view
            .refused(AskKind::ChangeSound(id))
            .or(view.refused(AskKind::RemoveSound(id)));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(self.mode_row(
                &[
                    Mode::RenameSound(id),
                    Mode::SoundEmoji(id),
                    Mode::RemoveSound(id),
                ],
                row,
            ))
            .child(
                crate::ui::notice_slot(SharedString::from(format!(
                    "admin-sound-refused-slot-{key}"
                )))
                .children(refused.map(|reason| {
                    crate::ui::Notice::error(reason.to_owned()).selector("admin-sound-refused")
                })),
            )
            .into_any_element()
    }
}
