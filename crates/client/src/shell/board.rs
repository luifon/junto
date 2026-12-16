//! The section "Soundboard" of the settings (ADR 0709): the sounds of the person with Listen,
//! the forms of a new sound, of a name and of an emoji in the row that they belong to, and
//! the question before a removal. It needs no server and no call.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, PathPromptOptions, SharedString, Styled, Subscription, Window,
    div,
};
use gpui_base::input::InputState;
use gpui_base::slider::{SliderEvent, SliderState};
use junto_client_core::protocol::ids::SoundId;
use junto_client_core::soundboard::UserSound;

use super::Shell;
use super::composer::TakeEmoji;
use super::settings::{group_label, help};
use crate::state::board::{BoardChange, BoardPlace, BoardSettings, Import, ImportedFile};
use crate::text;
use crate::text::soundboard as txt;
use crate::theme::{Theme, u};
use crate::ui::{Button, ButtonKind, Field, FieldEvent, FormSpace, LevelSlider, Notice, StyleExt};

/// The Soundboard volume in percent: none to the level at which a sound was stored.
const VOLUME_RANGE: (f32, f32) = (0.0, 100.0);

/// A form or a question of the section, in the row that it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardForm {
    /// The emoji of the new sound is chosen.
    NewEmoji,
    Rename(SoundId),
    Emoji(SoundId),
    Remove(SoundId),
}

impl BoardForm {
    fn place(self) -> BoardPlace {
        match self {
            Self::NewEmoji => BoardPlace::New,
            Self::Rename(id) | Self::Emoji(id) | Self::Remove(id) => BoardPlace::Sound(id),
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::NewEmoji => "",
            Self::Rename(_) => txt::admin::NAME_SAVED,
            Self::Emoji(_) => txt::admin::EMOJI_SAVED,
            Self::Remove(_) => txt::admin::SOUND_REMOVED,
        }
    }
}

/// What the window holds of the section: the open form, the emoji of the new sound, and the
/// parts of the section from its first use.
#[derive(Default)]
pub(crate) struct BoardUi {
    pub(crate) open: Option<BoardForm>,
    pub(crate) new_emoji: Option<String>,
    /// The import whose suggested name, or a name typed for it, the field of the new sound
    /// holds.
    filled: Option<usize>,
    /// A name was typed before the import was read: the field keeps it for that import.
    typed: bool,
    /// The emoji of the new sound of the page "Soundboard" of the administration, and the
    /// import whose name its form holds.
    pub(crate) admin_emoji: Option<String>,
    pub(crate) admin_filled: Option<usize>,
    /// The slider of the Soundboard volume, made at its first drawing.
    volume: Option<VolumeSlider>,
    section: Option<Section>,
}

/// The two fields of the section with what follows them, the space of a row after its form
/// closed (ADR 0730), and the control of the section that Tab brought into the view of the
/// page last.
struct Section {
    name: Entity<InputState>,
    rename: Entity<InputState>,
    space: FormSpace<BoardForm>,
    revealed: Rc<RefCell<crate::ui::reveal::Revealed>>,
    _follow: Vec<Subscription>,
}

/// Which parts of the soundboard a window has made, for a test.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SoundboardParts {
    pub section: bool,
    pub volume: bool,
    pub panel: bool,
}

/// The slider of the Soundboard volume, and what follows its changes.
struct VolumeSlider {
    state: Entity<SliderState>,
    focus: FocusHandle,
    _follow: Vec<Subscription>,
}

/// What tells one import from another: the address of its bytes.
fn import_identity(file: &ImportedFile) -> usize {
    std::sync::Arc::as_ptr(&file.bytes).cast::<u8>() as usize
}

/// The whole percent that the slider shows for `value`.
fn shown_percent(value: f32) -> i64 {
    value.round().clamp(VOLUME_RANGE.0, VOLUME_RANGE.1) as i64
}

impl Section {
    fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let name = Field::state(txt::NAME_FIELD, window, cx);
        let rename = Field::state(txt::NAME_FIELD, window, cx);
        let follow = vec![
            Field::observe(&name, window, cx, |this: &mut Shell, event, _, cx| {
                if event == FieldEvent::Submitted {
                    this.submit_new_sound(cx);
                }
            }),
            Field::observe(&rename, window, cx, |this: &mut Shell, event, _, cx| {
                if event == FieldEvent::Submitted {
                    this.submit_sound_name(cx);
                }
            }),
        ];
        Self {
            name,
            rename,
            space: FormSpace::default(),
            revealed: Rc::default(),
            _follow: follow,
        }
    }
}

