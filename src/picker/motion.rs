use std::cell::{Cell, RefCell};

use crate::config::{PickerMotionConfig, SpringConfig};
use crate::picker::component::{OverlaySpec, ScrollWindow, keep_in_view};
use crate::picker::spring::{Spring, SpringParams};

const ROW_REST: f32 = 1e-3;
const PIXEL_REST: f32 = 0.25;
const UNIT_REST: f32 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickerSprings {
    pub selection: SpringParams,
    pub resize: SpringParams,
    pub reveal: SpringParams,
    pub close: SpringParams,
    pub scroll: SpringParams,
    pub reveal_from: f32,
}

impl PickerSprings {
    #[must_use]
    pub fn from_config(c: &PickerMotionConfig) -> Self {
        let p = |s: &SpringConfig, rest| SpringParams::from_ms(s.response_ms, s.damping, rest);
        Self {
            selection: p(&c.selection, ROW_REST),
            resize: p(&c.resize, PIXEL_REST),
            reveal: p(&c.reveal, UNIT_REST),
            close: p(&c.close, UNIT_REST),
            scroll: p(&c.scroll, ROW_REST),
            reveal_from: if c.reveal_from.is_finite() {
                c.reveal_from.clamp(0.0, 1.0)
            } else {
                0.0
            },
        }
    }
}

impl Default for PickerSprings {
    fn default() -> Self {
        Self::from_config(&PickerMotionConfig::default())
    }
}

pub fn keep_listed<K: Eq + std::hash::Hash, V>(
    born: &mut std::collections::HashMap<K, V>,
    listed: impl IntoIterator<Item = K>,
) {
    let listed: std::collections::HashSet<K> = listed.into_iter().collect();
    born.retain(|id, _| listed.contains(id));
}

