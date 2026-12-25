//! The part of a screen that a share of an application shows on macOS, and how a running
//! stream follows a source that changes its size or its place (ADR 0737, ADR 0738).

use super::listing::Bounds;

/// The levels of the windows that a person works in: ordinary windows (0), floating panels
/// (3) and modal dialogs (8). Menus, tips and the items of the menu bar lie above them. They
/// do not change the area, so that the picture does not change its size with each menu.
const WINDOW_LEVELS: std::ops::RangeInclusive<isize> = 0..=8;
/// A smaller window is a part of an interface that a system or an application draws as a
/// window.
pub(crate) const SMALLEST_WINDOW: f64 = 64.0;

/// A window of the shared application, in points of the arrangement of the screens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placed {
    pub level: isize,
    pub on_screen: bool,
    pub frame: Bounds,
}

/// The part of a screen that a share of an application shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    /// The rectangle in points from the top left corner of the screen, in whole points and
    /// inside the screen: the source rectangle of the stream.
    pub rect: Bounds,
    /// Its size in pixels: the size of the source of the picture.
    pub pixels: (u32, u32),
}

/// The smallest rectangle that holds every window of the application on `screen`, whose
/// points have `scale` pixels. Nothing when no window of the application is on the screen:
/// a running share then keeps the area that it has.
pub(crate) fn application_area(windows: &[Placed], screen: &Bounds, scale: f64) -> Option<Area> {
    let mut edges: Option<(f64, f64, f64, f64)> = None;
    for window in windows {
        let frame = &window.frame;
        if !window.on_screen
            || !WINDOW_LEVELS.contains(&window.level)
            || frame.width < SMALLEST_WINDOW
            || frame.height < SMALLEST_WINDOW
            || frame.overlap(screen) <= 0.0
        {
            continue;
        }
        let left = (frame.x - screen.x).floor().max(0.0);
        let top = (frame.y - screen.y).floor().max(0.0);
        let right = (frame.x + frame.width - screen.x).ceil().min(screen.width);
        let bottom = (frame.y + frame.height - screen.y)
            .ceil()
            .min(screen.height);
        edges = Some(edges.map_or((left, top, right, bottom), |held| {
            (
                held.0.min(left),
                held.1.min(top),
                held.2.max(right),
                held.3.max(bottom),
            )
        }));
    }
    let (left, top, right, bottom) = edges?;
    let rect = Bounds {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    };
    Some(Area {
        rect,
        pixels: (
            (rect.width * scale).round().max(1.0) as u32,
            (rect.height * scale).round().max(1.0) as u32,
        ),
    })
}

/// What the configuration of a running stream was made for. One update runs at a time, and a
/// value that the stream refused is not asked for again until the source has another one.
#[derive(Debug)]
pub(crate) struct Followed<T> {
    configured: T,
    updating: Option<T>,
    refused: Option<T>,
    same: fn(&T, &T) -> bool,
}

impl<T: Clone> Followed<T> {
    pub(crate) fn new(configured: T, same: fn(&T, &T) -> bool) -> Self {
        Self {
            configured,
            updating: None,
            refused: None,
            same,
        }
    }

    /// The source has this value now. True when the stream is to be updated to it; the update
    /// then runs until [`Followed::updated`].
    pub(crate) fn seen(&mut self, value: &T) -> bool {
        let refused = self.refused.as_ref();
        if self.updating.is_some()
            || (self.same)(value, &self.configured)
            || refused.is_some_and(|refused| (self.same)(value, refused))
        {
            return false;
        }
        self.updating = Some(value.clone());
        true
    }

    /// The update that runs has ended.
    pub(crate) fn updated(&mut self, taken: bool) {
        let Some(value) = self.updating.take() else {
            return;
        };
        if taken {
            self.configured = value;
            self.refused = None;
        } else {
            self.refused = Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f64, y: f64, width: f64, height: f64) -> Bounds {
        Bounds {
            x,
            y,
            width,
            height,
        }
    }

    fn window(x: f64, y: f64, width: f64, height: f64) -> Placed {
        Placed {
            level: 0,
            on_screen: true,
            frame: bounds(x, y, width, height),
        }
    }

    /// The case of the report: two applications share a screen in halves, and the picture of
    /// one of them has no black half.
    #[test]
    fn the_area_of_an_application_on_half_a_screen_is_that_half() {
        let screen = bounds(0.0, 0.0, 1920.0, 1080.0);
        let area = application_area(&[window(960.0, 25.0, 960.0, 1055.0)], &screen, 2.0).unwrap();
        assert_eq!(area.rect, bounds(960.0, 25.0, 960.0, 1055.0));
        assert_eq!(area.pixels, (1920, 2110));
        assert_eq!(
            crate::share::Resolution::P1080.fit(area.pixels.0, area.pixels.1),
            (982, 1080)
        );
    }

    #[test]
    fn the_area_is_counted_from_the_corner_of_its_screen_and_ends_at_its_edges() {
        // A screen left of and above the first one.
        let screen = bounds(-1440.0, -200.0, 1440.0, 900.0);
        let area = application_area(&[window(-1500.0, -100.5, 400.0, 300.0)], &screen, 1.0);
        assert_eq!(area.unwrap().rect, bounds(0.0, 99.0, 340.0, 301.0));
        let whole = application_area(&[window(-2000.0, -900.0, 4000.0, 4000.0)], &screen, 1.0);
        assert_eq!(whole.unwrap().rect, bounds(0.0, 0.0, 1440.0, 900.0));
    }

    #[test]
    fn the_area_holds_every_window_and_dialog_and_no_menu() {
        let screen = bounds(0.0, 0.0, 1000.0, 800.0);
        let mut dialog = window(600.0, 300.0, 200.0, 100.0);
        dialog.level = 8;
        let mut menu = window(0.0, 0.0, 200.0, 700.0);
        menu.level = 101;
        let mut below = window(0.0, 0.0, 1000.0, 800.0);
        below.level = -1;
        let mut hidden = window(0.0, 0.0, 1000.0, 800.0);
        hidden.on_screen = false;
        let area = application_area(
            &[
                window(100.0, 100.0, 300.0, 200.0),
                dialog,
                menu,
                below,
                hidden,
                window(0.0, 0.0, 63.0, 500.0),
                window(1000.0, 0.0, 500.0, 500.0),
            ],
            &screen,
            1.0,
        );
        assert_eq!(area.unwrap().rect, bounds(100.0, 100.0, 700.0, 300.0));
        assert_eq!(application_area(&[menu, hidden], &screen, 1.0), None);
        assert_eq!(application_area(&[], &screen, 1.0), None);
    }

    #[test]
    fn a_stream_takes_one_update_at_a_time_and_no_refused_value_twice() {
        let mut followed = Followed::new(1, |one, other| one == other);
        assert!(!followed.seen(&1));
        assert!(followed.seen(&2));
        // The source goes on while the update runs; the value after it is compared again.
        assert!(!followed.seen(&3));
        followed.updated(true);
        assert!(!followed.seen(&2));
        assert!(followed.seen(&3));
        followed.updated(false);
        assert!(!followed.seen(&3));
        assert!(!followed.seen(&2));
        assert!(followed.seen(&4));
        followed.updated(true);
        assert!(followed.seen(&3));
    }
}
