//! The part of a screen that a share of an application shows on macOS, and how a running
//! stream follows a source that changes its size or its place (ADR 0737, ADR 0738).

use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use super::listing::Bounds;

/// The levels of the windows that a person works in: ordinary windows (0), floating panels
/// (3) and modal dialogs (8). Menus, tips and the items of the menu bar lie above them. They
/// do not change the area, so that the picture does not change its size with each menu.
const WINDOW_LEVELS: std::ops::RangeInclusive<isize> = 0..=8;
/// A smaller window is a part of an interface that a system or an application draws as a
/// window.
pub(crate) const SMALLEST_WINDOW: f64 = 64.0;

/// The time from one answer about the windows of a shared application to the next request.
pub(crate) const READ_INTERVAL: Duration = Duration::from_millis(500);
/// A request for the windows, or an update of a stream, whose answer has not come after this
/// time is given up. The next one does not wait for it.
pub(crate) const ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// A value that the stream refused is tried again after this time, when the source still has
/// it.
pub(crate) const RETRY_PAUSE: Duration = Duration::from_secs(5);
/// One follower writes at most one line in this time about updates without success.
pub(crate) const LOG_PAUSE: Duration = Duration::from_secs(60);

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

/// The requests for one changing answer of the system, one at a time. The answer to a request
/// that was given up reaches nobody: each request has a channel of its own.
#[derive(Debug)]
pub(crate) struct Reads<T> {
    /// The request that runs, and when it was made.
    waiting: Option<(oneshot::Receiver<T>, Instant)>,
    next: Instant,
}

impl<T> Reads<T> {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            waiting: None,
            next: now + READ_INTERVAL,
        }
    }

    /// Takes the answer that has come. Makes the next request with `ask` when it is time for
    /// it, or when the request that runs has no answer after [`ANSWER_LIMIT`].
    pub(crate) fn turn(
        &mut self,
        now: Instant,
        ask: impl FnOnce() -> oneshot::Receiver<T>,
    ) -> Option<T> {
        if let Some((waiting, since)) = &mut self.waiting {
            match waiting.try_recv() {
                Ok(answer) => {
                    self.waiting = None;
                    self.next = now + READ_INTERVAL;
                    return Some(answer);
                }
                Err(TryRecvError::Closed) => {
                    self.waiting = None;
                    self.next = now + READ_INTERVAL;
                    return None;
                }
                Err(TryRecvError::Empty) if now.duration_since(*since) < ANSWER_LIMIT => {
                    return None;
                }
                Err(TryRecvError::Empty) => self.next = now,
            }
        }
        if now >= self.next {
            self.waiting = Some((ask(), now));
        }
        None
    }
}

/// An update that [`Followed::seen`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Update {
    /// Names the update in its answer ([`Followed::updated`]).
    pub generation: u64,
    /// The update before it was given up without an answer, and a line of the log is due.
    pub tell_unanswered: bool,
}

/// What the configuration of a running stream was made for. One update runs at a time. An
/// update without an answer is given up, and its late answer changes nothing. A value that
/// the stream refused is tried again after a pause.
#[derive(Debug)]
pub(crate) struct Followed<T> {
    /// Nothing after an update that was given up: whether the stream took it is not known.
    configured: Option<T>,
    updating: Option<(u64, T, Instant)>,
    refused: Option<(T, Instant)>,
    generation: u64,
    told: Option<Instant>,
    same: fn(&T, &T) -> bool,
}

impl<T: Clone> Followed<T> {
    pub(crate) fn new(configured: T, same: fn(&T, &T) -> bool) -> Self {
        Self {
            configured: Some(configured),
            updating: None,
            refused: None,
            generation: 0,
            told: None,
            same,
        }
    }

    /// The source has this value at `now`. Returns the update to make when the stream is to
    /// be given it.
    pub(crate) fn seen(&mut self, value: &T, now: Instant) -> Option<Update> {
        let mut unanswered = false;
        if let Some((_, _, since)) = &self.updating {
            if now.duration_since(*since) < ANSWER_LIMIT {
                return None;
            }
            self.updating = None;
            self.configured = None;
            self.refused = None;
            unanswered = true;
        }
        let configured = self.configured.as_ref();
        if configured.is_some_and(|configured| (self.same)(value, configured)) {
            return None;
        }
        if let Some((refused, since)) = &self.refused
            && (self.same)(value, refused)
            && now.duration_since(*since) < RETRY_PAUSE
        {
            return None;
        }
        self.generation += 1;
        self.updating = Some((self.generation, value.clone(), now));
        Some(Update {
            generation: self.generation,
            tell_unanswered: unanswered && self.tells(now),
        })
    }

    /// The answer to an update. Returns whether a line of the log about a refusal is due. The
    /// answer to an update that was given up changes nothing.
    pub(crate) fn updated(&mut self, generation: u64, taken: bool, now: Instant) -> bool {
        let Some((_, value, _)) = self
            .updating
            .take_if(|(running, _, _)| *running == generation)
        else {
            return false;
        };
        if taken {
            self.configured = Some(value);
            self.refused = None;
            return false;
        }
        self.refused = Some((value, now));
        self.tells(now)
    }