#[must_use]
pub fn shade_alpha(age_secs: f64, shade_in_ms: u64) -> u8 {
    if shade_in_ms == 0 {
        return 255;
    }
    let t = (age_secs / (shade_in_ms as f64 / 1000.0)).clamp(0.0, 1.0);
    if !t.is_finite() {
        return 255;
    }
    let eased = crate::motion::Curve::named(crate::motion::EasingKind::Decelerate).ease(t as f32);
    (eased.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[derive(Debug)]
pub struct OverlayMotion {
    clock: Cell<f64>,
    enabled: Cell<bool>,
    settled: Cell<bool>,
    open: Cell<bool>,
    bar: Cell<Spring>,
    card_w: Cell<Spring>,
    card_h: Cell<Spring>,
    reveal: Cell<Spring>,
    scroll: Cell<Spring>,
    mode: Cell<Spring>,
    springs: Cell<PickerSprings>,
    closing: Cell<bool>,
    ghost: RefCell<Option<OverlaySpec>>,
}

impl Default for OverlayMotion {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayMotion {
    #[must_use]
    pub fn new() -> Self {
        Self::with_springs(PickerSprings::default())
    }

    #[must_use]
    pub fn with_springs(springs: PickerSprings) -> Self {
        Self {
            clock: Cell::new(0.0),
            enabled: Cell::new(true),
            settled: Cell::new(false),
            open: Cell::new(false),
            bar: Cell::new(Spring::new(0.0, springs.selection)),
            card_w: Cell::new(Spring::new(0.0, springs.resize)),
            card_h: Cell::new(Spring::new(0.0, springs.resize)),
            reveal: Cell::new(Spring::new(0.0, springs.reveal)),
            scroll: Cell::new(Spring::new(0.0, springs.scroll)),
            mode: Cell::new(Spring::new(0.0, springs.selection)),
            springs: Cell::new(springs),
            closing: Cell::new(false),
            ghost: RefCell::new(None),
        }
    }

    pub fn set_springs(&self, springs: PickerSprings) {
        for (cell, params) in [
            (&self.bar, springs.selection),
            (&self.card_w, springs.resize),
            (&self.card_h, springs.resize),
            (&self.reveal, springs.reveal),
            (&self.scroll, springs.scroll),
            (&self.mode, springs.selection),
        ] {
            let mut s = cell.get();
            s.set_params(params);
            cell.set(s);
        }
        self.springs.set(springs);
    }

    #[must_use]
    pub fn springs(&self) -> PickerSprings {
        self.springs.get()
    }

    pub fn begin_frame(&self, now: f64, open: bool, enabled: bool) {
        let was_open = self.open.get();
        let springs = self.springs.get();
        self.clock.set(now);
        self.enabled.set(enabled);
        if open {
            self.closing.set(false);
            *self.ghost.borrow_mut() = None;
        } else {
            self.settled.set(false);
            if self.open.get() && enabled && self.ghost.borrow().is_some() {
                self.closing.set(true);
            }
        }
        self.open.set(open);
        let target = if open { 1.0 } else { 0.0 };
        let mut r = self.reveal.get();
        r.set_params(if open { springs.reveal } else { springs.close });
        if enabled && (open || self.closing.get()) {
            if open && !was_open && r.at_rest() && r.value() < springs.reveal_from {
                r.snap(springs.reveal_from, now);
            }
            r.update(target, now);
        } else {
            r.snap(target, now);
        }
        self.reveal.set(r);
    }

    #[must_use]
    pub fn reveal(&self) -> f32 {
        self.reveal.get().value().clamp(0.0, 1.0)
    }

    pub fn remember(&self, spec: &OverlaySpec) {
        if !self.closing.get() {
            *self.ghost.borrow_mut() = Some(spec.clone());
        }
    }

    #[must_use]
    pub fn ghost(&self) -> Option<(OverlaySpec, f32)> {
        if !self.closing.get() {
            return None;
        }
        if self.reveal.get().at_rest() {
            self.closing.set(false);
            *self.ghost.borrow_mut() = None;
            return None;
        }
        let alpha = self.reveal();
        self.ghost.borrow().clone().map(|spec| (spec, alpha))
    }

    #[must_use]
    pub fn closing(&self) -> bool {
        self.closing.get()
    }

    pub fn end_frame(&self) {
        self.settled.set(true);
    }

    #[must_use]
    pub fn bar_row(&self, target: f32) -> f32 {
        self.follow(&self.bar, target)
    }

    #[must_use]
    pub fn card(&self, w: f32, h: f32) -> (f32, f32) {
        (self.follow(&self.card_w, w), self.follow(&self.card_h, h))
    }

    #[must_use]
    pub fn in_flight(&self) -> bool {
        let moving = |c: &Cell<Spring>| !c.get().at_rest();
        moving(&self.reveal)
            || (self.open.get()
                && [
                    &self.bar,
                    &self.card_w,
                    &self.card_h,
                    &self.scroll,
                    &self.mode,
                ]
                .into_iter()
                .any(moving))
    }

    #[must_use]
    pub fn mode_mix(&self, target: f32) -> f32 {
        self.follow(&self.mode, target).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn scroll_window(&self, selected: usize, total: usize, capacity: usize) -> ScrollWindow {
        let capacity = capacity.clamp(1, total.max(1));
        let prev = if self.settled.get() {
            self.scroll.get().target().max(0.0).round() as usize
        } else {
            0
        };
        let start = keep_in_view(prev, selected, total, capacity);
        ScrollWindow {
            offset: self.follow(&self.scroll, start as f32),
            capacity,
            start,
        }
    }

    fn follow(&self, cell: &Cell<Spring>, target: f32) -> f32 {
        let now = self.clock.get();
        let mut s = cell.get();
        if self.settled.get() && self.enabled.get() {
            s.update(target, now);
        } else {
            s.snap(target, now);
        }
        cell.set(s);
        s.value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn frame(m: &OverlayMotion, now: f64, target: f32) -> f32 {
        m.begin_frame(now, true, true);
        let v = m.bar_row(target);
        m.end_frame();
        v
    }

    fn spec() -> OverlaySpec {
        use crate::picker::component::{LineRole, OverlayLine};
        OverlaySpec::new(
            crate::config::PickerAnchor::Center,
            vec![OverlayLine::new("▶ session", LineRole::Title)],
        )
    }

    #[test]
    fn the_first_frame_after_opening_places_the_bar_without_travel() {
        let m = OverlayMotion::new();
        assert_eq!(frame(&m, 10.0, 4.0), 4.0);
        m.begin_frame(10.0 + FRAME, true, true);
        let _ = m.bar_row(4.0);
        m.end_frame();
        assert!(m.bar.get().at_rest());
    }

    #[test]
    fn moving_the_selection_glides_the_bar_and_lands_on_the_row() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        let first = frame(&m, 1.0, 1.0);
        assert_eq!(first, 0.0, "the bar starts where it was");
        let mid = frame(&m, 1.05, 1.0);
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert!(m.in_flight());
        assert_eq!(frame(&m, 2.0, 1.0), 1.0);
        assert!(m.bar.get().at_rest());
    }

    #[test]
    fn a_new_selection_mid_glide_carries_the_bar_on_without_a_jolt() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        frame(&m, 1.0, 1.0);
        let mut now = 1.0;
        let mut xs = Vec::new();
        for k in 0..6 {
            now += FRAME;
            xs.push(frame(&m, now, 1.0 + (k / 2) as f32));
        }
        let speeds: Vec<f32> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(speeds.iter().all(|s| *s > 0.0), "{xs:?}");
        for w in speeds.windows(2) {
            assert!(
                w[1] < w[0] * 2.0,
                "a retarget must not kick the bar forward: {speeds:?}"
            );
        }
    }

    #[test]
    fn a_live_row_update_does_not_restart_an_in_flight_resize() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        let _ = m.card(400.0, 300.0);
        m.end_frame();
        m.begin_frame(1.0, true, true);
        let _ = m.card(200.0, 300.0);
        m.end_frame();
        m.begin_frame(1.0 + 3.0 * FRAME, true, true);
        let (w0, _) = m.card(200.0, 300.0);
        m.end_frame();
        let v0 = m.card_w.get().velocity();
        m.begin_frame(1.0 + 3.0 * FRAME, true, true);
        let (w1, _) = m.card(210.0, 300.0);
        m.end_frame();
        assert_eq!(w1, w0, "a new width never jumps the card");
        assert_eq!(m.card_w.get().velocity(), v0, "nor resets its motion");
        m.begin_frame(1.0 + 4.0 * FRAME, true, true);
        let (w2, _) = m.card(210.0, 300.0);
        m.end_frame();
        assert!(w2 < w1 && w2 > 210.0, "{w1} -> {w2}");
    }

    #[test]
    fn closing_and_reopening_never_animates_from_the_last_session() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 7.0);
        m.begin_frame(2.0, false, true);
        assert_eq!(frame(&m, 3.0, 0.0), 0.0);
    }

    #[test]
    fn the_card_resizes_smoothly_when_the_result_set_changes() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        assert_eq!(m.card(400.0, 300.0), (400.0, 300.0), "opens at full size");
        m.end_frame();
        m.begin_frame(1.0, true, true);
        let _ = m.card(250.0, 100.0);
        m.end_frame();
        m.begin_frame(1.07, true, true);
        let (w, h) = m.card(250.0, 100.0);
        m.end_frame();
        assert!(w < 400.0 && w > 250.0, "{w}");
        assert!(h < 300.0 && h > 100.0, "{h}");
        assert!(m.in_flight());
        m.begin_frame(3.0, true, true);
        assert_eq!(m.card(250.0, 100.0), (250.0, 100.0));
        m.end_frame();
        m.begin_frame(3.0 + FRAME, true, true);
        assert!(!m.in_flight());
    }

    #[test]
    fn opening_reveals_the_card_from_nothing_and_settles_fully_open() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        assert_eq!(
            m.reveal(),
            crate::config::PickerMotionConfig::REVEAL_FROM,
            "the first frame already shows the card"
        );
        let mut now = 1.0;
        let mut prev = 0.0;
        for _ in 0..60 {
            now += FRAME;
            m.begin_frame(now, true, true);
            let r = m.reveal();
            assert!(r >= prev, "{prev} -> {r}");
            prev = r;
        }
        assert_eq!(m.reveal(), 1.0);
        assert!(!m.in_flight());
    }

    #[test]
    fn closing_leaves_a_ghost_that_fades_out_and_then_clears() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.remember(&spec());
        m.begin_frame(5.0, true, true);
        m.remember(&spec());
        m.end_frame();
        m.begin_frame(5.0, false, true);
        assert!(m.closing());
        let (_, a0) = m.ghost().expect("a ghost right after close");
        assert!((a0 - 1.0).abs() < 1e-6);
        m.begin_frame(5.0 + 4.0 * FRAME, false, true);
        let (_, mid) = m.ghost().expect("still fading");
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert!(m.in_flight());
        m.begin_frame(8.0, false, true);
        assert!(m.ghost().is_none());
        assert!(!m.closing(), "the clearing frame ends the close");
        assert!(!m.in_flight());
    }

    #[test]
    fn reopening_mid_close_reverses_from_where_the_fade_was() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.begin_frame(5.0, true, true);
        m.remember(&spec());
        m.begin_frame(5.0, false, true);
        m.begin_frame(5.0 + 5.0 * FRAME, false, true);
        let fading = m.reveal();
        assert!(fading > 0.0 && fading < 1.0);
        m.begin_frame(5.0 + 5.0 * FRAME, true, true);
        assert!(!m.closing());
        assert_eq!(m.reveal(), fading, "no pop back to empty or to full");
        m.begin_frame(5.0 + 30.0 * FRAME, true, true);
        assert!(m.reveal() > fading);
    }

    #[test]
    fn reduced_motion_never_leaves_a_ghost_and_shows_the_card_at_once() {
        let r = OverlayMotion::new();
        r.begin_frame(1.0, true, false);
        assert_eq!(r.reveal(), 1.0);
        r.remember(&spec());
        r.begin_frame(2.0, false, false);
        assert!(!r.closing());
        assert!(r.ghost().is_none());
        assert_eq!(r.reveal(), 0.0);
        assert!(!r.in_flight());
    }

    #[test]
    fn an_overlay_that_never_drew_a_spec_leaves_no_stale_ghost() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        m.remember(&spec());
        m.begin_frame(2.0, true, true);
        m.begin_frame(3.0, false, true);
        assert!(
            !m.closing(),
            "a search bar closing must not replay an old picker"
        );
        assert!(m.ghost().is_none());
    }

    #[test]
    fn a_spring_left_moving_by_a_close_never_keeps_the_frame_loop_busy() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        frame(&m, 1.0, 9.0);
        frame(&m, 1.0 + FRAME, 9.0);
        m.begin_frame(1.0 + 2.0 * FRAME, false, true);
        m.begin_frame(10.0, false, true);
        assert!(!m.bar.get().at_rest());
        assert!(!m.in_flight(), "a closed picker owes no frames");
    }

    #[test]
    fn the_default_springs_are_quick_critically_damped_and_close_beats_open() {
        let s = OverlayMotion::new().springs();
        let ms = |p: SpringParams| (p.response() * 1000.0).round() as u32;
        assert_eq!(ms(s.selection), 70);
        assert_eq!(ms(s.scroll), 90);
        assert_eq!(ms(s.resize), 120);
        assert_eq!(ms(s.reveal), 110);
        assert_eq!(ms(s.close), 80);
        assert!(s.close.response() < s.reveal.response());
        for p in [s.selection, s.scroll, s.resize, s.reveal, s.close] {
            assert_eq!(p.damping(), 1.0, "no overshoot by default");
        }
        assert!((s.reveal_from - 0.3).abs() < 1e-6);
    }

    #[test]
    fn closing_runs_on_the_close_spring_and_is_quicker_than_opening() {
        let frames_to = |open: bool| {
            let m = OverlayMotion::new();
            m.begin_frame(1.0, true, true);
            m.remember(&spec());
            m.begin_frame(5.0, true, true);
            m.remember(&spec());
            m.end_frame();
            let mut now = 5.0;
            if !open {
                m.begin_frame(now, false, true);
            } else {
                m.begin_frame(now, false, false);
                now += FRAME;
                m.begin_frame(now, true, true);
            }
            let mut n = 0;
            while m.in_flight() {
                now += FRAME;
                m.begin_frame(now, open, true);
                n += 1;
                assert!(n < 120);
            }
            n
        };
        let (open, close) = (frames_to(true), frames_to(false));
        assert!(close < open, "close {close} frames, open {open} frames");
    }

    #[test]
    fn a_key_moves_the_bar_on_the_first_frame_after_it() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        frame(&m, 2.0, 0.0);
        let first = frame(&m, 3.0, 1.0);
        assert!(
            first > 0.3,
            "the first frame after a key covers a third of the way: {first}"
        );
    }

    #[test]
    fn configured_springs_reach_every_moving_part() {
        let mut c = PickerMotionConfig::default();
        c.selection.response_ms = 400;
        c.reveal.damping = 0.7;
        let m = OverlayMotion::new();
        m.set_springs(PickerSprings::from_config(&c));
        assert!((m.springs().selection.response() - 0.4).abs() < 1e-6);
        assert!((m.springs().reveal.damping() - 0.7).abs() < 1e-6);
        assert_eq!(m.card_h.get().params(), m.card_w.get().params());
    }

    #[test]
    fn reduced_motion_snaps_every_move() {
        let m = OverlayMotion::new();
        frame(&m, 1.0, 0.0);
        m.begin_frame(1.0, true, false);
        assert_eq!(m.bar_row(5.0), 5.0);
        m.end_frame();
        assert!(!m.in_flight());
    }

    #[test]
    fn a_row_scrolled_out_of_view_keeps_its_fade_and_a_row_that_left_the_board_drops_it() {
        let mut born = std::collections::HashMap::from([(1_u32, 0.5_f64), (2, 0.7), (3, 0.9)]);
        keep_listed(&mut born, [1, 3]);
        assert_eq!(
            born.get(&1),
            Some(&0.5),
            "still listed: no restart from zero"
        );
        assert_eq!(born.get(&3), Some(&0.9));
        assert!(
            !born.contains_key(&2),
            "gone from the board: a return re-fades"
        );
    }

    #[test]
    fn a_suggestion_dissolves_in_on_an_eased_curve_and_lands_solid() {
        assert_eq!(shade_alpha(0.0, 600), 0);
        assert_eq!(shade_alpha(0.6, 600), 255);
        assert_eq!(shade_alpha(99.0, 600), 255);
        assert_eq!(shade_alpha(0.0, 0), 255, "a zero shade-in is off");
        let mut prev = 0;
        for k in 1..=36 {
            let a = shade_alpha(f64::from(k) / 60.0, 600);
            assert!(a >= prev, "frame {k}: {prev} -> {a}");
            prev = a;
        }
        assert!(
            shade_alpha(0.15, 600) > 255 / 4,
            "the ramp leads, so a fresh row reads at once"
        );
        assert_eq!(shade_alpha(f64::NAN, 600), 255);
    }

    fn scroll_frame(m: &OverlayMotion, now: f64, selected: usize) -> ScrollWindow {
        m.begin_frame(now, true, true);
        let w = m.scroll_window(selected, 40, 6);
        let _ = m.bar_row(selected as f32);
        m.end_frame();
        w
    }

    #[test]
    fn the_list_glides_past_the_window_edge_and_settles_on_whole_rows() {
        let m = OverlayMotion::new();
        assert_eq!(scroll_frame(&m, 1.0, 5).offset, 0.0);
        let first = scroll_frame(&m, 1.0, 6);
        assert_eq!(first.start, 1);
        assert_eq!(first.offset, 0.0, "the list starts where it was");
        let mut now = 1.0;
        let mut xs = Vec::new();
        for _ in 0..30 {
            now += FRAME;
            xs.push(scroll_frame(&m, now, 6).offset);
        }
        assert!(xs[0] > 0.0 && xs[0] < 1.0, "{xs:?}");
        for w in xs.windows(2) {
            assert!(w[1] >= w[0], "{xs:?}");
        }
        assert_eq!(*xs.last().unwrap(), 1.0);
        assert!(!m.in_flight());
    }

    #[test]
    fn a_held_key_retargets_the_scroll_mid_flight_and_never_snaps() {
        let m = OverlayMotion::new();
        scroll_frame(&m, 1.0, 5);
        let mut now = 1.0;
        let mut sel = 5;
        let mut prev = 0.0_f32;
        let mut speeds = Vec::new();
        for k in 0..24 {
            if k % 2 == 0 {
                sel += 1;
            }
            let before = m.scroll.get();
            let w = scroll_frame(&m, now, sel);
            let after = m.scroll.get();
            assert_eq!(
                after.velocity(),
                before.velocity(),
                "a retarget keeps velocity"
            );
            assert_eq!(w.offset, before.value(), "a retarget never moves the list");
            now += FRAME;
            let x = scroll_frame(&m, now, sel).offset;
            assert!(x >= prev, "frame {k}: {prev} -> {x}");
            speeds.push(x - prev);
            prev = x;
        }
        for w in speeds.windows(2).skip(2) {
            assert!(w[1] <= w[0] * 2.5 + 1e-3, "no kick: {speeds:?}");
        }
    }

    #[test]
    fn at_rest_the_selected_row_is_always_fully_inside_the_window() {
        for total in [1, 5, 6, 7, 40] {
            for capacity in [1, 3, 6] {
                let m = OverlayMotion::new();
                let mut now = 1.0;
                for selected in (0..total).chain((0..total).rev()) {
                    for _ in 0..40 {
                        m.begin_frame(now, true, true);
                        let _ = m.scroll_window(selected, total, capacity);
                        m.end_frame();
                        now += FRAME;
                    }
                    m.begin_frame(now, true, true);
                    let w = m.scroll_window(selected, total, capacity);
                    m.end_frame();
                    assert_eq!(w.offset, w.start as f32, "rests on a whole row");
                    let rows = w.rows(total);
                    assert!(
                        rows.contains(&selected) && selected < w.start + w.capacity,
                        "total {total} cap {capacity} sel {selected}: {w:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_bar_and_its_marks_stay_on_the_moving_row() {
        use crate::picker::component::{Layout, LineRole, OverlayLine, lit_by_bar, marked_row};
        let m = OverlayMotion::new();
        scroll_frame(&m, 1.0, 5);
        scroll_frame(&m, 1.0, 6);
        let line_h = 20.0;
        let mut now = 1.0;
        for _ in 0..20 {
            now += FRAME;
            m.begin_frame(now, true, true);
            let w = m.scroll_window(6, 40, 6);
            let bar = m.bar_row(6.0);
            m.end_frame();
            let mut lines = vec![OverlayLine::new("title", LineRole::Title)];
            for r in w.rows(40) {
                lines.push(OverlayLine::new("  row", LineRole::Row).with_row(r));
            }
            let spec = OverlaySpec::new(crate::config::PickerAnchor::Center, lines).with_scroll(w);
            let layout = Layout::of(&spec, Some(w), line_h);
            let bar_y = layout.row_y(bar, line_h).unwrap();
            let marked = marked_row(bar);
            let slot = layout
                .slots
                .iter()
                .find(|s| spec.lines[s.line].row == Some(marked))
                .expect("the marked row is laid out");
            assert!(
                (slot.y - bar_y).abs() <= line_h / 2.0,
                "the bar at {bar_y} sits on its marked row at {}",
                slot.y
            );
            let brightest = (0..40)
                .max_by(|a, b| lit_by_bar(bar, *a).total_cmp(&lit_by_bar(bar, *b)))
                .unwrap();
            assert_eq!(brightest, marked, "the lit text is the marked row");
            let (top, bottom) = layout.band.unwrap();
            assert!(
                bar_y + line_h > top && bar_y < bottom,
                "the bar stays in the list"
            );
        }
    }

    #[test]
    fn the_mode_tag_shifts_on_a_spring_and_lands() {
        let m = OverlayMotion::new();
        m.begin_frame(1.0, true, true);
        assert_eq!(m.mode_mix(0.0), 0.0);
        m.end_frame();
        m.begin_frame(1.0 + FRAME, true, true);
        let first = m.mode_mix(1.0);
        m.end_frame();
        assert!(first > 0.0 && first < 1.0, "{first}");
        assert!(m.in_flight());
        m.begin_frame(2.0, true, true);
        assert_eq!(m.mode_mix(1.0), 1.0);
        m.end_frame();
        m.begin_frame(2.0 + FRAME, true, false);
        assert_eq!(m.mode_mix(0.0), 0.0, "reduced motion snaps the mode tag");
        m.end_frame();
    }

    #[test]
    fn reduced_motion_snaps_the_scroll() {
        let m = OverlayMotion::new();
        scroll_frame(&m, 1.0, 0);
        m.begin_frame(1.0, true, false);
        let w = m.scroll_window(20, 40, 6);
        m.end_frame();
        assert_eq!(w.offset, 15.0);
        assert!(!m.in_flight());
    }

    #[test]
    fn the_motion_clock_is_exact_after_weeks_of_uptime() {
        let m = OverlayMotion::new();
        let start = 14.0 * 86_400.0;
        frame(&m, start, 0.0);
        frame(&m, start, 1.0);
        let mut now = start;
        let mut xs = Vec::new();
        for _ in 0..5 {
            now += FRAME;
            xs.push(frame(&m, now, 1.0));
        }
        for w in xs.windows(2) {
            assert!(w[1] > w[0], "every frame moves the bar: {xs:?}");
        }
    }
}
