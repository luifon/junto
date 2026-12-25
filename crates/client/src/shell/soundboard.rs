//! The soundboard of a call in the window (ADR 0524): the Soundboard button of the row of
//! own controls, in the main window and in the call window, and its panel with the sounds
//! of the person and of the server.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription,
    canvas, div, prelude::FluentBuilder, px,
};
use gpui_base::FocusTrapElement as _;

use super::{Layer, Shell};
use crate::assets::Icon;
use crate::state::soundboard::{SoundList, SoundboardView, Unusable};
use crate::state::view::CallStrip;
use crate::text::soundboard as words;
use crate::theme::{Theme, u};
use crate::ui::{Button, ButtonKind, Offer, SoundButton, StyleExt, float_shadow};

/// The space of the panel above its button, in pixels of the design: the panel stands this far
/// above the bottom of the button.
const ABOVE_BUTTON: f32 = 40.0;
/// The space between the panel and the edge of the window, in pixels.
const WINDOW_MARGIN: f32 = 8.0;
/// The parts of the panel around its list, in pixels of the design: the title, the paddings,
/// the gaps and the border.
const PANEL_FRAME: f32 = 52.0;
/// The room that the panel keeps for the line of a refusal and the line of a reason, two lines
/// of text each, so that neither moves the list when it appears (ADR 0730).
const LINES_ROOM: f32 = 80.0;
/// The tallest list of sounds, in pixels of the design.
const LIST_HEIGHT: f32 = 360.0;
/// The lowest list of sounds, in pixels of the design, which a very low window still shows.
const LEAST_LIST: f32 = 64.0;

/// What the panel of the soundboard keeps between drawings: the call of this device that it
/// was opened for, the parts of the panel from its first drawing, and where its button lies
/// in the window.
#[derive(Default)]
pub(crate) struct SoundboardUi {
    /// The panel belongs to the call and the seat of this device that it was opened in.
    pub(crate) seat: Option<junto_media::calls::Seat>,
    panel: Option<Panel>,
    /// The highest panel and its highest list for the room above the button in the window,
    /// from the last drawing of the button.
    heights: Option<Heights>,
}

/// The highest panel and its highest list, as the button measured them last.
type Heights = Rc<Cell<Option<(Pixels, Pixels)>>>;

impl SoundboardUi {
    /// True once the panel was drawn open.
    #[cfg(feature = "test-support")]
    pub(super) fn panel_made(&self) -> bool {
        self.panel.is_some()
    }
}

/// The scroll of the list of the panel with the control that it showed last, and the
/// progress of a play, which is drawn again while the panel is open.
struct Panel {
    scroll: ScrollHandle,
    revealed: Rc<RefCell<crate::ui::reveal::Revealed>>,
    _tick: Subscription,
}

/// The highest panel and its highest list above a button with these bounds, in pixels, after
/// the room of the lines of a refusal and of a reason.
fn heights(button: Bounds<Pixels>, rem: Pixels) -> (Pixels, Pixels) {
    let design = |value: f32| u(value).to_pixels(rem);
    let room = (button.bottom() - design(ABOVE_BUTTON) - px(WINDOW_MARGIN)).max(px(0.0));
    let list = (room - design(PANEL_FRAME) - design(LINES_ROOM))
        .max(design(LEAST_LIST))
        .min(design(LIST_HEIGHT));
    (room, list)
}

