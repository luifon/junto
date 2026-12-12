//! The tile of one person in a call: the avatar on a dark ground, and a plate with the
//! name and the state of the microphone.

use gpui::{
    App, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};

use super::{Avatar, ContextMenuExt, DrawnPicture, Meter, StyleExt, focus_ring_inside, icon};
use crate::assets::Icon;
use crate::theme::{theme, u};

/// What the plate of a tile shows before the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileMark {
    MicrophoneOff,
    MicrophoneHeld,
    SoundOff,
    Sharing,
    HandRaised,
    /// The level of an open microphone, as lit segments of five.
    Level(usize),
}

/// The size of a tile in design pixels: one and a half times the tile of the call strip of
/// the design, which keeps its proportions.
pub const TILE_SIZE: (f32, f32) = (222.0, 126.0);
/// The size of a tile of the strip under a share, as the design draws it.
pub const STRIP_TILE_SIZE: (f32, f32) = (148.0, 84.0);
/// The space between two tiles of the stage.
pub const TILE_GAP: f32 = 8.0;

/// The height that the strip of `count` tiles takes under a focused tile in a stage of
/// `width`, with the gap above it: the strip wraps into as many rows as its tiles need.
pub fn strip_height(count: usize, width: f32) -> f32 {
    let across = strip_across(width);
    let rows = count.div_ceil(across).max(1) as f32;
    rows * STRIP_TILE_SIZE.1 + rows * TILE_GAP
}

/// The tiles of the strip under a focused tile that fit across a stage of `width`.
pub fn strip_across(width: f32) -> usize {
    (((width + TILE_GAP) / (STRIP_TILE_SIZE.0 + TILE_GAP)).floor() as usize).max(1)
}

