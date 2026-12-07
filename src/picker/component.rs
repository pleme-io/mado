//! Typed, themed inputs for the ONE overlay renderer
//! (`crate::render::TerminalRenderer::draw_overlay`) every picker draws
//! through.
//!
//! Pre-base, three near-identical `draw_*` methods each built a glyphon
//! buffer stack, a `TextArea` per line, and a render pass — and each
//! hardcoded the same two Nord literals (`rgba(136,192,208)` query,
//! `rgba(163,190,140)` selected). This module is the typed surface that
//! collapses them: a picker builds an [`OverlaySpec`] (anchor + typed
//! [`OverlayLine`]s), the renderer draws it once, and every colour
//! resolves from the active theme via [`OverlayStyle`] — no Nord literal
//! survives, so a theme swap restyles every overlay.
//!
//! The colour values live here as `terminal::Color` (u8-RGB, the
//! renderer's native shape); the theme→style resolution lives in
//! `crate::theme` where the `Theme` + ANSI table are. The geometry
//! (Top / Bottom / Center anchoring, the centred panel) lives in the
//! renderer where the cell metrics are.

use crate::config::PickerAnchor;
use crate::terminal::Color;

/// The resolved colours one overlay paints with. Resolved from the active
/// theme (see `crate::theme::OverlayStyle::from_theme`) so the picker
/// chrome tracks the operator's theme instead of a baked-in palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayStyle {
    /// The query/prompt line (`▶ session  foo█`). Theme accent.
    pub query: Color,
    /// A non-selected result row. Theme foreground.
    pub row: Color,
    /// The highlighted result row's TEXT. Theme success/selected accent.
    pub selected: Color,
    /// An empty-state / disabled hint line. Dimmed foreground.
    pub hint: Color,
    /// The solid popup-panel fill behind a `Center`-anchored picker — the
    /// opaque card so the popup isn't transparent text floating over the
    /// terminal. A dark, theme-cohesive surface (Nord polar night by
    /// default). Drawn at full opacity (linearized at paint time).
    pub panel: Color,
    /// The panel's accent border (a hairline edge around the card).
    pub border: Color,
    /// The highlight bar behind the selected row (the moving cursor of the
    /// list — what makes juggling sessions feel sleek).
    pub selected_bg: Color,
    pub matched: Color,
    pub secondary: Color,
    pub found: Color,
}

impl OverlayStyle {
    /// The pre-theme Nord defaults — the literals the old `draw_*` methods
    /// used for text, plus the popup-card surfaces. The fallback the
    /// renderer is born with; `theme::apply_config_theme` overrides per
    /// theme.
    #[must_use]
    pub const fn nord_default() -> Self {
        Self {
            query: Color::new(0x88, 0xC0, 0xD0),       // Nord frost
            row: Color::new(0xD8, 0xDE, 0xE9),         // Nord snow
            selected: Color::new(0xEC, 0xEF, 0xF4),    // Nord snow-bright
            hint: Color::new(0x4C, 0x56, 0x6A),        // Nord polar dim
            panel: Color::new(0x2E, 0x34, 0x40),       // Nord polar night (card)
            border: Color::new(0x88, 0xC0, 0xD0),      // Nord frost (edge)
            selected_bg: Color::new(0x43, 0x4C, 0x5E), // Nord polar 2 (highlight bar)
            matched: Color::new(0x88, 0xC0, 0xD0),
            secondary: Color::new(0x7B, 0x88, 0xA1),
            found: Color::new(0xEB, 0xCB, 0x8B),
        }
    }
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self::nord_default()
    }
}

/// The semantic role of one overlay line — maps to a colour in
/// [`OverlayStyle`] at draw time, so the call site never names a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRole {
    /// The query/prompt line.
    Title,
    /// The highlighted result row.
    Selected,
    /// A non-selected result row.
    Row,
    /// An empty-state / disabled hint.
    Hint,
}

/// One line of an overlay: its already-composed display text + the role
/// that picks its colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayLine {
    pub text: String,
    pub role: LineRole,
    /// Text opacity 0..=255 (255 = solid). The suggestion-stream shade-in
    /// ramps this per frame so a freshly-arrived row dissolves in from the
    /// panel behind it rather than popping. Solid for every other line.
    pub alpha: u8,
    /// Optional foreground override. `None` = the [`LineRole`]'s themed colour
    /// (the calm default); `Some` = a deliberate tint (e.g. an urgent task
    /// suggestion glowing hot). Kept sparing so the picker stays a calm home.
    pub color: Option<Color>,
    /// CHAR positions in [`Self::text`] that matched the picker query — the
    /// renderer tints exactly these (the fzf-style "here's why this row
    /// matched" highlight). Empty = no highlight (the default / empty-query
    /// view renders byte-identically to before).
    pub highlights: Vec<usize>,
    pub row: Option<usize>,
    pub dim: Option<std::ops::Range<usize>>,
    pub found: Vec<usize>,
    pub caret: Option<crate::picker::line::Caret>,
}