/// What the person did in the emoji choices of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmojiChoice {
    Take(&'static str),
    None,
    Cancel,
}

/// What a choice in the emoji choices of a row does.
pub(crate) type ChooseEmoji =
    std::rc::Rc<dyn Fn(&mut Shell, EmojiChoice, &mut Window, &mut Context<Shell>)>;

/// A part of the section with a name built from the identifier of a sound, for a test.
fn named(selector: String, element: impl IntoElement) -> gpui::Div {
    div()
        .flex_none()
        .debug_selector(move || selector)
        .child(element)
}

pub(super) fn small_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id).label(label).h(u(28.0)).px(u(10.0))
}

/// What a press on an action of the row of a sound does.
type RowPress = Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;

fn board_choice() -> ChooseEmoji {
    std::rc::Rc::new(|this: &mut Shell, choice, window, cx| {
        this.choose_board_emoji(choice, window, cx);
    })
}

impl Shell {
    /// The parts of the section, made at their first use.
    fn board_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &mut Section {
        self.board
            .section
            .get_or_insert_with(|| Section::new(window, cx))
    }

    /// Asks the person for one file, and imports it as a new sound of the person.
    pub(crate) fn choose_soundboard_file(&mut self, cx: &mut Context<Self>) {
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
                let _ = this.update(cx, |this, cx| this.use_soundboard_file(file, cx));
            }
        })
        .detach();
    }

    /// Imports the file at this path as a new sound of the person, as the file dialog does.
    pub fn use_soundboard_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.board.new_emoji = None;
        self.board.filled = None;
        self.board.typed = false;
        if self.board.open == Some(BoardForm::NewEmoji) {
            self.board.open = None;
        }
        self.state
            .update(cx, |state, cx| state.import_user_sound(file, cx));
    }

    /// Opens a form of the section, or puts the open one away with `None`.
    pub fn open_board_form(
        &mut self,
        form: Option<BoardForm>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.board.open;
        self.board.open = form;
        if let Some(section) = &mut self.board.section {
            section.space.release();
        }
        if let Some(before) = before {
            self.state.update(cx, |state, cx| {
                state.dismiss_board_place(before.place(), cx)
            });
        }
        match form {
            Some(BoardForm::Rename(id)) => {
                let name = self
                    .user_sound(id, cx)
                    .map(|sound| sound.name)
                    .unwrap_or_default();
                let rename = self.board_section(window, cx).rename.clone();
                rename.update(cx, |field, cx| field.set_value(name, window, cx));
                self.focus_field(&rename, window, cx);
            }
            Some(BoardForm::Emoji(_) | BoardForm::NewEmoji) => self.reset_emoji_choices(window, cx),
            Some(BoardForm::Remove(_)) | None => {}
        }
        // The result of an earlier change of the row is put away, so that it does not
        // close the form that opens.
        if let Some(form) = form {
            self.state
                .update(cx, |state, cx| state.dismiss_board_place(form.place(), cx));
        }
        cx.notify();
    }

    fn user_sound(&self, id: SoundId, cx: &gpui::App) -> Option<UserSound> {
        match &self.state.read(cx).known_soundboard().user {
            Some(Ok(sounds)) => sounds.iter().find(|sound| sound.id == id).cloned(),
            _ => None,
        }
    }

    /// Puts text into the field of the name of the new sound, as typing does.
    pub fn type_new_sound_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        let field = self.board_section(window, cx).name.clone();
        field.update(cx, |field, cx| field.set_value(name, window, cx));
        match &self.state.read(cx).known_soundboard().board.import {
            Some(Import::Ready(file)) => self.board.filled = Some(import_identity(file)),
            _ => self.board.typed = true,
        }
    }

    /// The slider of the Soundboard volume, once the section has drawn it.
    #[cfg(feature = "test-support")]
    pub fn soundboard_volume_slider(&self) -> Option<Entity<SliderState>> {
        self.board
            .volume
            .as_ref()
            .map(|control| control.state.clone())
    }

    /// Which parts of the soundboard the window has made: the section of the settings, its
    /// slider of the volume and the panel of the call.
    #[cfg(feature = "test-support")]
    pub fn soundboard_parts(&self) -> SoundboardParts {
        SoundboardParts {
            section: self.board.section.is_some(),
            volume: self.board.volume.is_some(),
            panel: self.soundboard.panel_made(),
        }
    }

    /// The field of the name of the new sound, once the section is made.
    #[cfg(feature = "test-support")]
    pub fn board_name_field(&self) -> Option<gpui::EntityId> {
        self.board
            .section
            .as_ref()
            .map(|section| section.name.entity_id())
    }

    /// True while the slider of the Soundboard volume holds the keyboard focus.
    #[cfg(feature = "test-support")]
    pub fn soundboard_volume_slider_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.board
            .volume
            .as_ref()
            .is_some_and(|control| control.focus.contains_focused(window, cx))
    }

    /// The text of the field of the name of the new sound.
    pub fn board_new_name(&self, cx: &gpui::App) -> String {
        self.board
            .section
            .as_ref()
            .map(|section| section.name.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Puts text into the field of a new name of a sound, as typing does.
    pub fn type_sound_rename(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        let field = self.board_section(window, cx).rename.clone();
        field.update(cx, |field, cx| field.set_value(name, window, cx));
    }

    fn submit_new_sound(&mut self, cx: &mut Context<Self>) {
        let Some(section) = &self.board.section else {
            return;
        };
        let name = section.name.read(cx).value().to_string();
        let emoji = self.board.new_emoji.clone();
        self.state.update(cx, |state, cx| {
            state.change_user_sounds(BoardChange::Add { name, emoji }, cx);
        });
    }

    fn submit_sound_name(&mut self, cx: &mut Context<Self>) {
        let Some(BoardForm::Rename(id)) = self.board.open else {
            return;
        };
        let Some(section) = &self.board.section else {
            return;
        };
        let name = section.rename.read(cx).value().to_string();
        self.state.update(cx, |state, cx| {
            state.change_user_sounds(BoardChange::Rename(id, name), cx);
        });
    }

    /// The emoji of the open form of the section is taken: the form closes.
    fn take_sound_emoji(
        &mut self,
        emoji: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.board.open {
            Some(BoardForm::NewEmoji) => {
                self.board.new_emoji = emoji.map(str::to_owned);
                self.board.open = None;
                let name = self.board_section(window, cx).name.clone();
                self.focus_field(&name, window, cx);
            }
            Some(form @ BoardForm::Emoji(id)) => {
                if let Some(emoji) = emoji {
                    self.state
                        .update(cx, |state, cx| state.remember_emoji(emoji, cx));
                }
                let emoji = emoji.map(str::to_owned);
                self.board.open = None;
                if let Some(section) = &mut self.board.section {
                    section.space.keep(form, form.done());
                }
                self.state.update(cx, |state, cx| {
                    state.change_user_sounds(BoardChange::Emoji(id, emoji), cx);
                });
            }
            _ => {}
        }
        cx.notify();
    }

    /// A change of the open form was done: the form closes, and its row keeps the height
    /// that it had with it.
    fn settle_board_form(&mut self, board: &BoardSettings) {
        let Some(open) = self.board.open else {
            return;
        };
        if board.done == Some(open.place())
            && board.busy.is_none()
            && matches!(open, BoardForm::Rename(_) | BoardForm::Remove(_))
        {
            self.board.open = None;
            if let Some(section) = &mut self.board.section {
                section.space.keep(open, open.done());
            }
        }
    }

    /// The emoji choices of a form in the row of a sound, with "No emoji" when the sound
    /// has one, and Cancel. Escape puts away the form, not the layer (ADR 0761).
    /// `held`: a change of the sound is on its way, so no emoji is taken until it is answered.
    pub(super) fn render_emoji_form(
        &mut self,
        has_emoji: bool,
        choose: ChooseEmoji,
        held: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let take: TakeEmoji = {
            let choose = choose.clone();
            std::rc::Rc::new(move |this: &mut Self, sign, window, cx| {
                choose(this, EmojiChoice::Take(sign), window, cx);
            })
        };
        let choices = self.emoji_choices(take, held, cx);
        let mut buttons = div().flex().justify_end().gap(u(8.0)).mt(u(8.0));
        if has_emoji {
            let choose = choose.clone();
            buttons = buttons.child(
                small_button("board-no-emoji", txt::NO_EMOJI)
                    .selector("soundboard-no-emoji")
                    .disabled(held)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        choose(this, EmojiChoice::None, window, cx);
                    })),
            );
        }
        let cancel = choose.clone();
        buttons = buttons.child(
            small_button("board-emoji-cancel", text::CANCEL)
                .selector("soundboard-emoji-cancel")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cancel(this, EmojiChoice::Cancel, window, cx);
                })),
        );
        div()
            .flex()
            .flex_col()
            .w_full()
            .p(u(8.0))
            .rounded(u(theme.metrics.radius))
            .border_1()
            .border_color(gpui::Hsla::from(theme.colors.rule))
            .debug_selector(|| "soundboard-emoji-form".to_owned())
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    choose(this, EmojiChoice::Cancel, window, cx);
                    cx.stop_propagation();
                }
            }))
            .children(choices)
            .child(buttons)
            .into_any_element()
    }

    fn choose_board_emoji(
        &mut self,
        choice: EmojiChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choice {
            EmojiChoice::Take(sign) => self.take_sound_emoji(Some(sign), window, cx),
            EmojiChoice::None => self.take_sound_emoji(None, window, cx),
            EmojiChoice::Cancel => self.close_board_emoji(window, cx),
        }
    }

    fn close_board_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.board.open;
        self.open_board_form(None, window, cx);
        if open == Some(BoardForm::NewEmoji) {
            let name = self.board_section(window, cx).name.clone();
            self.focus_field(&name, window, cx);
        }
    }

    /// Puts a form of a row away by Escape, without closing the settings.
    fn escape_closes_form(
        cx: &mut Context<Self>,
    ) -> impl Fn(&KeyDownEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.open_board_form(None, window, cx);
                cx.stop_propagation();
            }
        })
    }

    pub(super) fn render_soundboard_section(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let section = self.board_section(window, cx);
        let (name, rename, revealed) = (
            section.name.clone(),
            section.rename.clone(),
            section.revealed.clone(),
        );
        let known = self.state.read(cx).known_soundboard().clone();
        let board = known.board.clone();
        self.settle_board_form(&board);
        // Tab brings each control of the section into the view of the page, the Soundboard
        // volume below a long list too.
        let mut parts = vec![
            crate::ui::reveal::start().into_any_element(),
            group_label(txt::SOUNDBOARD, theme).into_any_element(),
            div()
                .debug_selector(|| "soundboard-settings-help".to_owned())
                .child(help(txt::SETTINGS_HELP, theme))
                .into_any_element(),
        ];
        let busy = board.busy.is_some();
        let reading = matches!(board.import, Some(Import::Reading));
        parts.push(
            div()
                .flex()
                .items_center()
                .gap(u(10.0))
                .mt(u(10.0))
                .child(
                    Button::new("soundboard-add-file")
                        .icon(crate::assets::Icon::Plus)
                        .label(txt::ADD_SOUND)
                        .selector("soundboard-add-file")
                        .disabled(reading)
                        .h(u(30.0))
                        .px(u(12.0))
                        .on_click(cx.listener(|this, _, _, cx| this.choose_soundboard_file(cx))),
                )
                .children(reading.then(|| {
                    div()
                        .typeface(theme.types.small, theme)
                        .ink(theme.colors.ink_2)
                        .debug_selector(|| "soundboard-reading-file".to_owned())
                        .child(txt::READING_FILE)
                }))
                .into_any_element(),
        );
        let refused = |place: BoardPlace| {
            board
                .refused
                .as_ref()
                .filter(|(held, _)| *held == place)
                .map(|(_, reason)| reason.clone())
        };
        parts.push(
            crate::ui::notice_slot("soundboard-import-slot")
                .children(
                    refused(BoardPlace::Import)
                        .map(|reason| Notice::error(reason).selector("soundboard-import-refused")),
                )
                .into_any_element(),
        );
        if let Some(Import::Ready(file)) = &board.import {
            let identity = import_identity(file);
            if self.board.filled != Some(identity) {
                self.board.filled = Some(identity);
                if !std::mem::take(&mut self.board.typed) {
                    let suggested = file.suggested.clone();
                    name.update(cx, |field, cx| field.set_value(suggested, window, cx));
                }
                self.focus_field(&name, window, cx);
            }
            parts.push(self.render_new_sound(
                &name,
                file.duration_ms,
                busy,
                refused(BoardPlace::New),
                theme,
                cx,
            ));
        }
        match &known.user {
            None => parts.push(
                div()
                    .mt(u(10.0))
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .child(txt::READING)
                    .into_any_element(),
            ),
            Some(Err(reason)) => parts.push(
                div()
                    .mt(u(10.0))
                    .child(Notice::error(reason.clone()).selector("soundboard-settings-failed"))
                    .into_any_element(),
            ),
            Some(Ok(sounds)) if sounds.is_empty() => parts.push(
                div()
                    .mt(u(10.0))
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .debug_selector(|| "soundboard-settings-empty".to_owned())
                    .child(txt::SETTINGS_EMPTY)
                    .into_any_element(),
            ),
            Some(Ok(sounds)) => {
                parts.push(
                    div()
                        .mt(u(12.0))
                        .child(group_label(txt::MY_SOUNDS, theme))
                        .into_any_element(),
                );
                for sound in sounds {
                    let refusal = refused(BoardPlace::Sound(sound.id));
                    parts.push(self.render_board_row(&rename, sound, busy, refusal, theme, cx));
                }
            }
        }
        parts.push(self.render_soundboard_volume(theme, window, cx));
        parts.push(crate::ui::reveal::end(self.settings_scroll(), revealed).into_any_element());
        parts
    }

    /// The state of the slider of the Soundboard volume, created at its first drawing.
    fn soundboard_volume_control(
        &mut self,
        percent: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<SliderState>, FocusHandle) {
        let control = self.board.volume.get_or_insert_with(|| {
            let state = cx.new(|_| LevelSlider::state(VOLUME_RANGE, f32::from(percent)));
            let focus = cx.focus_handle().tab_stop(true);
            let follow = vec![
                cx.subscribe(&state, |this, _, event: &SliderEvent, cx| {
                    let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                    this.state.update(cx, |state, cx| {
                        state.set_soundboard_volume(shown_percent(value.end()), true, cx);
                    });
                }),
                // The accessibility actions Increment and Decrement set the value without an
                // event; a drag tells its value by an event before this.
                cx.observe(&state, |this, slider, cx| {
                    let percent = shown_percent(slider.read(cx).value().end());
                    let held = this.state.read(cx).soundboard_listening().volume_percent;
                    if percent != i64::from(held) {
                        this.state.update(cx, |state, cx| {
                            state.set_soundboard_volume(percent, true, cx);
                        });
                    }
                }),
            ];
            VolumeSlider {
                state,
                focus,
                _follow: follow,
            }
        });
        let shown = shown_percent(control.state.read(cx).value().end());
        if shown != i64::from(percent) {
            control.state.update(cx, |state, cx| {
                state.set_value(f32::from(percent), window, cx)
            });
        }
        (control.state.clone(), control.focus.clone())
    }

    /// The Soundboard volume: how loud the sounds of other people play, from none to the
    /// level at which they were stored.
    fn render_soundboard_volume(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (percent, failed) = {
            let state = self.state.read(cx);
            (
                state.soundboard_listening().volume_percent,
                state.soundboard_listening_error().map(str::to_owned),
            )
        };
        let (slider, focus) = self.soundboard_volume_control(percent, window, cx);
        div()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .mt(u(16.0))
            .debug_selector(|| "soundboard-volume".to_owned())
            .child(
                div()
                    .typeface(theme.types.control, theme)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .ink(theme.colors.ink)
                    .child(txt::VOLUME),
            )
            .child(
                div()
                    .typeface(theme.types.small, theme)
                    .ink(theme.colors.ink_2)
                    .debug_selector(|| "soundboard-volume-help".to_owned())
                    .child(txt::VOLUME_HELP),
            )
            .child(
                LevelSlider::new(
                    "soundboard-volume-slider",
                    &slider,
                    &focus,
                    txt::VOLUME,
                    VOLUME_RANGE,
                )
                .in_percent()
                .selector("soundboard-volume-slider"),
            )
            .children(
                failed.map(|reason| Notice::error(reason).selector("soundboard-volume-failed")),
            )
            .into_any_element()
    }

    fn render_new_sound(
        &mut self,
        name: &Entity<InputState>,
        duration_ms: u32,
        busy: bool,
        refused: Option<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let emoji = self.board.new_emoji.clone();
        let picking = self.board.open == Some(BoardForm::NewEmoji);
        let mut form =
            div()
                .flex()
                .flex_col()
                .mt(u(10.0))
                .p(u(10.0))
                .rounded(u(theme.metrics.radius))
                .border_1()
                .border_color(gpui::Hsla::from(theme.colors.rule))
                .debug_selector(|| "soundboard-new".to_owned())
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && this.board.open.is_none() {
                        this.board.new_emoji = None;
                        this.state
                            .update(cx, |state, cx| state.cancel_user_import(cx));
                        let _ = window;
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .typeface(theme.types.control, theme)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .ink(theme.colors.ink)
                                .child(txt::NEW_SOUND),
                        )
                        .child(
                            div()
                                .typeface(theme.types.small, theme)
                                .ink(theme.colors.ink_2)
                                .debug_selector(|| "soundboard-new-duration".to_owned())
                                .child(txt::duration(duration_ms)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .mt(u(6.0))
                        .child(div().flex_1().min_w_0().child(
                            Field::new(name, txt::NAME_FIELD).selector("soundboard-new-name"),
                        ))
                        .child(
                            Button::new("soundboard-new-emoji")
                                .label(match &emoji {
                                    Some(emoji) => SharedString::from(emoji.clone()),
                                    None => SharedString::from(txt::CHOOSE_EMOJI),
                                })
                                .accessible_label(match &emoji {
                                    Some(emoji) => format!("{} {emoji}", txt::EMOJI),
                                    None => txt::CHOOSE_EMOJI.to_owned(),
                                })
                                .selector("soundboard-new-emoji")
                                .h(u(30.0))
                                .px(u(10.0))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_board_form(Some(BoardForm::NewEmoji), window, cx);
                                })),
                        )
                        .child(
                            Button::new("soundboard-new-cancel")
                                .label(text::CANCEL)
                                .selector("soundboard-new-cancel")
                                .h(u(30.0))
                                .px(u(10.0))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.board.new_emoji = None;
                                    this.open_board_form(None, window, cx);
                                    this.state
                                        .update(cx, |state, cx| state.cancel_user_import(cx));
                                })),
                        )
                        .child(
                            Button::new("soundboard-new-add")
                                .kind(ButtonKind::Primary)
                                .label(txt::ADD)
                                .selector("soundboard-new-add")
                                .disabled(busy)
                                .h(u(30.0))
                                .px(u(12.0))
                                .on_click(cx.listener(|this, _, _, cx| this.submit_new_sound(cx))),
                        ),
                )
                .child(crate::ui::notice_slot("soundboard-new-slot").children(
                    refused.map(|reason| Notice::error(reason).selector("soundboard-new-refused")),
                ))
                .child(
                    div()
                        .mt(u(5.0))
                        .typeface(theme.types.small, theme)
                        .ink(theme.colors.ink_2)
                        .child(txt::NAME_HELP),
                );
        if picking {
            form = form.child(div().mt(u(8.0)).child(self.render_emoji_form(
                emoji.is_some(),
                board_choice(),
                false,
                theme,
                cx,
            )));
        }
        form.into_any_element()
    }

    fn render_board_row(
        &mut self,
        rename: &Entity<InputState>,
        sound: &UserSound,
        busy: bool,
        refused: Option<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = sound.id;
        let key = id.to_string();
        let colors = theme.colors;
        let open = self
            .board
            .open
            .filter(|form| form.place() == BoardPlace::Sound(id));
        let content: AnyElement =
            match open {
                Some(BoardForm::Rename(_)) => div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(u(8.0))
                    .on_key_down(Self::escape_closes_form(cx))
                    .child(div().flex_1().min_w_0().child(
                        Field::new(rename, txt::NAME_FIELD).selector("soundboard-rename-name"),
                    ))
                    .child(
                        small_button("board-rename-cancel", text::CANCEL)
                            .selector("soundboard-rename-cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_board_form(None, window, cx);
                            })),
                    )
                    .child(
                        small_button("board-rename-save", text::SAVE)
                            .kind(ButtonKind::Primary)
                            .selector("soundboard-rename-save")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.submit_sound_name(cx))),
                    )
                    .into_any_element(),
                Some(BoardForm::Remove(_)) => div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(u(8.0))
                    .on_key_down(Self::escape_closes_form(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typeface(theme.types.small, theme)
                            .ink(colors.ink)
                            .child(txt::remove_question(&sound.name)),
                    )
                    .child(
                        small_button("board-remove-cancel", text::CANCEL)
                            .selector("soundboard-remove-cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_board_form(None, window, cx);
                            })),
                    )
                    .child(
                        small_button("board-remove-confirm", text::REMOVE)
                            .kind(ButtonKind::Primary)
                            .selector("soundboard-remove-confirm")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state.update(cx, |state, cx| {
                                    state.change_user_sounds(BoardChange::Remove(id), cx);
                                });
                            })),
                    )
                    .into_any_element(),
                _ => {
                    let name = sound.name.clone();
                    let action = |kind: &'static str, label: &'static str, on_click: RowPress| {
                        named(
                            format!("soundboard-{kind}:{key}"),
                            small_button(SharedString::from(format!("board-{kind}-{key}")), label)
                                .accessible_label(txt::action_label(label, &name))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    on_click(this, window, cx);
                                })),
                        )
                    };
                    let offer = crate::ui::Offer::now(
                        (!self.state.read(cx).may_listen()).then_some(txt::LISTEN_IN_A_CALL),
                    );
                    let listen = named(
                        format!("soundboard-listen:{key}"),
                        small_button(
                            SharedString::from(format!("board-listen-{key}")),
                            txt::LISTEN,
                        )
                        .accessible_label(txt::action_label(txt::LISTEN, &name))
                        .offer(&offer)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.state
                                .update(cx, |state, cx| state.listen_to_user_sound(id, cx));
                        })),
                    );
                    let rename = action(
                        "rename",
                        txt::RENAME,
                        Box::new(move |this, window, cx| {
                            this.open_board_form(Some(BoardForm::Rename(id)), window, cx);
                        }),
                    );
                    let emoji = action(
                        "emoji",
                        txt::EMOJI,
                        Box::new(move |this, window, cx| {
                            this.open_board_form(Some(BoardForm::Emoji(id)), window, cx);
                        }),
                    );
                    let remove = action(
                        "remove",
                        text::REMOVE,
                        Box::new(move |this, window, cx| {
                            this.open_board_form(Some(BoardForm::Remove(id)), window, cx);
                        }),
                    );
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
                                    move || format!("soundboard-row-emoji:{key}")
                                })
                                .child(crate::ui::sound_sign(
                                    sound.emoji.clone(),
                                    format!("soundboard-row-sign:{key}"),
                                    theme,
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typeface(theme.types.control_strong, theme)
                                .ink(colors.ink)
                                .truncate()
                                .child(crate::ui::paint_text(sound.name.clone().into(), None)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .typeface(theme.types.small, theme)
                                .ink(colors.ink_2)
                                .child(txt::duration(sound.duration_ms)),
                        )
                        .child(listen)
                        .child(rename)
                        .child(emoji)
                        .child(remove)
                        .into_any_element()
                }
            };
        let modes = [
            BoardForm::Rename(id),
            BoardForm::Remove(id),
            BoardForm::Emoji(id),
        ];
        let line = div()
            .flex()
            .items_center()
            .min_h(u(40.0))
            .py(u(5.0))
            .border_b_1()
            .border_color(gpui::Hsla::from(colors.rule_soft))
            .child(content);
        let mut row = div()
            .flex()
            .flex_col()
            .flex_none()
            .child(named(format!("soundboard-row:{key}"), line));
        if open == Some(BoardForm::Emoji(id)) {
            let has_emoji = sound.emoji.is_some();
            row = row.child(div().mt(u(6.0)).child(self.render_emoji_form(
                has_emoji,
                board_choice(),
                false,
                theme,
                cx,
            )));
        }
        let row = row.child(
            crate::ui::notice_slot(SharedString::from(format!("soundboard-row-slot-{key}")))
                .children(
                    refused.map(|reason| Notice::error(reason).selector("soundboard-row-refused")),
                ),
        );
        match &self.board.section {
            Some(section) => section
                .space
                .row(self.board.open, &modes, row)
                .into_any_element(),
            None => row.into_any_element(),
        }
    }
}
