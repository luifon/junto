//! The button of one sound of the soundboard (ADR 0524): its emoji and its name, the
//! progress of its play, and Stop beside it while it plays.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, FocusHandle, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, relative,
};

use super::{Button, ButtonKind, OwnPress, StyleExt, focus_ring, icon, tooltip};
use crate::assets::Icon;
use crate::theme::{theme, u};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The place of the emoji of a sound in a row of the settings or of the administration: its
/// emoji, or the general sign of a sound that the button of the panel shows. `name` names the
/// sign for a test.
pub(crate) fn sound_sign(
    emoji: Option<String>,
    name: String,
    theme: &crate::theme::Theme,
) -> gpui::AnyElement {
    match emoji {
        Some(emoji) => div().child(emoji).into_any_element(),
        None => div()
            .debug_selector(move || name)
            .flex()
            .items_center()
            .child(icon(Icon::Speaker, SIGN, theme.colors.ink_2))
            .into_any_element(),
    }
}

/// The size of the general sign of a sound.
const SIGN: f32 = 14.0;

/// The height of the button of a sound, which Stop beside it keeps.
const HEIGHT: f32 = 30.0;
/// The name of Stop beside the button of the sound that plays.
const STOP: &str = "soundboard-stop";
/// The opacity of a button whose sound cannot be played: its frame, its emoji or sign and its
/// name fade together.
const FADED: f32 = 0.45;

/// The name of the mark of a faded button, for a test.
fn faded_name(name: &str) -> String {
    format!("{name}:faded")
}

#[derive(IntoElement)]
pub struct SoundButton {
    name: SharedString,
    progress_name: SharedString,
    title: SharedString,
    emoji: Option<SharedString>,
    label: SharedString,
    tooltip: Option<SharedString>,
    disabled: bool,
    progress: Option<f32>,
    stop_label: SharedString,
    on_play: Option<ClickHandler>,
    on_stop: Option<ClickHandler>,
}

