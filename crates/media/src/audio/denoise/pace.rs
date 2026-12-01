//! Whether the microphone keeps up with the network of strong noise suppression (ADR 0733). A
//! frame of the network reads all of its weights, so its time depends on what else the machine
//! does with its memory. When the frames come too late, the network pauses.

use std::time::Duration;

/// The time that the device gives for a frame.
const FRAME: Duration = Duration::from_millis(10);

/// The frames over which the late time is added up: 2 s.
pub(super) const WINDOW: usize = 200;

/// The late time of the frames of `WINDOW` together from which the network pauses.
const BEHIND: Duration = Duration::from_millis(100);

/// The frames for which the network pauses: 30 s.
pub(super) const PAUSE: usize = 3000;

/// After so many fallbacks the network stays paused.
const FALLBACKS: u32 = 3;

/// What the frames of the window took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Behind {
    /// How late the frames were together.
    pub(super) time: Duration,
    pub(super) late_frames: usize,
    pub(super) longest: Duration,
    /// The fallbacks since Strong was chosen, with this one.
    pub(super) fallbacks: u32,
    /// The network is not tried again by itself.
    pub(super) last: bool,
}

pub(super) struct Pace {
    /// The times of the last frames, the oldest one at `next`.
    times: [Duration; WINDOW],
    next: usize,
    fallbacks: u32,
    /// The frames of the pause that passed, while the network is paused.
    paused: Option<usize>,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            times: [Duration::ZERO; WINDOW],
            next: 0,
            fallbacks: 0,
            paused: None,
        }
    }
}

impl Pace {
    pub(super) fn paused(&self) -> bool {
        self.paused.is_some()
    }

    pub(super) fn fallbacks(&self) -> u32 {
        self.fallbacks
    }

    /// Takes the time of a frame in which the network ran. It pauses the network and gives the
    /// figures when the frames came too late.
    pub(super) fn took(&mut self, time: Duration) -> Option<Behind> {
        if self.paused() {
            return None;
        }
        self.times[self.next] = time;
        self.next = (self.next + 1) % WINDOW;
        let late = || self.times.iter().map(|time| time.saturating_sub(FRAME));
        let behind = late().sum();
        if behind <= BEHIND {
            return None;
        }
        let late_frames = late().filter(|late| !late.is_zero()).count();
        let longest = self.times.iter().copied().max().unwrap_or_default();
        self.fallbacks += 1;
        self.paused = Some(0);
        self.times = [Duration::ZERO; WINDOW];
        Some(Behind {
            time: behind,
            late_frames,
            longest,
            fallbacks: self.fallbacks,
            last: self.fallbacks >= FALLBACKS,
        })
    }

    /// A frame passed without the network. Whether the pause ends with it.
    pub(super) fn rested(&mut self) -> bool {
        let Some(frames) = &mut self.paused else {
            return false;
        };
        *frames += 1;
        if *frames < PAUSE || self.fallbacks >= FALLBACKS {
            return false;
        }
        self.paused = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_TIME: Duration = Duration::from_millis(9);

    fn late(ms: u64) -> Duration {
        FRAME + Duration::from_millis(ms)
    }

    #[test]
    fn the_network_pauses_when_the_frames_of_two_seconds_are_late_by_more_than_100_ms() {
        let mut pace = Pace::default();
        for _ in 0..1000 {
            assert_eq!(pace.took(ON_TIME), None);
        }
        // Exactly 100 ms.
        for _ in 0..20 {
            assert_eq!(pace.took(late(5)), None);
        }
        assert_eq!(
            pace.took(late(1)),
            Some(Behind {
                time: Duration::from_millis(101),
                late_frames: 21,
                longest: late(5),
                fallbacks: 1,
                last: false,
            })
        );
        assert!(pace.paused());
    }

    #[test]
    fn late_frames_of_more_than_two_seconds_ago_do_not_count() {
        let mut pace = Pace::default();
        for _ in 0..50 {
            assert_eq!(pace.took(late(90)), None);
            for _ in 0..WINDOW - 1 {
                assert_eq!(pace.took(ON_TIME), None);
            }
        }
        // A frame that is early does not make up for a late one.
        assert_eq!(pace.took(late(90)), None);
        for _ in 0..WINDOW / 2 {
            assert_eq!(pace.took(Duration::ZERO), None);
        }
        assert!(pace.took(late(11)).is_some());
    }

    #[test]
    fn the_network_is_tried_again_after_30_s_and_not_after_the_third_fallback() {
        let mut pace = Pace::default();
        for fallback in 1..=3 {
            let behind = pace.took(late(101)).unwrap();
            assert_eq!((behind.fallbacks, behind.last), (fallback, fallback == 3));
            for _ in 0..PAUSE - 1 {
                assert!(!pace.rested());
                assert!(pace.paused());
            }
            assert_eq!(pace.rested(), fallback < 3);
            assert_eq!(pace.paused(), fallback == 3);
        }
        for _ in 0..10 * PAUSE {
            assert!(!pace.rested());
        }
        assert!(pace.paused());
    }
}