impl OverlayLine {
    #[must_use]
    pub fn new(text: impl Into<String>, role: LineRole) -> Self {
        Self {
            text: text.into(),
            role,
            alpha: 255,
            color: None,
            highlights: Vec::new(),
            row: None,
            dim: None,
            found: Vec::new(),
            caret: None,
        }
    }

    #[must_use]
    pub fn with_caret(mut self, caret: Option<crate::picker::line::Caret>) -> Self {
        self.caret = caret;
        self
    }

    #[must_use]
    pub fn with_found(mut self, found: Vec<usize>) -> Self {
        self.found = found;
        self
    }

    #[must_use]
    pub fn with_dim(mut self, dim: Option<std::ops::Range<usize>>) -> Self {
        self.dim = dim.filter(|r| !r.is_empty());
        self
    }

    #[must_use]
    pub fn with_row(mut self, row: usize) -> Self {
        self.row = Some(row);
        self
    }

    /// Set the line's opacity (the shade-in ramp). Chainable.
    #[must_use]
    pub fn with_alpha(mut self, alpha: u8) -> Self {
        self.alpha = alpha;
        self
    }

    /// Override the line's foreground colour (the urgency tint). `None` keeps
    /// the role colour. Chainable.
    #[must_use]
    pub fn with_color(mut self, color: Option<Color>) -> Self {
        self.color = color;
        self
    }

    /// Set the matched-char positions to highlight (the query-match tint).
    /// Chainable.
    #[must_use]
    pub fn with_highlights(mut self, highlights: Vec<usize>) -> Self {
        self.highlights = highlights;
        self
    }

    #[must_use]
    pub fn marked(&self, on: bool) -> Self {
        let mut line = self.clone();
        if line.row.is_none() || !matches!(line.role, LineRole::Selected | LineRole::Row) {
            return line;
        }
        let body = line
            .text
            .strip_prefix(MARKER)
            .or_else(|| line.text.strip_prefix(UNMARKED));
        if let Some(body) = body {
            line.text = format!("{}{body}", if on { MARKER } else { UNMARKED });
        }
        line.highlights.retain(|&p| p != 0);
        if on {
            line.highlights.insert(0, 0);
        }
        line.role = if on {
            LineRole::Selected
        } else {
            LineRole::Row
        };
        line
    }
}

pub const MARKER: &str = "\u{203a} ";
pub const UNMARKED: &str = "  ";

#[must_use]
pub fn lit_by_bar(bar: f32, row: usize) -> f32 {
    (1.0 - (bar - row as f32).abs()).clamp(0.0, 1.0)
}

#[must_use]
pub fn marked_row(bar: f32) -> usize {
    bar.max(0.0).round() as usize
}

#[must_use]
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let lerp = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color::new(lerp(a.r, b.r), lerp(a.g, b.g), lerp(a.b, b.b))
}

/// Split `text` into consecutive byte-range runs flagged matched / unmatched,
/// from a set of matched CHAR positions. The renderer turns each run into a
/// glyphon span (matched runs get the accent colour). Pure — the unit the
/// highlight render is tested through.
#[cfg(test)]
#[must_use]
pub fn highlight_runs(text: &str, positions: &[usize]) -> Vec<(std::ops::Range<usize>, bool)> {
    style_runs(text, positions, &[], None)
        .into_iter()
        .map(|(r, run)| (r, run == Run::Matched))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Run {
    Plain,
    Matched,
    Found,
    Dim,
    Under,
}

#[must_use]
pub fn style_runs(
    text: &str,
    positions: &[usize],
    found: &[usize],
    dim: Option<&std::ops::Range<usize>>,
) -> Vec<(std::ops::Range<usize>, Run)> {
    style_runs_under(text, positions, found, dim, None)
}

#[must_use]
pub fn style_runs_under(
    text: &str,
    positions: &[usize],
    found: &[usize],
    dim: Option<&std::ops::Range<usize>>,
    under: Option<usize>,
) -> Vec<(std::ops::Range<usize>, Run)> {
    let set: std::collections::HashSet<usize> = positions.iter().copied().collect();
    let hits: std::collections::HashSet<usize> = found.iter().copied().collect();
    let mut runs: Vec<(std::ops::Range<usize>, Run)> = Vec::new();
    for (ci, (byte, ch)) in text.char_indices().enumerate() {
        let run = if under == Some(ci) {
            Run::Under
        } else if hits.contains(&ci) {
            Run::Found
        } else if set.contains(&ci) {
            Run::Matched
        } else if dim.is_some_and(|d| d.contains(&ci)) {
            Run::Dim
        } else {
            Run::Plain
        };
        let end = byte + ch.len_utf8();
        match runs.last_mut() {
            Some((r, last)) if *last == run => r.end = end,
            _ => runs.push((byte..end, run)),
        }
    }
    runs
}

/// A complete overlay to draw: where it anchors + its typed lines. The
/// renderer owns the geometry (line height, centring, the panel) and the
/// [`OverlayStyle`]; this is purely *what* to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlaySpec {
    /// Where the block sits: [`PickerAnchor::Center`] floats it in the
    /// middle (with a backing panel), `Bottom` rises from the bottom edge
    /// (Ctrl-R/Ctrl-T feel), `Top` drops from the top.
    pub anchor: PickerAnchor,
    /// The lines, top to bottom: a title line then the rows (or a hint).
    pub lines: Vec<OverlayLine>,
    pub scroll: Option<ScrollWindow>,
}