impl SoundButton {
    /// `name` names the control for a test, and `progress_name` the bar of its progress.
    pub fn new(
        name: impl Into<SharedString>,
        progress_name: impl Into<SharedString>,
        title: impl Into<SharedString>,
        emoji: Option<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            name: name.into(),
            progress_name: progress_name.into(),
            title: title.into(),
            emoji,
            label: label.into(),
            tooltip: None,
            disabled: false,
            progress: None,
            stop_label: SharedString::default(),
            on_play: None,
            on_stop: None,
        }
    }

    /// The reason of a disabled button.
    pub fn tooltip(mut self, text: Option<SharedString>) -> Self {
        self.tooltip = text;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The part of the sound that has played, while it plays.
    pub fn progress(mut self, progress: Option<f32>) -> Self {
        self.progress = progress;
        self
    }

    pub fn on_play(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_play = Some(Rc::new(handler));
        self
    }

    /// Stop, drawn beside the button while the sound plays.
    pub fn on_stop(
        mut self,
        label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.stop_label = label.into();
        self.on_stop = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SoundButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let id = ElementId::Name(self.name.clone());
        let focus = super::reveal::handle(&id, window, cx);
        // When Stop goes away while it holds the focus, by a press or by the end of the
        // sound, the focus moves to the button of the sound, inside the panel. Stop lies in an
        // area of this button whose handle tells whether the focus is in it.
        let (stop_area, stop_held) = window.with_global_id(
            ElementId::Name(format!("{}-stop-area", self.name).into()),
            |global_id, window| {
                window.with_element_state(global_id, |held: Option<(FocusHandle, bool)>, window| {
                    let (area, held) = held.unwrap_or_else(|| (cx.focus_handle(), false));
                    let now = self.progress.is_some() && area.contains_focused(window, cx);
                    ((area.clone(), held), (area, now))
                })
            },
        );
        if stop_held && self.progress.is_none() && !self.disabled {
            let focus = focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let ring = focus_ring(colors.terracotta_deep, theme.metrics.focus_ring);
        let disabled = self.disabled || self.on_play.is_none();
        #[cfg(feature = "test-support")]
        let placed =
            super::placed::placed(self.name.clone(), Some(self.label.clone()), None, disabled);
        let name = self.name.clone();
        let progress_name = self.progress_name.clone();
        let wash = {
            let mut wash = colors.soundboard;
            wash.a = 0.3;
            wash
        };
        let play = div()
            .id(id)
            .role(Role::Button)
            .aria_label(self.label.clone())
            .when(disabled, |play| play.aria_disabled(true))
            .when_some(self.tooltip.clone().filter(|_| disabled), |play, reason| {
                play.aria_description(reason)
            })
            .debug_selector(move || name.to_string())
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(u(8.0))
            .h(u(HEIGHT))
            .px(u(9.0))
            .overflow_hidden()
            .rounded(u(theme.metrics.radius))
            .border_1()
            .border_color(Hsla::from(colors.rule))
            .bg(Hsla::from(colors.travertine))
            .typeface(theme.types.control, &theme)
            .ink(colors.ink)
            .when(disabled, |play| {
                let faded = faded_name(&self.name);
                play.opacity(FADED)
                    .child(div().debug_selector(move || faded).absolute().inset_0())
            });
        #[cfg(feature = "test-support")]
        let play = play.child(placed);
        let play = play
            .when_some(self.tooltip, |play, text| play.tooltip(tooltip(text)))
            .when(disabled, |play| play.cursor_not_allowed().own_press())
            .when_some(self.on_play.filter(|_| !disabled), |play, handler| {
                let hover = colors.travertine_hi;
                play.cursor_pointer()
                    .own_press_focusing(&focus)
                    .track_focus(&focus)
                    .children(super::reveal::report(&focus, window))
                    .hover(move |style| style.bg(Hsla::from(hover)))
                    .focus_visible(move |style| style.shadow(ring))
                    .on_click(move |event, window, cx| handler(event, window, cx))
            })
            .when_some(self.progress, |play, part| {
                play.child(
                    div()
                        .debug_selector(move || progress_name.to_string())
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(relative(part))
                        .bg(Hsla::from(wash)),
                )
            })
            .child(div().flex().flex_none().items_center().map(|place| {
                match self.emoji {
                    Some(emoji) => place.child(
                        crate::emoji::Drawings::current(cx)
                            .shown(&emoji)
                            .styled(Hsla::from(colors.ink)),
                    ),
                    None => place.child(icon(Icon::Speaker, SIGN, colors.ink_2)),
                }
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(super::paint_text(self.title, Some(self.label))),
            );
        let stop = self
            .on_stop
            .filter(|_| self.progress.is_some())
            .map(|handler| {
                div().flex_none().track_focus(&stop_area).child(
                    Button::new(STOP)
                        .icon(Icon::Stop)
                        .label(self.stop_label)
                        .kind(ButtonKind::Default)
                        .selector(STOP)
                        .on_click(move |event, window, cx| handler(event, window, cx)),
                )
            });
        div()
            .flex()
            .items_center()
            .gap(u(6.0))
            .w_full()
            .h(u(HEIGHT))
            .child(play)
            .children(stop)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;

    const REASON: &str = "This sound could not be downloaded.";

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                SoundButton::new("sound", "progress", "Gong", None, "Play Gong")
                    .tooltip(Some(REASON.into()))
                    .disabled(true)
                    .on_play(|_, _, _| {}),
            )
        }
    }

    /// A button with an emoji that can be played and one that cannot.
    struct Pair;

    impl Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(
                    SoundButton::new("ready", "ready-progress", "Bell", Some("🔔".into()), "Bell")
                        .on_play(|_, _, _| {}),
                )
                .child(
                    SoundButton::new(
                        "refused",
                        "refused-progress",
                        "Horn",
                        Some("📯".into()),
                        "Horn",
                    )
                    .tooltip(Some(REASON.into()))
                    .disabled(true)
                    .on_play(|_, _, _| {}),
                )
        }
    }

    #[gpui::test]
    fn a_sound_that_cannot_be_played_is_faded_as_a_whole(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_base::init(cx);
            crate::theme::install(crate::theme::Theme::stone(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Pair);
        cx.run_until_parked();
        assert!(cx.debug_bounds("refused").is_some());
        assert!(cx.debug_bounds("ready").is_some());
        let faded = cx.debug_bounds(selector(faded_name("refused")));
        let button = cx.debug_bounds("refused");
        assert!(
            faded.zip(button).is_some_and(|(faded, button)| {
                faded.size.width > button.size.width * 0.9 && button.contains(&faded.center())
            }),
            "{faded:?} {button:?}"
        );
        assert!(cx.debug_bounds(selector(faded_name("ready"))).is_none());
    }

    /// The pixels of the renderer, on Linux only: there the headless platform can be made on
    /// the thread of a test.
    #[cfg(target_os = "linux")]
    mod drawn {
        use gpui::{
            AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div,
        };

        use super::REASON;
        use crate::ui::SoundButton;

        /// A button without an emoji that can be played above one that cannot, each in a band
        /// of `BAND` pixels on white.
        struct Bands;

        const BAND: f32 = 60.0;

        /// How much darker than white the darkest pixel of a band with a button is at least.
        const DRAWN: u8 = 40;

        impl Render for Bands {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let band = |button: SoundButton| {
                    div()
                        .h(gpui::px(BAND))
                        .w_full()
                        .px(gpui::px(10.0))
                        .flex()
                        .items_center()
                        .child(button)
                };
                div()
                    .size_full()
                    .bg(gpui::white())
                    .child(band(
                        SoundButton::new("ready", "ready-progress", "Bell", None, "Bell")
                            .on_play(|_, _, _| {}),
                    ))
                    .child(band(
                        SoundButton::new("refused", "refused-progress", "Bell", None, "Bell")
                            .tooltip(Some(REASON.into()))
                            .disabled(true)
                            .on_play(|_, _, _| {}),
                    ))
            }
        }

        /// The darkest luminance of the pixels of the band `index`, from 0 to 255.
        fn darkest(image: &image::RgbaImage, index: u32) -> u8 {
            let band = image.height() / 2;
            (index * band..(index + 1) * band)
                .flat_map(|y| (0..image.width()).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let [red, green, blue, _] = image.get_pixel(x, y).0;
                    let luminance =
                        (u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114)
                            / 1000;
                    u8::try_from(luminance).unwrap_or(u8::MAX)
                })
                .min()
                .unwrap_or(u8::MAX)
        }

        /// The renderer draws a sound that cannot be played lighter as a whole: its name, in
        /// the same ink as the name of a sound that can be played, is no longer as dark, and
        /// it is still drawn.
        #[test]
        fn a_sound_that_cannot_be_played_is_drawn_faded() {
            let text_system = gpui_platform::current_platform(true).text_system();
            let mut cx = gpui::HeadlessAppContext::with_platform(
                text_system,
                std::sync::Arc::new(crate::assets::Assets),
                gpui_platform::current_headless_renderer,
            );
            cx.update(crate::app::init).unwrap();
            let window = cx
                .open_window(
                    gpui::size(gpui::px(320.0), gpui::px(BAND * 2.0)),
                    |_, cx| cx.new(|_| Bands),
                )
                .unwrap();
            cx.run_until_parked();
            let image = cx.capture_screenshot(window.into()).unwrap();
            let (ready, refused) = (darkest(&image, 0), darkest(&image, 1));
            assert!(ready < 100, "the name of the sound is drawn: {ready}");
            assert!(
                refused > ready + 60,
                "the darkest pixel of the faded sound is {refused}, of the other {ready}"
            );
            assert!(
                refused < u8::MAX - DRAWN,
                "the faded sound is drawn on its white band: its darkest pixel is {refused}"
            );
        }
    }

    fn selector(name: String) -> &'static str {
        Box::leak(name.into_boxed_str())
    }

    /// The node of the accessibility tree whose label is `label`.
    fn node(cx: &mut VisualTestContext, label: &str) -> serde_json::Value {
        let handle = cx.update(|window, _| window.window_handle());
        assert!(cx.cx.test_window(handle).simulate_a11y_activation());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap_or_default();
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
        tree["nodes"]
            .as_object()
            .and_then(|nodes| {
                nodes
                    .values()
                    .find(|node| node["aria"]["label"].as_str() == Some(label))
                    .cloned()
            })
            .unwrap_or_default()
    }

    #[gpui::test]
    fn a_disabled_sound_button_tells_its_state_and_its_reason(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_base::init(cx);
            crate::theme::install(crate::theme::Theme::stone(), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host);
        let button = node(cx, "Play Gong");
        assert_eq!(
            button["aria"]["disabled"],
            serde_json::json!(true),
            "{button}"
        );
        assert_eq!(
            button["aria"]["description"],
            serde_json::json!(REASON),
            "{button}"
        );
    }
}
