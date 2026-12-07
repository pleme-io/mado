use std::f64::consts::TAU;

pub const INPUT_LEAD: f64 = 1.0 / 60.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    response: f32,
    damping: f32,
    rest: f32,
}

impl SpringParams {
    pub const MIN_RESPONSE: f32 = 0.001;
    pub const DAMPING_RANGE: (f32, f32) = (0.1, 4.0);

    #[must_use]
    pub fn new(response_secs: f32, damping: f32, rest: f32) -> Self {
        let response = if response_secs.is_finite() {
            response_secs.max(Self::MIN_RESPONSE)
        } else {
            Self::MIN_RESPONSE
        };
        let (lo, hi) = Self::DAMPING_RANGE;
        let damping = if damping.is_finite() {
            damping.clamp(lo, hi)
        } else {
            1.0
        };
        let rest = if rest.is_finite() && rest > 0.0 {
            rest
        } else {
            1e-3
        };
        Self {
            response,
            damping,
            rest,
        }
    }

    #[must_use]
    pub fn from_ms(response_ms: u32, damping: f32, rest: f32) -> Self {
        Self::new(response_ms as f32 / 1000.0, damping, rest)
    }

    #[must_use]
    pub fn response(&self) -> f32 {
        self.response
    }

    #[must_use]
    pub fn damping(&self) -> f32 {
        self.damping
    }

