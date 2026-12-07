//! `motion` — RETIRED IN PLACE. The algebra now lives in
//! [`ishou_tokens::motion`]; this module is the re-export that keeps every
//! `crate::motion::…` path in mado resolving.
//!
//! ## Why it moved
//!
//! This module's own doc named the destination: *"lift this evaluator up
//! into `ishou_tokens::motion` so egaku / quadro / tela / garasu share one
//! motion evaluator … extraction lands at the 3rd consumer."* It landed at
//! the second (tobira), because mado is an APPLICATION — a second consumer
//! cannot depend on it, so the choice was never "extract now or later" but
//! **extract or copy**.
//!
//! ## Why the module still exists
//!
//! ★★ MODULARIZE, DON'T DELETE. Retirement here is a BINDING change, not a
//! deletion: `crate::motion::Tween` still resolves, `render.rs`'s bell flash
//! is untouched, and the diff that moved 1,042 lines out of mado changes no
//! behaviour at all. The curve vocabulary was always ishou's
//! (`Cubic`/`Easings`/`Durations`); only the evaluator was ever mado-local,
//! and now neither half is.
//!
//! The property tests travelled with the code — a tween never overshoots, a
//! decay never rises, an oscillator's period is stable, every arm is a
//! strict no-op at `dt <= 0` — and run in ishou's suite.

pub use ishou_tokens::motion::{
    Advance, BlinkPhase, Curve, Decay, EasingKind, Glide, NonNegSecs, Oscillator, Seconds, Tween,
    Unit, UnitBounds, blink_on, blink_phase, frame_decay, secs, wait_until,
};

pub const SHADER_TIME_WRAP: f64 = 16_384.0;

#[derive(Debug, Default)]
pub struct FrameClock {
    now: std::cell::Cell<f64>,
}

impl FrameClock {
    #[must_use]
    pub fn read(&self, elapsed: f32, dt: f32) -> f64 {
        let coarse = f64::from(elapsed);
        if !coarse.is_finite() {
            return self.now.get();
        }
        let step = if dt.is_finite() {
            f64::from(dt.max(0.0))
        } else {
            0.0
        };
        let fine = self.now.get() + step;
        if (fine - coarse).abs() <= resolution(elapsed) {
            fine
        } else {
            coarse
        }
    }

    #[must_use]
    pub fn floor(&self, elapsed: f32, dt: f32) -> f64 {
        if self.read(elapsed, dt) == f64::from(elapsed) {
            resolution(elapsed)
        } else {
            0.0
        }
    }

    pub fn tick(&self, elapsed: f32, dt: f32) -> f64 {
        let now = self.read(elapsed, dt);
        self.now.set(now);
        now
    }

    #[must_use]
    pub fn now(&self) -> f64 {
        self.now.get()
    }
}

#[must_use]
pub fn resolution(elapsed: f32) -> f64 {
    let magnitude = elapsed.abs();
    f64::from(magnitude.next_up() - magnitude)
}

#[must_use]
pub fn blink_phase_at(clock: f64, period_secs: f32) -> BlinkPhase {
    if period_secs <= 0.0 || !period_secs.is_finite() || !clock.is_finite() {
        return blink_phase(0.0, period_secs);
    }
    blink_phase(clock.rem_euclid(f64::from(period_secs)) as f32, period_secs)
}

#[must_use]
pub fn blink_on_at(clock: f64, period_secs: f32) -> bool {
    blink_phase_at(clock, period_secs).on
}

#[must_use]
pub fn shader_time(clock: f64) -> f32 {
    if clock.is_finite() {
        clock.rem_euclid(SHADER_TIME_WRAP) as f32
    } else {
        0.0
    }
}

#[cfg(test)]
mod frame_clock_tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    #[test]
    fn an_f32_uptime_clock_cannot_see_one_frame_after_two_weeks() {
        let uptime: f32 = 14.0 * 86_400.0;
        assert_eq!(uptime + FRAME, uptime);
    }

    #[test]
    fn the_frame_clock_keeps_every_frame_distinct_at_any_uptime() {
        for days in [0.0_f64, 1.0, 6.5, 12.5, 30.0] {
            let clock = FrameClock::default();
            let start = days * 86_400.0 + 0.003;
            let mut prev = clock.tick(start as f32, 0.0);
            for k in 1..=20 {
                let real = start + f64::from(k) * f64::from(FRAME);
                let now = clock.tick(real as f32, FRAME);
                let step = now - prev;
                assert!(
                    (step - f64::from(FRAME)).abs() < 1e-4,
                    "day {days} frame {k}: step {step}"
                );
                prev = now;
            }
        }
    }

    #[test]
    fn a_clock_that_disagrees_with_elapsed_follows_elapsed() {
        let clock = FrameClock::default();
        assert_eq!(clock.tick(0.25, 0.0), 0.25);
        assert_eq!(
            clock.tick(5.0, 0.0),
            5.0,
            "a jump with no dt is read from elapsed"
        );
        assert_eq!(
            clock.read(1.0, 0.0),
            1.0,
            "and so is a clock that went back"
        );
        assert_eq!(clock.read(f32::NAN, 0.0), 5.0);
        assert_eq!(clock.floor(5.0, 0.0), resolution(5.0));
        let week: f32 = 7.0 * 86_400.0;
        let fresh = FrameClock::default();
        assert!(
            fresh.floor(week, 0.0) > 0.0,
            "a read taken from elapsed keeps elapsed's resolution"
        );
        fresh.tick(week, 0.0);
        assert_eq!(
            fresh.floor(week + 1.0 / 60.0, 1.0 / 60.0),
            0.0,
            "a frame-exact read needs no floor"
        );
    }

    #[test]
    fn blink_at_an_exact_clock_matches_the_square_wave_and_its_deadline() {
        let period = 1.06_f32;
        let week = 7.0 * 86_400.0;
        for k in 0..200 {
            let t = week + f64::from(k) * 0.013;
            let phase = blink_phase_at(t, period);
            let half = f64::from(period) / 2.0;
            let index = (t / half).floor();
            assert_eq!(phase.on, index.rem_euclid(2.0) == 0.0, "t={t}");
            let wait = phase.flips_in.expect("a running blink flips").as_secs_f64();
            let expect = (index + 1.0) * half - t;
            assert!(
                (wait - expect).abs() < 1e-3,
                "t={t} wait={wait} expect={expect}"
            );
        }
        assert!(blink_on_at(123.0, 0.0), "a disabled blink is solid");
    }

    #[test]
    fn shader_time_stays_frame_exact_after_weeks() {
        let t = 21.0 * 86_400.0 + 0.5;
        let a = shader_time(t);
        let b = shader_time(t + f64::from(FRAME));
        assert!(
            (f64::from(b - a) - f64::from(FRAME)).abs() < 1e-3,
            "{a} {b}"
        );
        assert_eq!(shader_time(f64::NAN), 0.0);
    }
}