/// How the Soundboard button is offered: disabled with its reason while the state refuses a
/// play, also without "use soundboard" on a server that has a soundboard (ADR 0790). A call
/// state without a soundboard draws the same greyed button with that reason.
pub(crate) fn soundboard_offer(board: Option<&SoundboardView>) -> Offer {
    match board {
        Some(board) => Offer::now(board.unusable.map(words::reason)),
        None => Offer::Unavailable(Some(words::NOT_ALLOWED.into())),
    }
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
        let board = strip.soundboard.clone();
        let open = board.is_some() && matches!(self.layer, Layer::Soundboard);
        let button = Button::new("own-soundboard")
            .kind(if open {
                ButtonKind::CallOn
            } else {
                ButtonKind::Call
            })
            .icon(Icon::Speaker)
            .tooltip(words::SOUNDBOARD)
            .accessible_label(match &board {
                Some(board) => words::button_label(board.unusable),
                None => words::button_label_without_permission(),
            })
            .selector("own-soundboard")
            .offer(&offer)
            .on_click(cx.listener(|this, _, window, cx| {
                // A press on the button of the open panel closed it, and does not open it
                // again.
                if std::mem::take(&mut this.own_menu_closed_by_press) {
                    return;
                }
                this.soundboard.seat = this.drawn_seat();
                this.state.update(cx, |state, cx| state.open_soundboard(cx));
                this.open_layer(Layer::Soundboard, window, cx);
            }));
        let panel = board.filter(|_| open).map(|board| {
            let (scroll, revealed) = self.soundboard_panel(cx);
            self.render_soundboard_panel(&board, scroll, revealed, theme, cx)
        });
        let placed = self
            .soundboard
            .heights
            .get_or_insert_with(Rc::default)
            .clone();
        let measure = canvas(
            move |bounds, window, _| {
                let now = Some(heights(bounds, window.rem_size()));
                if placed.replace(now) != now && open {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        Some(
            div()
                .relative()
                .flex_none()
                .child(measure)
                .child(button)
                .children(panel)
                .into_any_element(),
        )
    }

    /// The scroll and the revealed control of the panel, made at its first drawing with the
    /// subscription that draws the progress of a play again.
    fn soundboard_panel(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (ScrollHandle, Rc<RefCell<crate::ui::reveal::Revealed>>) {
        let state = self.state.clone();
        let panel = self.soundboard.panel.get_or_insert_with(|| Panel {
            scroll: ScrollHandle::default(),
            revealed: Rc::default(),
            _tick: cx.subscribe(
                &state,
                |this, _, _: &crate::state::soundboard::SoundboardTick, cx| {
                    if matches!(this.layer, Layer::Soundboard) {
                        cx.notify();
                    }
                },
            ),
        });
        (panel.scroll.clone(), panel.revealed.clone())
    }

    fn render_soundboard_panel(
        &mut self,
        board: &SoundboardView,
        scroll: ScrollHandle,
        revealed: Rc<RefCell<crate::ui::reveal::Revealed>>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme.colors;
        let (room, list_height) = match self.soundboard.heights.as_ref().and_then(|h| h.get()) {
            Some((room, list)) => (Some(room), gpui::DefiniteLength::from(list)),
            None => (None, u(LIST_HEIGHT).into()),
        };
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
            let name = "soundboard-refused";
            let line = line(name, reason.clone(), colors.cinnabar_ink)
                .role(Role::Status)
                .aria_label(reason.clone());
            // Each drawing of the reason is recorded as one of a control is.
            #[cfg(feature = "test-support")]
            let line =
                line.relative()
                    .child(crate::ui::placed(name.into(), Some(reason), None, false));
            line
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
        let server = !matches!(
            board.unusable,
            Some(Unusable::Unsupported | Unusable::NotAllowed)
        );
        let server = server.then(|| {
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
            .bottom(u(ABOVE_BUTTON))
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
                            .relative()
                            // The panel is a layer: the areas under it are not measured (ADR 0730).
                            .child(crate::ui::cover())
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
                            .when_some(room, |panel, room| panel.max_h(room))
                            .overflow_hidden()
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
                                    .debug_selector(|| "soundboard-lists".to_owned())
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .gap(u(6.0))
                                    .max_h(list_height)
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    // Tab to a sound outside the view scrolls it into view.
                                    .child(crate::ui::reveal::start())
                                    .child(heading(words::MY_SOUNDS))
                                    .child(user)
                                    .when_some(server, |lists, server| {
                                        lists.child(heading(words::SERVER_SOUNDS)).child(server)
                                    })
                                    .child(crate::ui::reveal::end(&scroll, revealed)),
                            )
                            // The focus stays inside the open panel, as in a menu.
                            .focus_trap("soundboard-trap", self.layer_focus()),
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
                // A press acts only in the call that the button was drawn for.
                .on_play(self.call_listener(cx, move |this, _, _, cx| {
                    this.state
                        .update(cx, |state, cx| state.play_board_sound(key, cx));
                }))
                .on_stop(
                    words::STOP,
                    self.call_listener(cx, |this, _, _, cx| {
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
        let refused = offered(None);
        assert!(refused.shown() && refused.disabled());
        assert_eq!(
            refused.reason().as_deref(),
            Some("You do not have the permission to use the soundboard on this server.")
        );
        let free = offered(Some(board(None)));
        assert!(free.shown() && !free.disabled());
        for unusable in [
            Unusable::Unsupported,
            Unusable::NotAllowed,
            Unusable::Joining,
            Unusable::Reconnecting,
            Unusable::Blocked,
            Unusable::NotGranted,
        ] {
            let offer = offered(Some(board(Some(unusable))));
            assert!(offer.shown() && offer.disabled());
            assert_eq!(offer.reason().as_deref(), Some(words::reason(unusable)));
        }
    }
}
