use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub struct DisplaySignal {
    epoch: AtomicU64,
}

impl DisplaySignal {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
        }
    }

    pub fn raise(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
}

impl Default for DisplaySignal {
    fn default() -> Self {
        Self::new()
    }
}

pub static DISPLAY: DisplaySignal = DisplaySignal::new();

pub fn display_changed() {
    DISPLAY.raise();
    crate::ring::WINDOW.ring();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settle {
    pub quiet: Duration,
    pub max_wait: Duration,
}

impl Settle {
    #[must_use]
    pub fn from_ms(quiet_ms: u32, max_wait_ms: u32) -> Self {
        let quiet = Duration::from_millis(u64::from(quiet_ms));
        Self {
            quiet,
            max_wait: Duration::from_millis(u64::from(max_wait_ms)).max(quiet),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Burst {
    first: Instant,
    last: Instant,
}

#[derive(Debug, Clone)]
pub struct RelayoutLatch {
    settle: Settle,
    seen: u64,
    burst: Option<Burst>,
}

impl RelayoutLatch {
    #[must_use]
    pub fn new(settle: Settle, epoch: u64) -> Self {
        Self {
            settle,
            seen: epoch,
            burst: None,
        }
    }

    pub fn rebase(&mut self, epoch: u64) {
        self.seen = epoch;
        self.burst = None;
    }

    pub fn set_settle(&mut self, settle: Settle) {
        self.settle = settle;
    }

    pub fn observe(&mut self, epoch: u64, now: Instant) {
        if epoch == self.seen {
            return;
        }
        self.seen = epoch;
        self.burst = Some(match self.burst {
            Some(b) => Burst { last: now, ..b },
            None => Burst {
                first: now,
                last: now,
            },
        });
    }

    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.burst
            .map(|b| (b.last + self.settle.quiet).min(b.first + self.settle.max_wait))
    }

    #[must_use]
    pub fn due(&mut self, now: Instant) -> bool {
        let fire = self.deadline().is_some_and(|at| now >= at);
        if fire {
            self.burst = None;
        }
        fire
    }
}

#[cfg(target_os = "macos")]
pub fn install_observers() {
    use std::ptr::NonNull;
    use std::sync::Once;

    use block2::RcBlock;
    use objc2_app_kit::{
        NSApplicationDidChangeScreenParametersNotification,
        NSWindowDidChangeBackingPropertiesNotification, NSWindowDidChangeScreenNotification,
        NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceScreensDidWakeNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName};

    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let block = RcBlock::new(|_: NonNull<NSNotification>| display_changed());
        let observe = |center: &NSNotificationCenter, name: &NSNotificationName| {
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            std::mem::forget(token);
        };
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let app = NSNotificationCenter::defaultCenter();
        unsafe {
            observe(&workspace, NSWorkspaceDidWakeNotification);
            observe(&workspace, NSWorkspaceScreensDidWakeNotification);
            observe(&app, NSApplicationDidChangeScreenParametersNotification);
            observe(&app, NSWindowDidChangeScreenNotification);
            observe(&app, NSWindowDidChangeBackingPropertiesNotification);
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn install_observers() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle() -> Settle {
        Settle::from_ms(150, 1000)
    }

    #[test]
    fn a_burst_of_signals_settles_into_one_pass_after_the_quiet_period() {
        let signal = DisplaySignal::new();
        let t0 = Instant::now();
        let mut latch = RelayoutLatch::new(settle(), signal.epoch());
        let mut fired = Vec::new();
        for i in 0..12u64 {
            let now = t0 + Duration::from_millis(i * 20);
            signal.raise();
            latch.observe(signal.epoch(), now);
            if latch.due(now) {
                fired.push(now);
            }
        }
        let last = t0 + Duration::from_millis(11 * 20);
        assert_eq!(latch.deadline(), Some(last + Duration::from_millis(150)));
        for ms in 0..2000u64 {
            let now = last + Duration::from_millis(ms);
            latch.observe(signal.epoch(), now);
            if latch.due(now) {
                fired.push(now);
            }
        }
        assert_eq!(fired, vec![last + Duration::from_millis(150)]);
        assert_eq!(latch.deadline(), None);
    }

    #[test]
    fn a_signal_that_never_goes_quiet_still_settles_within_max_wait() {
        let signal = DisplaySignal::new();
        let t0 = Instant::now();
        let mut latch = RelayoutLatch::new(settle(), signal.epoch());
        let mut fired = None;
        for i in 0..200u64 {
            let now = t0 + Duration::from_millis(i * 10);
            signal.raise();
            latch.observe(signal.epoch(), now);
            if latch.due(now) {
                fired = Some(now);
                break;
            }
        }
        assert_eq!(fired, Some(t0 + Duration::from_millis(1000)));
    }

    #[test]
    fn no_signal_never_fires() {
        let signal = DisplaySignal::new();
        let t0 = Instant::now();
        let mut latch = RelayoutLatch::new(settle(), signal.epoch());
        for ms in 0..5000u64 {
            let now = t0 + Duration::from_millis(ms);
            latch.observe(signal.epoch(), now);
            assert!(!latch.due(now));
        }
    }

    #[test]
    fn max_wait_never_undercuts_quiet() {
        assert_eq!(
            Settle::from_ms(200, 50),
            Settle {
                quiet: Duration::from_millis(200),
                max_wait: Duration::from_millis(200),
            }
        );
    }
}
