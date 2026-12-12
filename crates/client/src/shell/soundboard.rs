//! The soundboard of a call in the window (ADR 0524): the Soundboard button of the row of
//! own controls, in the main window and in the call window, and its panel with the sounds
//! of the person and of the server.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::{Layer, Shell};
use crate::assets::Icon;
use crate::state::soundboard::{SoundList, SoundboardView, Unusable};
use crate::state::view::CallStrip;
use crate::text::soundboard as words;
use crate::theme::{Theme, u};
use crate::ui::{Button, ButtonKind, Offer, SoundButton, StyleExt, float_shadow};

/// How the Soundboard button is offered: absent without "use soundboard" on a server that has
/// a soundboard, and disabled with its reason while the state refuses a play (ADR 0790).
pub(crate) fn soundboard_offer(board: Option<&SoundboardView>) -> Offer {
    Offer::permitted_now(
        board.is_some(),
        board.and_then(|board| board.unusable).map(words::reason),
    )
}

impl Shell {
    /// The Soundboard button of the row of own controls, with its panel while it is open.
    pub(crate) fn render_soundboard_control(
        &mut self,
        strip: &CallStrip,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let offer = soundboard_offer(strip.soundboard.as_ref());
        let board = strip.soundboard.clone().filter(|_| offer.shown())?;
        let open = matches!(self.layer, Layer::Soundboard);
        let button = Button::new("own-soundboard")
            .kind(if open {
                ButtonKind::CallOn
            } else {
                ButtonKind::Call
            })
            .icon(Icon::Speaker)
            .tooltip(words::SOUNDBOARD)
            .accessible_label(words::button_label(board.unusable))
            .selector("own-soundboard")
            .offer(&offer)
            .on_click(cx.listener(|this, _, window, cx| {
                // A press on the button of the open panel closed it, and does not open it
                // again.
                if std::mem::take(&mut this.own_menu_closed_by_press) {
                    return;
                }
                this.state.update(cx, |state, cx| state.open_soundboard(cx));
                this.open_layer(Layer::Soundboard, window, cx);
            }));
        let panel = open.then(|| self.render_soundboard_panel(&board, theme, cx));
        Some(
            div()
                .relative()
                .flex_none()
                .child(button)
                .children(panel)
                .into_any_element(),
        )
    }