    fn tells(&mut self, now: Instant) -> bool {
        let due = (self.told).is_none_or(|told| now.duration_since(told) >= LOG_PAUSE);
        if due {
            self.told = Some(now);
        }
        due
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

    fn followed(now: Instant) -> (Followed<i32>, impl Fn(u64) -> Instant) {
        let followed = Followed::new(1, |one: &i32, other: &i32| one == other);
        (followed, move |milliseconds| {
            now + Duration::from_millis(milliseconds)
        })
    }

    #[test]
    fn a_stream_takes_one_update_at_a_time() {
        let (mut followed, at) = followed(Instant::now());
        assert_eq!(followed.seen(&1, at(0)), None);
        let first = followed.seen(&2, at(0)).unwrap();
        // The source goes on while the update runs; the value after it is compared again.
        assert_eq!(followed.seen(&3, at(100)), None);
        assert!(!followed.updated(first.generation, true, at(200)));
        assert_eq!(followed.seen(&2, at(300)), None);
        assert!(followed.seen(&3, at(300)).is_some());
    }

    #[test]
    fn a_refused_value_is_tried_again_after_a_pause_and_another_one_at_once() {
        let (mut followed, at) = followed(Instant::now());
        let first = followed.seen(&2, at(0)).unwrap();
        followed.updated(first.generation, false, at(100));
        assert_eq!(followed.seen(&2, at(5_099)), None);
        // The stream still has the value before the refused one.
        assert_eq!(followed.seen(&1, at(5_099)), None);
        let again = followed.seen(&2, at(5_100)).unwrap();
        followed.updated(again.generation, false, at(5_200));
        let other = followed.seen(&3, at(5_300)).unwrap();
        followed.updated(other.generation, true, at(5_400));
        assert!(followed.seen(&2, at(5_500)).is_some());
    }

    #[test]
    fn an_update_without_an_answer_is_given_up_and_its_late_answer_changes_nothing() {
        let (mut followed, at) = followed(Instant::now());
        let lost = followed.seen(&2, at(0)).unwrap();
        assert_eq!(followed.seen(&3, at(4_999)), None);
        let next = followed.seen(&3, at(5_000)).unwrap();
        // The late answer neither ends the update that runs nor states its value.
        followed.updated(lost.generation, true, at(5_100));
        assert_eq!(followed.seen(&4, at(5_200)), None);
        followed.updated(next.generation, true, at(5_300));
        followed.updated(lost.generation, false, at(5_400));
        assert_eq!(followed.seen(&3, at(5_500)), None);
        assert!(followed.seen(&2, at(5_500)).is_some());
    }

    /// The stream may have taken the update that was given up, so the value from before it is
    /// set again.
    #[test]
    fn a_source_that_went_back_during_a_lost_update_is_set_again() {
        let (mut followed, at) = followed(Instant::now());
        followed.seen(&2, at(0)).unwrap();
        assert_eq!(followed.seen(&1, at(1_000)), None);
        assert!(followed.seen(&1, at(5_000)).is_some());
    }

    #[test]
    fn updates_without_success_write_one_line_a_minute() {
        let (mut followed, at) = followed(Instant::now());
        let mut lines = Vec::new();
        for second in (0..120).step_by(5) {
            let update = followed.seen(&2, at(second * 1_000)).unwrap();
            // Every other update has no answer.
            let refused =
                second % 10 == 0 && followed.updated(update.generation, false, at(second * 1_000));
            if update.tell_unanswered || refused {
                lines.push(second);
            }
        }
        assert_eq!(lines, [0, 60]);
    }

    #[test]
    fn a_request_without_an_answer_is_given_up_and_its_late_answer_is_not_read() {
        let now = Instant::now();
        let at = |milliseconds| now + Duration::from_millis(milliseconds);
        let mut reads = Reads::new(now);
        let (lost, first) = oneshot::channel();
        assert_eq!(reads.turn(at(499), || unreachable!("too early")), None);
        assert_eq!(reads.turn(at(500), || first), None);
        assert_eq!(reads.turn(at(5_499), || unreachable!("one runs")), None);
        let (answer, second) = oneshot::channel();
        assert_eq!(reads.turn(at(5_500), || second), None);
        assert!(lost.send(1).is_err(), "nobody waits for the late answer");
        assert_eq!(reads.turn(at(5_600), || unreachable!("one runs")), None);
        answer.send(2).unwrap();
        assert_eq!(reads.turn(at(5_700), || unreachable!()), Some(2));
        assert_eq!(reads.turn(at(6_199), || unreachable!("too early")), None);
        // A request that ends without an answer is followed by another one.
        let (ended, third) = oneshot::channel::<i32>();
        assert_eq!(reads.turn(at(6_200), || third), None);
        drop(ended);
        assert_eq!(reads.turn(at(6_300), || unreachable!()), None);
        let (_held, fourth) = oneshot::channel();
        let mut asked = false;
        reads.turn(at(6_800), || {
            asked = true;
            fourth
        });
        assert!(asked);
    }
}
