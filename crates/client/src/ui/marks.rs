//! Small marks that state a count or a state: badge, dot, chip, flag, the recording mark
//! and the status line of a server.

use gpui::{
    App, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div,
    prelude::FluentBuilder,
};

use super::{StyleExt, icon};
use crate::assets::Icon;
use crate::theme::{theme, u};

/// A count on terracotta, such as the number of mentions of a channel, with the icon of
/// what it counts when the place holds more than one kind of count.
#[derive(IntoElement)]
pub struct Badge {
    text: SharedString,
    icon: Option<Icon>,
}

impl Badge {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            icon: None,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(u(3.0))
            .h(u(18.0))
            .min_w(u(28.0))
            .px(u(5.0))
            .rounded(u(theme.metrics.radius))
            .bg(Hsla::from(theme.colors.terracotta))
            .typeface(theme.types.small_strong, &theme)
            .line_height(u(18.0))
            .ink(theme.colors.on_terracotta)
            .when_some(self.icon, |badge, shown| {
                badge.child(icon(shown, 12.0, theme.colors.on_terracotta))
            })
            .child(super::paint_text(self.text, None))
    }
}

/// A count at the corner of a control, such as the notices that the person has not read
/// on the button that opens them. A count at a corner is placed with [`place_count`], the one
/// rule for every such count (ADR 0703): it lies inside the bounds of the element that places
/// it, so that the control keeps room for it in the layout, no border or neighbour of the
/// control is drawn over it, and no container that clips its children cuts it. A count in the
/// flow of a row, such as the count of a tab, is inside its row. A test build records where
/// each count is drawn ([`record_counts`]), and `junto-screens` checks every one.
#[derive(IntoElement)]
pub struct CornerCount {
    text: SharedString,
    owner: Option<Owner>,
}

/// Where the element that places a count was drawn, for the record of a test build.
type Owner = std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>;

/// How far a count at the corner of a button reaches past the corner of the frame of the
/// button, up and to the right.
pub const CORNER_REACH: f32 = 6.0;

/// A corner of the element that places a count, with the distances of the count from its two
/// edges in pixels of the design, which are 0 or more.
#[derive(Debug, Clone, Copy)]
pub enum Corner {
    TopRight { top: f32, right: f32 },
    BottomRight { bottom: f32, right: f32 },
}

/// Places a count at a corner of `owner`, inside its bounds (ADR 0703). `selector` names the
/// count for the window tests.
pub fn place_count<E: ParentElement + Styled>(
    owner: E,
    text: impl Into<SharedString>,
    corner: Corner,
    selector: impl Fn() -> String + 'static,
) -> E {
    use gpui::InteractiveElement as _;
    let place = std::rc::Rc::new(std::cell::Cell::new(None));
    let at = match corner {
        Corner::TopRight { top, right } => div().absolute().top(u(top)).right(u(right)),
        Corner::BottomRight { bottom, right } => div().absolute().bottom(u(bottom)).right(u(right)),
    };
    owner
        .relative()
        .children(owner_record(&place))
        .child(at.debug_selector(selector).child(CornerCount {
            text: text.into(),
            owner: Some(place),
        }))
}

/// Records where the element that places a count was drawn, in a test build.
fn owner_record(place: &Owner) -> Option<gpui::AnyElement> {
    #[cfg(feature = "test-support")]
    {
        let place = place.clone();
        Some(
            gpui::canvas(
                move |bounds, _, _| place.set(Some(bounds)),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
    #[cfg(not(feature = "test-support"))]
    {
        let _ = place;
        None
    }
}

/// A count as a drawing placed it, with the part of the window in which it can be seen and
/// the bounds of the element that placed it at its corner.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnCount {
    pub text: SharedString,
    pub bounds: gpui::Bounds<gpui::Pixels>,
    pub clip: gpui::Bounds<gpui::Pixels>,
    /// Absent for a count in the flow of a row.
    pub owner: Option<gpui::Bounds<gpui::Pixels>>,
    /// The colour of the circle and of its digits.
    pub fill: gpui::Rgba,
    pub ink: gpui::Rgba,
}

#[cfg(feature = "test-support")]
mod record {
    use std::cell::RefCell;

    use super::DrawnCount;

    thread_local! {
        static COUNTS: RefCell<Option<Vec<DrawnCount>>> = const { RefCell::new(None) };
    }

    pub(super) fn push(count: DrawnCount) {
        COUNTS.with(|counts| {
            if let Some(counts) = counts.borrow_mut().as_mut() {
                counts.push(count);
            }
        });
    }

    /// From now on the drawings of this thread record their corner counts.
    pub fn record_counts() {
        COUNTS.with(|counts| *counts.borrow_mut() = Some(Vec::new()));
    }

    /// The counts that the drawings recorded since [`record_counts`]; the recording ends.
    pub fn take_counts() -> Vec<DrawnCount> {
        COUNTS.with(|counts| counts.borrow_mut().take().unwrap_or_default())
    }
}

#[cfg(feature = "test-support")]
pub use record::{record_counts, take_counts};

impl CornerCount {
    /// A count in the flow of a row; a count at a corner is placed with [`place_count`].
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            owner: None,
        }
    }
}

impl RenderOnce for CornerCount {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(u(16.0))
            .min_w(u(16.0))
            .px(u(4.0))
            .rounded_full()
            .bg(Hsla::from(theme.colors.terracotta))
            .typeface(theme.types.small_strong, &theme)
            .text_size(u(11.0))
            .line_height(u(16.0))
            .ink(theme.colors.on_terracotta)
            .children(drawn(&self.text, self.owner, &theme))
            .child(super::paint_text(self.text, None))
    }
}