    fn omega(&self) -> f64 {
        TAU / f64::from(self.response)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
    at: Option<f64>,
    params: SpringParams,
}

impl Spring {
    #[must_use]
    pub fn new(value: f32, params: SpringParams) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
            at: None,
            params,
        }
    }

    #[must_use]
    pub fn value(&self) -> f32 {
        self.value
    }

    #[must_use]
    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    #[must_use]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[must_use]
    pub fn params(&self) -> SpringParams {
        self.params
    }

    pub fn set_params(&mut self, params: SpringParams) {
        self.params = params;
    }

    #[must_use]
    pub fn at_rest(&self) -> bool {
        self.value == self.target && self.velocity == 0.0
    }

    pub fn advance_to(&mut self, now: f64) {
        if let Some(at) = self.at
            && now > at
            && !self.at_rest()
        {
            self.step(now - at);
        }
        self.at = Some(self.at.map_or(now, |at| at.max(now)));
    }

    pub fn retarget(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    pub fn update(&mut self, target: f32, now: f64) -> f32 {
        if target.is_finite() && target != self.target {
            if let Some(at) = self.at {
                self.advance_to(at.max(now - INPUT_LEAD));
            }
            self.retarget(target);
        }
        self.advance_to(now);
        self.value
    }

    pub fn snap(&mut self, value: f32, now: f64) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
        self.at = Some(now);
    }

    fn step(&mut self, dt: f64) {
        let w = self.params.omega();
        let z = f64::from(self.params.damping);
        let x0 = f64::from(self.value) - f64::from(self.target);
        let v0 = f64::from(self.velocity);
        let (x, v) = if (z - 1.0).abs() < 1e-4 {
            let e = (-w * dt).exp();
            let c2 = v0 + w * x0;
            ((x0 + c2 * dt) * e, (c2 - w * (x0 + c2 * dt)) * e)
        } else if z < 1.0 {
            let wd = w * (1.0 - z * z).sqrt();
            let e = (-z * w * dt).exp();
            let c2 = (v0 + z * w * x0) / wd;
            let (s, c) = (wd * dt).sin_cos();
            (
                e * (x0 * c + c2 * s),
                e * ((c2 * wd - z * w * x0) * c - (x0 * wd + z * w * c2) * s),
            )
        } else {
            let root = (z * z - 1.0).sqrt();
            let r1 = -w * (z - root);
            let r2 = -w * (z + root);
            let b = (v0 - r1 * x0) / (r2 - r1);
            let a = x0 - b;
            let (e1, e2) = ((r1 * dt).exp(), (r2 * dt).exp());
            (a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
        };
        let rest = f64::from(self.params.rest);
        if !x.is_finite() || !v.is_finite() || (x.abs() <= rest && v.abs() <= rest * w) {
            self.value = self.target;
            self.velocity = 0.0;
        } else {
            self.value = (f64::from(self.target) + x) as f32;
            self.velocity = v as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn params(damping: f32) -> SpringParams {
        SpringParams::new(0.2, damping, 1e-3)
    }

    fn run(mut s: Spring, target: f32, from: f64, frames: usize, dt: f64) -> (Spring, Vec<f32>) {
        let mut out = Vec::with_capacity(frames);
        let mut now = from;
        s.update(target, now);
        for _ in 0..frames {
            now += dt;
            out.push(s.update(target, now));
        }
        (s, out)
    }

    #[test]
    fn a_critically_damped_spring_is_monotonic_and_settles_exactly_on_target() {
        let s = Spring::new(0.0, params(1.0));
        let (s, xs) = run(s, 10.0, 0.0, 120, FRAME);
        for w in xs.windows(2) {
            assert!(w[1] >= w[0], "{} then {}", w[0], w[1]);
        }
        assert!(xs.iter().all(|x| *x <= 10.0), "never overshoots");
        assert_eq!(s.value(), 10.0);
        assert!(s.at_rest());
    }

    #[test]
    fn the_trajectory_does_not_depend_on_the_frame_rate() {
        let (a, _) = run(Spring::new(0.0, params(1.0)), 1.0, 0.0, 6, 1.0 / 60.0);
        let (b, _) = run(Spring::new(0.0, params(1.0)), 1.0, 0.0, 12, 1.0 / 120.0);
        let (c, _) = run(Spring::new(0.0, params(1.0)), 1.0, 0.0, 1, 0.1);
        assert!((a.value() - b.value()).abs() < 1e-5);
        assert!((a.value() - c.value()).abs() < 1e-5);
        assert!((a.velocity() - c.velocity()).abs() < 1e-3);
    }

    #[test]
    fn a_retarget_mid_flight_keeps_position_and_velocity_continuous() {
        for damping in [0.6, 1.0, 1.8] {
            let mut s = Spring::new(0.0, params(damping));
            s.update(5.0, 0.0);
            s.update(5.0, 0.05);
            let (x, v) = (s.value(), s.velocity());
            assert!(v > 0.0, "in flight toward 5");
            s.update(-3.0, 0.05);
            assert_eq!(s.value(), x, "a retarget never jumps the value");
            assert_eq!(s.velocity(), v, "a retarget never resets the velocity");
            s.update(-3.0, 0.05 + 1e-4);
            assert!(
                (s.value() - x).abs() < 1e-2,
                "the next instant continues from where it was"
            );
            assert!(s.value() > x, "momentum carries it on before it turns");
        }
    }

    #[test]
    fn a_new_target_moves_on_the_frame_it_arrives_not_one_frame_later() {
        let mut s = Spring::new(0.0, params(1.0));
        s.update(0.0, 10.0);
        let first = s.update(1.0, 30.0);
        assert!(
            first > 0.0,
            "the first frame after input already moves: {first}"
        );
        let mut lead = Spring::new(0.0, params(1.0));
        lead.update(0.0, 30.0 - INPUT_LEAD);
        lead.update(1.0, 30.0 - INPUT_LEAD);
        assert!(
            (lead.update(1.0, 30.0) - first).abs() < 1e-6,
            "as if the input landed one frame before, never more"
        );
        let mut same = Spring::new(0.0, params(1.0));
        same.update(0.0, 5.0);
        assert_eq!(same.update(1.0, 5.0), 0.0, "no time, no travel");
    }

    #[test]
    fn a_held_key_keeps_the_motion_moving_instead_of_restarting_it() {
        let mut s = Spring::new(0.0, params(1.0));
        let mut now = 0.0;
        let mut target = 0.0;
        let mut prev = 0.0;
        s.update(target, now);
        for frame in 0..60 {
            if frame % 2 == 0 {
                target += 1.0;
            }
            now += FRAME;
            let x = s.update(target, now);
            assert!(x >= prev, "frame {frame}: {prev} -> {x}");
            prev = x;
        }
        assert!(s.velocity() > 0.0);
    }

    #[test]
    fn an_underdamped_spring_overshoots_once_and_still_settles() {
        let (s, xs) = run(Spring::new(0.0, params(0.5)), 1.0, 0.0, 240, FRAME);
        assert!(xs.iter().any(|x| *x > 1.0));
        assert_eq!(s.value(), 1.0);
        assert!(s.at_rest());
    }

    #[test]
    fn a_resting_spring_ignores_any_gap_and_starts_from_where_it_rests() {
        let mut s = Spring::new(2.0, params(1.0));
        s.update(2.0, 0.0);
        let first = s.update(7.0, 1_000_000.0);
        let mut fresh = Spring::new(2.0, params(1.0));
        fresh.update(2.0, 1_000_000.0 - INPUT_LEAD);
        fresh.update(7.0, 1_000_000.0 - INPUT_LEAD);
        assert_eq!(
            first,
            fresh.update(7.0, 1_000_000.0),
            "a million idle seconds count as one frame of lead, never more"
        );
        assert!(first > 2.0 && first < 7.0, "{first}");
        assert!(!s.at_rest());
    }

    #[test]
    fn a_long_stall_lands_on_target_and_time_never_runs_backwards() {
        let mut s = Spring::new(0.0, params(1.0));
        s.update(1.0, 10.0);
        assert_eq!(s.update(1.0, 9.0), 0.0, "an earlier clock is not a step");
        assert_eq!(s.update(1.0, 20.0), 1.0);
        assert!(s.at_rest());
    }

    #[test]
    fn snap_lands_at_rest_and_bad_inputs_are_bounded() {
        let mut s = Spring::new(0.0, params(1.0));
        s.update(4.0, 0.0);
        s.snap(9.0, 0.1);
        assert!(s.at_rest());
        assert_eq!(s.value(), 9.0);
        s.retarget(f32::NAN);
        assert_eq!(s.target(), 9.0);
        let p = SpringParams::new(f32::NAN, f32::INFINITY, -1.0);
        assert!(p.response() >= SpringParams::MIN_RESPONSE);
        assert!(p.damping().is_finite());
        let p = SpringParams::new(0.0, 99.0, 1e-3);
        assert_eq!(p.damping(), SpringParams::DAMPING_RANGE.1);
    }
}