/// The columns of a grid of `count` tiles and the size of each tile: the largest 16:9 size
/// with which every tile fits in `stage`, with `TILE_GAP` between the tiles, and at least the
/// size of a tile of the strip. Below that size the tiles keep it and the stage scrolls. A
/// wide stage has no more rows than columns and a tall stage no more columns than rows, so
/// two people are side by side in a wide stage.
pub fn grid(count: usize, stage: (f32, f32)) -> (usize, (f32, f32)) {
    let (width, height) = stage;
    let count = count.max(1);
    let wide = width >= height;
    let fitted = (1..=count)
        .filter(|columns| {
            let rows = count.div_ceil(*columns);
            if wide {
                rows <= *columns
            } else {
                *columns <= rows
            }
        })
        .map(|columns| {
            let rows = count.div_ceil(columns);
            let across = (width - TILE_GAP * (columns - 1) as f32) / columns as f32;
            let down = (height - TILE_GAP * (rows - 1) as f32) / rows as f32 * 16.0 / 9.0;
            (columns, across.min(down))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((1, 0.0));
    if fitted.1 < STRIP_TILE_SIZE.0 {
        let columns = ((width + TILE_GAP) / (STRIP_TILE_SIZE.0 + TILE_GAP)).floor() as usize;
        return (columns.clamp(1, count), STRIP_TILE_SIZE);
    }
    let tile = fitted.1.floor();
    (fitted.0, (tile, (tile * 9.0 / 16.0).floor()))
}

/// The sound of the soundboard that the person of a tile plays (ADR 0524).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSound {
    /// The emoji of the sound. Without one the tile shows the general sign of a sound.
    pub emoji: Option<SharedString>,
    /// The part of the names of its badge for a test.
    pub name: SharedString,
}

type MenuHandler = Box<dyn Fn(gpui::Point<gpui::Pixels>, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct PersonTile {
    camera_picture: Option<DrawnPicture>,
    camera_view: Option<(junto_media::calls::Calls, junto_media::engine::Person)>,
    id: ElementId,
    name: SharedString,
    seed: u128,
    picture: Option<std::sync::Arc<gpui::RenderImage>>,
    presence: Option<junto_client_core::protocol::presence::Presence>,
    profile: Option<super::OpenProfile>,
    name_color: Option<junto_client_core::protocol::appearance::RoleColor>,
    speaking: bool,
    sound: Option<TileSound>,
    marks: Vec<TileMark>,
    label: SharedString,
    selector: Option<SharedString>,
    in_strip: bool,
    focused: bool,
    sidebar: bool,
    size: Option<(f32, f32)>,
    on_menu: Option<MenuHandler>,
}

impl PersonTile {
    /// `label` is the name with the state of the person, for the accessibility tree.
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        seed: u128,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            camera_picture: None,
            camera_view: None,
            id: id.into(),
            name: name.into(),
            seed,
            picture: None,
            presence: None,
            profile: None,
            name_color: None,
            speaking: false,
            sound: None,
            marks: Vec::new(),
            label: label.into(),
            selector: None,
            in_strip: false,
            focused: false,
            sidebar: false,
            size: None,
            on_menu: None,
        }
    }

    /// Context triggers provide a window position; the caller owns the menu and its actions.
    pub fn on_menu(
        mut self,
        handler: impl Fn(gpui::Point<gpui::Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_menu = Some(Box::new(handler));
        self
    }

    pub fn camera_view(
        mut self,
        view: Option<(junto_media::calls::Calls, junto_media::engine::Person)>,
    ) -> Self {
        self.camera_view = view;
        self
    }

    pub fn sidebar(mut self, sidebar: bool) -> Self {
        self.sidebar = sidebar;
        self
    }

    /// The size of the tile in a grid that fills the stage (`grid`).
    pub fn size(mut self, size: (f32, f32)) -> Self {
        self.size = Some(size);
        self
    }

    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// The picture of the camera of the person. It covers the avatar.
    pub fn camera_picture(mut self, picture: Option<DrawnPicture>) -> Self {
        self.camera_picture = picture;
        self
    }

    /// The image of the avatar of the person, when the window holds it.
    pub fn profile(mut self, target: super::OpenProfile) -> Self {
        self.profile = Some(target);
        self
    }

    pub fn name_color(
        mut self,
        color: Option<junto_client_core::protocol::appearance::RoleColor>,
    ) -> Self {
        self.name_color = color;
        self
    }

    pub fn presence(mut self, presence: junto_client_core::protocol::presence::Presence) -> Self {
        self.presence = Some(presence);
        self
    }

    pub fn picture(mut self, picture: Option<std::sync::Arc<gpui::RenderImage>>) -> Self {
        self.picture = picture;
        self
    }

    /// The tile of the strip under a share: the size of the design.
    pub fn in_strip(mut self) -> Self {
        self.in_strip = true;
        self
    }

    /// The person speaks: the tile has the bright edge.
    pub fn speaking(mut self, speaking: bool) -> Self {
        self.speaking = speaking;
        self
    }

    /// The person plays a sound: the tile has the blue edge, which wins over the edge of a
    /// person who speaks, and the badge of the sound.
    pub fn sound(mut self, sound: Option<TileSound>) -> Self {
        self.sound = sound;
        self
    }

    pub fn marks(mut self, marks: Vec<TileMark>) -> Self {
        self.marks = marks;
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }
}

impl RenderOnce for PersonTile {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme(cx);
        let colors = theme.colors;
        let (size, avatar) = if self.sidebar {
            ((96.0, 60.0), 28.0)
        } else if let Some(size) = self.size {
            (size, (size.1 * 0.4).clamp(34.0, 128.0))
        } else if self.focused {
            ((480.0, 270.0), 51.0)
        } else if self.in_strip {
            (STRIP_TILE_SIZE, 34.0)
        } else {
            (TILE_SIZE, 51.0)
        };
        if let Some((calls, id)) = self.camera_view {
            let scale = f32::from(window.rem_size()) / 16.0 * window.scale_factor();
            calls.set_camera_view(
                id,
                (
                    (size.0 * scale).ceil() as u32,
                    (size.1 * scale).ceil() as u32,
                ),
            );
        }
        let marks = self.marks.into_iter().map(|mark| match mark {
            TileMark::MicrophoneOff => {
                icon(Icon::MicrophoneOff, 13.0, colors.plate_warning).into_any_element()
            }
            TileMark::MicrophoneHeld => {
                icon(Icon::MicrophoneHeld, 13.0, colors.plate_warning).into_any_element()
            }
            TileMark::SoundOff => {
                icon(Icon::PhonesOff, 13.0, colors.plate_warning).into_any_element()
            }
            TileMark::Sharing => icon(Icon::Screen, 13.0, colors.ochre).into_any_element(),
            TileMark::HandRaised => icon(Icon::Hand, 13.0, colors.ochre).into_any_element(),
            TileMark::Level(lit) => Meter::plate(lit).into_any_element(),
        });
        let focus_id = self.id.clone();
        div()
            .id(self.id)
            .role(Role::ListItem)
            .aria_label(self.label)
            .when_some(self.selector, |tile, selector| {
                tile.debug_selector(move || selector.to_string())
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(u(size.0))
            .h(u(size.1))
            .overflow_hidden()
            .rounded(u(theme.metrics.radius))
            .bg(Hsla::from(colors.basalt_2))
            .map(|tile| {
                if self.sound.is_some() {
                    // A test reads that the edge of the tile is the one of a sound.
                    #[cfg(feature = "test-support")]
                    let tile = tile.children(self.sound.as_ref().map(|sound| {
                        let ring = format!("call-tile-sound-ring:{}", sound.name);
                        div().debug_selector(move || ring).absolute().size_0()
                    }));
                    tile.border_2().border_color(Hsla::from(colors.soundboard))
                } else if self.speaking {
                    tile.border_2()
                        .border_color(Hsla::from(colors.olive_bright))
                } else {
                    tile.border_1().border_color(Hsla::from(colors.basalt_rule))
                }
            })
            .when_some(self.on_menu, |tile, open| {
                let focus = super::reveal::handle(&focus_id, window, cx);
                let bounds =
                    std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::<gpui::Pixels>::default()));
                let measured = bounds.clone();
                let ring = focus_ring_inside(colors.ochre, theme.metrics.focus_ring);
                tile.track_focus(&focus)
                    .children(super::reveal::report(&focus, window))
                    .focus_visible(move |style| style.shadow(ring))
                    .on_context_menu(move |window, cx| {
                        let at = if window.last_input_was_keyboard() {
                            let bounds = bounds.get();
                            gpui::point(bounds.left(), bounds.bottom())
                        } else {
                            window.mouse_position()
                        };
                        focus.focus(window, cx);
                        open(at, window, cx);
                    })
                    .child(
                        gpui::canvas(move |bounds, _, _| measured.set(bounds), |_, (), _, _| ())
                            .absolute()
                            .inset_0(),
                    )
            })
            .child(
                div().mb(u(16.0)).child(
                    Avatar::new(self.seed, avatar)
                        .image(self.picture)
                        .when_some(self.profile, |avatar, target| avatar.profile(target)),
                ),
            )
            .when_some(self.camera_picture, |tile, picture| {
                tile.child(div().absolute().size_full().child(picture.element()))
            })
            .when_some(self.sound, |tile, sound| {
                let badge = format!("call-tile-sound:{}", sound.name);
                let sign = format!("call-tile-sound-sign:{}", sound.name);
                tile.child(
                    div()
                        .debug_selector(move || badge)
                        .absolute()
                        .top(u(4.0))
                        .right(u(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_w(u(24.0))
                        .h(u(24.0))
                        .px(u(4.0))
                        .rounded(u(theme.metrics.radius_small))
                        .bg(Hsla::from(colors.soundboard))
                        .typeface(theme.types.small, &theme)
                        .map(|badge| match sound.emoji {
                            Some(emoji) => badge.child(
                                crate::emoji::Drawings::current(cx)
                                    .shown(&emoji)
                                    .styled(Hsla::from(colors.on_soundboard)),
                            ),
                            None => badge.child(div().debug_selector(move || sign).child(icon(
                                Icon::Speaker,
                                14.0,
                                colors.on_soundboard,
                            ))),
                        }),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(u(4.0))
                    .bottom(u(4.0))
                    .max_w(u(size.0 - 10.0))
                    .flex()
                    .items_center()
                    .gap(u(6.0))
                    .h(u(21.0))
                    .px(u(6.0))
                    .rounded(u(theme.metrics.radius_small))
                    .bg(Hsla::from(colors.plate))
                    .typeface(theme.types.small, &theme)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .ink(colors.bone)
                    .whitespace_nowrap()
                    .children(marks)
                    .children(self.presence.map(|presence| {
                        super::PresenceMark::new(presence, 9.).background(colors.plate)
                    }))
                    .child(match self.profile {
                        Some(target) => div()
                            .debug_selector(move || format!("tile-profile-name:{}", self.seed))
                            .child(
                                super::ProfileName::new("person-name", self.name, target).color(
                                    self.name_color
                                        .map(|color| crate::theme::role_ink(color, colors.plate)),
                                ),
                            )
                            .into_any_element(),
                        None => div()
                            .min_w_0()
                            .truncate()
                            .child(self.name)
                            .into_any_element(),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_strip_reserves_each_row_that_its_tiles_wrap_into() {
        let row = super::STRIP_TILE_SIZE.1 + super::TILE_GAP;
        // Four tiles of 148 with gaps of 8 fit in 620: one row; five need two.
        assert_eq!(super::strip_height(4, 620.0), row);
        assert_eq!(super::strip_height(5, 620.0), 2.0 * row);
        assert_eq!(super::strip_height(9, 620.0), 3.0 * row);
        // A stage narrower than one tile still has one tile per row.
        assert_eq!(super::strip_height(2, 100.0), 2.0 * row);
    }

    use super::*;

    fn fits(count: usize, stage: (f32, f32)) {
        let (columns, (width, height)) = grid(count, stage);
        let rows = count.div_ceil(columns);
        assert!(columns as f32 * width + TILE_GAP * (columns - 1) as f32 <= stage.0);
        assert!(rows as f32 * height + TILE_GAP * (rows - 1) as f32 <= stage.1);
        assert!((width / height - 16.0 / 9.0).abs() < 0.02);
    }

    #[test]
    fn the_tiles_fill_the_stage_with_the_largest_size_that_fits() {
        for stage in [(1176.0, 746.0), (656.0, 380.0)] {
            for count in [1, 2, 4, 9] {
                fits(count, stage);
            }
        }
        // One person: the width of the stage.
        assert_eq!(grid(1, (1176.0, 746.0)), (1, (1176.0, 661.0)));
        // Two people side by side, each about half of the width.
        assert_eq!(grid(2, (1176.0, 746.0)), (2, (584.0, 328.0)));
        // Four people in two rows of two.
        assert_eq!(grid(4, (1176.0, 746.0)), (2, (584.0, 328.0)));
        // Nine people in three rows of three.
        assert_eq!(grid(9, (1176.0, 746.0)), (3, (386.0, 217.0)));
        // A small stage: one person limited by the height, two side by side.
        assert_eq!(grid(1, (656.0, 380.0)), (1, (656.0, 369.0)));
        assert_eq!(grid(2, (656.0, 380.0)), (2, (324.0, 182.0)));
        assert_eq!(grid(4, (656.0, 380.0)), (2, (324.0, 182.0)));
        assert_eq!(grid(9, (656.0, 380.0)), (3, (213.0, 119.0)));
        // A tall stage: two people one above the other.
        assert_eq!(grid(2, (400.0, 700.0)), (1, (400.0, 225.0)));
    }

    #[test]
    fn many_tiles_keep_the_size_of_the_strip_and_the_stage_scrolls() {
        assert_eq!(grid(40, (656.0, 380.0)), (4, STRIP_TILE_SIZE));
        assert_eq!(grid(3, (100.0, 380.0)), (1, STRIP_TILE_SIZE));
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use gpui::{
        Context, Entity, FocusHandle, Modifiers, MouseButton, ParentElement, Pixels, Point, Render,
        TestAppContext, VisualTestContext, point,
    };
    use gpui_base::FocusTrapElement as _;

    struct Host {
        root: FocusHandle,
        opened: Vec<Point<Pixels>>,
        parent: usize,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let open =
                cx.listener(|this, position: &Point<Pixels>, _, _| this.opened.push(*position));
            div()
                .id("tile-parent")
                .size_full()
                .focus_trap("tile-host", &self.root)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, _| this.parent += 1),
                )
                .child(
                    PersonTile::new("menu-tile", "Rin", 17, "Rin, microphone off")
                        .selector("menu-tile")
                        .on_menu(move |position, window, cx| open(&position, window, cx)),
                )
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..50 {
            cx.run_until_parked();
            if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                cx.run_until_parked();
                return;
            }
        }
        panic!("tile menu test did not settle");
    }

    #[gpui::test]
    fn a_tile_context_trigger_consumes_the_pointer_and_has_a_keyboard_target(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_base::init(cx);
            crate::theme::install(crate::theme::Theme::stone(), cx);
        });
        let (host, cx): (Entity<Host>, _) = cx.add_window_view(|_, cx| Host {
            root: cx.focus_handle(),
            opened: Vec::new(),
            parent: 0,
        });
        let root = host.read_with(cx, |host, _| host.root.clone());
        cx.update(|window, cx| root.focus(window, cx));
        settle(cx);
        let at = cx.debug_bounds("menu-tile").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(
            host.read_with(cx, |host, _| (host.opened.clone(), host.parent)),
            (vec![at], 0)
        );
        cx.simulate_keystrokes("tab");
        settle(cx);
        for key in ["menu", "shift-f10"] {
            cx.simulate_keystrokes(key);
            settle(cx);
        }
        let opened = host.read_with(cx, |host, _| host.opened.clone());
        assert_eq!(opened.len(), 3);
        let bounds = cx.debug_bounds("menu-tile").unwrap();
        for at in &opened[1..] {
            assert!(bounds.contains(at) || *at == point(bounds.left(), bounds.bottom()));
        }
    }
}