/// Records the place of the count that holds it, in a test build. The element that placed
/// the count has recorded its own place before, since it is laid out first.
fn drawn(
    text: &SharedString,
    owner: Option<Owner>,
    theme: &crate::theme::Theme,
) -> Option<gpui::AnyElement> {
    #[cfg(feature = "test-support")]
    {
        let (text, fill, ink) = (
            text.clone(),
            Hsla::from(theme.colors.terracotta).to_rgb(),
            Hsla::from(theme.colors.on_terracotta).to_rgb(),
        );
        Some(
            gpui::canvas(
                move |bounds, window, _| {
                    record::push(DrawnCount {
                        text,
                        bounds,
                        clip: window.content_mask().bounds,
                        owner: owner.as_ref().and_then(|owner| owner.get()),
                        fill,
                        ink,
                    });
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
    #[cfg(not(feature = "test-support"))]
    {
        let _ = (text, owner, theme);
        None
    }
}

/// The sign of something new without a count.
pub fn unread_dot(cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .size(u(8.0))
        .rounded_full()
        .bg(Hsla::from(theme(cx).colors.terracotta))
}

/// A short fact in a frame, such as "Server found".
#[derive(IntoElement)]
pub struct Chip {
    text: SharedString,
    icon: Option<Icon>,
    color: Option<junto_client_core::protocol::appearance::RoleColor>,
}

impl Chip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            icon: None,
            color: None,
        }
    }

    pub fn role_color(
        mut self,
        color: Option<junto_client_core::protocol::appearance::RoleColor>,
    ) -> Self {
        self.color = color;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(5.0))
            .h(u(20.0))
            .px(u(6.0))
            .rounded(u(theme.metrics.radius_small))
            .border_1()
            .border_color(Hsla::from(theme.colors.rule_soft))
            .bg(Hsla::from(theme.colors.plaster))
            .typeface(theme.types.small_strong, &theme)
            .ink(self.color.map_or(theme.colors.ink_2, |color| {
                crate::theme::role_ink(color, theme.colors.plaster)
            }))
            .whitespace_nowrap()
            .when_some(self.icon, |chip, shown| {
                chip.child(icon(shown, 12.0, theme.colors.ink_2))
            })
            .child(super::paint_text(self.text, None))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagKind {
    /// A warning that passes: ochre.
    Warning,
    /// An error: the cinnabar wash.
    Error,
}

/// A state of the place that a person must notice.
#[derive(IntoElement)]
pub struct Flag {
    kind: FlagKind,
    text: SharedString,
    icon: Option<Icon>,
    shrinks: bool,
}

impl Flag {
    pub fn new(kind: FlagKind, text: impl Into<SharedString>) -> Self {
        Self {
            kind,
            text: text.into(),
            icon: None,
            shrinks: false,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The flag gets narrower than its text where the place is too narrow, and its text
    /// ends with an ellipsis.
    pub fn shrinks(mut self) -> Self {
        self.shrinks = true;
        self
    }
}

impl RenderOnce for Flag {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let flag = div()
            .flex()
            .map(|flag| {
                if self.shrinks {
                    flag.min_w_0().overflow_hidden()
                } else {
                    flag.flex_none()
                }
            })
            .items_center()
            .gap(u(6.0))
            .h(u(28.0))
            .px(u(9.0))
            .rounded(u(theme.metrics.radius))
            .typeface(theme.types.control_strong, &theme)
            .text_size(u(13.5))
            .whitespace_nowrap();
        let text = match self.kind {
            FlagKind::Warning => colors.ink,
            FlagKind::Error => colors.cinnabar_ink,
        };
        match self.kind {
            FlagKind::Warning => flag.bg(Hsla::from(colors.ochre)),
            FlagKind::Error => flag
                .bg(Hsla::from(colors.cinnabar_wash))
                .border_1()
                .border_color(Hsla::from(colors.cinnabar_wash_rule)),
        }
        .ink(text)
        .when_some(self.icon, |flag, shown| {
            flag.child(div().flex_none().child(icon(shown, 15.0, text)))
        })
        .map(|flag| {
            if self.shrinks {
                flag.child(div().min_w_0().truncate().child(self.text))
            } else {
                flag.child(self.text)
            }
        })
    }
}

/// The mark of a call that is recorded: a red dot and "REC".
#[derive(IntoElement)]
pub struct RecordingMark {
    text: SharedString,
}

impl RecordingMark {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl RenderOnce for RecordingMark {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(u(4.0))
            .typeface(theme.types.mono_mark, &theme)
            .ink(theme.colors.cinnabar)
            .child(
                div()
                    .flex_none()
                    .size(u(8.0))
                    .rounded_full()
                    .bg(Hsla::from(theme.colors.cinnabar)),
            )
            .child(self.text)
    }
}

/// The line under the name of a server in the server book that states what the server is
/// to this device now.
#[derive(IntoElement)]
pub struct StatusLine {
    text: SharedString,
    icon: Option<Icon>,
}

impl StatusLine {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            icon: None,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl RenderOnce for StatusLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .flex()
            .items_center()
            .gap(u(5.0))
            .typeface(theme.types.small, &theme)
            .line_height(u(15.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .ink(theme.colors.bone_2)
            .whitespace_nowrap()
            .when_some(self.icon, |line, shown| {
                line.child(icon(shown, 12.0, theme.colors.bone_2))
            })
            .child(div().min_w_0().truncate().child(self.text))
    }
}