impl OverlaySpec {
    #[must_use]
    pub fn new(anchor: PickerAnchor, lines: Vec<OverlayLine>) -> Self {
        Self {
            anchor,
            lines,
            scroll: None,
        }
    }

    #[must_use]
    pub fn with_scroll(mut self, scroll: ScrollWindow) -> Self {
        self.scroll = Some(scroll);
        self
    }

    #[must_use]
    pub fn body(&self) -> std::ops::Range<usize> {
        let first = self.lines.iter().position(|l| l.row.is_some());
        let last = self.lines.iter().rposition(|l| l.row.is_some());
        match (first, last) {
            (Some(a), Some(b)) => a..b + 1,
            _ => self.lines.len()..self.lines.len(),
        }
    }

    #[must_use]
    pub fn selected_row(&self) -> Option<usize> {
        self.lines
            .iter()
            .find(|l| l.role == LineRole::Selected)
            .and_then(|l| l.row)
    }

    #[must_use]
    pub fn row_count(&self) -> usize {
        self.body().len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollWindow {
    pub offset: f32,
    pub capacity: usize,
    pub start: usize,
}

impl ScrollWindow {
    #[must_use]
    pub fn still(start: usize, capacity: usize) -> Self {
        Self {
            offset: start as f32,
            capacity,
            start,
        }
    }

    #[must_use]
    pub fn rows(&self, total: usize) -> std::ops::Range<usize> {
        let lo = (self.offset.floor().max(0.0) as usize).min(total);
        let hi = (self.offset.ceil().max(0.0) as usize + self.capacity).min(total);
        lo..hi.max(lo)
    }
}

#[must_use]
pub fn keep_in_view(prev: usize, selected: usize, total: usize, capacity: usize) -> usize {
    if capacity == 0 || total <= capacity {
        return 0;
    }
    let selected = selected.min(total - 1);
    prev.clamp((selected + 1).saturating_sub(capacity), selected)
        .min(total - capacity)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub line: usize,
    pub y: f32,
    pub clip: Option<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub slots: Vec<Slot>,
    pub band: Option<(f32, f32)>,
    pub offset: f32,
    pub rows: usize,
}

impl Layout {
    #[must_use]
    pub fn of(spec: &OverlaySpec, window: Option<ScrollWindow>, line_h: f32) -> Self {
        let body = spec.body();
        let header = body.start;
        if body.is_empty() {
            let slots = (0..spec.lines.len())
                .map(|i| Slot {
                    line: i,
                    y: i as f32 * line_h,
                    clip: None,
                })
                .collect();
            return Self {
                slots,
                band: None,
                offset: 0.0,
                rows: spec.lines.len(),
            };
        }
        let first_row = spec.lines[body.start].row.unwrap_or(0);
        let window = window.unwrap_or_else(|| ScrollWindow::still(first_row, body.len()));
        let band_top = header as f32 * line_h;
        let band_bottom = band_top + window.capacity as f32 * line_h;
        let mut slots = Vec::with_capacity(spec.lines.len());
        for i in 0..header {
            slots.push(Slot {
                line: i,
                y: i as f32 * line_h,
                clip: None,
            });
        }
        for i in body.clone() {
            let Some(row) = spec.lines[i].row else {
                continue;
            };
            let y = band_top + (row as f32 - window.offset) * line_h;
            if y + line_h > band_top && y < band_bottom {
                slots.push(Slot {
                    line: i,
                    y,
                    clip: Some((band_top, band_bottom)),
                });
            }
        }
        for (k, i) in (body.end..spec.lines.len()).enumerate() {
            slots.push(Slot {
                line: i,
                y: band_bottom + k as f32 * line_h,
                clip: None,
            });
        }
        Self {
            slots,
            band: Some((band_top, band_bottom)),
            offset: window.offset,
            rows: header + window.capacity + (spec.lines.len() - body.end),
        }
    }

    #[must_use]
    pub fn row_y(&self, row: f32, line_h: f32) -> Option<f32> {
        self.band.map(|(top, _)| top + (row - self.offset) * line_h)
    }
}

#[must_use]
pub fn clip_span(top: f32, height: f32, clip: (f32, f32)) -> Option<(f32, f32)> {
    let a = top.max(clip.0);
    let b = (top + height).min(clip.1);
    (b > a).then_some((a, b - a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_runs_splits_matched_and_unmatched() {
        // "abcd" with chars 1,2 matched → [a](no) [bc](yes) [d](no).
        let runs = highlight_runs("abcd", &[1, 2]);
        assert_eq!(runs, vec![(0..1, false), (1..3, true), (3..4, false)]);
        // No positions → one unmatched run over the whole string.
        assert_eq!(highlight_runs("abc", &[]), vec![(0..3, false)]);
        // Empty text → no runs.
        assert_eq!(highlight_runs("", &[5]), Vec::new());
        // A leading match → first run is matched.
        assert_eq!(
            highlight_runs("xy", &[0]),
            vec![(0..1, true), (1..2, false)]
        );
        // Concatenating the run slices reconstructs the text exactly.
        let text = "pr#7 mado";
        let reconstructed: String = highlight_runs(text, &[0, 1, 5, 6, 7, 8])
            .iter()
            .map(|(r, _)| &text[r.clone()])
            .collect();
        assert_eq!(reconstructed, text);
    }

    #[test]
    fn highlight_runs_is_multibyte_safe() {
        // 🌊 is 4 bytes; matching the ASCII tail must use correct byte offsets.
        let text = "🌊ab";
        let runs = highlight_runs(text, &[1]); // char 1 = 'a'
        // Each run slice must be a valid &str (no panic) and rejoin to text.
        let joined: String = runs.iter().map(|(r, _)| &text[r.clone()]).collect();
        assert_eq!(joined, text);
        assert!(runs.iter().any(|(r, hl)| *hl && &text[r.clone()] == "a"));
    }

    #[test]
    fn the_marker_and_the_lit_text_follow_the_bar_not_the_index() {
        let row = |i: usize, sel: bool| {
            let (m, role) = if sel {
                (MARKER, LineRole::Selected)
            } else {
                (UNMARKED, LineRole::Row)
            };
            OverlayLine::new(format!("{m}session {i}"), role).with_row(i)
        };
        let bar = 1.3;
        let lines: Vec<OverlayLine> = (0..4)
            .map(|k| row(k, k == 3).marked(k == marked_row(bar)))
            .collect();
        let marked: Vec<usize> = lines
            .iter()
            .filter(|l| l.role == LineRole::Selected)
            .map(|l| l.row.unwrap())
            .collect();
        assert_eq!(marked, vec![1], "one mark, where the bar is");
        assert!(lines[1].text.starts_with(MARKER));
        assert!(lines[3].text.starts_with(UNMARKED), "{}", lines[3].text);
        assert_eq!(
            lines[3].text.chars().count(),
            row(3, true).text.chars().count()
        );
        assert!((lit_by_bar(bar, 1) - 0.7).abs() < 1e-6);
        assert!((lit_by_bar(bar, 2) - 0.3).abs() < 1e-6);
        assert_eq!(lit_by_bar(bar, 3), 0.0);
        let title = OverlayLine::new("x", LineRole::Title);
        assert_eq!(title.marked(true), title, "only rows carry the mark");
    }

    #[test]
    fn keep_in_view_moves_the_window_only_when_the_selection_leaves_it() {
        assert_eq!(keep_in_view(0, 3, 10, 5), 0, "inside: no move");
        assert_eq!(keep_in_view(0, 5, 10, 5), 1, "one past the bottom: one row");
        assert_eq!(keep_in_view(4, 2, 10, 5), 2, "above the top: up to it");
        assert_eq!(keep_in_view(9, 9, 10, 5), 5, "never past the last page");
        assert_eq!(
            keep_in_view(3, 1, 4, 5),
            0,
            "a list that fits never scrolls"
        );
        assert_eq!(keep_in_view(0, 99, 10, 5), 5);
    }

    #[test]
    fn a_band_lays_out_fractional_rows_and_clips_the_partial_ones() {
        let mut lines = vec![OverlayLine::new("title", LineRole::Title)];
        for r in 2..7 {
            lines.push(OverlayLine::new("  row", LineRole::Row).with_row(r));
        }
        lines.push(OverlayLine::new("  more", LineRole::Hint));
        let w = ScrollWindow {
            offset: 2.5,
            capacity: 4,
            start: 3,
        };
        let spec = OverlaySpec::new(PickerAnchor::Center, lines).with_scroll(w);
        let layout = Layout::of(&spec, Some(w), 10.0);
        assert_eq!(layout.band, Some((10.0, 50.0)));
        assert_eq!(layout.rows, 6);
        let ys: Vec<(usize, f32)> = layout.slots.iter().map(|s| (s.line, s.y)).collect();
        assert_eq!(
            ys,
            vec![
                (0, 0.0),
                (1, 5.0),
                (2, 15.0),
                (3, 25.0),
                (4, 35.0),
                (5, 45.0),
                (6, 50.0)
            ]
        );
        assert_eq!(clip_span(5.0, 10.0, (10.0, 50.0)), Some((10.0, 5.0)));
        assert_eq!(clip_span(45.0, 10.0, (10.0, 50.0)), Some((45.0, 5.0)));
        assert_eq!(clip_span(50.0, 10.0, (10.0, 50.0)), None);
        assert_eq!(w.rows(40), 2..7);
        assert_eq!(layout.row_y(6.0, 10.0), Some(45.0));
    }

    #[test]
    fn style_runs_dim_the_secondary_text_and_let_a_match_win() {
        let text = "\u{203a} tide    mado";
        let runs = style_runs(text, &[2, 11], &[], Some(&(10..14)));
        let kinds: Vec<(&str, Run)> = runs.iter().map(|(r, k)| (&text[r.clone()], *k)).collect();
        assert_eq!(
            kinds,
            vec![
                ("\u{203a} ", Run::Plain),
                ("t", Run::Matched),
                ("ide    ", Run::Plain),
                ("m", Run::Dim),
                ("a", Run::Matched),
                ("do", Run::Dim),
            ]
        );
        assert_eq!(style_runs("abc", &[], &[], None), vec![(0..3, Run::Plain)]);
        assert_eq!(
            style_runs("abcd", &[1, 2], &[2, 3], Some(&(0..1))),
            vec![(0..1, Run::Dim), (1..2, Run::Matched), (2..4, Run::Found)],
            "a search hit outranks the filter tint and the dim"
        );
        assert!(style_runs("", &[1], &[], Some(&(0..4))).is_empty());
        assert_eq!(
            style_runs_under("abc", &[1], &[1], None, Some(1)),
            vec![(0..1, Run::Plain), (1..2, Run::Under), (2..3, Run::Plain)],
            "the character under a block cursor outranks every tint"
        );
    }

    #[test]
    fn the_marked_row_wears_the_accent_on_its_marker() {
        let line = OverlayLine::new(format!("{UNMARKED}tide"), LineRole::Row)
            .with_row(0)
            .with_highlights(vec![3]);
        let on = line.marked(true);
        assert_eq!(on.highlights, vec![0, 3], "the marker glows in the accent");
        let off = on.marked(false);
        assert_eq!(off.highlights, vec![3], "and stops when the bar leaves");
    }

    #[test]
    fn mixing_colours_is_exact_at_the_ends_and_bounded() {
        let a = Color::new(0, 100, 200);
        let b = Color::new(200, 100, 0);
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        assert_eq!(mix(a, b, 0.5), Color::new(100, 100, 100));
        assert_eq!(mix(a, b, 7.0), b);
        assert_eq!(mix(a, b, f32::NAN), a);
    }

    #[test]
    fn overlay_line_is_solid_uncoloured_by_default_and_ramps() {
        let plain = OverlayLine::new("row", LineRole::Row);
        assert_eq!(plain.alpha, 255, "lines are solid unless shaded");
        assert_eq!(plain.color, None, "lines use the role colour unless tinted");
        let faint = OverlayLine::new("row", LineRole::Row).with_alpha(64);
        assert_eq!(faint.alpha, 64);
        let hot =
            OverlayLine::new("row", LineRole::Row).with_color(Some(Color::new(0xBF, 0x61, 0x6A)));
        assert_eq!(hot.color, Some(Color::new(0xBF, 0x61, 0x6A)));
        // builders leave text + role untouched (only opacity / colour).
        assert_eq!(faint.text, plain.text);
        assert_eq!(hot.role, plain.role);
    }
}
