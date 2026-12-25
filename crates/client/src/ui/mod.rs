//! The components that the screens are made of (ADR 0731). Each has one definition here,
//! takes its colours, type and measures from the theme, and carries its own keyboard
//! behaviour: a control is a tab stop, shows a mark while it holds the keyboard focus, and
//! is activated with Enter or Space. A control has a role and a label for the accessibility
//! tree (ADR 0702).

mod action_menu;
mod area;
mod avatar;
mod button;
mod code_text;
mod controls;
mod dialog;
mod field;
mod fit;
mod form_space;
mod held;
pub mod in_view;
mod input_menu;
mod link_menu;
mod marks;
mod menu;
mod menu_button;
mod mosaic;
mod notice;
mod offer;
mod paint_text;
mod panel;
mod pattern;
mod picture;
mod placed;
mod presence;
mod profile;
pub(crate) mod reveal;
pub(crate) use reveal::report as report_focus;
mod rows;
mod scroll;
mod segmented;
mod sound_button;
mod text_targets;
pub(crate) mod tile;
mod tooltip;

use std::sync::Arc;

use gpui::{App, BoxShadow, FocusHandle, FontFeatures, Hsla, Rgba, Styled, Svg, Window, px, svg};

pub use action_menu::{
    ButtonMenu, RowAction, RowMenu, RowMenuPlace, bind_action_menu, bind_button_menu,
    bind_lazy_action_menu, bind_lazy_row_action_menu, bind_row_action_menu, collect_actions,
    row_focus,
};
pub use area::{CENTRED, COVER, KEPT, area, cover};
#[cfg(feature = "test-support")]
pub use area::{record_areas, take_areas};
pub use avatar::Avatar;
pub use button::{Button, ButtonKind};
pub(crate) use code_text::code_text;
#[cfg(feature = "test-support")]
pub use code_text::{CodePaintRecord, PaintedCode, record_painted_code, take_painted_code};
pub use controls::{CheckBox, LevelSlider, SelectBox, Stepper, Tab, TabRow, Toggle, VolumeSlider};
pub use dialog::{Dialog, dialog_footer};
pub use field::{Field, FieldEvent, FieldKind};
pub use fit::Fit;
pub use form_space::{FormSpace, NewRow};
#[cfg(feature = "test-support")]
pub use held::take_unsettled;
pub use held::{Held, MOVED_GUARD, MovedControls, Moves, WAIT_BOUND, held};
pub use input_menu::InputMenu;
pub use link_menu::{CopyToClipboard, LinkMenu, OpenLink};
pub use marks::{
    Badge, CORNER_REACH, Chip, Corner, CornerCount, Flag, FlagKind, RecordingMark, StatusLine,
    place_count, unread_dot,
};
#[cfg(feature = "test-support")]
pub use marks::{DrawnCount, record_counts, take_counts};
pub(crate) use menu::has_focused_menu;
pub use menu::{
    BoundKeys, ContextMenuExt, Menu, MenuItem, MenuPlacement, menu_label, menu_separator,
    set_bound_keys,
};
pub use menu_button::{MENU_ROW, MenuButton, OwnPress};
pub use mosaic::{Mosaic, MosaicKind};
pub use notice::notice_slot;
pub use offer::Offer;
pub(crate) use paint_text::paint_text;
#[cfg(feature = "test-support")]
pub use paint_text::{PaintedText, TextPaintRecord, record_painted_text, take_painted_text};
pub use panel::{Notice, NoticeKind, SectionLabel, SideHeader, StatePanel, WaitBox};
pub use pattern::{Band, BandKind, Meter, selection_mark};
pub use picture::DrawnPicture;
#[cfg(feature = "test-support")]
pub use picture::{PaintRecord, PaintedPicture, record_painted_pictures, take_painted_pictures};
#[cfg(feature = "test-support")]
pub(crate) use placed::placed;
pub(crate) use placed::strip;
pub use placed::{Placed, outside};
#[cfg(feature = "test-support")]
pub use placed::{record_controls, take_controls};
pub use presence::PresenceMark;
pub use profile::{OpenProfile, ProfileAccess, ProfileName};
pub use rows::{
    CategoryHeader, ChannelRow, ChannelState, OCCUPANT_STATUS_LINE, OccupantMark, OccupantRow,
    UnreadSign, WorkspaceRow,
};
pub use scroll::{ScrollArea, scroll_bar};
pub use segmented::Segmented;
pub use sound_button::SoundButton;
pub(crate) use sound_button::sound_sign;
pub use text_targets::TextTargets;
pub use tile::{PersonTile, TileMark, TileSound};
pub use tooltip::{focused_tooltip, tooltip};

use crate::assets::Icon;
use crate::theme::{Theme, Type, u};

/// Text styles and the marks of a keyboard focus, for every element.
pub trait StyleExt: Styled + Sized {
    /// Sets the family, the size, the line height and the weight of a text style.
    fn typeface(self, style: Type, theme: &Theme) -> Self {
        self.font_family(theme.family(style.family))
            .text_size(u(style.size))
            .line_height(u(style.line_height))
            .font_weight(style.weight)
    }

    fn ink(self, colour: Rgba) -> Self {
        self.text_color(Hsla::from(colour))
    }
}

impl<T: Styled> StyleExt for T {}

/// Digits of one width, so that a number that changes does not move the text after it.
pub fn tabular_numerals() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// An icon at a size in design pixels, in one colour. An icon does not take the text colour
/// of its place.
pub fn icon(icon: Icon, size: f32, colour: Rgba) -> Svg {
    svg()
        .path(icon.path())
        .size(u(size))
        .flex_none()
        .text_color(Hsla::from(colour))
}

/// The mark of a keyboard focus around a control.
pub(crate) fn focus_ring(colour: Rgba, width: f32) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(0.0), colour.into()).spread_radius(px(width))]
}

/// The mark of a keyboard focus inside the edge of a row.
pub(crate) fn focus_ring_inside(colour: Rgba, width: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(0.0), colour.into())
            .spread_radius(px(width))
            .inset(),
    ]
}

/// Moves the keyboard focus to the next or the previous control inside a layer that holds
/// the focus. At the last control the focus returns to the first one.
pub(crate) fn move_focus_inside(
    layer: &FocusHandle,
    forward: bool,
    window: &mut Window,
    cx: &mut App,
) {
    // The tab order of the window continues outside the layer: the focus is moved until it
    // is inside again. The bound ends the search in a layer without a control.
    for _ in 0..200 {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if layer.contains_focused(window, cx) && !layer.is_focused(window) {
            return;
        }
    }
    layer.focus(window, cx);
}

/// The line under a raised control.
pub(crate) fn ledge(colour: Rgba) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(1.0), colour.into())]
}

/// The shadow of a layer that floats above the window content.
pub(crate) fn float_shadow(colour: Rgba, offset: f32, blur: f32) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(offset), colour.into()).blur_radius(px(blur))]
}

pub(crate) use profile::role_name;

/// True while a menu of the window holds the keyboard focus (for the window tests).
#[cfg(feature = "test-support")]
pub fn window_has_focused_menu(window: &gpui::Window, cx: &gpui::App) -> bool {
    has_focused_menu(window, cx)
}