    fn render_soundboard_panel(
        &mut self,
        board: &SoundboardView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let close = cx.listener(|this, _: &(), window, cx| {
            this.own_menu_closed_by_press = !window.last_input_was_keyboard();
            this.close_layer(window, cx);
        });
        let close = Rc::new(close);
        let (outside, escape) = (close.clone(), close);
        let line = |selector: &'static str, sentence: SharedString, ink| {
            div()
                .id(selector)
                .debug_selector(move || selector.to_owned())
                .typeface(theme.types.small, theme)
                .ink(ink)
                .child(crate::ui::paint_text(sentence, None))
        };
        let heading = |title: &'static str| {
            div()
                .mt(u(4.0))
                .typeface(theme.types.label, theme)
                .ink(colors.ink_2)
                .child(crate::ui::paint_text(title.into(), None))
        };
        // The lines that a late answer adds stand above every control: the panel grows
        // upward from its bottom, so they move no control (ADR 0730).
        let refused = board.refused.clone().map(|reason| {
            let reason: SharedString = reason.into();
            line("soundboard-refused", reason.clone(), colors.cinnabar_ink)
                .role(Role::Status)
                .aria_label(reason)
        });
        let reason = board.unusable.map(|unusable| {
            line(
                "soundboard-reason",
                words::reason(unusable).into(),
                colors.ink_2,
            )
        });
        let user = self.render_sound_part(
            &board.user,
            board,
            ("soundboard-user-empty", words::NO_OWN_SOUNDS),
            theme,
            cx,
        );
        let server = (board.unusable != Some(Unusable::Unsupported)).then(|| {
            self.render_sound_part(
                &board.server,
                board,
                ("soundboard-server-empty", words::NO_SERVER_SOUNDS),
                theme,
                cx,
            )
        });
        div()
            .absolute()
            .left_0()
            .bottom(u(40.0))
            .child(gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(
                        div()
                            .id("soundboard-panel")
                            .role(Role::Dialog)
                            .aria_label(words::SOUNDBOARD)
                            .debug_selector(|| "soundboard-panel".to_owned())
                            .track_focus(self.layer_focus())
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap(u(6.0))
                            .w(u(320.0))
                            .pt(u(10.0))
                            .px(u(12.0))
                            .pb(u(10.0))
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
                                    .child(crate::ui::paint_text(words::SOUNDBOARD.into(), None)),
                            )
                            .children(refused)
                            .children(reason)
                            .child(
                                div()
                                    .id("soundboard-lists")
                                    .flex()
                                    .flex_col()
                                    .gap(u(6.0))
                                    .max_h(u(360.0))
                                    .overflow_y_scroll()
                                    .child(heading(words::MY_SOUNDS))
                                    .child(user)
                                    .when_some(server, |lists, server| {
                                        lists.child(heading(words::SERVER_SOUNDS)).child(server)
                                    }),
                            ),
                    ),
            ))
            .into_any_element()
    }

    /// One part of the panel: its sounds, or the line that states that it has none, that it
    /// is read or why it could not be read.
    fn render_sound_part(
        &mut self,
        list: &SoundList,
        board: &SoundboardView,
        empty: (&'static str, &'static str),
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let sentence = |selector: &'static str, sentence: SharedString| {
            div()
                .debug_selector(move || selector.to_owned())
                .typeface(theme.types.small, theme)
                .ink(colors.ink_2)
                .child(crate::ui::paint_text(sentence, None))
                .into_any_element()
        };
        let sounds = match list {
            SoundList::Reading => return sentence("soundboard-reading", words::READING.into()),
            SoundList::Failed(reason) => {
                return sentence("soundboard-failed", reason.clone().into());
            }
            SoundList::Sounds(sounds) if sounds.is_empty() => {
                return sentence(empty.0, empty.1.into());
            }
            SoundList::Sounds(sounds) => sounds,
        };
        div()
            .id(empty.0)
            .role(Role::List)
            .flex()
            .flex_col()
            .gap(u(4.0))
            .children(sounds.iter().map(|sound| {
                let key = sound.key;
                let running = board.running.filter(|running| running.key == key);
                let emoji = sound.emoji.as_deref();
                let label = if running.is_some() {
                    words::playing_label(&sound.name, emoji)
                } else {
                    words::sound_label(&sound.name, emoji)
                };
                let reason = if !sound.ready {
                    Some(words::NOT_DOWNLOADED)
                } else {
                    board.unusable.map(words::reason)
                };
                SoundButton::new(
                    format!("soundboard-sound:{}", key.name()),
                    format!("soundboard-progress:{}", key.name()),
                    sound.name.clone(),
                    sound.emoji.clone().map(SharedString::from),
                    label,
                )
                .tooltip(reason.map(SharedString::from))
                .disabled(reason.is_some())
                .progress(running.map(|running| running.progress()))
                .on_play(cx.listener(move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.play_board_sound(key, cx));
                }))
                .on_stop(
                    words::STOP,
                    cx.listener(|this, _, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.stop_board_sound(cx));
                    }),
                )
                .into_any_element()
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::soundboard::SoundList;

    fn board(unusable: Option<Unusable>) -> SoundboardView {
        SoundboardView {
            unusable,
            user: SoundList::Sounds(Vec::new()),
            server: SoundList::Sounds(Vec::new()),
            running: None,
            refused: None,
        }
    }

    #[test]
    fn the_soundboard_button_follows_the_permission_and_the_state_of_the_call() {
        let offered = |soundboard: Option<SoundboardView>| soundboard_offer(soundboard.as_ref());
        assert!(!offered(None).shown());
        let free = offered(Some(board(None)));
        assert!(free.shown() && !free.disabled());
        for unusable in [
            Unusable::Unsupported,
            Unusable::Muted,
            Unusable::Blocked,
            Unusable::NoMicrophone,
        ] {
            let offer = offered(Some(board(Some(unusable))));
            assert!(offer.shown() && offer.disabled());
            assert_eq!(offer.reason().as_deref(), Some(words::reason(unusable)));
        }
    }
}
