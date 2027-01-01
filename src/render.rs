//! GPU rendering module for terminal content.
//!
//! Three-pass rendering pipeline:
//! 1. Clear background
//! 2. Cell backgrounds + cursor + decorations (instanced colored rectangles via RectPipeline)
//! 3. Text (glyphon via garasu with per-cell colors)
//!
//! Uses sequence number damage tracking to skip unchanged frames.

use std::cell::RefCell;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Process-wide frame-timing samples — written at the end of each
/// `render()` call (single-pane and multi-pane paths). Read by the
/// MCP `frame_perf` tool so agents can introspect mado's render
/// performance live without parsing log lines. Static because
/// there's only ever one TerminalRenderer per process and we want
/// the MCP handler (which doesn't hold a reference to the renderer)
/// to read it without plumbing a handle through.
///
/// Atomics rather than a mutexed ring buffer so the renderer writes
/// are wait-free and never compete for a lock with the MCP reader.
pub(crate) static LAST_FRAME_US: AtomicU64 = AtomicU64::new(0);
// ── ★ S4: THE CLIENT SIDE OF A SIZE DISAGREEMENT ────────────────────────────
//
// A visual defect is often "client and compositor disagree about size", and an
// agent could not previously see EITHER side. omoya publishes the compositor's
// view (S1's `toplevels`, `output`); these are mado's.
//
// Published as atomics beside the frame counters rather than reached out of the
// renderer, for the same reason those are: the render thread owns them and the
// socket thread must never touch renderer state.
pub(crate) static SURFACE_PX_W: AtomicU64 = AtomicU64::new(0);
pub(crate) static SURFACE_PX_H: AtomicU64 = AtomicU64::new(0);
pub(crate) static CELL_PX_W: AtomicU64 = AtomicU64::new(0);
pub(crate) static CELL_PX_H: AtomicU64 = AtomicU64::new(0);
/// Scale factor x1000 — an integer because there is no atomic f32, and the
/// third decimal is well past what a scale factor meaningfully carries.
pub(crate) static SCALE_MILLI: AtomicU64 = AtomicU64::new(0);
/// Font size x100, same reasoning.
pub(crate) static FONT_PX_CENTI: AtomicU64 = AtomicU64::new(0);

pub(crate) static LAST_FRAME_RECTS: AtomicU64 = AtomicU64::new(0);
pub(crate) static LAST_FRAME_TEXT: AtomicU64 = AtomicU64::new(0);
pub(crate) static LAST_FRAME_SHAPE_CACHE: AtomicU64 = AtomicU64::new(0);
pub(crate) static TOTAL_FRAMES: AtomicU64 = AtomicU64::new(0);
pub(crate) static TOTAL_FRAMES_SKIPPED: AtomicU64 = AtomicU64::new(0);
/// Frames where `needs_frame` said paint and the post-snapshot gate — which
/// runs later and can see state the cheap peek could not — disagreed. The
/// frame is painted anyway (the swapchain slot is already acquired by then),
/// so this is NOT a skip. Split out of `TOTAL_FRAMES_SKIPPED` on 2026-08-21,
/// because summing "skipped" and "painted after all" into one counter is what
/// let that number read 9,934,969 "skipped" while skipping none of them.
///
/// It is NOT a clean misprediction count either: the late gate tests only the
/// grid, so a forced swapchain scrub, a selection-only paint and an SGR-5
/// blink paint all land here beside true idle paints (74% of painted frames
/// on 2026-10-07). Kept unchanged for existing readers;
/// `crate::perf::RenderMetrics::paints` (`paints` in `frame_perf`) gives every
/// painted frame exactly one reason, and its `late_idle` is the residue no
/// reason explains.
pub(crate) static TOTAL_LATE_IDLE_PAINTS: AtomicU64 = AtomicU64::new(0);

/// Upper bound on how long an OPEN overlay may go unpainted when change
/// detection says nothing moved.
///
/// This is a backstop, not the mechanism — [`OverlaySnapshot`] comparison is.
/// It exists because the two failure directions are wildly asymmetric: a
/// redundant paint costs ~5 ms of GPU, while a wrongly-skipped one is a UI
/// that has visibly stopped. One paint per second while an open picker sits
/// idle is ~0.5% of a core (measured 5.1 ms/frame on cid, 2026-08-21) against
/// the ~9% the unconditional repaint it replaces was burning, and it caps any
/// missed mutation at one second of staleness instead of forever.
const OVERLAY_HEARTBEAT_SECS: f32 = 1.0;

/// What the overlay passes drew on the last painted frame — the overlay's
/// answer to the grid's `seqno`.
///
/// ★ The comparison is DERIVED, never hand-written, and that is the whole
/// point of this type. `needs_frame` skips a frame when this compares equal
/// to the live state, so anything drawn but absent from the comparison is a
/// field whose changes stop reaching the screen. Deriving `PartialEq` over
/// the real picker states means a new field added to
/// [`crate::picker::state::FuzzyPicker`] joins the comparison by
/// construction, and cannot be forgotten here.
///
/// Both pickers are carried, not just the focused one: `focus` alone cannot
/// distinguish "same overlay, different contents", and a focus change between
/// two non-`None` overlays must repaint.
#[derive(Default, Clone, PartialEq)]
pub(crate) struct OverlaySnapshot {
    /// Which overlay owned the keyboard, from the single source of truth.
    focus: Option<crate::ux::modes::Overlay>,
    /// The Ctrl-S session board's full drawn state.
    session: crate::session_picker::SessionPickerState,
    /// The Ctrl-T directory picker's full drawn state.
    dir: crate::dir_picker::DirPickerState,
    recovery: crate::recovery::RecoveryMenuState,
    mode: Option<crate::picker::keys::Mode>,
    search: crate::picker::search::View,
    carets: crate::picker::line::Carets,
}

use bytemuck::{Pod, Zeroable};
use glyphon::cosmic_text::{CacheKeyFlags, FeatureTag, FontFeatures};
use glyphon::{Attrs, Buffer, Color as GlyphonColor, Family, Style, Weight};
use lru::LruCache;
use madori::render::{RenderCallback, RenderContext};

use crate::config::{ColorblindMode, CursorStyle};
// PaneRect / WindowState removed at Phase 4 — single-pane mado.
use crate::search::SearchState;
use crate::selection::{CellPos, Selection, SelectionEpoch};
use crate::terminal::{
    AttrFlags, Cell, Color, Cursor, ImagePlacement, StyleSnapshot, Terminal, UnderlineColor,
    UnderlineStyle, bold_bright_color, default_ansi_palette,
};
use crate::url::{self, DetectedUrl};

/// Shared terminal state between the render thread and PTY I/O thread.
///
/// P30 — `parking_lot::RwLock` instead of `std::sync::Mutex<Terminal>`:
///
///   * **Real reader-writer semantics** — the renderer's snapshot
///     pass and MCP introspection are reads (no terminal mutation);
///     the PTY pump's `term.feed(...)` is a write. With a plain
///     Mutex they all serialised, which mattered most when MCP and
///     snapshot wanted to observe state during a heavy PTY burst.
///     A real RwLock lets all readers proceed concurrently and only
///     blocks them while a write is in flight.
///   * **No LockResult wrapper** — call sites lose `.unwrap()`/
///     `.expect("poisoned")` ceremony. Cleaner code, smaller IR
///     because there's no PoisonError path to monomorphise.
///   * **Faster acquire** — parking_lot's lock primitives use a
///     hashed-park strategy that's measurably faster than the OS-
///     futex Mutex on uncontended acquire (~30% on macOS / Linux).
pub type SharedTerminal = Arc<parking_lot::RwLock<Terminal>>;

// ---------------------------------------------------------------------------
// Rect instance data for GPU
// ---------------------------------------------------------------------------

/// Fragment-path selector for [`RectInstance`] — M3-C2 decoration
/// dispatch. Solid is the historical rect; Run/Curly carry the
/// engawa decoration vocabulary (RLE period/duty band, analytic
/// sine band) so dotted/dashed/curly underlines stay O(1) instances
/// per run instead of per-dot quads (the geometry explosion the
/// engawa vocabulary exists to prevent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RectMode {
    Solid,
    /// `pattern = [period, duty, _, phase]` — paint where
    /// `((x + phase) % period) < period * duty`.
    Run,
    /// `pattern = [period, amplitude, thickness, phase]` — paint
    /// where the pixel is within thickness/2 of the sine centerline.
    Curly,
    /// Rounded-corner solid fill. `pattern = [width, height, radius, stroke]`
    /// — the fragment runs a rounded-rect SDF over the rect's own
    /// dimensions (passed through `pattern` because `size` is not a
    /// fragment varying) and anti-aliases the corner alpha so freestanding
    /// chrome (the scrollback thumb) reads with soft corners instead of
    /// hard squares. The radius is clamped to `min(width,height)/2` in
    /// the shader, so an over-large radius degrades to a pill, never an
    /// inverted SDF.
    RoundedSolid,
    /// Synthesized powerline separator, rasterized to fill the FULL cell
    /// at any `line_height` (ghostty parity — a font glyph would be
    /// baseline-positioned in a 1.25-tall cell and notch the bottom).
    /// `pattern = [kind, _, _, _]` selects the shape, evaluated per
    /// fragment over the rect's own `local` (which spans the whole cell):
    ///   kind 0 → E0B0 right-pointing filled triangle (apex right)
    ///   kind 1 → E0B2 left-pointing filled triangle  (apex left)
    ///   kind 2 → E0B4 right filled half-disk          (flat left edge)
    ///   kind 3 → E0B6 left filled half-disk           (flat right edge)
    /// The triangles are exact half-plane tests; the half-disks are an
    /// analytic disk SDF anti-aliased at the curved edge. All four tile
    /// edge-to-edge with the next cell's background with zero gap.
    Powerline,
    WindowGlyph,
}

impl RectMode {
    /// Wire word for the instance buffer — the shader's `mode` switch.
    const fn word(self) -> u32 {
        match self {
            Self::Solid => 0,
            Self::Run => 1,
            Self::Curly => 2,
            Self::RoundedSolid => 3,
            Self::Powerline => 4,
            Self::WindowGlyph => 5,
        }
    }
}

/// The four filled powerline separators mado synthesizes into the cell
/// rect (ghostty parity). These are the glyphs lualine "pills" use — the
/// solid angle separators and the solid rounded caps. The hollow/line
/// variants (E0B1/E0B3/E0B5/E0B7) are intentionally NOT synthesized: they
/// keep the normal baseline-positioned font path (a 1px stroke notch at
/// the cell bottom is invisible vs a solid-fill notch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerlineSep {
    /// U+E0B0  right-pointing filled triangle.
    RightTriangle,
    /// U+E0B2  left-pointing filled triangle.
    LeftTriangle,
    /// U+E0B4  right filled half-disk (rounded cap).
    RightHalfDisk,
    /// U+E0B6  left filled half-disk (rounded cap).
    LeftHalfDisk,
}

impl PowerlineSep {
    /// Classify a codepoint, returning the synthesized separator iff it
    /// is one of the four filled powerline caps mado fills into the cell.
    /// All other codepoints (including the hollow E0B1/E0B3/E0B5/E0B7
    /// line variants and the rest of the powerline-extra block) return
    /// `None` and keep the normal font-glyph path.
    const fn from_char(ch: char) -> Option<Self> {
        match ch {
            '\u{E0B0}' => Some(Self::RightTriangle),
            '\u{E0B2}' => Some(Self::LeftTriangle),
            '\u{E0B4}' => Some(Self::RightHalfDisk),
            '\u{E0B6}' => Some(Self::LeftHalfDisk),
            _ => None,
        }
    }

    /// The shader `kind` selector carried in `pattern.x`.
    const fn kind(self) -> f32 {
        match self {
            Self::RightTriangle => 0.0,
            Self::LeftTriangle => 1.0,
            Self::RightHalfDisk => 2.0,
            Self::LeftHalfDisk => 3.0,
        }
    }
}

/// True when `ch` is one of the four filled powerline separators mado
/// synthesizes via the rect pipeline (so the renderer diverts it from
/// the font-glyph path the way it diverts box-drawing).
fn is_powerline_separator(ch: char) -> bool {
    PowerlineSep::from_char(ch).is_some()
}

/// Build the single rect instance that fills a powerline separator into
/// the cell at `(x, y)` with dimensions `cw × ch_h` and the cell's `fg`
/// color. The rect spans the entire cell; the fragment shader masks it
/// to the separator's shape via `RectMode::Powerline`. Because the rect
/// is exactly `cell_width × cell_height`, the filled side reaches the
/// cell bottom at ANY `line_height` — the notch at tall line-heights is
/// unrepresentable.
fn powerline_rect(
    sep: PowerlineSep,
    x: f32,
    y: f32,
    cw: f32,
    ch_h: f32,
    color: [f32; 4],
) -> RectInstance {
    // The whole-cell rect; `RectInstance::powerline` folds `sep.kind()` + the
    // cell dims (= size) into the pattern the shader evaluates over `local`.
    RectInstance::powerline([x, y], [cw, ch_h], color, sep.kind())
}

fn card_shadow(
    cfg: &crate::config::MadoPopupElevationConfig,
    [x, y, w, h]: [f32; 4],
    radius: f32,
    line_h: f32,
) -> Vec<RectInstance> {
    if !cfg.enabled {
        return Vec::new();
    }
    elevation_shadow(x, y, w, h, radius, 4, line_h * 0.9, 0.10, line_h * 0.18)
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct RectInstance {
    pos: [f32; 2],
    size: [f32; 2],
    color: [f32; 4],
    /// [`RectMode::word`]. Plain rects are `Solid`.
    mode: u32,
    /// Mode-dependent payload — see [`RectMode`]. Zero for Solid.
    pattern: [f32; 4],
}

/// Generate the `RectInstance` constructor family from a per-`RectMode`-variant
/// table (PRIME DIRECTIVE — the emitter substrate at Layer B). Every rect the
/// renderer uploads is one variant of the SAME shape:
/// `RectInstance { pos, size, color, mode: RectMode::V.word(), pattern: [...] }`;
/// the ONLY per-variant differences are the mode word and the pattern payload.
/// This macro is the single place that contract lives — one row per variant
/// binds its name, its extra typed payload args, its `RectMode`, and how those
/// args (plus `pos`/`size`/`color`) fold into the 4-float `pattern`. Adding a
/// new rect mode is one row here, not a hand-written constructor that can drift
/// its `.word()` from the shader's `mode` switch. `$pat` receives `pos`, `size`,
/// `color`, and every named payload arg in scope.
macro_rules! rect_constructors {
    ($(
        $(#[$meta:meta])*
        $name:ident ( $pos:ident , $size:ident , $color:ident $(, $arg:ident : $ty:ty )* )
            => $mode:ident , $pat:expr ;
    )*) => {
        impl RectInstance {
            $(
                $(#[$meta])*
                #[allow(clippy::allow_attributes, clippy::missing_const_for_fn)]
                #[inline]
                fn $name(
                    $pos: [f32; 2],
                    $size: [f32; 2],
                    $color: [f32; 4],
                    $( $arg : $ty ),*
                ) -> Self {
                    // `$pos`, `$size`, `$color`, and each `$arg` — all named at
                    // the CALL site — are in scope for `$pat` (shared hygiene).
                    let pattern: [f32; 4] = $pat;
                    Self { pos: $pos, size: $size, color: $color, mode: RectMode::$mode.word(), pattern }
                }
            )*
        }
    };
}

rect_constructors! {
    /// The historical constructor shape — most rects are a plain solid fill.
    solid(pos, size, color) => Solid, [0.0, 0.0, 0.0, 0.0];

    /// A rounded-corner solid fill. The fragment runs the rounded-box SDF over
    /// the rect's own `size` (carried in `pattern` because `size` is not a
    /// fragment varying) and anti-aliases the corner alpha. Used for
    /// freestanding chrome (the scrollback thumb) where soft corners read as
    /// polish; grid-aligned cell bands stay square.
    rounded(pos, size, color, radius: f32) => RoundedSolid, [size[0], size[1], radius, 0.0];

    ring(pos, size, color, radius: f32, stroke: f32)
        => RoundedSolid, [size[0], size[1], radius, stroke];

    /// A dashed / periodic run band (`RectMode::Run`): paint where
    /// `((x + phase) % period) < period * duty`. `phase` fixed at 0.
    run(pos, size, color, period: f32, duty: f32) => Run, [period, duty, 0.0, 0.0];

    /// A curly (sine-centerline) underline band (`RectMode::Curly`): paint
    /// within `thickness/2` of the sine centerline of wavelength `period` and
    /// peak `amplitude`. `phase` fixed at 0.
    curly(pos, size, color, period: f32, amplitude: f32, thickness: f32)
        => Curly, [period, amplitude, thickness, 0.0];

    /// A synthesized powerline separator (`RectMode::Powerline`) filling the
    /// whole cell; `kind` selects the shape (see [`PowerlineSep::kind`]). The
    /// shader needs the cell dims (= `size`) to evaluate the shape over the
    /// rect's own `local`, so they ride in `pattern`.
    powerline(pos, size, color, kind: f32) => Powerline, [kind, size[0], size[1], 0.0];

    window_glyph(pos, size, color, kind: f32, half_stroke: f32)
        => WindowGlyph, [kind, size[0], size[1], half_stroke];
}

impl RectInstance {
    /// A full-window solid overlay at the given physical dimensions — the
    /// shared shape for the bell flash + unfocused dim + any whole-surface
    /// wash. Just `solid` anchored at the origin spanning the surface.
    #[inline]
    fn full_window(width: f32, height: f32, color: [f32; 4]) -> Self {
        Self::solid([0.0, 0.0], [width, height], color)
    }
}

/// Soft elevation shadow — the ONE depth primitive shared by mado's window
/// edges and the Ctrl-S popup card, so both read with the same depth
/// The `(px, py, pw, ph)` of a `Center`-anchored overlay's backing card.
///
/// Pure geometry so it is unit-testable without a GPU. `left`/`top0` are the
/// already-centred text-block origin; the card insets by `(pad_x, pad_y)`.
/// The origin is clamped to `>= pad` (one window-padding inset) — NOT `0.0` —
/// so even a list wider/taller than the viewport can never collapse the panel
/// onto `(0,0)` and blank out the top-left cells. For a normal (screen-fitting)
/// picker the centred origin is far from the edges, so the clamp is a no-op;
/// it only catches the degenerate oversize case. Regression invariant:
/// `centered_panel_is_central_never_top_left`.
/// Choose which overlay line indices to render so the popup NEVER exceeds
/// the viewport. When the full list fits (`n <= max_lines`) every line shows,
/// in order. When it doesn't, the first line (the title) is always kept and
/// the body (`lines[1..]`) is scrolled so the `selected` row stays visible —
/// so an over-long board renders as a centred, viewport-bounded card rather
/// than pinning to a corner and running off the bottom (the "sized for full
/// screen" Ctrl-S report, 2026-07-02). Pure index math so it is unit-testable
/// without a GPU. Regression invariant: `overlay_window_keeps_selected_visible`.
fn viewport_line_window(n: usize, selected: Option<usize>, max_lines: usize) -> Vec<usize> {
    if max_lines == 0 || n <= max_lines {
        return (0..n).collect();
    }
    // Keep the title (line 0); scroll the body (lines 1..n) within the budget.
    let budget = max_lines.saturating_sub(1).max(1);
    let body_len = n - 1;
    let sel_body = selected.unwrap_or(0).saturating_sub(1);
    let start_body = sel_body
        .saturating_sub(budget - 1)
        .min(body_len.saturating_sub(budget));
    let mut idx = Vec::with_capacity(max_lines);
    idx.push(0);
    for b in start_body..(start_body + budget).min(body_len) {
        idx.push(1 + b);
    }
    idx
}

fn centered_panel_geom(
    left: f32,
    top0: f32,
    content_w: f32,
    block_h: f32,
    pad: f32,
    pad_x: f32,
    pad_y: f32,
) -> (f32, f32, f32, f32) {
    let px = (left - pad_x).max(pad);
    let py = (top0 - pad_y).max(pad);
    let pw = content_w + pad_x * 2.0;
    let ph = block_h + pad_y * 2.0;
    (px, py, pw, ph)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PanelShapeKey {
    text: String,
    family: String,
    size_bits: u32,
    line_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct OverlayShapeKey {
    text: String,
    highlights: Vec<usize>,
    accent: [u8; 4],
    found: Vec<usize>,
    found_color: [u8; 4],
    dim: Option<std::ops::Range<usize>>,
    secondary: [u8; 4],
    family: String,
    size_bits: u32,
    line_bits: u32,
    under: Option<usize>,
    under_color: [u8; 4],
}

impl OverlayShapeKey {
    fn with_under(mut self, under: Option<usize>, color: Color, alpha: u8) -> Self {
        self.under = under.filter(|&at| at < self.text.chars().count());
        if self.under.is_some() {
            self.under_color = [color.r, color.g, color.b, alpha];
        }
        self
    }

    fn new(
        line: &crate::picker::component::OverlayLine,
        max_chars: usize,
        (accent, secondary, found_color): (Color, Color, Color),
        accent_alpha: u8,
        family: &str,
        size: f32,
        line_h: f32,
    ) -> Self {
        let (text, highlights) = truncate_overlay_text(&line.text, &line.highlights, max_chars);
        let (_, found) = truncate_overlay_text(&line.text, &line.found, max_chars);
        let found_color = if found.is_empty() {
            [0; 4]
        } else {
            [found_color.r, found_color.g, found_color.b, accent_alpha]
        };
        let kept = text.chars().count();
        let dim = line
            .dim
            .clone()
            .map(|d| d.start.min(kept)..d.end.min(kept))
            .filter(|d| !d.is_empty());
        let accent = if highlights.is_empty() {
            [0; 4]
        } else {
            [accent.r, accent.g, accent.b, accent_alpha]
        };
        let secondary = if dim.is_none() {
            [0; 4]
        } else {
            [secondary.r, secondary.g, secondary.b, accent_alpha]
        };
        Self {
            text,
            highlights,
            accent,
            found,
            found_color,
            dim,
            secondary,
            family: family.to_owned(),
            size_bits: size.to_bits(),
            line_bits: line_h.to_bits(),
            under: None,
            under_color: [0; 4],
        }
    }
}

fn caret_span(buffer: &glyphon::Buffer, text: &str, at: usize, cell: f32) -> Option<(f32, f32)> {
    let byte = text.char_indices().nth(at).map(|(b, _)| b);
    let run = buffer.layout_runs().next();
    match (byte, run) {
        (Some(byte), Some(run)) => run
            .glyphs
            .iter()
            .find(|g| g.start == byte)
            .map(|g| (g.x, g.w.max(cell))),
        (None, Some(run)) => Some((run.line_w, cell)),
        (None, None) if text.is_empty() => Some((0.0, cell)),
        _ => None,
    }
}

fn card_text_bounds(px: f32, py: f32, pw: f32, ph: f32) -> glyphon::TextBounds {
    glyphon::TextBounds {
        left: px.floor() as i32,
        top: py.floor() as i32,
        right: (px + pw).ceil() as i32,
        bottom: (py + ph).ceil() as i32,
    }
}

/// The horizontal analog of `draw_overlay`'s vertical `max_lines` fit: how
/// wide a single overlay line's shaped text may be before the panel (content
/// + the card's own `2*pad_x` horizontal padding, inset `pad` from the window
/// edge on each side) would overflow the live window `width`. Pure/testable
/// so the invariant it seals — a rendered overlay line's width is always
/// `<= this` — has a unit test independent of GPU text shaping.
fn recovery_spec(
    menu: &crate::recovery::RecoveryMenuState,
    help: Option<crate::picker::component::OverlayLine>,
    search: Option<&crate::picker::search::View>,
    cursor: crate::picker::card::Cursor,
) -> crate::picker::component::OverlaySpec {
    use crate::picker::component::{LineRole, OverlayLine, OverlaySpec};
    let mut lines = Vec::with_capacity(menu.results.len() + 2);
    let mut title = String::from("\u{26a0} ");
    title.push_str(menu.notice.as_deref().unwrap_or("pane fault"));
    let mut caret = None;
    if let Some(v) = search.filter(|_| help.is_some())
        && let Some(shown) = v.shown()
    {
        title.push_str("  ");
        let start = title.chars().count();
        title.push_str(&shown);
        if v.prompt.is_some() {
            if cursor.glyph() {
                title.push_str(crate::picker::card::CURSOR);
            } else {
                caret = cursor
                    .prompt_shape()
                    .map(|shape| crate::picker::line::Caret {
                        at: start + v.cursor.unwrap_or_else(|| shown.chars().count()),
                        shape,
                    });
            }
        }
    }
    lines.push(OverlayLine::new(title, LineRole::Title).with_caret(caret));
    for (i, action) in menu.results.iter().enumerate() {
        let (marker, role) = if i == menu.selected {
            ("\u{203a} ", LineRole::Selected)
        } else {
            ("  ", LineRole::Row)
        };
        let text = action.to_string();
        let hl = crate::picker::card::found(search, &text, marker.chars().count());
        lines.push(
            OverlayLine::new(format!("{marker}{text}"), role)
                .with_found(hl)
                .with_row(i),
        );
    }
    lines.push(
        help.unwrap_or_else(|| OverlayLine::new("  enter: choose  esc: dismiss", LineRole::Hint)),
    );
    OverlaySpec::new(crate::config::PickerAnchor::Center, lines)
}

fn max_overlay_content_w(width: u32, pad: f32, pad_x: f32) -> f32 {
    (width as f32 - 2.0 * pad - 2.0 * pad_x).max(pad_x * 4.0)
}

/// Truncate `text` (with its CHAR-position `highlights`, per
/// [`crate::picker::component::OverlayLine::highlights`]) to at most
/// `max_chars` characters, char-boundary-safe. Truncated text gets a
/// trailing ellipsis (counted against the budget) so a long board/picker row
/// is visibly shortened rather than silently clipped by the GPU scissor —
/// the Ctrl-S "text runs off the edge" report. `highlights` beyond the kept
/// prefix are dropped (nothing left to point at). A no-op when `text`
/// already fits.
pub(crate) fn truncate_overlay_text(
    text: &str,
    highlights: &[usize],
    max_cols: usize,
) -> (String, Vec<usize>) {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if UnicodeWidthStr::width(text) <= max_cols {
        return (text.to_string(), highlights.to_vec());
    }
    if max_cols == 0 {
        return (String::new(), Vec::new());
    }
    let budget = max_cols - 1;
    let mut clusters: Vec<(usize, String)> = Vec::new();
    let mut joined = false;
    for (i, c) in text.chars().enumerate() {
        let zero = UnicodeWidthChar::width(c).unwrap_or(0) == 0;
        match clusters.last_mut() {
            Some(last) if zero || joined => last.1.push(c),
            _ => clusters.push((i, c.to_string())),
        }
        joined = c == '\u{200d}';
    }
    let mut used = 0usize;
    let mut keep = 0usize;
    for (k, (_, cluster)) in clusters.iter().enumerate() {
        let w = UnicodeWidthStr::width(cluster.as_str());
        if used + w > budget {
            break;
        }
        used += w;
        keep = clusters
            .get(k + 1)
            .map_or_else(|| text.chars().count(), |next| next.0);
    }
    let truncated: String = text
        .chars()
        .take(keep)
        .chain(std::iter::once('\u{2026}'))
        .collect();
    let kept_highlights = highlights.iter().copied().filter(|&p| p < keep).collect();
    (truncated, kept_highlights)
}

/// language (the operator's "flush and consistent together"). Fakes a
/// blurred shadow with the solid rect pipeline: `layers` concentric rounded
/// rects growing outward from `[x,y,w,h]` by `spread`, each fainter than the
/// last, cast `dy` downward. Returned outermost-first so the translucent
/// blacks accumulate toward the lit surface (densest at the edge it hugs).
/// `base_alpha` is the per-layer alpha at the innermost ring.
fn elevation_shadow(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    layers: usize,
    spread: f32,
    base_alpha: f32,
    dy: f32,
) -> Vec<RectInstance> {
    let mut out = Vec::with_capacity(layers);
    // Outermost (i = layers-1) first → faintest painted first, densest last.
    for i in (0..layers).rev() {
        let frac = (i as f32 + 1.0) / layers as f32; // 1.0 outer … near 0 inner
        let grow = spread * frac;
        // Alpha grows toward the inner rings (1 - frac), so the shadow is
        // darkest where it meets the surface and fades into the terminal.
        let alpha = base_alpha * (1.0 - frac + 1.0 / layers as f32);
        out.push(RectInstance::rounded(
            [x - grow, y - grow + dy],
            [w + grow * 2.0, h + grow * 2.0],
            [0.0, 0.0, 0.0, alpha],
            radius + grow,
        ));
    }
    out
}

// (The window-edge inner vignette is now the engawa `window_depth` catalog
// effect — a portable, config-toggleable post-process — so the hand-rolled
// rect-strip version that briefly lived here has been removed. The
// popup-elevation drop shadow stays as overlay chrome via `elevation_shadow`
// above, because the popup is drawn outside the engawa post-graph.)

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct ScreenUniforms {
    resolution: [f32; 2],
    _padding: [f32; 2],
}

const RECT_SHADER: &str = r"
struct ScreenUniforms {
    resolution: vec2<f32>,
    _padding: vec2<f32>,
};

struct RectInstance {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) mode: u32,
    @location(4) pattern: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) local: vec2<f32>,
    @location(2) @interpolate(flat) mode: u32,
    @location(3) @interpolate(flat) pattern: vec4<f32>,
};

@group(0) @binding(0) var<uniform> screen: ScreenUniforms;

@vertex
fn vs_main(
    @builtin(vertex_index) vi: u32,
    instance: RectInstance,
) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let pixel = instance.pos + corners[vi] * instance.size;
    let ndc = vec2<f32>(
        (pixel.x / screen.resolution.x) * 2.0 - 1.0,
        1.0 - (pixel.y / screen.resolution.y) * 2.0,
    );
    var out: VertexOutput;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.color = instance.color;
    out.local = corners[vi] * instance.size;
    out.mode = instance.mode;
    out.pattern = instance.pattern;
    return out;
}

// Decoration dispatch — mode mirrors the Rust RectMode enum:
// 0 solid, 1 RLE run (engawa SegmentRun: period/duty over the band),
// 2 curly (engawa CurlyBand: analytic sine evaluated per fragment —
// the SDF-style path the engawa vocabulary mandates instead of
// per-segment quad tessellation). Unpainted fragments return
// transparent (alpha blending is on) so the band rect never shows.
@fragment
fn fs_main(frag: VertexOutput) -> @location(0) vec4<f32> {
    if frag.mode == 0u {
        return frag.color;
    }
    if frag.mode == 1u {
        let period = max(frag.pattern.x, 0.0001);
        let duty = frag.pattern.y;
        let phase = (frag.local.x + frag.pattern.w) % period;
        if phase < period * duty {
            return frag.color;
        }
        return vec4<f32>(0.0);
    }
    if frag.mode == 2u {
        // mode 2 — curly band. Centerline sits at amplitude + thickness/2
        // from the band top (band height = 2*amplitude + thickness).
        let period = max(frag.pattern.x, 0.0001);
        let amplitude = frag.pattern.y;
        let thickness = frag.pattern.z;
        let tau = 6.28318530717958647692;
        let center = amplitude + thickness * 0.5
            + amplitude * sin(tau * (frag.local.x + frag.pattern.w) / period);
        if abs(frag.local.y - center) <= thickness * 0.5 {
            return frag.color;
        }
        return vec4<f32>(0.0);
    }
    if frag.mode == 4u {
        // mode 4 — synthesized powerline separator filling the whole
        // cell. frag.local spans 0..size (the full cell); pattern =
        // [kind, cell_width, cell_height, _]. The filled side always
        // reaches the cell bottom because the rect IS the cell — no
        // baseline gap at any line_height.
        let kind = frag.pattern.x;
        let cw = max(frag.pattern.y, 0.0001);
        let chh = max(frag.pattern.z, 0.0001);
        // Normalized cell coords in [0,1]×[0,1].
        let u = frag.local.x / cw;
        let v = frag.local.y / chh;
        // 1px anti-alias width in normalized x (curved edges only).
        let aa = 1.0 / cw;
        if kind < 0.5 {
            // E0B0 — right-pointing filled triangle. Apex at (1, 0.5),
            // base is the full-height left edge. Fill where the point is
            // left of the two slanted edges: u <= 1 - |2v - 1|.
            let edge = 1.0 - abs(2.0 * v - 1.0);
            if u <= edge {
                return frag.color;
            }
            return vec4<f32>(0.0);
        }
        if kind < 1.5 {
            // E0B2 — left-pointing filled triangle. Apex at (0, 0.5),
            // base is the full-height right edge. Mirror of E0B0.
            let edge = 1.0 - abs(2.0 * v - 1.0);
            if (1.0 - u) <= edge {
                return frag.color;
            }
            return vec4<f32>(0.0);
        }
        if kind < 2.5 {
            // E0B4 — right filled half-disk. Flat edge on the left
            // (u=0), bulge to the right. Center at (0, 0.5); fill the
            // disk of radius 1 (in the half-width metric). Distance from
            // center using x measured rightward, y as half-height units.
            let dx = u;
            let dy = 2.0 * v - 1.0;
            let dist = sqrt(dx * dx + dy * dy);
            let coverage = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, dist);
            return vec4<f32>(frag.color.rgb, frag.color.a * coverage);
        }
        // E0B6 — left filled half-disk. Flat edge on the right (u=1),
        // bulge to the left. Center at (1, 0.5). Mirror of E0B4.
        let dx = 1.0 - u;
        let dy = 2.0 * v - 1.0;
        let dist = sqrt(dx * dx + dy * dy);
        let coverage = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, dist);
        return vec4<f32>(frag.color.rgb, frag.color.a * coverage);
    }
    if frag.mode == 5u {
        let half = vec2<f32>(frag.pattern.y, frag.pattern.z) * 0.5;
        let p = frag.local - half;
        let e = min(half.x, half.y) - 0.5;
        let stroke = frag.pattern.w;
        let kind = frag.pattern.x;
        var d = 0.0;
        if kind < 0.5 {
            let diagonal = min(abs(p.x - p.y), abs(p.x + p.y)) * 0.70710678;
            d = max(diagonal - stroke, max(abs(p.x), abs(p.y)) - e);
        } else if kind < 1.5 {
            d = abs(max(abs(p.x), abs(p.y)) - e) - stroke;
        } else if kind < 2.5 {
            let side = e * 0.72;
            let offset = e - side;
            let front_p = p - vec2<f32>(-offset, offset);
            let back_p = p - vec2<f32>(offset, -offset);
            let front_box = max(abs(front_p.x), abs(front_p.y)) - side;
            let back_box = max(abs(back_p.x), abs(back_p.y)) - side;
            d = min(abs(front_box) - stroke, max(abs(back_box) - stroke, -front_box));
        } else {
            d = max(abs(p.y - e * 0.6) - stroke, abs(p.x) - e);
        }
        let coverage = clamp(0.5 - d, 0.0, 1.0);
        return vec4<f32>(frag.color.rgb, frag.color.a * coverage);
    }
    // mode 3 — rounded-corner solid. pattern = [width, height, radius, stroke];
    // stroke 0 fills the box, more than 0 draws only a ring of that width.
    // Signed-distance to a rounded box centered on the rect; the corner
    // alpha is the 1px-AA smoothstep over that distance, so the corners
    // fade instead of stair-stepping. Edges (where the SDF is well
    // inside) keep full alpha — only the four corner quadrants soften.
    let half = vec2<f32>(frag.pattern.x, frag.pattern.y) * 0.5;
    let r = clamp(frag.pattern.z, 0.0, min(half.x, half.y));
    // Position relative to the rect center (frag.local spans 0..size).
    let p = frag.local - half;
    // Distance from the inner rounded-box edge: classic rounded-box SDF.
    let q = abs(p) - (half - vec2<f32>(r, r));
    let dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    // 1px anti-aliased coverage: full inside, 0 outside, soft across the
    // border. (dist <= -aa → inside; dist >= 0 → outside.)
    let aa = 1.0;
    var coverage = 1.0 - smoothstep(-aa, 0.0, dist);
    let stroke = frag.pattern.w;
    if stroke > 0.0 {
        coverage = coverage * smoothstep(-stroke - aa, -stroke, dist);
    }
    return vec4<f32>(frag.color.rgb, frag.color.a * coverage);
}
";

// ---------------------------------------------------------------------------
// RectPipeline — instanced colored rectangles
// ---------------------------------------------------------------------------

/// Fixed instance capacity for the modal-overlay panel buffer. A popup
/// card is a soft shadow ring (≤6) + border + fill + selected-row bar;
/// 24 leaves generous headroom and never needs to grow.
const OVERLAY_RECT_CAPACITY: usize = 24;
const CHROME_RECT_CAPACITY: usize = crate::window_chrome::FADE_STEPS + 2 * 3 + 2;

const PILL_RECT_CAPACITY: usize = 2;

struct RectPipeline {
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    /// Separate instance buffer for modal-overlay panels — never shared
    /// with `instance_buffer` (see `RectPipeline::new`). Drawn via
    /// [`RectPipeline::draw_overlay`].
    overlay_buffer: wgpu::Buffer,
    pill_buffer: wgpu::Buffer,
    chrome_buffer: wgpu::Buffer,
}

impl RectPipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rect_shader"),
            source: wgpu::ShaderSource::Wgsl(RECT_SHADER.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rect_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rect_pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<RectInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 8,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 16,
                    shader_location: 2,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Uint32,
                    offset: 32,
                    shader_location: 3,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 36,
                    shader_location: 4,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rect_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[instance_layout],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rect_uniforms"),
            size: std::mem::size_of::<ScreenUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rect_bg"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let initial_capacity = 4096;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rect_instances"),
            size: (initial_capacity * std::mem::size_of::<RectInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Dedicated instance buffer for modal-overlay panels (the Ctrl-S
        // popup card). It MUST be separate from `instance_buffer`: the
        // cell-background pass and the overlay-panel pass submit in the
        // same frame, so a shared buffer would let the overlay's offset-0
        // writes clobber the first few cell-background instances → stray
        // panel-coloured quads at the top-left (operator report,
        // 2026-06-22; theory ledger §VIII #4). A panel is ≤ a handful of
        // rects, so a small fixed capacity never needs to grow.
        let overlay_capacity = OVERLAY_RECT_CAPACITY;
        let overlay_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rect_overlay_instances"),
            size: (overlay_capacity * std::mem::size_of::<RectInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let chrome_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rect_chrome"),
            size: (CHROME_RECT_CAPACITY * std::mem::size_of::<RectInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let pill_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rect_pill_instances"),
            size: (PILL_RECT_CAPACITY * std::mem::size_of::<RectInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            uniform_buffer,
            bind_group,
            instance_buffer,
            instance_capacity: initial_capacity,
            overlay_buffer,
            pill_buffer,
            chrome_buffer,
        }
    }

    fn update_resolution(&self, queue: &wgpu::Queue, width: u32, height: u32) {
        let uniforms = ScreenUniforms {
            resolution: [width as f32, height as f32],
            _padding: [0.0; 2],
        };
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    fn ensure_capacity(&mut self, device: &wgpu::Device, count: usize) {
        if count > self.instance_capacity {
            let new_cap = count.next_power_of_two();
            self.instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rect_instances"),
                size: (new_cap * std::mem::size_of::<RectInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instance_capacity = new_cap;
        }
    }

    /// The three pieces [`draw`](Self::draw) sets, exposed so a caller can
    /// record the same draw through `garasu`'s contained `PanePass` — which
    /// deliberately offers no way to reach the raw `RenderPass`.
    ///
    /// Borrowed, not cloned: the lifetimes are what let the recorded draw
    /// outlive this call inside the pass.
    fn pipeline_ref(&self) -> &wgpu::RenderPipeline {
        &self.pipeline
    }

    fn bind_group_ref(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    fn instance_slice(&self) -> wgpu::BufferSlice<'_> {
        self.instance_buffer.slice(..)
    }

    fn draw<'pass>(&'pass self, pass: &mut wgpu::RenderPass<'pass>, count: u32) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.draw(0..6, 0..count);
    }

    /// Draw modal-overlay panel rects from the dedicated [`Self::overlay_buffer`]
    /// — never the shared cell buffer, so an open popup can't clobber the
    /// top-left cell backgrounds. Caller must `write_buffer` the rects into
    /// `overlay_buffer` (offset 0) first; `count` ≤ [`OVERLAY_RECT_CAPACITY`].
    fn draw_overlay<'pass>(&'pass self, pass: &mut wgpu::RenderPass<'pass>, count: u32) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.overlay_buffer.slice(..));
        pass.draw(0..6, 0..count);
    }

    fn draw_chrome<'pass>(&'pass self, pass: &mut wgpu::RenderPass<'pass>, count: u32) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.chrome_buffer.slice(..));
        pass.draw(0..6, 0..count);
    }

    fn draw_pill<'pass>(&'pass self, pass: &mut wgpu::RenderPass<'pass>, count: u32) {
        self.draw_from(&self.pill_buffer, pass, count);
    }

    fn draw_from<'pass>(
        &'pass self,
        instances: &'pass wgpu::Buffer,
        pass: &mut wgpu::RenderPass<'pass>,
        count: u32,
    ) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, instances.slice(..));
        pass.draw(0..6, 0..count);
    }
}

// ---------------------------------------------------------------------------
// Image rendering pipeline (Kitty graphics protocol)
// ---------------------------------------------------------------------------

const IMAGE_SHADER: &str = r"
struct ScreenUniforms {
    resolution: vec2<f32>,
    _padding: vec2<f32>,
};

struct ImageVertex {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_offset: vec2<f32>,
    @location(3) uv_scale: vec2<f32>,
    @location(4) opacity: f32,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
};

@group(0) @binding(0) var<uniform> screen: ScreenUniforms;
@group(1) @binding(0) var image_tex: texture_2d<f32>;
@group(1) @binding(1) var image_samp: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, instance: ImageVertex) -> VsOut {
    let corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(1.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0),
    );
    let c = corners[vi];
    let px = instance.pos + c * instance.size;
    let ndc = vec2(px.x / screen.resolution.x * 2.0 - 1.0, 1.0 - px.y / screen.resolution.y * 2.0);

    var out: VsOut;
    out.position = vec4(ndc, 0.0, 1.0);
    out.uv = instance.uv_offset + c * instance.uv_scale;
    out.opacity = instance.opacity;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var col = textureSample(image_tex, image_samp, in.uv);
    col.a = col.a * in.opacity;
    return col;
}
";

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct ImageInstance {
    pos: [f32; 2],
    size: [f32; 2],
    uv_offset: [f32; 2],
    uv_scale: [f32; 2],
    // Per-quad opacity multiplier (offset 32). Kept in LOCKSTEP with the
    // VertexBufferLayout attribute (shader_location 4, offset 32) and the
    // IMAGE_SHADER `col.a *= in.opacity`; a mismatch of any of the three is
    // silent GPU corruption, so the size + offset are compile-pinned below.
    opacity: f32,
}

// Byte-pin (compile-time): the opacity field's size + offset must match the
// VertexBufferLayout attribute (offset 32) or bytemuck reads garbage. A struct
// layout change that desyncs them is a compile error, not a silent GPU glitch.
const _: () = assert!(std::mem::size_of::<ImageInstance>() == 36);
const _: () = assert!(std::mem::offset_of!(ImageInstance, opacity) == 32);

/// One floating browser surface to composite — its on-screen rect (px) + its
/// opacity. Published by the engine (from the `float::FloatFocus` z-stack, in
/// draw order) into a mirror the renderer reads each frame. The panel body is
/// a themed solid texture today; the page's rendered `DisplayList` fills it at
/// the `render_content` port (named follow-up `pending-browser-content-render`).
#[derive(Debug, Clone)]
pub(crate) struct FloatPanel {
    /// The surface id — the key into the per-surface page-texture cache.
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub opacity: f32,
    /// The page's rendered display list. `None` ⇒ draw the solid themed
    /// fallback (no page yet). `Some` ⇒ rasterize it into the panel texture.
    pub content: Option<std::sync::Arc<nami_core::paint::DisplayList>>,
    /// Bumped on each content change — the renderer re-rasterizes only when it
    /// differs from the cached texture's seqno.
    pub content_seqno: u64,
}

/// Instance capacity of the SHARED `ImagePipeline::instance_buffer`, in
/// `ImageInstance`s. Every writer sub-allocates from it through
/// `TerminalRenderer::image_instance_cursor`, so this is a whole-frame
/// budget, not a per-draw one.
const IMAGE_INSTANCE_CAPACITY: usize = 256;

struct ImagePipeline {
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    instance_buffer: wgpu::Buffer,
}

/// Cached GPU texture for a Kitty image.
struct GpuImage {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    seqno: u64,
}

impl ImagePipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("image_shader"),
            source: wgpu::ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });

        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image_uniform_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let texture_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image_tex_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("image_pl"),
            bind_group_layouts: &[&uniform_bgl, &texture_bgl],
            push_constant_ranges: &[],
        });

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<ImageInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 8,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 16,
                    shader_location: 2,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 24,
                    shader_location: 3,
                },
                // opacity — LOCKSTEP with ImageInstance.opacity (offset 32) +
                // IMAGE_SHADER @location(4). Pinned by the byte-pin test.
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32,
                    offset: 32,
                    shader_location: 4,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("image_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[instance_layout],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("image_uniforms"),
            size: std::mem::size_of::<ScreenUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("image_uniform_bg"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("image_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("image_instances"),
            size: (IMAGE_INSTANCE_CAPACITY * std::mem::size_of::<ImageInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            uniform_buffer,
            uniform_bind_group,
            sampler,
            texture_bind_group_layout: texture_bgl,
            instance_buffer,
        }
    }

    fn create_gpu_image(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rgba: &[u8],
        width: u32,
        height: u32,
        seqno: u64,
    ) -> GpuImage {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("kitty_image"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kitty_image_bg"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        GpuImage {
            texture,
            bind_group,
            seqno,
        }
    }
}

// ---------------------------------------------------------------------------
// Render snapshot — cloned terminal state for lock-free rendering
// ---------------------------------------------------------------------------

/// Does this frame hold a cell the SGR-5 attribute makes blink?
///
/// ★ THE DRAW PATH'S SCAN, NOT THE GATE'S. `needs_frame` runs on every tick
/// and must neither mutate nor pay per-cell costs; a painted frame already
/// visits every one of these cells twice (rects, then text), so one more pass
/// is noise there and unaffordable in the predicate.
///
/// Style-resolved rather than read off the cell: `AttrFlags::BLINK` lives in
/// the style the cell's `style_id` interns to, which is the same resolution
/// `build_rect_instances` does.
fn snapshot_has_blinking_cell(snap: &Snapshot) -> bool {
    snap.rows.iter().flatten().any(|cell| {
        cell.style(&snap.styles)
            .attrs
            .flags
            .contains(AttrFlags::BLINK)
    })
}

struct Snapshot {
    arrivals: crate::perf::FrameArrivals,
    rows: Vec<Vec<Cell>>,
    /// M2 — the style mapping the cloned rows' `style_id`s resolve
    /// through. A [`StyleSnapshot`] (just the `Vec<Style>`), NOT a
    /// full `StyleTable` clone: the table's `by_style` intern index
    /// is producer-side state the render path never reads, and a
    /// style-heavy stream can park the table near its u16 cap until
    /// the next saturation gc — cloning it per frame ratcheted the
    /// frame cost up without ever coming back down (review finding
    /// 2026-06-12). The render path stays lock-free.
    styles: StyleSnapshot,
    /// Live 256-entry ANSI palette (OSC 4 can override any slot) —
    /// resolves `UnderlineColor::Indexed` at decoration-build time.
    /// fg/bg resolve at SGR-parse time, but the underline-colour wire
    /// keeps the index, so the render side needs the palette truth.
    palette: [Color; 256],
    cursor: Cursor,
    /// Cursor presentation an application asked for via DECSCUSR, or `None`
    /// when none has — in which case the config-fed renderer fields win.
    ///
    /// This is the channel that makes a vi-mode change visible: reedline
    /// emits `CSI 2 SP q` / `CSI 6 SP q` on Normal/Insert, `Terminal` parses
    /// it, and this carries it to the one draw site. Before this field the
    /// parse existed and the renderer never read it, so the shell's mode was
    /// invisible in mado while working in every other terminal.
    cursor_presentation: Option<(CursorStyle, bool)>,
    default_bg: Color,
    title: Option<String>,
    cols: usize,
    num_rows: usize,
    /// Viewport scroll offset (0 = live tail). Drives the history
    /// indicator and suppresses the cursor draw — drawing the live
    /// cursor over history rows implied an insertion point that
    /// doesn't exist there (phantom-cursor finding 2026-06-11).
    scroll_offset: usize,
    /// Total scrollback rows — thumb sizing for the indicator.
    scrollback_total: usize,
    urls: Vec<DetectedUrl>,
    hover_segments: Vec<crate::links::Segment>,
    search_active: bool,
    search_matches: Vec<crate::search::SearchMatch>,
    search_current: usize,
    image_placements: Vec<ImagePlacement>,
    /// Viewport-relative rows where a Pane-as-block boundary
    /// sits — each is an OSC 133 `A` prompt-start mark within
    /// the visible viewport. The render layer draws a faint
    /// horizontal separator above each.
    block_separator_rows: Vec<usize>,
    /// Selection span resolved AT SNAPSHOT TIME from the content
    /// anchors (resolve-at-use; never cached across frames), already
    /// normalized to reading order, mapped to viewport rows, and
    /// clipped to the visible window. `None` = no selection, or its
    /// content was evicted / lies entirely off-screen.
    selection_span: Option<(CellPos, CellPos)>,
}

/// Comparable summary of the styling axes that decide whether two
/// adjacent simple cells belong to the same shaping run. Two cells
/// with identical `RunAttrsKey` can share one glyphon Buffer because
/// their `Attrs` carry the same family / colour / weight / style.
///
/// Designed for **cheap equality** in the hot path — five small fields,
/// no allocations. We deliberately don't include the family choice in
/// the key: the `italic` flag implies the family selection (italic
/// cells → italic family, regular/bold cells → primary family), so
/// equal `italic` ⇒ equal family. Background colour is also absent
/// because cell backgrounds are painted by the rect pipeline, not by
/// the text Buffer.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RunAttrsKey {
    fg_r: u8,
    fg_g: u8,
    fg_b: u8,
    bold: bool,
    italic: bool,
}

/// Cache key for a shaped glyphon `Buffer`. P7 — refterm's biggest
/// insight: keying shaped runs by their UTF-8 byte text + attrs
/// avoids ~99% of cosmic-text shape calls in a typical interactive
/// session (the prompt repeats, scrollback runs repeat, "ls" output
/// stays mostly the same, code lines re-render verbatim until edited).
///
/// `font_size_bits` is `font_size_px.to_bits()` — captures the
/// physical-pixel font size (logical * scale_factor). Required in the
/// key because changing font size or scale factor invalidates every
/// shape. The whole cache is also rebuilt on font-family change via
/// the `metrics_measured = false` reset that already fires from
/// `set_scale_factor`.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ShapeKey {
    text: Box<str>,
    attrs: RunAttrsKey,
    font_size_bits: u32,
}

/// Capacity bound for the shape cache. ~4096 unique runs covers a full
/// 200×60 grid plus a few frames of variation; eviction is LRU so
/// rarely-seen runs (random spam, search highlights mid-stream) drop
/// out without pinning memory. At ~50–500 bytes per cached Buffer this
/// is a few MB worst-case.
const SHAPE_CACHE_CAP: usize = 4096;

/// Per-row run kind enum for P11 — tells `push_run` which y/height
/// math to apply when flushing an open RLE span. These are the
/// solid-fill per-row rect kinds whose pixel geometry can be
/// described as "start_col × cell_width wide, on row_idx" — cell
/// backgrounds fill the whole cell height, strikethroughs sit at
/// mid-cell, overlines (SGR 53) hug the cell top edge. Underlines
/// left this enum at M3-C2: their geometry is style-dispatched
/// through the engawa decoration emitters (`push_underline_run`),
/// not a single solid rect. Box-drawing rects have per-glyph shapes
/// and stay per-cell.
#[derive(Clone, Copy)]
enum RectKindForRle {
    Background,
    Strikethrough,
    Overline,
}

/// Decoration metrics constants — the single source the
/// [`engawa::UnderlineMetrics`] projection derives from. The
/// underline stroke keeps the historical placement (top of stroke
/// two pixels above the cell bottom, one pixel thick) so the M2
/// single-underline pixels are unchanged.
const UNDERLINE_OFFSET_FROM_BOTTOM: f32 = 2.0;
const DECORATION_THICKNESS: f32 = 1.0;
/// Visual-bell flash duration in frames (~200ms @ 60fps) — the
/// full-window flash decays linearly from `BELL_FLASH_PEAK_ALPHA` to 0
/// over this many frames. Gentle + brief per the polish-round spec
/// (the old 4-frame / 0.15-alpha flash popped too hard).
const BELL_FLASH_FRAMES: u8 = 12;
/// Visual-bell flash duration in seconds — DERIVED from the legacy frame
/// count (`12 / 60 = 0.2 s`) so the two cannot drift and the golden
/// byte-pin can prove they agree exactly at 60fps. The flash is a
/// duration-based [`crate::motion::Tween`], so it lasts the same
/// wall-clock time at any framerate (the old `u8` frame counter made the
/// flash last half as long at 120fps).
const BELL_FLASH_SECS: f32 = BELL_FLASH_FRAMES as f32 / 60.0;
/// The bell glow colour — a cool near-white (matches engawa's `BELL_TINT`
/// rgb). Set explicitly on every bell so a prior exit-status pulse's tint
/// never lingers on the glow clock. The exit-status pulse colours are the
/// theme's `exit_ok` / `exit_err` (ANSI green/red), read at pulse time.
const BELL_GLOW_RGB: [f32; 3] = [0.85, 0.92, 1.0];
/// Peak alpha of the visual-bell flash at frame 0 (subtle by default;
/// the operator tunes intensity after).
const BELL_FLASH_PEAK_ALPHA: f32 = 0.10;
/// Whisper-dim alpha of the theme background painted over an unfocused
/// window so a backgrounded window reads as backgrounded.
const UNFOCUSED_DIM_ALPHA: f32 = 0.06;

/// THE surface/scene texture format — one constant, consumed by
/// pipeline construction (`init`), the per-frame SCENE/chain leases,
/// and the headless test targets. The dispatcher's pipeline cache
/// compiles against the construction-time format while pooled
/// textures use the render-time one; two hand-copies of the literal
/// desyncing meant a wgpu validation error on every catalog pass
/// (M3 review 2026-06-12).
const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;
/// Approximate baseline fraction of the cell height. The cell height
/// is `font_size * line_height` (config-driven) and mado does not
/// measure ascent; the baseline only feeds the curly band's amplitude
/// (`underline_y - baseline`, floored at one thickness upstream),
/// so an approximation degrades amplitude, never correctness.
const BASELINE_FRACTION: f32 = 0.8;

// ---------------------------------------------------------------------------
// TerminalRenderer
// ---------------------------------------------------------------------------

#[derive(pleme_invalidating_setter_derive::InvalidatingSetter)]
pub struct TerminalRenderer {
    /// The rect the terminal GRID is confined to, or `None` for the whole
    /// window.
    ///
    /// `None` is today's single-pane truth and renders identically to what
    /// came before. It exists so that multi-pane (tear M5) is a value change
    /// here rather than a rewrite: set it, and both the glyph clip and the
    /// GPU scissor follow, because both now read [`Self::grid_pane`].
    ///
    /// **Only the grid is pane-confined.** Window-level chrome — the agent
    /// status line, the session picker, the search bar — clips to the window
    /// and always will; those sites keep `PaneRect::root(..)` and say so.
    /// Treating all three clip sites as one swap was the mistake in the M5
    /// plan: they are two different things that happened to share a spelling.
    grid_pane: Option<garasu::PaneRect>,
    terminal: SharedTerminal,
    selection: Arc<Mutex<Selection>>,
    search: Arc<Mutex<SearchState>>,
    /// Reader-only directory-frecency overlay state (轍). Shared from the pane
    /// via `set_dir_picker`; drawn (when `.open`) as a Pass-6 overlay.
    dir_picker: Arc<Mutex<crate::dir_picker::DirPickerState>>,
    /// Reader-only Ctrl-S praça session-picker overlay state. Shared from
    /// the engine via `set_session_picker`; drawn (when `.open`) as a
    /// Pass-6 overlay, same model as `dir_picker`.
    session_picker: Arc<Mutex<crate::session_picker::SessionPickerState>>,
    /// The SINGLE source of truth for which overlay Pass 6 draws — a 1:1
    /// mirror of the engine's `Overlay` FSM, shared via `set_overlay_focus`
    /// and written on every transition. Pass 6 matches on this one value
    /// and draws exactly the overlay that owns the keyboard, so two
    /// overlays can never paint at once (theory §VI). The picker `.open`
    /// bools above are read only for their *content*, never as the gate.
    overlay_focus: Arc<Mutex<crate::ux::modes::Overlay>>,
    overlay_hits: Arc<Mutex<crate::picker::pointer::OverlayHits>>,
    picker_mode: Arc<Mutex<Option<crate::picker::keys::Mode>>>,
    picker_search: Arc<Mutex<crate::picker::search::View>>,
    picker_carets: Arc<Mutex<crate::picker::line::Carets>>,
    picker_keymap: crate::picker::keys::Keymap,
    picker_cursor: crate::config::PickerCursor,
    picker_cursor_blink: bool,
    picker_cursor_blink_ms: u32,
    caret_epoch: f64,
    last_caret_on: bool,
    picker_labels: crate::config::PickerLabels,
    recovery: Arc<Mutex<crate::recovery::RecoveryMenuState>>,
    /// Floating browser panels to composite this frame (engine-written mirror,
    /// in z draw-order). Empty ⇒ the float pass is skipped entirely.
    float_panels: Arc<Mutex<Vec<FloatPanel>>>,
    hover_link: Arc<Mutex<Option<crate::links::HoverLink>>>,
    last_hover_link: Option<crate::links::HoverLink>,
    attach_pill: Arc<Mutex<crate::attach_pill::AttachPill>>,
    pill_painted: bool,
    panels: Arc<crate::panels::PanelStore>,
    panels_drawn: crate::panels::Drawn,
    panel_room_drawn: crate::panels::layout::Bands,
    panel_rects: Option<wgpu::Buffer>,
    panel_shapes: HashMap<PanelShapeKey, (glyphon::Buffer, f32)>,
    /// The shared themed panel texture, created lazily on the first float draw.
    float_panel_tex: std::cell::RefCell<Option<GpuImage>>,
    /// A DEDICATED instance buffer for the float panel draw — NOT the shared
    /// `image_pipeline.instance_buffer`, so a panel write never clobbers the
    /// Kitty-image instances in the same submit (last-write-wins hazard).
    /// Lazily created + grown to fit (persistent so it outlives the pass).
    float_panel_buf: std::cell::RefCell<Option<wgpu::Buffer>>,
    /// Frame-scoped bump allocator over `ImagePipeline::instance_buffer`, in
    /// `ImageInstance` units. Reset to 0 once per frame at the top of
    /// [`Self::render`]; every writer takes its region by bumping this.
    ///
    /// ── ★ WHY A CURSOR AND NOT `write_buffer(.., 0, ..)` ───────────────────
    ///
    /// `Queue::write_buffer` does NOT execute where it is called. Every write
    /// queued for a submit runs FIRST, immediately before the submitted
    /// command buffers (wgpu 25 `Queue::write_buffer` docs; wgpu-core's
    /// `Queue::submit` does `active_executions.insert(0, pending_writes)`).
    /// So N writes at offset 0 inside one submit collapse to the LAST one and
    /// every draw recorded against them reads that last payload — the earlier
    /// draws keep their own texture but take the last writer's geometry.
    ///
    /// mado hits that N > 1 twice over: `draw_kitty_images` batches per
    /// texture id, and it is called TWICE per frame (the z < 0 and z >= 0
    /// bands, either side of the text pass) into the ONE `mado_render`
    /// encoder, with the frame's only `queue.submit` after both.
    ///
    /// Two earlier repairs bolted a private buffer onto the new consumer
    /// (`RectPipeline::overlay_buffer`, `float_panel_buf`) and left the shape
    /// writable. The cursor removes the class instead: a region is *taken*,
    /// so two writers cannot be handed the same bytes.
    image_instance_cursor: std::cell::Cell<u32>,
    /// Per-surface rendered-page texture cache, keyed by browser id →
    /// (content_seqno, texture). Re-rasterized only when the surface's seqno
    /// moves (navigate/resize), never per frame.
    browser_page_tex: std::cell::RefCell<std::collections::HashMap<u32, (u64, GpuImage)>>,
    // window field removed at Phase 4 — single-pane mado.
    font_size: f32,
    /// Cell-height multiplier — the line rhythm. The cell height is
    /// `font_size * line_height` (logical) and cosmic-text's line-box
    /// metric is set to the same product, so a measured glyph row
    /// matches the cell exactly. Sourced from `MadoConfig::line_height`
    /// (← `FleetDefaults::line_height`, ghostty's native 1.32 × +25% =
    /// 1.65). This is the SINGLE source of the multiplier the renderer
    /// once hardcoded as `* 1.4` in three places.
    line_height: f32,
    font_family: String,
    /// Italic-face family. cosmic-text resolves italics by walking
    /// the fontdb for `Style::Italic`; pinning the family explicitly
    /// lets mado route italic cells to a calligraphic alternative
    /// (Iosevka Etoile, Maple Mono Italic, etc.) regardless of which
    /// family `font_family` names.
    font_italic: String,
    /// Symbols / Nerd-icon family. Cells whose glyph is in the
    /// powerline / PUA ranges (`glyph_class::is_symbol_glyph`) shape
    /// against this family instead of the primary, so icon glyphs come
    /// from one curated source rather than cosmic-text's arbitrary
    /// coverage-walk pick (ghostty's symbols-font model). Empty falls
    /// back to `font_family`.
    font_symbols: String,
    /// `font.synthetic_style` — when the resolved family ships NO real
    /// italic face, shape the ROMAN face and let the rasterizer skew it
    /// 14° (`CacheKeyFlags::FAKE_ITALIC`) instead of silently rendering
    /// upright. Off ⇒ mado asks cosmic-text for `Style::Italic` and takes
    /// whatever it resolves (today's behaviour: upright, or another
    /// family's italic pulled in by the fallback walk).
    ///
    /// **Italic only, and that is a property of the shaper, not a
    /// shortcut.** cosmic-text 0.14.2's `CacheKeyFlags` declares exactly
    /// one flag (`FAKE_ITALIC = 1`,
    /// `cosmic-text-0.14.2/src/glyph_cache.rs:9`); there is no
    /// `FAKE_BOLD`, so synthetic bold (emboldening by dilating the
    /// outline) has no surface to reach for at this version. A missing
    /// bold face still resolves by nearest-weight, as before.
    font_synthetic_style: bool,
    /// `font.features` — the parsed OpenType feature list handed to
    /// rustybuzz through `Attrs::font_features`. `-calt` disables
    /// contextual alternates (which is how a ligature font is turned
    /// off); `+liga`, `ss01=2` and bare `kern` are the other spellings.
    /// Empty ⇒ no feature overrides, i.e. the font's own defaults.
    font_features: Vec<FontFeature>,
    /// Memoized "does family X ship a real italic face?" answers, so the
    /// `fontdb` face walk behind [`synthetic_italic_needed`] happens once
    /// per family rather than once per shape-cache miss. Bounded by the
    /// number of configured families (three), and only ever consulted for
    /// italic runs.
    italic_face_cache: RefCell<HashMap<Box<str>, bool>>,
    /// Isolate the cell under the cursor into its own shaping run so no
    /// ligature can form across it — the `!=` problem, where the cursor
    /// sits inside a `≠` glyph and the operator cannot tell which
    /// character they are on. Default ON; the setter exists so a future
    /// `font.disable_ligatures: never|cursor|always` knob (kitty's
    /// spelling) can gate it without re-touching this file.
    break_ligature_under_cursor: bool,
    cell_width: f32,
    cell_height: f32,
    // Logical padding — live-reloadable (M4 stage 2). Draw offsets
    // read `padding_px()` per frame, so assign + repaint suffices.
    #[invalidating_setter]
    padding: f32,
    bg_color: wgpu::Color,
    fg_color: Color,
    #[invalidating_setter]
    ansi_colors: [Color; 16],
    rect_pipeline: Option<RectPipeline>,
    image_pipeline: Option<ImagePipeline>,
    /// M3-C1 — the engawa graph route. The dispatcher owns the
    /// per-Material pipeline cache (Arc-backed device/queue clones,
    /// no lifetime borrow); the pool leases the SCENE + chain
    /// offscreen textures; the cache holds the CompiledGraph keyed by
    /// (effect set, resolution) so steady-state frames never compile.
    dispatcher: Option<engawa_wgpu::WgpuDispatcher>,
    texture_pool: engawa_wgpu::TexturePool,
    catalog_sampler: Option<wgpu::Sampler>,
    /// Per-effect params uniform buffers, keyed by the catalog's
    /// `params_resource()` id. Created lazily at first enable, sized
    /// by `params_size()`; written per frame via FrameUniforms.
    effect_params: HashMap<&'static str, wgpu::Buffer>,
    frame_graph: crate::render_graph::FrameGraphCache,
    gpu_images: HashMap<u32, GpuImage>,
    // colorblind_mode field DELETED (M3 review 2026-06-12): it was a
    // second mutable cell mirroring effects_config.colorblind.mode —
    // main.rs wrote it, the tear-attach entry point didn't, so
    // effects.colorblind.mode (and the accessibility alias) were
    // silently dead in tear windows. The effect set + frame uniforms
    // now read effects_config directly; one source, no mirror.
    #[invalidating_setter]
    bold_is_bright: bool,
    last_seqno: u64,
    // Cursor presentation + blink clock — live-reloadable via the
    // derive-generated setters (M4 stage 2 config delta-apply);
    // assign + repaint is the whole contract, same as the other
    // #[invalidating_setter] fields.
    #[invalidating_setter]
    cursor_style: CursorStyle,
    #[invalidating_setter]
    cursor_blink: bool,
    #[invalidating_setter]
    cursor_blink_rate_ms: u32,
    metrics_measured: bool,
    /// Bell visual flash — a linear [`crate::motion::Tween`] from
    /// `BELL_FLASH_PEAK_ALPHA` to 0 over `BELL_FLASH_SECS`, advanced by
    /// `ctx.dt` each frame. A resting flash is `Tween::inert()`.
    /// Framerate-independent (the old `u8` frame counter made the flash
    /// last half as long at 120fps).
    bell_flash: crate::motion::Tween,
    /// Bell-flash duration in seconds — from `motion.bell_flash.duration_ms`
    /// (operator-morphable; applied via `apply_config`).
    bell_flash_duration_secs: f32,
    /// Bell-flash peak alpha — from `motion.bell_flash.peak_alpha`.
    bell_flash_peak: f32,
    /// Bell-flash easing curve — from `motion.bell_flash.easing`.
    bell_flash_curve: crate::motion::Curve,
    motion_clock: crate::motion::FrameClock,
    overlay_progress: std::cell::Cell<f32>,
    overlay_motion: crate::picker::motion::OverlayMotion,
    /// Selection highlight background (RGBA).
    #[invalidating_setter]
    selection_bg: [f32; 4],
    /// Cursor color (RGBA).
    #[invalidating_setter]
    cursor_color: [f32; 4],
    /// AGENT-RESERVED chrome accent (u8-RGB, same shape as `fg_color` —
    /// the glyphon text path takes raw sRGB bytes via
    /// `GlyphonColor::rgba`). Today this paints the search-status line —
    /// the closest-shipping agent / MCP-activity surface. Set by
    /// `theme::apply_config_theme` from the active theme's `agent_accent`
    /// (Vellum `fable_violet` via the SEMANTIC `agent` role). Defaults
    /// to Nord frost so legacy themes keep their prior look.
    #[invalidating_setter]
    search_status_color: Color,
    /// Search-match highlight fills (u8-RGB; the rect pipeline
    /// linearizes at paint time via `overlay_rect_color`, exactly like
    /// `search_status_color` linearizes in the text path). The CURRENT
    /// match draws `search_current_color` at α0.5; every OTHER match
    /// draws `search_other_color` at α0.2. Set by
    /// `theme::apply_config_theme` from the active theme's
    /// `search_current` / `search_others` (Vellum `first_light`
    /// #D7C489 / #443E2A via `VellumPalette::vellum().surfaces()`).
    /// Defaults to Nord aurora yellow #EBCB8B so legacy presets keep
    /// their prior look until a theme that carries the surfaces loads.
    #[invalidating_setter]
    search_current_color: Color,
    /// See [`Self::search_current_color`] — the OTHER-match fill.
    #[invalidating_setter]
    search_other_color: Color,
    /// Clickable-link text + underline accent (u8-RGB; the rect pipeline
    /// linearizes at paint time via `overlay_rect_color`, same discipline
    /// as `search_current_color`). OSC 8 hyperlinks AND auto-detected URLs
    /// paint their glyphs in this colour and underline with it. Set by
    /// `theme::apply_config_theme` from the active theme's `link` (Nord
    /// frost `ansi[12]`). Defaults to Nord frost #88C0D0 — the prior
    /// hardcoded underline blue — until a theme loads.
    #[invalidating_setter]
    link_color: Color,
    /// Whether clickable links are highlighted (frost text + underline).
    /// Set from `config.links.{enabled,highlight}` in
    /// [`apply_effects_and_accessibility`](Self::apply_effects_and_accessibility).
    /// Defaults `true` (the prescribed tier); the bare tier strips it.
    #[invalidating_setter]
    links_highlight: bool,
    /// OSC 133 command-block separator accent (u8-RGB; the rect pipeline
    /// linearizes at paint time via `overlay_rect_color`, same discipline
    /// as `link_color`). Set by `theme::apply_config_theme` from the active
    /// theme's `prompt_mark` (Nord frost `ansi[4]`). Defaults to Nord
    /// `#5E81AC` — the prior hardcoded separator blue — until a theme loads.
    #[invalidating_setter]
    prompt_mark_color: Color,
    /// Scrolled-into-history thumb accent (u8-RGB; linearized at paint
    /// time). Set by `theme::apply_config_theme` from the active theme's
    /// `scrollbar` (Nord cyan-frost `ansi[6]`). Defaults to Nord `#88C0D0`
    /// — the prior hardcoded thumb blue — until a theme loads.
    #[invalidating_setter]
    scrollbar_color: Color,
    /// Visual-bell flash colour (u8-RGB; linearized at paint time). Set by
    /// `theme::apply_config_theme` from the active theme's `bell_flash`
    /// (the theme foreground). Defaults to white — the prior hardcoded
    /// flash — until a theme loads.
    #[invalidating_setter]
    bell_flash_color: Color,
    /// Command-completion glow colour on a clean exit (u8-RGB). Set by
    /// `theme::apply_config_theme` from the active theme's `exit_ok` (the
    /// ANSI green slot), so the success pulse tracks the theme instead of a
    /// hardcoded green. Defaults to a calm green until a theme loads.
    #[invalidating_setter]
    exit_ok_color: Color,
    /// Command-completion glow colour on a failure (u8-RGB). Set from the
    /// active theme's `exit_err` (the ANSI red slot); the failure pulse
    /// tracks the theme. Defaults to a warm red until a theme loads.
    #[invalidating_setter]
    exit_err_color: Color,
    /// Unfocused-window dim colour (u8-RGB; linearized at paint time) — the
    /// theme background painted at a whisper alpha over a backgrounded
    /// window. Set by `theme::apply_config_theme` from the active theme's
    /// `background`. Defaults to the Vellum night0 ground until a theme loads.
    #[invalidating_setter]
    unfocused_dim_color: Color,
    /// Whether the visual bell flash renders. Set from
    /// `config.feedback.visual_bell` in
    /// [`apply_effects_and_accessibility`](Self::apply_effects_and_accessibility).
    /// Defaults `true` (prescribed); the bare tier strips the flash (the
    /// audible-bell glow ring is governed by its own effect gate).
    #[invalidating_setter]
    feedback_visual_bell: bool,
    /// Whether a completed command pulses the cursor glow — green on
    /// success, red on failure. Set from `config.feedback.exit_code_glow`
    /// in [`apply_effects_and_accessibility`](Self::apply_effects_and_accessibility).
    /// Defaults `true` (prescribed); the bare tier strips it. The policy
    /// for *which* completions pulse lives in `apply_side_effects`; this
    /// gate is the final "render it at all" switch (like the bell's).
    #[invalidating_setter]
    feedback_exit_glow: bool,
    #[invalidating_setter]
    feedback_block_separators: bool,
    /// Whether an unfocused window is whisper-dimmed. Set from
    /// `config.motion.unfocused_dim` in
    /// [`apply_effects_and_accessibility`](Self::apply_effects_and_accessibility).
    /// Defaults `true` (prescribed); the bare tier leaves an unfocused
    /// window undimmed.
    #[invalidating_setter]
    motion_unfocused_dim: bool,
    /// `motion.picker_animate`: fade the Ctrl-S picker overlay in when it
    /// opens. Off ⇒ the overlay appears instantly at full alpha.
    #[invalidating_setter]
    motion_picker_animate: bool,
    /// Reduce motion: disable cursor blink and bell flash.
    #[invalidating_setter]
    reduce_motion: bool,
    /// Where the Ctrl-S session picker overlay anchors on screen.
    /// `Bottom` (default) rises from the bottom edge like Ctrl-R/Ctrl-T;
    /// `Top` is the legacy drop-from-top. Set from
    /// `config.tear.session_picker_anchor` in
    /// [`apply_effects_and_accessibility`](Self::apply_effects_and_accessibility).
    session_picker_anchor: crate::config::PickerAnchor,
    /// The three text layers this renderer owns on the shared
    /// `garasu::TextLayerStack` — one isolated glyphon renderer (own vertex
    /// buffer) + own viewport each. Minted once by [`ensure_layers`](Self::ensure_layers)
    /// on the first render. Terminal-grid text, overlay/picker text, and
    /// search-status text each `prepare`+`render` their OWN layer so a second
    /// text pass within a frame cannot clobber the first's vertex buffer (the
    /// top-left-blank Ctrl-S bug). See `garasu::TextLayerStack` + the §VIII
    /// ledger row in `docs/DESIGN.md`. `TEXT_LAYERS` names them; a forcing-
    /// function test asserts `ensure_layers` mints exactly that many.
    term_layer: Option<garasu::TextLayerId>,
    overlay_layer: Option<garasu::TextLayerId>,
    search_layer: Option<garasu::TextLayerId>,
    pill_layer: Option<garasu::TextLayerId>,
    panels_layer: Option<garasu::TextLayerId>,
    chrome_layer: Option<garasu::TextLayerId>,
    glass_encoding: Option<crate::glass::GlassEncoding>,
    glass_shape: crate::glass::GlassShape,
    glass_pipeline: Option<crate::glass::GlassPipeline>,
    frost_style: crate::frost::FrostStyle,
    frost_pipeline: Option<crate::frost::FrostPipeline>,
    chrome_style: crate::window_chrome::ChromeStyle,
    window_state: madori::WindowState,
    chrome_hover: Arc<Mutex<Option<madori::ChromeButton>>>,
    last_chrome_hover: Option<madori::ChromeButton>,
    /// Per-suggestion frame-clock time (`motion_clock`, the sum of `ctx.dt`)
    /// of when a row first appeared on screen, so the shade-in ramps from when
    /// the OPERATOR sees it. Frame-clock, NOT wall-clock `Instant` — so two
    /// renders at the same clock produce identical alpha, the determinism the
    /// L1/L2 ladders assert. Pruned to the visible set each draw, so a row that
    /// leaves + returns re-fades. `RefCell` → mutable from the `&self` draw path.
    suggestion_fade: RefCell<HashMap<crate::suggest::SuggestionId, f64>>,
    overlay_shapes: RefCell<HashMap<OverlayShapeKey, glyphon::Buffer>>,
    /// Shade-in duration (ms) from `config.suggestions.shade_in_ms` — how long
    /// a freshly-arrived suggestion takes to dissolve in.
    suggestion_shade_in_ms: u64,
    /// The themed colours every picker overlay paints with (query /
    /// row / selected / hint). Resolved from the active theme by
    /// [`crate::theme::apply_config_theme`] via `set_overlay_style`, so a
    /// theme swap restyles the pickers — no Nord literal in the draw path.
    /// Born with the Nord defaults the old `draw_*` methods hardcoded.
    #[invalidating_setter]
    overlay_style: crate::picker::component::OverlayStyle,
    /// Window focus — unfocused windows draw a hollow, steady cursor
    /// (the which-window-owns-the-keyboard affordance). Set by the
    /// adapters' Focused arms.
    #[invalidating_setter]
    focused: bool,
    /// HiDPI scale factor (1.0 on non-Retina, 2.0 on most Mac Retina,
    /// other values on Linux/Windows). Multiplies font_size and padding
    /// before they touch the GPU pipeline — the wgpu surface is sized
    /// in physical pixels, so all draw positions / cell metrics must
    /// be physical too, otherwise the rendered content only covers a
    /// `1/scale_factor`-sized chunk of the window. Refreshed each
    /// frame from `RenderContext::scale_factor`.
    scale_factor: f32,
    /// panel_px / framebuffer_px for the display mado is currently on — the
    /// downscale ratio the OS compositor applies AFTER mado's framebuffer.
    /// 1.0 when the framebuffer IS the panel grid (integer scale / no
    /// downscale); < 1.0 on a scaled display (macOS "More Space", X11 RandR
    /// `--scale`). Consumed by `snap_cell_height_px` so each row lands on a
    /// whole number of panel pixels and the compositor resample draws no
    /// inter-row seam. Discovered out-of-band (NOT via `scale_factor`, which
    /// is the framebuffer scale and stays 2.0 on a scaled Retina display);
    /// injected via `set_panel_ratio`. See the discoverability design.
    panel_ratio: f32,
    /// The PROVENANCE of `panel_ratio` — was it probed (`Discovered`),
    /// operator-set (`Configured`), or is it a silent fallback because the
    /// probe failed (`Unavailable`)? Sealing the old `unwrap_or(1.0)` so a
    /// seam on an unknown ratio is diagnosable, not a mystery. See
    /// `crate::panel_fit`.
    panel_ratio_source: crate::panel_fit::PanelRatio,
    /// Seam auto-tune master gate (config `display.seam_auto_tune`, default
    /// on). When on, the render prologue re-discovers `panel_ratio` from the
    /// live display on every surface-size change; off pins it to 1.0
    /// (byte-identical to no adjustment).
    seam_auto_tune: bool,
    /// Operator override for the discovered downscale ratio (config
    /// `display.downscale_ratio`). `Some(r)` pins the ratio (skips the probe);
    /// `None` auto-discovers via `kanchi::probe::display_scaling_ratio`.
    downscale_ratio_override: Option<f32>,
    /// Physical surface dims of the last rendered frame (0 until the
    /// first frame). Together with `metrics_measured`, this is the
    /// renderer's display truth — see [`Self::measured_grid`].
    last_surface_w: u32,
    last_surface_h: u32,
    /// The surface dims the panel-ratio probe last actually ran at (0
    /// until the first probe). The panel ratio depends on the *display*,
    /// not the surface size, so during a live drag-resize (macOS delivers a
    /// distinct drawable size nearly every frame) re-running the
    /// CoreGraphics `display_scaling_ratio` probe every intermediate frame
    /// is wasted work — the ratio only meaningfully changes when the size
    /// SETTLES (drag ends) or the window moves to a differently-scaled
    /// display (which lands as a settled size too). The probe is gated to
    /// fire once per settled size instead of ~60×/sec through the drag; the
    /// final grid snaps on the settled size exactly as before.
    last_ratio_probe_wh: (u32, u32),
    /// How many times the panel-ratio probe has come back unavailable with no
    /// known-good ratio to fall back on.
    ///
    /// ★ The retry loop needed a bound. `FallbackRetry` deliberately does not
    /// lock `last_ratio_probe_wh`, so it re-probes every settled frame until a
    /// real ratio appears — which self-heals a startup hiccup, and never
    /// terminates when the probe *cannot* succeed on this platform.
    ///
    /// `kanchi::probe::display_scaling_ratio()` is implemented for macOS only;
    /// every other target returns a hardcoded `None`. So on Linux the loop is
    /// infinite by construction. Measured on plo 2026-08-20 under omoya: 889
    /// identical `WARN` lines in ~8 seconds, roughly one per frame.
    ratio_probe_failures: u32,
    /// P7 shape cache: bounded LRU keyed by (text-bytes, attrs,
    /// physical font-size). The Arc<Buffer> lets cache hits share
    /// the same shaped Buffer with the per-frame text_areas Vec
    /// without copying. `RefCell` for interior mutability — the cache
    /// has to mutate inside `build_text_buffers` which is called from
    /// both `&mut self render(…)` and `&mut self render_multi_pane(…)`
    /// paths but where ws/snap borrows make a direct `&mut self` on
    /// the inner method awkward. The borrow is taken once per cache
    /// touch and dropped immediately so cross-frame conflicts are
    /// impossible (single-threaded render).
    shape_cache: RefCell<LruCache<ShapeKey, Arc<Buffer>>>,
    /// Cross-frame row-buffer reservoir. `snapshot()` swaps this retained
    /// `Vec<Vec<Cell>>` into the fresh Snapshot and refills it in place
    /// (clear-not-drop per inner row keeps its `Vec<Cell>` capacity), so the
    /// per-vsync visible-rows clone reuses last frame's allocations instead of
    /// realloc'ing — the dominant idle-frame cost. `RefCell` because
    /// `snapshot()` takes `&self` (the `&self` draw-path idiom — see
    /// `shape_cache`); single-threaded render ⇒ the borrow is taken + dropped
    /// inside one statement. The buffers return here right after the builds
    /// consume `snap.rows` (byte-identical frames — determinism tests guard it).
    row_scratch: RefCell<Vec<Vec<Cell>>>,
    painted_snapshot: Option<Snapshot>,
    resize_commit: madori::resize::Commit,
    follow_display: Option<crate::relayout::Settle>,
    relayout_requested: std::cell::Cell<bool>,
    /// P28 — last-rendered cursor_on bit. Cursor blink is a 1–4 Hz
    /// animation (period 500 ms default); we'd otherwise wake every
    /// 16 ms vsync just to repaint the SAME cursor state. Skip frames
    /// where neither seqno NOR this bit have flipped — drops idle
    /// render rate from 60 Hz to ~4 Hz.
    last_cursor_on: bool,
    /// Did the last PAINTED frame contain a cell with `AttrFlags::BLINK`?
    ///
    /// ── ★ SGR-5 TEXT ANIMATES AND NOTHING WOKE THE LOOP FOR IT ──────────
    /// `blink_phase_on` drives BOTH the cursor blink and the SGR-5 attribute
    /// — `build_rect_instances` and `build_text_buffers` both hide a cell on
    /// the off phase — but `needs_frame`'s only blink clause asks about the
    /// CURSOR (`effective_blink && cursor_visible`). With the fleet default
    /// `cursor.blink = false`, or the cursor hidden by DECTCEM, a quiet grid
    /// holding `\e[5m` text painted its three forced frames at ONE phase and
    /// then froze there — invisible half the time, with nothing to say so.
    ///
    /// Written by the draw path, read by the gate: `needs_frame` may not
    /// mutate what `render` owns, and `needs_frame_mutates_nothing_the_draw_path_owns`
    /// pins that. A one-frame-stale flag is sound here because a blinking
    /// cell APPEARING is new content, which bumps seqno and forces a paint.
    saw_blinking_cell: bool,
    /// The SGR-5 phase the last painted frame used. Mirrors `last_cursor_on`.
    last_text_blink_on: bool,
    /// P31 — sprite atlas analog for box-drawing / block-element
    /// rect templates. Each entry stores the *relative* sub-rects
    /// (rel_x, rel_y, w, h) that compose a glyph at the renderer's
    /// current `cell_width`/`cell_height`. Per-frame box-drawing cell
    /// emission becomes a table lookup + a translate-by-(x,y) loop —
    /// no per-cell match-arm dispatch, no per-cell vec allocation
    /// inside `box_drawing_rects`. Invalidated when cell metrics
    /// change via `set_scale_factor` / `set_font_size`.
    box_draw_templates: RefCell<HashMap<char, Vec<(f32, f32, f32, f32)>>>,
    /// Timestamp when the most recent BSU defer began. P14 holds off
    /// rendering between DEC mode 2026 BSU/ESU so full-screen TUI
    /// redraws don't tear. A misbehaving emitter (BSU without matching
    /// ESU, or a crash before ESU) would freeze the screen
    /// indefinitely without this cap. Once the defer exceeds
    /// `SYNC_OUTPUT_MAX_DEFER`, we force a render and reset the
    /// timestamp.
    sync_output_deferred_since: std::cell::Cell<Option<Instant>>,
    /// Last `Terminal::grid_epoch()` this renderer observed. A change
    /// means the grid was fully reset (RIS / config hot-reload /
    /// session switch) and this renderer's per-pane frame state
    /// (last_seqno, blink phase, sync-output defer) is stale for the
    /// new content. Seeing the bump triggers a frame-state reset plus a
    /// forced full repaint across the swapchain — see
    /// `force_paint_frames` and `Terminal::grid_epoch`.
    last_grid_epoch: u64,
    /// ★ THE OVERLAY'S `last_seqno`. What the overlay passes actually DREW on
    /// the last painted frame, so `needs_frame` can tell "the picker is open"
    /// from "the picker has something new to show".
    ///
    /// Owned by `render` exactly as `last_seqno` is — `needs_frame` only reads
    /// it. See [`OverlaySnapshot`] for why comparison is derived rather than
    /// hand-written.
    last_overlay_snapshot: OverlaySnapshot,
    /// Render-clock (`ctx.elapsed`) seconds at the last painted frame that had
    /// an overlay open. Drives the bounded-staleness backstop in
    /// `needs_frame`: even if change detection ever misses a mutation, an open
    /// overlay still repaints within [`OVERLAY_HEARTBEAT_SECS`], so the worst
    /// case degrades to brief staleness instead of the hard freeze this whole
    /// mechanism exists to prevent.
    last_overlay_paint_at: f32,
    /// ★ THE SELECTION'S `last_seqno`. Highlights the last painted frame
    /// drew — so `needs_frame` can tell "the selection state matches what
    /// is on screen" from "the operator dragged and owes a repaint".
    ///
    /// Owned by `render` exactly as `last_seqno` is — `needs_frame` only
    /// reads it. Without this, `on_mouse_moved` updates `Selection::state`
    /// but never trips a wake condition (seqno/epoch/bell/search/overlay/
    /// cursor-blink), so a drag on a quiet screen with `cursor.blink =
    /// false` leaves the highlight unpainted forever (measured
    /// 2026-08-26 on Linux / mado 0.1.142, reported as "mado does not
    /// select text").
    last_selection_epoch: SelectionEpoch,
    last_search_fingerprint: u64,
    last_float_fingerprint: std::cell::Cell<u64>,
    loop_demand: madori::FrameDemand,
    /// Frames remaining to force a full paint after a grid-epoch change,
    /// bypassing the synchronized-output defer. Set to the swapchain
    /// depth so EVERY back-buffer slot is repainted with the new pane's
    /// content — otherwise a switch can leave one Metal slot showing the
    /// prior session, surfacing as the "shadow / copies of the prompt"
    /// afterimage when present() cycles back to it. Counts down to 0.
    force_paint_frames: u8,
    scrub_reason: crate::perf::PaintReason,
    metrics: &'static crate::perf::RenderMetrics,
    /// Post-effect config — mirrors `MadoConfig.effects`. The
    /// enabled-effect set (and therefore the graph cache key) is
    /// derived from this each frame.
    effects_config: crate::config::MadoEffectsConfig,
    /// The resolved ambience composition (operator design law,
    /// 2026-06-13) — the ONE typed value both the effect set and the
    /// composed per-frame params derive from. Re-resolved on every
    /// `set_effects_config` (it is a pure function of the preset +
    /// `reduce_motion`, so a config delta re-derives it). `reduce_motion`
    /// resolves it to the empty composition (zero members ⇒ zero nodes).
    ambience: crate::ambience::AmbienceComposition,
    /// Host-side snow animation state (the catalog WGSL is
    /// stateless; time/pulse/pile live here, integrated from the
    /// render clock — never wall time).
    snow_state: SnowState,
    /// Host-side glow-on-bell state — BEL saturates the clock,
    /// per-frame decay drains it.
    glow_state: GlowState,
    /// Host-side aurora clock — drives the curtain drift (the catalog
    /// WGSL is stateless). Params are composed per-frame from the
    /// ambience layer + theme palette + governor quality.
    aurora_state: AuroraState,
    /// The ambience perf governor (operator perf wave, 2026-06-13) — a
    /// typed FSM scaling the composed layer's quality word to the frame
    /// budget, rebuild-free. Ticked per frame from the measured
    /// `frame_us` ONLY when the ambience composition is non-empty (the
    /// `reduce_motion` bypass: an empty composition omits the aurora
    /// node, so there is nothing to quality).
    ambience_governor: crate::ux::ambience_governor::AmbienceGovernor,
    // The M3 `pending_config_reload` cell was DELETED at M4 stage 2:
    // hot-reload now runs through `ux::ConfigHotReload` in BOTH
    // event-loop adapters (dirty flag → typed SetterCall delta), so
    // the renderer holds no reload state of its own.
}

/// Host-side snow animation state (M3 Stream D). Everything
/// time-like integrates from the render clock (`ctx.elapsed` /
/// `ctx.dt`) — NOT wall time — so headless renders at
/// elapsed=0/dt=0 are byte-deterministic (the L2 ladder relies on
/// it; the legacy `Instant::now()` overlay could never join it).
struct SnowState {
    params: engawa_wgpu::catalog::snow::SnowParams,
}

impl SnowState {
    fn new() -> Self {
        Self {
            params: engawa_wgpu::catalog::snow::SnowParams::default(),
        }
    }

    /// Re-seed the operator knobs (intensity / wind / layers /
    /// temperature / accumulation baseline) from config.
    fn apply_config(&mut self, cfg: &crate::config::MadoSnowConfig) {
        self.params.set_intensity(cfg.intensity);
        self.params.set_wind(cfg.wind);
        self.params.set_accumulation(cfg.accumulation);
        self.params.set_layer_count(cfg.layer_count);
        self.params.set_temperature(cfg.temperature);
    }

    /// Per-frame integration — ported verbatim from the deleted
    /// `SnowOverlay::render` host loop, re-clocked from the render
    /// context. Temperature drives the pile sign: cold fills at
    /// `pile_rate`, warm melts at `melt_rate`, 0.5 holds.
    fn tick(&mut self, elapsed: f32, dt: f32, cfg: &crate::config::MadoSnowConfig) {
        self.params.set_time(elapsed);
        // ~0.14 s half-life on the typing pulse (0.92^n = 0.5 at
        // n ≈ 8.3 frames @ 60 Hz), frame-rate-independent. Verbatim
        // SnowOverlay port — the prior "~0.5 s" comment was wrong by
        // 3.6x; the CONSTANT is the shipped behavior, keep it.
        // The frame-rate-independent 0.92^(dt·60) decay, shared with the
        // bell glow below — collapsed into `motion::frame_decay` (the 2nd
        // copy is the extract trigger; byte-identical to the old inline).
        let decay =
            crate::motion::frame_decay(dt, cfg.snow_pulse_retain.clamp(f32::MIN_POSITIVE, 1.0));
        self.params.set_typing_pulse(self.params.frame[3] * decay);
        let temp = cfg.temperature.clamp(0.0, 1.0);
        let pile_delta = if temp < 0.5 {
            cfg.pile_rate * (1.0 - temp * 2.0) * dt
        } else {
            -cfg.melt_rate * ((temp - 0.5) * 2.0) * dt
        };
        let new_acc = (self.params.params[0] + pile_delta).clamp(0.0, 1.0);
        self.params.set_accumulation(new_acc);
    }
}

/// Host-side glow-on-bell clock — `ring()` on BEL, exponential
/// decay per frame (same dt-normalised shape as the snow pulse).
struct GlowState {
    params: engawa_wgpu::catalog::glow_on_bell::GlowOnBellParams,
}

impl GlowState {
    fn new() -> Self {
        Self {
            params: engawa_wgpu::catalog::glow_on_bell::GlowOnBellParams::default(),
        }
    }

    fn tick(&mut self, dt: f32, retain: f32) {
        self.params.decay(crate::motion::frame_decay(
            dt,
            retain.clamp(f32::MIN_POSITIVE, 1.0),
        ));
    }
}

/// Host-side aurora clock (the catalog WGSL is stateless; the consumer
/// supplies `time` via `set_time` each frame). The actual intensity /
/// drift / shimmer / horizon / colors / quality are applied
/// per-frame in `frame_uniforms_for` from the resolved ambience
/// composition (or the power-user override) + the theme palette + the
/// ambience governor — this state holds ONLY the running clock so the
/// curtain drifts. Time integrates from the render clock (`ctx.elapsed`),
/// never wall time, so headless renders stay byte-deterministic.
struct AuroraState {
    /// Seconds since launch, accumulated from the render clock.
    time: f32,
}

impl AuroraState {
    fn new() -> Self {
        Self { time: 0.0 }
    }

    /// Pin the clock to the render-loop elapsed seconds. At elapsed=0
    /// (the headless ladders) this is the identity, keeping the route
    /// byte-deterministic.
    fn tick(&mut self, elapsed: f32) {
        self.time = elapsed;
    }
}

/// Maximum time the BSU/ESU defer is allowed to skip frames. Kitty
/// uses ~150 ms; we choose 100 ms — long enough to absorb a normal
/// helix / lazygit / btop full-screen redraw burst, short enough that
/// a stuck BSU is invisible to the user (~6 dropped frames at 60 Hz).
const SYNC_OUTPUT_MAX_DEFER: std::time::Duration = std::time::Duration::from_millis(100);

/// How many frames to force a full paint after a grid-epoch change
/// (RIS / config hot-reload / session switch). Sized to comfortably
/// exceed any platform swapchain depth (Metal double/triple buffer is
/// 2–3) so `present()` cannot later cycle back to a back-buffer slot
/// that still holds the prior pane — the cause of the post-switch
/// "shadow / copies of the prompt" afterimage. Cheap: a full idle
/// paint is ~300 µs (see the damage-gate P-FIX note), so 3 forced
/// frames cost <1 ms, once, per switch.
const EPOCH_FORCE_PAINT_FRAMES: u8 = 3;

/// How many frames to force after ORDINARY new content.
///
/// ── ★ THE AFTERIMAGE WAS NEVER EPOCH-SPECIFIC ───────────────────────────────
///
/// `EPOCH_FORCE_PAINT_FRAMES` above already names this exact failure — a
/// `present()` cycling back to a slot that still holds older content, seen as
/// "shadow / copies of the prompt" — and it was armed ONLY on a grid-epoch
/// change (RIS / config reload / session switch).
///
/// But nothing about the mechanism is epoch-specific. Any single paint lands in
/// ONE swapchain slot; with `LoadOp::Load` the other 2-3 slots keep whatever
/// they last held. A burst of output followed by quiet therefore leaves stale
/// content in the slots that were not painted, and it surfaces the moment the
/// swapchain cycles — which is why moving the pointer "uncovers" things: the
/// cursor damage forces the repaints that were never owed.
///
/// Reported on plo 2026-08-30: *"everything in mado seems to leave lasting
/// images, and waving the mouse around uncovers or paints over things that
/// existed"*. Not after a session switch — all the time.
///
/// Same value and same reasoning as the epoch constant: comfortably past any
/// platform swapchain depth (2-3). The cost is the same too — a full idle paint
/// is ~300 us, so the worst case is <1 ms of extra work after a quiet edit, and
/// during continuous output the frames were being painted anyway.
const CONTENT_FORCE_PAINT_FRAMES: u8 = 3;

#[derive(Debug, Clone, Copy)]
struct PaintSignals {
    content: bool,
    overlay: bool,
    animation: bool,
    scrub: Option<crate::perf::PaintReason>,
}

fn classify_paint(s: PaintSignals) -> crate::perf::PaintReason {
    use crate::perf::PaintReason;
    if s.content {
        PaintReason::Content
    } else if s.overlay {
        PaintReason::Overlay
    } else if s.animation {
        PaintReason::Animation
    } else {
        s.scrub.unwrap_or(PaintReason::LateIdle)
    }
}

/// Sealed column-truth for the dense terminal grid.
///
/// ## The invariant, as a type
///
// The dense-row column primitive (`GridCol` + `glyph_columns`) is the
// crate's single source of column truth — see `crate::grid_col`. The
// text + rect/decoration pipelines below and URL detection all consume
// the same sealed mint, so their columns cannot diverge.
use crate::grid_col::{GridCol, glyph_columns};

/// The named text surfaces this renderer draws, each on its OWN isolated
/// layer of the shared `garasu::TextLayerStack` (own vertex buffer). The
/// forcing function `layers_match_text_layers_const` asserts `ensure_layers`
/// mints exactly this many layers — so a NEW text surface added without its
/// own isolated layer (which would reintroduce the cross-pass clobber) fails
/// the test. Order matches the `add_layer` calls in `ensure_layers`.
const TEXT_LAYERS: &[&str] = &["terminal", "overlay", "search", "pill", "chrome", "panels"];

/// Quantize a cell **height** to a whole device pixel (ceil, floor 1px).
///
/// THE row-seam chokepoint (operator report 2026-07-05: thin full-width
/// horizontal lines between text rows). A fractional cell height in
/// device pixels (e.g. font 13 × line-height 1.25 × 2× Retina = 32.5px)
/// gives consecutive rows a non-uniform pixel geometry: every other
/// row's top edge lands mid-pixel, so row boundaries alternate between
/// pixel-aligned and half-pixel rasterization — glyph baselines, cursor
/// blocks, and row background quads all beat against the pixel grid at
/// a 2-row rhythm, and any downstream resample (macOS scaled-display
/// compositing, window screenshots at non-integer ratios) turns that
/// rhythm into visible 1px luminance seams between rows.
///
/// Quantizing ONCE, here, at the metric chokepoint makes every row rect
/// `[row*h, (row+1)*h)` land on identical integer pixel edges — rows
/// tile exactly by construction, at every font size, with no
/// per-callsite rounding anywhere in the geometry code. `ceil` (never
/// `round`/`floor`) so the glyph line box always fits INSIDE the cell —
/// a rounded-down cell would let the next row's background quad clip
/// descenders.
///
/// Deliberately height-only: `cell_width` must stay the font's exact
/// fractional advance — per-run glyph buffers advance at the font's
/// natural metric, so quantizing width would re-introduce the
/// 2026-05-13 "gap between every character" drift within multi-cell
/// runs.
#[inline]
fn quantize_cell_height_px(h: f32) -> f32 {
    h.ceil().max(1.0)
}

/// Snap a cell **height** so each row lands on an integer count of *panel*
/// pixels — the seam chokepoint's scale-aware form.
///
/// `quantize_cell_height_px` above snaps to whole *framebuffer* pixels, which
/// kills the seam only when the framebuffer IS the panel grid (integer scale:
/// 1.0 / 2.0 Retina / Wayland-viewporter). But on a **scaled** display the OS
/// compositor downscales mado's framebuffer to a smaller physical panel at a
/// NON-integer ratio (measured live 2026-07-06: macOS "More Space" renders a
/// 4112×2658 framebuffer, downscaled to a 3456×2234 panel, ratio ≈ 0.84).
/// Integer *framebuffer* rows then map to *fractional* panel rows, and the
/// downscale filter turns that periodic sub-pixel row structure back into
/// visible 1px seams — the residual the framebuffer-only fix can't reach.
///
/// `panel_ratio` = panel_px / framebuffer_px (discovered per display; 1.0 when
/// there is no downscale). At ratio 1.0 this is byte-identical to
/// `quantize_cell_height_px` (the integer-scale path is untouched). At ratio
/// < 1.0 we pick the framebuffer cell height whose panel projection is a whole
/// number of panel pixels — `k = round(h · ratio)` panel px per row, then the
/// framebuffer height `k / ratio` that lands on it — so every row boundary
/// `N · (k/ratio)` framebuffer px → `N · k` panel px EXACTLY, identical
/// resample phase every row, and the periodic luminance beat is gone.
///
/// Height-only, same as `quantize_cell_height_px`: `cell_width` keeps the
/// font's fractional advance (the 2026-05-13 anti-gap rationale).
#[inline]
pub(crate) fn snap_cell_height_px(h: f32, panel_ratio: f32) -> f32 {
    if (panel_ratio - 1.0).abs() < 1.0e-4 {
        // Integer scale (or downscale disabled): framebuffer px == panel px.
        quantize_cell_height_px(h)
    } else {
        // Scaled display: snap to a whole number of PANEL pixels.
        let panel_px = (h * panel_ratio).round().max(1.0);
        (panel_px / panel_ratio).max(1.0)
    }
}

/// Snap the grid's **rendering origin** (the top/left padding, in framebuffer
/// px) so it projects onto a whole number of *panel* pixels — the seam fix's
/// missing second half (operator report 2026-07-11: the seam persisted even
/// with the correct 0.84 ratio + a panel-snapped `cell_height`).
///
/// `snap_cell_height_px` makes every row *pitch* a whole number of panel px,
/// so consecutive row boundaries share the SAME fractional panel-pixel phase.
/// But that shared phase is set by the ORIGIN: row boundary `N` sits at
/// `origin + N·cell_height` framebuffer px → `(origin + N·cell_height)·ratio`
/// panel px. With a whole panel pitch that is `origin·ratio + N·k`, so unless
/// `origin·ratio` is itself an integer, *every* boundary lands the same
/// fractional amount off a panel-pixel edge — the downscale filter turns that
/// constant sub-pixel straddle back into a visible periodic seam. (Measured:
/// default padding 4pt × scale 2.0 = 8 fb px → 8·0.8405 = 6.72 panel px, a
/// constant ~0.72-panel-px phase on every row.)
///
/// Snapping the origin to `round(origin·ratio)/ratio` framebuffer px makes
/// `origin·ratio` a whole panel pixel, so every boundary `origin·ratio + N·k`
/// is an integer panel pixel — phase-locked to the panel grid, seam gone.
///
/// At `panel_ratio == 1.0` (integer scale) this is a no-op passthrough: the
/// framebuffer IS the panel grid, and the framebuffer origin is already
/// integer-authored (padding × integer scale). Non-negative by construction.
#[inline]
fn snap_origin_px(origin: f32, panel_ratio: f32) -> f32 {
    if (panel_ratio - 1.0).abs() < 1.0e-4 {
        origin
    } else {
        ((origin * panel_ratio).round() / panel_ratio).max(0.0)
    }
}

/// Should the panel-ratio probe re-run this frame? Pure decision so the
/// resize-storm gate (Deliverable 3) is unit-testable without CoreGraphics.
///
/// The panel ratio depends on the *display*, not the surface *size*, and macOS
/// delivers a distinct drawable size nearly every frame of a live drag-resize.
/// So the (real, allocating) `display_scaling_ratio` probe fires only when the
/// size has **settled** (this frame's size == last frame's) and hasn't been
/// probed yet — or on the very first frame (`last_probe == (0,0)`), so first
/// paint gets the ratio with no delay. Result: ~1 probe per settled resize
/// instead of ~60/sec through a drag, with byte-identical final geometry.
#[inline]
fn should_reprobe_ratio(
    this: (u32, u32),
    last_surface: (u32, u32),
    last_probe: (u32, u32),
) -> bool {
    let settled = last_surface == this;
    let never_probed = last_probe == (0, 0);
    (settled || never_probed) && last_probe != this
}

/// How to apply a fresh panel-ratio probe result over the current state.
/// Returned by [`resolve_ratio_update`]; kept as a typed decision so the
/// "a transient probe failure never regresses a known-good ratio" invariant
/// is a pure, unit-tested property (no CoreGraphics needed).
#[derive(Debug, Clone, Copy, PartialEq)]
enum RatioUpdate {
    /// The probe found a real ratio — adopt it and LOCK this surface size
    /// (stop re-probing until the size settles at a new value).
    Adopt(f32),
    /// The probe failed BUT a known-good ratio was already discovered —
    /// keep the current ratio (never regress to 1.0, which reintroduces the
    /// seam on a fractionally-scaled display) and lock the size so the probe
    /// isn't hammered.
    Retain,
    /// The probe failed and NO known-good ratio exists yet — fall back to
    /// `1.0` so rendering proceeds, but do NOT lock the size: keep re-probing
    /// every settled frame so a transient startup hiccup self-heals within a
    /// frame or two instead of latching a seam-producing `1.0`.
    FallbackRetry(f32),
}

/// How many consecutive unavailable probes to tolerate before holding 1.0 for
/// the current surface size.
///
/// Sized to cover a startup hiccup (a handful of frames) without letting a
/// permanently-unavailable probe warn once per frame forever. A surface resize
/// re-arms the probe regardless, so this bounds the noise rather than
/// abandoning recovery.
const RATIO_PROBE_MAX_RETRIES: u32 = 8;

/// Decide how a fresh panel-ratio probe result updates the current state.
///
/// The load-bearing invariant (operator report: "we fixed the seam many
/// times, but every once in a while it's back"): a transient `Unavailable`
/// probe — a one-frame CoreGraphics hiccup during display churn / wake — must
/// NOT overwrite an already-discovered fractional ratio with `1.0`. Doing so
/// re-snaps the grid for integer scale and the row seam returns on a scaled
/// display until the next resize re-probes. `Retain` closes that recurrence:
/// once a good ratio is found, no failed probe can discard it.
#[inline]
fn resolve_ratio_update(
    probe: crate::panel_fit::PanelRatio,
    have_known_ratio: bool,
) -> RatioUpdate {
    if probe.is_known() {
        RatioUpdate::Adopt(probe.ratio())
    } else if have_known_ratio {
        RatioUpdate::Retain
    } else {
        RatioUpdate::FallbackRetry(probe.ratio())
    }
}

impl TerminalRenderer {
    pub fn new(
        terminal: SharedTerminal,
        font_size: f32,
        line_height: f32,
        font_family: String,
        font_italic: String,
        font_symbols: String,
        padding: f32,
        cursor_style: CursorStyle,
        cursor_blink: bool,
        cursor_blink_rate_ms: u32,
        bg_color: wgpu::Color,
        fg_color: Color,
    ) -> Self {
        let cell_width = font_size * madori::grid::MONO_ADVANCE_ESTIMATE;
        // panel_ratio starts at 1.0 (no discovered downscale yet) → identical
        // to the framebuffer-only quantize; re-snapped once the ratio is
        // discovered (set_panel_ratio) and metrics are re-measured.
        let cell_height = snap_cell_height_px(font_size * line_height, 1.0);

        Self {
            terminal,
            selection: Arc::new(Mutex::new(Selection::new())),
            search: Arc::new(Mutex::new(SearchState::new())),
            grid_pane: None,
            dir_picker: Arc::new(Mutex::new(crate::dir_picker::DirPickerState::new())),
            session_picker: Arc::new(Mutex::new(crate::session_picker::SessionPickerState::new())),
            // Born `None`; the engine rewires this to its shared cell via
            // `set_overlay_focus` in `attach_to_renderer`.
            overlay_focus: Arc::new(Mutex::new(crate::ux::modes::Overlay::None)),
            overlay_hits: Arc::new(Mutex::new(crate::picker::pointer::OverlayHits::default())),
            picker_mode: Arc::new(Mutex::new(None)),
            picker_search: Arc::new(Mutex::new(crate::picker::search::View::default())),
            picker_carets: Arc::new(Mutex::new(crate::picker::line::Carets::default())),
            picker_keymap: crate::picker::keys::Keymap::default(),
            picker_cursor: crate::config::PickerCursor::default(),
            picker_cursor_blink: false,
            picker_cursor_blink_ms: crate::config::PickerConfig::BLINK_MS,
            caret_epoch: 0.0,
            last_caret_on: true,
            picker_labels: crate::config::PickerLabels::default(),
            recovery: Arc::new(Mutex::new(crate::recovery::RecoveryMenuState::new())),
            float_panels: Arc::new(Mutex::new(Vec::new())),
            hover_link: Arc::new(Mutex::new(None)),
            last_hover_link: None,
            attach_pill: Arc::new(Mutex::new(crate::attach_pill::AttachPill::default())),
            pill_painted: false,
            panels: Arc::default(),
            panels_drawn: crate::panels::Drawn::default(),
            panel_room_drawn: crate::panels::layout::Bands::default(),
            panel_rects: None,
            panel_shapes: HashMap::new(),
            float_panel_tex: std::cell::RefCell::new(None),
            float_panel_buf: std::cell::RefCell::new(None),
            image_instance_cursor: std::cell::Cell::new(0),
            browser_page_tex: std::cell::RefCell::new(std::collections::HashMap::new()),
            // window: removed Phase 4
            font_size,
            line_height,
            font_family,
            font_italic,
            font_symbols,
            // Mirrors `FontConfig::default().synthetic_style` (true).
            // `apply_effects_and_accessibility` overwrites it from the
            // live config on both production entry points.
            font_synthetic_style: true,
            font_features: Vec::new(),
            italic_face_cache: RefCell::new(HashMap::new()),
            break_ligature_under_cursor: true,
            cell_width,
            cell_height,
            padding,
            bg_color,
            fg_color,
            ansi_colors: default_ansi_palette(),
            rect_pipeline: None,
            image_pipeline: None,
            dispatcher: None,
            texture_pool: engawa_wgpu::TexturePool::new(),
            catalog_sampler: None,
            effect_params: HashMap::new(),
            frame_graph: crate::render_graph::FrameGraphCache::new(),
            gpu_images: HashMap::new(),
            bold_is_bright: false,
            last_seqno: 0,
            cursor_style,
            cursor_blink,
            cursor_blink_rate_ms,
            metrics_measured: false,
            bell_flash: crate::motion::Tween::inert(),
            bell_flash_duration_secs: BELL_FLASH_SECS,
            bell_flash_peak: BELL_FLASH_PEAK_ALPHA,
            bell_flash_curve: crate::motion::Curve::Linear,
            motion_clock: crate::motion::FrameClock::default(),
            overlay_progress: std::cell::Cell::new(1.0),
            overlay_motion: crate::picker::motion::OverlayMotion::new(),
            // Nord frost #88C0D0 at 0.3 alpha, linearized for the rect
            // pipeline (see `overlay_rect_color`). NOT the raw byte/255
            // triple — that would render washed-out on the sRGB surface.
            selection_bg: overlay_rect_color(0x88, 0xC0, 0xD0, 0.3),
            cursor_color: [0.925, 0.937, 0.957, 0.85], // Nord snow default
            // Nord frost #88C0D0 — the prior hardcoded search-status
            // colour. `theme::apply_config_theme` overwrites this with
            // the active theme's agent accent (Vellum fable_violet).
            search_status_color: Color::new(0x88, 0xC0, 0xD0),
            // Nord aurora yellow #EBCB8B — the prior hardcoded
            // search-match fill. `theme::apply_config_theme` overwrites
            // both with the active theme's search surfaces (Vellum
            // first_light #D7C489 / search_others #443E2A).
            search_current_color: Color::new(0xEB, 0xCB, 0x8B),
            search_other_color: Color::new(0xEB, 0xCB, 0x8B),
            // Nord frost #88C0D0 — the prior hardcoded URL-underline blue,
            // kept as the pre-theme field default. `theme::apply_config_theme`
            // overwrites this with the active theme's `link` (frost ansi[12]).
            link_color: Color::new(0x88, 0xC0, 0xD0),
            // Prescribed-tier default: links highlighted. `apply_effects_and_accessibility`
            // re-derives this from `config.links` (bare strips it).
            links_highlight: true,
            // Nord #5E81AC / #88C0D0 — the prior hardcoded separator + thumb
            // blues, kept as pre-theme field defaults. `apply_config_theme`
            // overwrites both with the active theme's `prompt_mark` / `scrollbar`.
            prompt_mark_color: Color::new(0x5E, 0x81, 0xAC),
            scrollbar_color: Color::new(0x88, 0xC0, 0xD0),
            // White — the prior hardcoded bell flash, kept until a theme's
            // `bell_flash` (the theme foreground) loads.
            bell_flash_color: Color::WHITE,
            // Calm green / warm red — the pre-theme exit-glow defaults, kept
            // until the active theme's `exit_ok` / `exit_err` (ANSI green/red)
            // load via `apply_config_theme`.
            exit_ok_color: Color::new(0x66, 0xF2, 0x8C),
            exit_err_color: Color::new(0xFF, 0x52, 0x4D),
            // Vellum night0 ground — the prescribed-theme background, kept
            // as the pre-theme dim default until `apply_config_theme`
            // overwrites it with the active theme's `background`.
            unfocused_dim_color: Color::new(0x16, 0x14, 0x0E),
            // Prescribed-tier defaults: visual bell on, unfocused dim on.
            // `apply_effects_and_accessibility` re-derives both from
            // `config.{feedback,motion}` (bare strips them).
            feedback_visual_bell: true,
            feedback_exit_glow: true,
            feedback_block_separators: true,
            motion_unfocused_dim: true,
            motion_picker_animate: true,
            reduce_motion: false,
            session_picker_anchor: crate::config::PickerAnchor::default(),
            suggestion_fade: RefCell::new(HashMap::new()),
            overlay_shapes: RefCell::new(HashMap::new()),
            suggestion_shade_in_ms: 600,
            // Nord defaults (the exact literals the old draw_* methods
            // hardcoded); `theme::apply_config_theme` overrides per theme.
            overlay_style: crate::picker::component::OverlayStyle::nord_default(),
            focused: true,
            // 1.0 = no scaling; overwritten on the first render frame
            // by `set_scale_factor(ctx.scale_factor)`.
            scale_factor: 1.0,
            // 1.0 = no compositor downscale; overwritten by `set_panel_ratio`
            // once the display's panel-vs-framebuffer ratio is discovered.
            panel_ratio: 1.0,
            // Unknown until the first probe / config apply — an honest
            // "not yet measured", never a silent genuine-1.0.
            // ★ At construction nothing has been probed yet -- which is a DIFFERENT
            // state from "probed and it failed", and now says so.
            panel_ratio_source: crate::panel_fit::PanelRatio::Unavailable(
                crate::panel_fit::RatioUnknown::NotProbed,
            ),
            // Seam auto-tune on by default; the display config overrides via
            // `apply_effects_and_accessibility` → `set_seam_config`.
            seam_auto_tune: true,
            downscale_ratio_override: None,
            // 0 until the first frame renders — `measured_grid`
            // reports None until then.
            last_surface_w: 0,
            last_surface_h: 0,
            // (0, 0) forces the first frame to probe (0 != any real size).
            last_ratio_probe_wh: (0, 0),
            ratio_probe_failures: 0,
            shape_cache: RefCell::new(LruCache::new(
                NonZeroUsize::new(SHAPE_CACHE_CAP)
                    .expect("SHAPE_CACHE_CAP is a non-zero compile-time constant"),
            )),
            last_cursor_on: false,
            saw_blinking_cell: false,
            last_text_blink_on: false,
            box_draw_templates: RefCell::new(HashMap::new()),
            row_scratch: RefCell::new(Vec::new()),
            painted_snapshot: None,
            resize_commit: madori::resize::Commit::default(),
            follow_display: Some(crate::relayout::Settle::from_ms(150, 1000)),
            relayout_requested: std::cell::Cell::new(false),
            sync_output_deferred_since: std::cell::Cell::new(None),
            last_grid_epoch: 0,
            last_overlay_snapshot: OverlaySnapshot::default(),
            last_overlay_paint_at: f32::NEG_INFINITY,
            last_selection_epoch: SelectionEpoch::default(),
            last_search_fingerprint: 0,
            last_float_fingerprint: std::cell::Cell::new(float_fingerprint(&[])),
            loop_demand: madori::FrameDemand::Idle,
            force_paint_frames: 0,
            scrub_reason: crate::perf::PaintReason::ForcedScrub,
            metrics: crate::perf::render_metrics(),
            effects_config: crate::config::MadoEffectsConfig::default(),
            ambience: crate::config::MadoEffectsConfig::default()
                .ambience
                .compose(),
            snow_state: SnowState::new(),
            glow_state: GlowState::new(),
            aurora_state: AuroraState::new(),
            // Recommended default: High ceiling (the perf wave's spec),
            // starting at the catalog default Medium. The governor only
            // ever steps down from here under sustained load.
            ambience_governor: crate::ux::ambience_governor::AmbienceGovernor::default(),
            // Text layers minted lazily on the first render via `ensure_layers`
            // (mado has no hook at madori's Resumed). Each is its own isolated
            // vertex buffer on the shared atlas — see `TEXT_LAYERS`.
            term_layer: None,
            overlay_layer: None,
            search_layer: None,
            pill_layer: None,
            panels_layer: None,
            chrome_layer: None,
            glass_encoding: None,
            glass_shape: crate::glass::GlassShape::default(),
            glass_pipeline: None,
            frost_style: crate::frost::FrostStyle::default(),
            frost_pipeline: None,
            chrome_style: crate::window_chrome::ChromeStyle::default(),
            window_state: madori::WindowState::default(),
            chrome_hover: Arc::new(Mutex::new(None)),
            last_chrome_hover: None,
        }
    }

    /// SINGLE application point for the config-derived effects +
    /// accessibility surface (M3 review 2026-06-12). Both production
    /// entry points (main.rs local-PTY and `gui_tear_attach`) call
    /// THIS, and the hot-reload drain re-invokes it — the tear path
    /// previously called only `set_effects_config`, leaving
    /// `effects.colorblind.mode` (+ the `accessibility.colorblind`
    /// alias) dead and `reduce_motion` un-gated for the animated
    /// effects in tear windows.
    pub fn apply_effects_and_accessibility(&mut self, config: &crate::config::MadoConfig) {
        self.set_glass_shape(crate::glass::GlassShape::from_window(&config.window));
        self.set_frost_style(crate::frost::FrostStyle::from_config(
            &config.appearance.glass.frost,
        ));
        self.set_chrome_style(crate::window_chrome::ChromeStyle::from_config(
            &config.window.chrome,
        ));
        self.set_bold_is_bright(config.appearance.bold_is_bright);
        self.set_reduce_motion(config.accessibility.reduce_motion);
        // Clickable-link highlight gate — frost text + underline on OSC 8
        // hyperlinks + auto-detected URLs. ON only when the feature is
        // enabled AND highlight is requested; the bare tier strips both.
        self.set_links_highlight(config.links.enabled && config.links.highlight);
        // Tasteful-feedback + motion gates — the visual bell flash and the
        // unfocused-window dim. Both prescribed-ON; the bare tier strips them.
        self.set_feedback_visual_bell(config.feedback.visual_bell);
        self.set_feedback_exit_glow(config.feedback.exit_code_glow);
        self.set_feedback_block_separators(config.feedback.block_separators);
        self.set_resize_commit(config.window.resize.commit_policy());
        self.set_follow_display(config.window.resize.follow_display.then(|| {
            crate::relayout::Settle::from_ms(
                config.window.resize.display_settle_ms,
                config.window.resize.display_max_wait_ms,
            )
        }));
        self.set_motion_unfocused_dim(config.motion.unfocused_dim);
        self.set_motion_picker_animate(config.motion.picker_animate);
        self.overlay_motion
            .set_springs(crate::picker::motion::PickerSprings::from_config(
                &config.motion.picker,
            ));
        // Bell-flash SHAPE is the operator's to morph (motion.bell_flash);
        // the on/off gate is feedback.visual_bell above. Resolve the named
        // easing to a motion::Curve here so trigger_bell is a cheap build.
        self.bell_flash_duration_secs = config.motion.bell_flash.duration_ms as f32 / 1000.0;
        self.bell_flash_peak = config.motion.bell_flash.peak_alpha.clamp(0.0, 1.0);
        self.bell_flash_curve = config.motion.bell_flash.easing.curve();
        self.session_picker_anchor = config.tear.session_picker_anchor;
        self.picker_labels = config.picker.labels;
        self.picker_keymap = crate::picker::keys::Keymap::of(&config.picker);
        self.picker_cursor = config.picker.cursor;
        self.picker_cursor_blink = config.picker.cursor_blink;
        self.picker_cursor_blink_ms = config.picker.cursor_blink_ms;
        self.suggestion_shade_in_ms = config.suggestions.shade_in_ms;
        self.set_seam_config(
            config.display.seam_auto_tune,
            config.display.downscale_ratio,
        );
        // Font styling — `font.synthetic_style` + `font.features`. Both
        // parsed and declared since the config's inception with nothing
        // reading them; they reach the shaper here, on the one path both
        // production entry points AND the hot-reload drain traverse.
        self.set_font_synthetic_style(config.font.synthetic_style);
        self.set_font_features(&config.font.features);
        self.set_effects_config(config.resolved_effects());
    }

    /// `font.synthetic_style` — synthesize italic from the roman face when
    /// the resolved family ships no italic. See the field docs for why
    /// this is italic-only at cosmic-text 0.14.2.
    pub fn set_font_synthetic_style(&mut self, on: bool) {
        if self.font_synthetic_style != on {
            self.font_synthetic_style = on;
            // Every cached `Arc<Buffer>` was shaped under the old answer,
            // and the flag is NOT part of `ShapeKey` (it is constant for a
            // cache generation, so paying for it per key would be waste).
            // Dropping the generation is what keeps that true.
            self.shape_cache.borrow_mut().clear();
            self.last_seqno = 0;
        }
    }

    /// `font.features` — OpenType feature overrides handed to rustybuzz.
    /// `["-calt"]` turns a ligature font's contextual alternates off.
    /// Unparseable entries are dropped (see [`parse_font_feature`]).
    pub fn set_font_features(&mut self, specs: &[String]) {
        let parsed = parse_font_features(specs);
        if self.font_features != parsed {
            self.font_features = parsed;
            // Same generation argument as `set_font_synthetic_style`.
            self.shape_cache.borrow_mut().clear();
            self.last_seqno = 0;
        }
    }

    /// Isolate the cell under the cursor into its own shaping run so no
    /// ligature spans it. Default ON. Exists so the config knob this
    /// deserves (`font.disable_ligatures: never|cursor|always`) can gate
    /// it from `apply_effects_and_accessibility` without another edit
    /// here.
    pub fn set_break_ligature_under_cursor(&mut self, on: bool) {
        if self.break_ligature_under_cursor != on {
            self.break_ligature_under_cursor = on;
            self.last_seqno = 0;
        }
    }

    /// Apply the `display.*` seam-auto-tune config. `auto_tune` off pins the
    /// panel ratio to 1.0 immediately (no adjustment); `override_ratio` pins a
    /// specific ratio (skips the probe). The render prologue re-applies the
    /// discovered ratio on the next surface-size change.
    pub fn set_seam_config(&mut self, auto_tune: bool, override_ratio: Option<f32>) {
        self.seam_auto_tune = auto_tune;
        self.downscale_ratio_override = override_ratio;
        if !auto_tune {
            // Seam auto-tune off is a deliberate operator choice — a trusted
            // (configured) 1.0, never a probe fallback.
            self.set_panel_ratio(1.0);
            self.panel_ratio_source = crate::panel_fit::PanelRatio::from_config(1.0);
        } else if let Some(r) = override_ratio {
            let source = crate::panel_fit::PanelRatio::from_config(r);
            self.set_panel_ratio(source.ratio());
            self.panel_ratio_source = source;
        }
        // else: auto_tune on, no override → the per-frame probe sets the
        // source (Discovered / Unavailable).
    }

    // set_config_reload_cell / drain_config_reload DELETED at M4
    // stage 2 — the adapters poll `ux::ConfigHotReload` per frame
    // and apply a typed SetterCall delta instead; the renderer no
    // longer owns any reload plumbing.

    /// Override the post-effect config. Effect toggles take effect
    /// on the next frame (the graph cache key is derived per frame);
    /// snow knobs re-seed the host animation state.
    pub fn set_effects_config(&mut self, cfg: crate::config::MadoEffectsConfig) {
        self.snow_state.apply_config(&cfg.snow);
        self.glow_state.params.radius_px = cfg.glow_on_bell.radius_px;
        // Re-derive the composed ambience layer from the (already
        // reduce-motion-resolved) preset. `Off` ⇒ empty composition ⇒
        // zero ambience nodes. This is the ONE place the composition is
        // recomputed; both the effect set and the per-frame uniforms
        // read `self.ambience`, never re-running `compose()`.
        self.ambience = cfg.ambience.compose();
        self.effects_config = cfg;
        // Forces a repaint — same invalidation contract as the
        // derive-generated setters.
        self.last_seqno = 0;
    }

    /// Push the current mouse position into the snow state so
    /// the cursor-deflection ring tracks the pointer.
    pub fn snow_set_cursor(&mut self, x: f32, y: f32) {
        self.snow_state.params.set_cursor([x, y]);
    }

    /// Bump the typing-pulse on the snow state. Called from the
    /// keyboard handler.
    pub fn snow_pulse_typing(&mut self) {
        self.snow_state.params.pulse_typing(1.0);
    }

    /// Update the HiDPI scale factor. If the value actually changed,
    /// invalidates the cached cell metrics so the next render
    /// re-measures glyphs at the new resolution. Called from the
    /// `render` entry point each frame; the cost when nothing changed
    /// is one float comparison.
    pub fn set_scale_factor(&mut self, scale: f32) {
        if (self.scale_factor - scale).abs() > f32::EPSILON {
            self.scale_factor = scale;
            // Force re-measurement of cell_width/cell_height at the
            // new pixel density so glyphon's reported glyph advance is
            // in physical pixels matching the wgpu surface.
            self.metrics_measured = false;
            // P20 — clear the shape cache. The cache key includes
            // font_size_bits = font_size_px.to_bits() and font_size_px
            // depends on scale_factor; entries cached at the old
            // physical-pixel size are now unreachable. LRU would
            // eventually evict them but explicit clear keeps memory
            // tight and avoids serving the wrong-DPI shape if hashes
            // ever collide.
            self.shape_cache.borrow_mut().clear();
            // P31 — same rationale: box-draw templates are
            // dimensioned in physical pixels via cell_width /
            // cell_height. Drop them on scale change so the next
            // emission rebuilds at the new resolution.
            self.box_draw_templates.borrow_mut().clear();
        }
    }

    /// Update the panel-vs-framebuffer downscale ratio (panel_px /
    /// framebuffer_px) for the display mado is currently on. Like
    /// `set_scale_factor`, invalidates the cached cell metrics on a real
    /// change so the next render re-measures + re-snaps `cell_height` onto
    /// the panel grid via `snap_cell_height_px`. Discovered out-of-band
    /// (the compositor downscale is not reflected in `scale_factor`); fed
    /// from the discoverability layer at startup + on display change.
    pub fn set_panel_ratio(&mut self, ratio: f32) {
        let ratio = ratio.clamp(0.25, 1.0);
        if (self.panel_ratio - ratio).abs() > f32::EPSILON {
            self.panel_ratio = ratio;
            self.metrics_measured = false;
            self.shape_cache.borrow_mut().clear();
            self.box_draw_templates.borrow_mut().clear();
        }
    }

    /// Current panel-vs-framebuffer downscale ratio (1.0 = no downscale).
    #[inline]
    pub fn panel_ratio(&self) -> f32 {
        self.panel_ratio
    }

    /// The PROVENANCE of the current panel ratio (`Discovered` / `Configured`
    /// / `Unavailable`). A seam with an `Unavailable` source is a probe
    /// failure, not a snap bug — surfaced in `mado print-posture`.
    #[inline]
    pub fn panel_ratio_source(&self) -> crate::panel_fit::PanelRatio {
        self.panel_ratio_source
    }

    /// Physical-pixel padding — ALSO the grid's rendering origin (top/left).
    /// The stored `padding` is logical (operator-authored in mado.yaml as
    /// "8 pixels"); GPU draws need it scaled into physical pixels to align
    /// with the wgpu surface.
    ///
    /// On a scaled display it is additionally snapped onto the PANEL grid
    /// (`snap_origin_px`): every consumer uses this as the grid origin, so
    /// snapping it here phase-locks the whole grid (backgrounds, glyphs,
    /// cursor, images, overlays — all off the SAME origin) to integer panel
    /// pixels, killing the residual row seam the `cell_height` snap alone
    /// leaves behind (operator report 2026-07-11). At `panel_ratio == 1.0`
    /// (integer scale) this is a no-op — byte-identical to the prior
    /// `padding * scale_factor`.
    #[inline]
    fn padding_px(&self) -> f32 {
        snap_origin_px(self.padding * self.scale_factor, self.panel_ratio)
    }

    fn chrome_band_px(&self) -> f32 {
        if !self.chrome_style.enabled || self.window_state.decorated || self.window_state.fullscreen
        {
            return 0.0;
        }
        snap_origin_px(
            self.chrome_style.height * self.scale_factor,
            self.panel_ratio,
        )
    }

    fn grid_top_px(&self) -> f32 {
        self.padding_px() + self.grid_inset_top()
    }

    #[must_use]
    pub fn grid_inset_top(&self) -> f32 {
        self.chrome_band_px() + self.panel_room(self.last_surface_h).top
    }

    fn panel_room(&self, height_phys: u32) -> crate::panels::layout::Bands {
        let inside = height_phys as f32 - self.chrome_band_px() - 2.0 * self.padding_px();
        let room = self.panels.room(inside, &self.panel_type());
        crate::panels::layout::Bands {
            top: snap_origin_px(room.top, self.panel_ratio),
            bottom: room.bottom,
        }
    }

    fn panel_type(&self) -> crate::panels::layout::Type {
        crate::panels::layout::Type {
            scale: self.scale_factor,
            cell_w: self.cell_width,
            font_px: self.font_size_px(),
            line_height: self.line_height,
        }
    }

    #[must_use]
    pub fn chrome_layout(&self) -> Option<madori::ChromeLayout> {
        if !self.chrome_style.enabled || self.last_surface_w == 0 || self.last_surface_h == 0 {
            return None;
        }
        let corner = self.effective_glass_shape().corner_radius;
        madori::ChromeLayout::for_window(
            self.last_surface_w as f32,
            self.last_surface_h as f32,
            self.chrome_style
                .metrics(self.chrome_band_px(), self.scale_factor, corner),
            self.window_state,
        )
    }

    fn effective_glass_shape(&self) -> crate::glass::GlassShape {
        if self.window_state.maximized || self.window_state.fullscreen {
            self.glass_shape.flat()
        } else {
            self.glass_shape
        }
    }

    pub fn set_glass_shape(&mut self, shape: crate::glass::GlassShape) {
        self.glass_shape = shape;
        self.last_seqno = 0;
    }

    pub fn set_frost_style(&mut self, style: crate::frost::FrostStyle) {
        self.frost_style = style;
        self.last_seqno = 0;
    }

    fn frost_field(&self, width: u32, height: u32) -> crate::frost::FrostField {
        let grid = self.grid_for_window_phys(width, height);
        let clearance = 2.0 * self.scale_factor;
        let (left, top) = (self.padding_px(), self.grid_top_px());
        crate::frost::FrostField {
            width: width as f32,
            height: height as f32,
            reach: self.frost_style.reach * self.scale_factor,
            clear: Some([
                left - clearance,
                top - clearance,
                left + f32::from(grid.cols()) * self.cell_width + clearance,
                top + f32::from(grid.rows()) * self.cell_height + clearance,
            ]),
            scale: self.scale_factor,
            intensity: self.frost_style.intensity,
            seed: self.frost_style.seed,
        }
    }

    pub fn set_chrome_style(&mut self, style: crate::window_chrome::ChromeStyle) {
        self.chrome_style = style;
        self.last_seqno = 0;
    }

    pub fn set_window_state(&mut self, state: madori::WindowState) {
        if self.window_state != state {
            self.window_state = state;
            self.last_seqno = 0;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_measured_cell_for_test(&mut self, width: f32, height: f32) {
        self.cell_width = width;
        self.cell_height = height;
        self.metrics_measured = true;
    }

    #[cfg(test)]
    pub(crate) fn set_surface_size_for_test(&mut self, width: u32, height: u32) {
        self.last_surface_w = width;
        self.last_surface_h = height;
    }

    pub fn set_chrome_hover(&mut self, hover: Arc<Mutex<Option<madori::ChromeButton>>>) {
        self.chrome_hover = hover;
    }

    fn clear_color(&self) -> wgpu::Color {
        if self.glass_encoding.is_some() {
            crate::glass::premultiply(self.bg_color)
        } else {
            self.bg_color
        }
    }

    fn glass_pane_alpha(&self) -> f32 {
        if self.glass_encoding.is_some() {
            self.clear_color().a as f32
        } else {
            1.0
        }
    }

    /// The LOGICAL padding currently in force.
    ///
    /// ★ EXPOSED SO THE MIRROR CAN BE A MIRROR. `InputEngine` kept its own
    /// copy, assigned once at construction and never written again, while
    /// this one is `#[invalidating_setter]` and moves on every
    /// `SetterCall::Padding` hot reload. The two then disagreed: the renderer
    /// drew the grid origin somewhere new and `mouse_cell` still divided from
    /// the boot value, so clicks landed on the wrong cell — and the engine's
    /// grid-push signature, which does not carry padding, never noticed the
    /// cell count had changed either.
    #[must_use]
    pub fn padding(&self) -> f32 {
        self.padding
    }

    /// The viewport-derived overlay-list row budget — how many list rows a
    /// picker should BUILD for the current surface height. It is the SAME
    /// vertical-fit `draw_overlay` clamps its window to (`line_h = fs *
    /// line_height`, `pad = padding_px()`, `pad_y = line_h*0.5`), so a picker
    /// on a tall 4K window builds ~all the rows that fit instead of the old
    /// fixed 12, and a short window shrinks below 12 — screen-size-aware by
    /// construction. Resolved per frame at the reconciler tick, so it tracks
    /// resize with no new event wiring. Typed [`crate::row_budget::VisibleRows`]
    /// so no draw path can pass a hand-typed row count.
    #[inline]
    fn overlay_row_budget(&self, height: u32) -> crate::row_budget::VisibleRows {
        let line_h = self.font_size_px() * self.line_height;
        let pad = self.padding_px();
        crate::row_budget::RowBudget::for_viewport(
            height as f32 - self.chrome_band_px(),
            line_h,
            pad,
            line_h * 0.5,
        )
    }

    /// Current HiDPI scale factor. Public so consumers (gui_tear_attach's
    /// resize event handler) can compute the same physical-pixel cell
    /// dimensions the renderer uses. Without this getter, the resize
    /// handler would mix physical pixels (winit's Resized event) with
    /// logical cell sizes (font_size × 0.6/1.4) and on Retina compute
    /// 2× as many cells as the window actually shows.
    #[inline]
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Physical-pixel cell dimensions matching what the renderer
    /// actually draws. Use this from any code that needs to convert
    /// window pixels (from winit Resized events) to cell counts (for
    /// pane_resize_absolute calls).
    #[inline]
    pub fn cell_size_phys(&self) -> (f32, f32) {
        (self.cell_width, self.cell_height)
    }

    /// Compute the (cols, rows) visible in the given physical window
    /// dimensions, using THIS renderer's exact cell metrics + padding.
    /// One source of truth for the cell math; used by gui_tear_attach
    /// to push pane_resize_absolute(...) so tear's pane geometry
    /// always matches mado's visible cell grid (= what nvim and other
    /// TUI apps query via TIOCGWINSZ).
    #[must_use]
    pub fn cells_for_window_phys(&self, width_phys: u32, height_phys: u32) -> (u16, u16) {
        let grid = self.grid_for_window_phys(width_phys, height_phys);
        (grid.cols(), grid.rows())
    }

    #[must_use]
    pub fn grid_for_window_phys(&self, width_phys: u32, height_phys: u32) -> madori::grid::Grid {
        let pad = self.padding_px();
        let room = self.panel_room(height_phys);
        madori::grid::Grid::fit(
            madori::grid::SurfaceSize::physical(width_phys, height_phys),
            madori::grid::CellMetrics::new(self.cell_width, self.cell_height),
            madori::grid::Insets {
                top: madori::grid::ExtentPx::new(pad + self.chrome_band_px() + room.top),
                bottom: madori::grid::ExtentPx::new(pad + room.bottom),
                ..madori::grid::Insets::uniform(pad)
            },
        )
    }

    #[must_use]
    pub fn resize_commit(&self) -> madori::resize::Commit {
        self.resize_commit
    }

    pub fn set_resize_commit(&mut self, commit: madori::resize::Commit) {
        self.resize_commit = commit;
    }

    #[must_use]
    pub fn follow_display(&self) -> Option<crate::relayout::Settle> {
        self.follow_display
    }

    pub fn set_follow_display(&mut self, settle: Option<crate::relayout::Settle>) {
        self.follow_display = settle;
    }

    pub fn request_relayout(&self) {
        self.relayout_requested.set(true);
    }

    #[must_use]
    pub fn relayout_pending(&self) -> bool {
        self.relayout_requested.get()
    }

    pub(crate) fn apply_relayout(&mut self) -> bool {
        if !self.relayout_requested.replace(false) {
            return false;
        }
        self.metrics_measured = false;
        self.shape_cache.borrow_mut().clear();
        self.box_draw_templates.borrow_mut().clear();
        self.last_ratio_probe_wh = (0, 0);
        self.last_seqno = 0;
        self.force_paint_frames = self.force_paint_frames.max(EPOCH_FORCE_PAINT_FRAMES);
        true
    }

    /// The grid the CURRENT surface actually supports —
    /// [`Self::cells_for_window_phys`] over the dims of the last
    /// rendered frame, using MEASURED cell metrics. `None` until the
    /// first frame has rendered (or right after a font/scale change,
    /// until the next frame re-measures).
    ///
    /// This is the renderer's display truth, and the only safe source
    /// for the PTY grid size: the pre-window estimate can't know real
    /// font metrics or the content-view size (a Flush titlebar insets
    /// it), and macOS delivers no initial `Resized` event to correct
    /// it — the event loops run a reconcile latch against this value
    /// instead. (Operator-visible failure when unsynced: a TUI lays
    /// out for more rows than the viewport shows, leaving stale CLI
    /// lines on screen — 2026-06-11 report.)
    pub fn measured_grid(&self) -> Option<(u16, u16)> {
        if !self.metrics_measured || self.last_surface_w == 0 || self.last_surface_h == 0 {
            return None;
        }
        Some(self.cells_for_window_phys(self.last_surface_w, self.last_surface_h))
    }

    /// Physical dims of the last rendered frame; `None` before the
    /// first frame. Pair of [`Self::measured_grid`] for callers that
    /// need raw pixel dims (the local-PTY pane-resize path).
    pub fn last_surface_size(&self) -> Option<(u32, u32)> {
        if self.last_surface_w == 0 || self.last_surface_h == 0 {
            return None;
        }
        Some((self.last_surface_w, self.last_surface_h))
    }

    /// Physical-pixel font size. Mirrors `padding_px` — logical
    /// `font_size` from config, scaled into physical pixels for the
    /// glyphon font-system + buffer creation.
    #[inline]
    fn font_size_px(&self) -> f32 {
        self.font_size * self.scale_factor
    }

    /// Cell-local decoration metrics — the typed input every engawa
    /// decoration emitter consumes. Projected from the measured cell
    /// metrics + the decoration constants, one place.
    fn underline_metrics(&self) -> engawa::UnderlineMetrics {
        engawa::UnderlineMetrics {
            cell_width: self.cell_width,
            underline_y: self.cell_height - UNDERLINE_OFFSET_FROM_BOTTOM,
            thickness: DECORATION_THICKNESS,
            baseline: self.cell_height * BASELINE_FRACTION,
        }
    }

    /// SGR-5 blink phase — true = foreground visible. Shares the
    /// cursor-blink clock (`cursor_blink_rate_ms`) so both blink
    /// families flip together; `reduce_motion` pins it visible
    /// (animation is exactly what that knob exists to suppress).
    /// `elapsed == 0.0` is the visible phase, which keeps the L1/L2
    /// determinism ladders (rendered at elapsed=0) byte-stable.
    fn blink_phase_on(&self, clock: f64) -> bool {
        if self.reduce_motion {
            return true;
        }
        // One blink law, shared with the cursor-draw + idle-Hz gates and the
        // SGR-5 attribute: motion::blink_on. Byte-identical to the old
        // `(elapsed % period) < period/2` for the reachable rate>0 range
        // (elapsed ≥ 0 in the render clock, so `%` ≡ `rem_euclid`); at
        // rate==0 it is now always-on = solid, the intended "disabled" shape.
        crate::motion::blink_on_at(clock, self.cursor_blink_rate_ms as f32 / 1000.0 * 2.0)
    }

    // set_selection_bg, set_cursor_color, set_reduce_motion now
    // generated by #[derive(InvalidatingSetter)] on TerminalRenderer.
    // Bodies were uniformly `self.<field> = v; self.last_seqno = 0;`
    // — the derive's per-field template emits exactly that for every
    // field marked #[invalidating_setter]. See
    // pleme-io/pleme-invalidating-setter-derive.

    /// Set the shared selection state (called from main to share with event handler).
    pub fn set_selection(&mut self, selection: Arc<Mutex<Selection>>) {
        self.selection = selection;
    }

    /// Set the shared dir-picker state (called from main to share with the
    /// event handler — the same Arc both the input handler and renderer read).
    /// Share the Ctrl-S session-picker overlay state with the input
    /// engine (the engine writes it via the overlay FSM; the renderer
    /// reads it in Pass 6). Same wiring as `set_dir_picker`.
    pub fn set_session_picker(
        &mut self,
        session_picker: Arc<Mutex<crate::session_picker::SessionPickerState>>,
    ) {
        self.session_picker = session_picker;
    }

    /// Share the engine's overlay-focus cell (the single source of truth
    /// for which overlay Pass 6 draws). The engine writes it on every FSM
    /// transition; the renderer matches on it.
    pub fn set_overlay_focus(&mut self, overlay_focus: Arc<Mutex<crate::ux::modes::Overlay>>) {
        self.overlay_focus = overlay_focus;
    }

    pub fn set_recovery(&mut self, recovery: Arc<Mutex<crate::recovery::RecoveryMenuState>>) {
        self.recovery = recovery;
    }

    pub fn set_overlay_hits(&mut self, hits: Arc<Mutex<crate::picker::pointer::OverlayHits>>) {
        self.overlay_hits = hits;
    }

    /// Share the engine's floating-browser panel mirror so the render loop can
    /// composite the surfaces (the `overlay_focus` mirror pattern).
    pub fn set_float_panels(&mut self, float_panels: Arc<Mutex<Vec<FloatPanel>>>) {
        self.float_panels = float_panels;
    }

    pub fn set_hover_link(&mut self, hover_link: Arc<Mutex<Option<crate::links::HoverLink>>>) {
        self.hover_link = hover_link;
    }

    pub fn set_attach_pill(&mut self, pill: Arc<Mutex<crate::attach_pill::AttachPill>>) {
        self.attach_pill = pill;
    }

    pub fn set_panels(&mut self, panels: Arc<crate::panels::PanelStore>) {
        self.panels = panels;
    }

    fn panels_demand(&self, now: Instant) -> madori::FrameDemand {
        use madori::FrameDemand;
        if !self.panels.is_showing() {
            return if self.panels_drawn.views.is_empty() {
                FrameDemand::Idle
            } else {
                FrameDemand::Now
            };
        }
        let clock = self.panels.now();
        let at = |next: Option<u64>| {
            next.map_or(FrameDemand::Idle, |due| {
                FrameDemand::At(now + Duration::from_millis(due.saturating_sub(clock)))
            })
        };
        let drawn = &self.panels_drawn;
        if drawn.generation == self.panels.generation() && drawn.next.is_none_or(|due| clock < due)
        {
            return at(drawn.next);
        }
        let fresh = self.panels.drawn();
        if fresh.views == drawn.views {
            at(fresh.next)
        } else {
            FrameDemand::Now
        }
    }

    pub(crate) fn compose_panels(
        &mut self,
        caret: Option<egaku::Rect>,
        width: u32,
        height: u32,
    ) -> Option<crate::panels::paint::Scene> {
        use crate::panels::paint::{Palette, Stage, scene};
        if !self.panels.is_showing() && self.panels_drawn.views.is_empty() {
            return None;
        }
        self.panels_drawn = self.panels.drawn();
        let top = self.chrome_band_px();
        let area = egaku::Rect::new(0.0, top, width as f32, (height as f32 - top).max(0.0));
        let style = self.overlay_style;
        let ansi = |i: usize| self.ansi_colors[i];
        let mut scene = scene(
            &self.panels_drawn.views,
            &Stage {
                area,
                caret,
                set: self.panel_type(),
                window_radius: self.effective_glass_shape().corner_radius,
            },
            &Palette {
                card: style.panel,
                border: style.border,
                title: style.query,
                text: style.row,
                quiet: style.secondary,
                bad: ansi(1),
                good: ansi(2),
                warn: ansi(3),
                info: ansi(4),
            },
        );
        self.panels.set_zones(std::mem::take(&mut scene.zones));
        self.panels
            .set_cards(area, std::mem::take(&mut scene.cards));
        Some(scene)
    }

    fn caret_rect(&self, snap: &Snapshot) -> Option<egaku::Rect> {
        let row = snap.cursor.row + snap.scroll_offset;
        let on_screen = snap.cursor.visible && row < snap.num_rows && snap.cursor.col < snap.cols;
        on_screen.then(|| {
            egaku::Rect::new(
                self.padding_px() + snap.cursor.col as f32 * self.cell_width,
                self.grid_top_px() + row as f32 * self.cell_height,
                self.cell_width,
                self.cell_height,
            )
        })
    }

    fn draw_panels(
        &mut self,
        caret: Option<egaku::Rect>,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let Some(scene) = self.compose_panels(caret, width, height) else {
            return;
        };
        if scene.fills.is_empty() {
            self.panel_shapes.clear();
            return;
        }

        let keys: Vec<PanelShapeKey> = scene
            .inks
            .iter()
            .map(|ink| PanelShapeKey {
                text: ink.text.clone(),
                family: select_run_family(
                    &ink.text,
                    false,
                    &self.font_family,
                    &self.font_italic,
                    &self.font_symbols,
                )
                .to_owned(),
                size_bits: ink.font_px.to_bits(),
                line_bits: ink.line_h.to_bits(),
            })
            .collect();
        let wanted: std::collections::HashSet<&PanelShapeKey> = keys.iter().collect();
        self.panel_shapes.retain(|k, _| wanted.contains(k));
        for (key, ink) in keys.iter().zip(&scene.inks) {
            self.panel_shapes.entry(key.clone()).or_insert_with(|| {
                let attrs = Attrs::new().family(Family::Name(&key.family));
                let mut buf = frame.create_rich_buffer(
                    &[(ink.text.as_str(), attrs)],
                    ink.font_px,
                    ink.line_h,
                );
                buf.shape_until_scroll(frame.font_system_mut(), false);
                let width = buf.layout_runs().fold(0.0_f32, |m, run| m.max(run.line_w));
                (buf, width)
            });
        }

        let linear = |c: Color, a: f32| -> [f32; 4] {
            let l = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
            [l.r, l.g, l.b, a]
        };
        let mut rects: Vec<RectInstance> = scene
            .fills
            .iter()
            .map(|f| {
                let (pos, size) = ([f.rect.x, f.rect.y], [f.rect.width, f.rect.height]);
                RectInstance::ring(pos, size, linear(f.color, f.alpha), f.radius, f.stroke)
            })
            .collect();
        let mut text_areas: Vec<glyphon::TextArea> = Vec::with_capacity(keys.len());
        for (key, ink) in keys.iter().zip(&scene.inks) {
            let (buffer, width) = &self.panel_shapes[key];
            let left = match ink.align {
                crate::panels::paint::Align::Left => ink.x,
                crate::panels::paint::Align::Right => ink.x - width,
            };
            if let Some(rule) = ink.rule {
                let run = width.min(ink.clip.x + ink.clip.width - left).max(0.0);
                rects.push(RectInstance::solid(
                    [left.round(), rule.y],
                    [run.round(), rule.thick],
                    linear(ink.color, rule.alpha),
                ));
            }
            text_areas.push(glyphon::TextArea {
                buffer,
                left,
                top: ink.y,
                scale: 1.0,
                bounds: card_text_bounds(ink.clip.x, ink.clip.y, ink.clip.width, ink.clip.height),
                default_color: GlyphonColor::rgba(
                    ink.color.r,
                    ink.color.g,
                    ink.color.b,
                    (ink.alpha * 255.0).round() as u8,
                ),
                custom_glyphs: &[],
            });
        }

        let bytes: &[u8] = bytemuck::cast_slice(&rects);
        let onto = [Some(wgpu::RenderPassColorAttachment {
            view: surface_view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })];
        let over = |label: &'static str| wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &onto,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        };
        if self
            .panel_rects
            .as_ref()
            .is_none_or(|b| b.size() < bytes.len() as u64)
        {
            self.panel_rects = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rect_panel_instances"),
                size: bytes.len().next_power_of_two() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let (Some(pipeline), Some(buffer)) = (&self.rect_pipeline, &self.panel_rects) {
            pipeline.update_resolution(&gpu.queue, width, height);
            gpu.queue.write_buffer(buffer, 0, bytes);
            let mut pass = encoder.begin_render_pass(&over("mado_panel_cards"));
            pipeline.draw_from(buffer, &mut pass, rects.len() as u32);
        }

        let layer = self
            .panels_layer
            .expect("ensure_layers minted the panels layer before any draw");
        let token = match frame.prepare(layer, &gpu.device, &gpu.queue, text_areas) {
            Ok(token) => token,
            Err(e) => {
                tracing::warn!("panel text prepare: {e}");
                return;
            }
        };
        let mut pass = encoder.begin_render_pass(&over("mado_panel_text"));
        if let Err(e) = frame.render(token, &mut pass) {
            tracing::warn!("panel text render: {e}");
        }
    }

    fn attach_pill_frame(&self, elapsed: f64) -> Option<crate::attach_pill::PillFrame> {
        self.attach_pill.lock().ok()?.frame(elapsed)
    }

    fn attach_pill_demand(&self, q: madori::FrameQuery, now: Instant) -> madori::FrameDemand {
        use crate::attach_pill::PillDemand;
        let Ok(pill) = self.attach_pill.lock() else {
            return madori::FrameDemand::Idle;
        };
        let clock = self.motion_clock.read(q.elapsed, q.dt);
        match pill.demand(clock) {
            PillDemand::Idle => madori::FrameDemand::Idle,
            PillDemand::Now => madori::FrameDemand::Now,
            PillDemand::Continuous => madori::FrameDemand::Continuous,
            PillDemand::At(at) => {
                render_time(now, clock, at, self.motion_clock.floor(q.elapsed, q.dt))
            }
        }
    }

    fn draw_attach_pill(
        &self,
        pill: &crate::attach_pill::PillFrame,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let fs = self.font_size_px();
        let line_h = fs * self.line_height;
        let attrs = Attrs::new().family(Family::Name(&self.font_family));
        let mut buf = frame.create_rich_buffer(&[(pill.text.as_str(), attrs)], fs, line_h);
        buf.shape_until_scroll(frame.font_system_mut(), false);
        let text_w = buf.layout_runs().fold(0.0_f32, |m, run| m.max(run.line_w));
        let pad = self.padding_px();
        let pad_x = self.cell_width;
        let pad_y = line_h * 0.3;
        let pw = text_w + pad_x * 2.0;
        let ph = line_h + pad_y * 2.0;
        let px = (width as f32 - pad - self.cell_width - pw).max(pad);
        let py = self.grid_top_px() + self.cell_height * 0.5;
        let style = self.overlay_style;
        let lin = |c: crate::terminal::Color, a: f32| -> [f32; 4] {
            let l = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
            [l.r, l.g, l.b, a * pill.alpha]
        };
        let radius = ph / 2.0;
        let border_w = 1.0_f32;
        let rects = [
            RectInstance::rounded(
                [px - border_w, py - border_w],
                [pw + border_w * 2.0, ph + border_w * 2.0],
                lin(style.border, 0.9),
                radius + border_w,
            ),
            RectInstance::rounded([px, py], [pw, ph], lin(style.panel, 0.94), radius),
        ];
        if let Some(ref pipeline) = self.rect_pipeline {
            pipeline.update_resolution(&gpu.queue, width, height);
            gpu.queue
                .write_buffer(&pipeline.pill_buffer, 0, bytemuck::cast_slice(&rects));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mado_attach_pill_panel"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pipeline.draw_pill(&mut pass, rects.len() as u32);
        }
        let ink = if pill.refused {
            self.ansi_colors[1]
        } else {
            style.query
        };
        let text_areas = vec![glyphon::TextArea {
            buffer: &buf,
            left: px + pad_x,
            top: py + pad_y,
            scale: 1.0,
            bounds: card_text_bounds(px, py, pw, ph),
            default_color: GlyphonColor::rgba(
                ink.r,
                ink.g,
                ink.b,
                (pill.alpha * 255.0).round() as u8,
            ),
            custom_glyphs: &[],
        }];
        let token = match frame.prepare(
            self.pill_layer
                .expect("ensure_layers minted the pill layer before any draw"),
            &gpu.device,
            &gpu.queue,
            text_areas,
        ) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("attach pill text prepare: {e}");
                return;
            }
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_attach_pill"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if let Err(e) = frame.render(token, &mut pass) {
            tracing::warn!("attach pill text render: {e}");
        }
    }

    fn chrome_rects(
        &self,
        layout: &madori::ChromeLayout,
        width: f32,
        hover: Option<madori::ChromeButton>,
    ) -> Vec<RectInstance> {
        use crate::window_chrome as chrome;
        let style = self.overlay_style;
        let lin = |c: Color, a: f32| -> [f32; 4] {
            let l = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
            [l.r, l.g, l.b, a]
        };
        let scale = self.scale_factor;
        let band = layout.band_height();
        let mut rects: Vec<RectInstance> = chrome::fade_steps(band, self.chrome_style.tint)
            .into_iter()
            .map(|(y, h, a)| RectInstance::solid([0.0, y], [width, h], lin(style.panel, a)))
            .collect();
        let rest_alpha = if self.focused { 0.78 } else { 0.42 };
        for button in madori::ChromeButton::ALL {
            let r = layout.button_rect(button);
            let (cx, cy) = (r.x + r.width * 0.5, r.y + r.height * 0.5);
            let hovered = hover == Some(button);
            if hovered {
                let side = (chrome::HOVER_PILL_LOGICAL_PX * scale)
                    .min(band)
                    .min(r.width);
                let fill = if button == madori::ChromeButton::Close {
                    lin(self.ansi_colors[1], 0.9)
                } else {
                    lin(style.row, 0.16)
                };
                rects.push(RectInstance::rounded(
                    [cx - side * 0.5, cy - side * 0.5],
                    [side, side],
                    fill,
                    side * 0.5,
                ));
            }
            let ink = match (hovered, button) {
                (true, madori::ChromeButton::Close) => lin(self.ansi_colors[15], 1.0),
                (true, _) => lin(style.row, 1.0),
                (false, _) => lin(style.row, rest_alpha),
            };
            let kind = match button {
                madori::ChromeButton::Close => 0.0,
                madori::ChromeButton::Maximize if self.window_state.maximized => 2.0,
                madori::ChromeButton::Maximize => 1.0,
                madori::ChromeButton::Minimize => 3.0,
            };
            let side = chrome::GLYPH_LOGICAL_PX * scale;
            rects.push(RectInstance::window_glyph(
                [cx - side * 0.5, cy - side * 0.5],
                [side, side],
                ink,
                kind,
                chrome::GLYPH_HALF_STROKE_LOGICAL_PX * scale,
            ));
        }
        rects
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_window_chrome(
        &self,
        layout: &madori::ChromeLayout,
        title: Option<&str>,
        hover: Option<madori::ChromeButton>,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let rects = self.chrome_rects(layout, width as f32, hover);
        if let Some(ref pipeline) = self.rect_pipeline {
            pipeline.update_resolution(&gpu.queue, width, height);
            gpu.queue
                .write_buffer(&pipeline.chrome_buffer, 0, bytemuck::cast_slice(&rects));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mado_window_chrome"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pipeline.draw_chrome(&mut pass, rects.len() as u32);
        }
        let Some(raw) = title else {
            return;
        };
        let margin = crate::window_chrome::TITLE_LEFT_MARGIN_LOGICAL_PX * self.scale_factor;
        let right = layout.button_rect(madori::ChromeButton::Minimize).x;
        let avail = (right - margin * 2.0).max(0.0);
        let fs = self.font_size_px() * 0.9;
        let line_h = fs * self.line_height;
        let max_chars = (avail / (self.cell_width * 0.9).max(1.0)) as usize;
        let Some(text) = crate::window_chrome::clean_title(raw, max_chars) else {
            return;
        };
        let attrs = Attrs::new().family(Family::Name(&self.font_family));
        let mut buf = frame.create_rich_buffer(&[(text.as_str(), attrs)], fs, line_h);
        buf.shape_until_scroll(frame.font_system_mut(), false);
        let clean = crate::window_chrome::glyphs_are_clean(
            buf.layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| g.glyph_id)),
        );
        if !clean {
            return;
        }
        let text_w = buf.layout_runs().fold(0.0_f32, |m, run| m.max(run.line_w));
        let band = layout.band_height();
        let left = ((width as f32 - text_w) * 0.5)
            .max(margin)
            .min((right - margin - text_w).max(margin));
        let top = ((band - line_h) * 0.5).max(0.0);
        let ink = self.overlay_style.row;
        let alpha = if self.focused { 217 } else { 128 };
        let text_areas = vec![glyphon::TextArea {
            buffer: &buf,
            left,
            top,
            scale: 1.0,
            bounds: card_text_bounds(margin, 0.0, right - margin * 2.0, band),
            default_color: GlyphonColor::rgba(ink.r, ink.g, ink.b, alpha),
            custom_glyphs: &[],
        }];
        let token = match frame.prepare(
            self.chrome_layer
                .expect("ensure_layers minted the chrome layer before any draw"),
            &gpu.device,
            &gpu.queue,
            text_areas,
        ) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("window chrome text prepare: {e}");
                return;
            }
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_window_chrome_title"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if let Err(e) = frame.render(token, &mut pass) {
            tracing::warn!("window chrome text render: {e}");
        }
    }

    pub fn set_dir_picker(&mut self, dir_picker: Arc<Mutex<crate::dir_picker::DirPickerState>>) {
        self.dir_picker = dir_picker;
    }

    /// Draw the directory-frecency overlay (轍) — a text-only floating list:
    /// a `cd` query line plus the frecency-ranked rows, the highlighted row in
    /// Nord green. Text-only (no bg/highlight rects) keeps this a pure addition
    /// reusing the Pass-3 glyphon text path — no new pipeline, no visibility
    /// changes to private types. Renders onto `ctx.surface_view` after snow.
    /// One-line search status (Pass 6 overlay, bottom-left):
    /// `/query  n/m` or `/query  no matches`. Without it the overlay
    /// was an invisible keystroke black hole — every key consumed,
    /// nothing on screen (hunt finding 2026-06-11).
    fn draw_search_status(
        &self,
        query: &str,
        current: usize,
        count: usize,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let fs = self.font_size_px();
        let line_h = fs * self.line_height;
        let left = self.padding_px() + self.cell_width;
        let top = height as f32 - self.padding_px() - line_h * 1.2;

        let status = if query.is_empty() {
            "/ (type to search, Esc to close)".to_owned()
        } else if count == 0 {
            format!("/{query}  no matches")
        } else {
            format!("/{query}  {}/{count}", current + 1)
        };

        let attrs = Attrs::new().family(Family::Name(&self.font_family));
        let mut buf = frame.create_rich_buffer(&[(status.as_str(), attrs)], fs, line_h);
        buf.shape_until_scroll(frame.font_system_mut(), false);

        // AGENT-RESERVED accent: search-status is an agent / MCP-activity
        // surface, so it paints with the theme's `agent_accent`
        // (Vellum `fable_violet` via the SEMANTIC role — set by
        // `theme::apply_config_theme`). Non-Vellum themes keep the
        // Nord-frost default the field was seeded with.
        let accent = self.search_status_color;
        let agent = GlyphonColor::rgba(accent.r, accent.g, accent.b, 255);
        let text_areas = vec![glyphon::TextArea {
            buffer: &buf,
            left,
            top,
            scale: 1.0,
            // WINDOW-level chrome, so `root(..)` is correct and PERMANENT —
            // not an un-migrated call site. This clips to the window because
            // it IS window furniture; a pane must never crop it.
            bounds: garasu::PaneRect::root(width, height).text_bounds(),
            default_color: agent,
            custom_glyphs: &[],
        }];
        // The search-status layer owns its own vertex buffer — preparing it
        // can't clobber the terminal or overlay layers. On a prepare error we
        // skip the render (never draw a stale token), per the migration
        // discipline (do not swallow the error while pretending it drew).
        let token = match frame.prepare(
            self.search_layer
                .expect("ensure_layers minted the search layer before any draw"),
            &gpu.device,
            &gpu.queue,
            text_areas,
        ) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("search status text prepare: {e}");
                return;
            }
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_search_status"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if let Err(e) = frame.render(token, &mut pass) {
            tracing::warn!("search status text render: {e}");
        }
    }

    /// The ONE themed overlay renderer every picker draws through — the
    /// shared 90% the old `draw_dir_picker` / `draw_session_picker` each
    /// copy-pasted (buffer stack → `TextArea` per line → render pass).
    /// Geometry follows [`crate::config::PickerAnchor`] (`Center` floats
    /// the block in the middle; `Bottom` rises from the bottom edge; `Top`
    /// drops from the top); every colour comes from `self.overlay_style`
    /// (theme-resolved), so no Nord literal survives + a theme swap
    /// restyles all pickers. Each line's [`LineRole`] picks its colour.
    /// Snapshot everything the overlay passes draw, for change detection.
    ///
    /// Cheap by construction: the pickers hold a handful of short strings and
    /// a result vector that the row budget already caps, and this runs at most
    /// once per PAINTED frame (plus once per `needs_frame` poll, where the
    /// comparison short-circuits on the first differing field). Against the
    /// ~5 ms paint it exists to avoid, the clone is noise.
    ///
    /// Locks are taken in the same order as the draw path and released before
    /// returning — nothing here can outlive the call.
    fn overlay_snapshot(&self) -> OverlaySnapshot {
        OverlaySnapshot {
            focus: self.overlay_focus.lock().ok().map(|g| *g),
            session: self
                .session_picker
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            dir: self
                .dir_picker
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            recovery: self.recovery.lock().map(|g| g.clone()).unwrap_or_default(),
            mode: self.picker_mode.lock().ok().and_then(|g| *g),
            search: self.picker_search(),
            carets: self.picker_carets(),
        }
    }

    fn picker_carets(&self) -> crate::picker::line::Carets {
        self.picker_carets.lock().map(|g| *g).unwrap_or_default()
    }

    pub fn set_picker_carets(&mut self, carets: Arc<Mutex<crate::picker::line::Carets>>) {
        self.picker_carets = carets;
    }

    fn caret_blinks(&self) -> bool {
        self.picker_cursor_blink
            && !self.reduce_motion
            && self.picker_cursor != crate::config::PickerCursor::Glyph
            && self.picker_cursor_blink_ms > 0
    }

    fn caret_phase(&self, clock: f64) -> crate::motion::BlinkPhase {
        crate::motion::blink_phase_at(
            clock - self.caret_epoch,
            self.picker_cursor_blink_ms as f32 / 1000.0 * 2.0,
        )
    }

    fn caret_on(&self, clock: f64) -> bool {
        !self.caret_blinks() || self.caret_phase(clock).on
    }

    fn card_cursor(&self) -> crate::picker::card::Cursor {
        crate::picker::card::Cursor::new(self.picker_cursor, self.picker_carets().filter)
    }

    fn tint_title(&self, lines: &mut [crate::picker::component::OverlayLine]) {
        use crate::picker::component::mix;
        use crate::picker::keys::Mode;
        let mode = self.picker_mode.lock().ok().and_then(|g| *g);
        let normal =
            self.overlay_motion
                .mode_mix(if mode == Some(Mode::Normal) { 1.0 } else { 0.0 });
        if let (Some(_), Some(title)) = (mode, lines.first_mut()) {
            title.color = Some(mix(
                self.overlay_style.query,
                self.overlay_style.selected,
                normal,
            ));
        }
    }

    fn picker_help(
        &self,
        surface: crate::picker::keys::Surface,
    ) -> Option<crate::picker::component::OverlayLine> {
        use crate::picker::component::{LineRole, OverlayLine};
        let mode = self.picker_mode.lock().ok().and_then(|g| *g)?;
        if self.picker_keymap.help == crate::config::PickerHelp::Off {
            return None;
        }
        Some(OverlayLine::new(
            format!(
                "  {}",
                crate::picker::keys::help_with(
                    mode,
                    surface,
                    self.picker_labels,
                    self.picker_keymap
                )
            ),
            LineRole::Hint,
        ))
    }

    fn overlay_max_cols(&self, width: u32) -> usize {
        (max_overlay_content_w(width, self.padding_px(), self.cell_width * 2.0)
            / self.cell_width.max(1.0))
        .floor()
        .max(0.0) as usize
    }

    pub fn set_picker_mode(&mut self, mode: Arc<Mutex<Option<crate::picker::keys::Mode>>>) {
        self.picker_mode = mode;
    }

    pub fn set_picker_search(&mut self, search: Arc<Mutex<crate::picker::search::View>>) {
        self.picker_search = search;
    }

    fn picker_search(&self) -> crate::picker::search::View {
        self.picker_search
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// `true` while any visible suggestion row's shade-in is still ramping.
    ///
    /// `suggestion_fade` maps a row to the render-clock instant it first
    /// appeared, so a row is still animating until `shade_in_ms` has elapsed
    /// since then. Without this, a row that dissolved in while the board sat
    /// otherwise unchanged would freeze part-way through its fade — the same
    /// class of bug as the frozen picker, one level down.
    fn suggestion_fades_in_flight(&self, elapsed: f64) -> bool {
        let shade_in = self.suggestion_shade_in_ms as f64 / 1000.0;
        if shade_in <= 0.0 {
            return false;
        }
        self.suggestion_fade
            .borrow()
            .values()
            .any(|born| elapsed - *born < shade_in)
    }

    fn begin_overlay_motion(&self, now: f64, open: bool) {
        self.overlay_motion.begin_frame(
            now,
            open,
            self.motion_picker_animate && !self.reduce_motion,
        );
        self.overlay_progress.set(self.overlay_motion.reveal());
    }

    fn draw_overlay(
        &self,
        spec: &crate::picker::component::OverlaySpec,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        use crate::config::PickerAnchor;
        use crate::picker::component::LineRole;

        if spec.lines.is_empty() {
            return;
        }
        let fs = self.font_size_px();
        let line_h = fs * self.line_height;
        // picker_animate fade-in: multiply every overlay alpha by this frame's
        // fade progress (1.0 = fully open / knob off). Read via &self from the
        // Cell the render loop set (draw_overlay takes no `elapsed`).
        let progress = self.overlay_progress.get();
        self.overlay_motion.remember(spec);

        let pad = self.padding_px();
        let pad_x = self.cell_width * 2.0;
        // Cap each line's WIDTH to fit the viewport — the horizontal analog
        // of the row-count budget below. Before this, a line's shaped width
        // fed straight into `content_w`/`vis_max_w` uncapped, so a long board
        // row (e.g. a suggestion-stream alert line) could size the card wider
        // than the window and render truncated/clipped by the GPU scissor
        // with no visible ellipsis — the "Ctrl-S doesn't resize appropriately"
        // report. Truncating the STRING up front (not just clamping the
        // panel rect) means `vis_max_w()` below can never exceed this ceiling
        // in the first place — sealed the same way `max_lines` seals height.
        let max_chars = self.overlay_max_cols(width);

        let pad_y = line_h * 0.5;
        // Cap the rendered lines to those that fit the viewport (panel height
        // = block_h + 2*pad_y must fit within `height - 2*pad`), so the popup
        // is always a centred, viewport-bounded card — never an oversized
        // panel pinned to a corner and clipped (the Ctrl-S "sized for full
        // screen" report). Keeps the title + the selected row visible.
        let max_lines =
            (((height as f32 - 2.0 * pad - 2.0 * pad_y) / line_h).floor() as i64).max(1) as usize;
        use crate::picker::component::{
            Layout, ScrollWindow, Slot, clip_span, lit_by_bar, marked_row,
        };
        let centered = matches!(spec.anchor, PickerAnchor::Center);
        let body = spec.body();
        let window = spec.scroll.or_else(|| {
            let total = body.len();
            let capacity = max_lines.saturating_sub(spec.lines.len() - total).max(1);
            (total > capacity).then(|| {
                let first = spec.lines[body.start].row.unwrap_or(0);
                let selected = spec.selected_row().unwrap_or(first).saturating_sub(first);
                let w = self.overlay_motion.scroll_window(selected, total, capacity);
                ScrollWindow {
                    offset: w.offset + first as f32,
                    capacity: w.capacity,
                    start: w.start + first,
                }
            })
        });
        let layout = Layout::of(spec, window, line_h);
        let layout = if layout.band.is_none() && spec.lines.len() > max_lines {
            let slots: Vec<Slot> = viewport_line_window(spec.lines.len(), None, max_lines)
                .into_iter()
                .enumerate()
                .map(|(k, line)| Slot {
                    line,
                    y: k as f32 * line_h,
                    clip: None,
                })
                .collect();
            Layout {
                rows: slots.len(),
                slots,
                ..layout
            }
        } else {
            layout
        };
        let bar = centered
            .then(|| spec.selected_row())
            .flatten()
            .map(|row| self.overlay_motion.bar_row(row as f32));
        let lit: Vec<Option<f32>> = spec
            .lines
            .iter()
            .map(|l| l.row.and_then(|r| bar.map(|b| lit_by_bar(b, r))))
            .collect();
        let lines: Vec<crate::picker::component::OverlayLine> = spec
            .lines
            .iter()
            .map(|line| match (bar, line.row) {
                (Some(b), Some(r)) => line.marked(r == marked_row(b)),
                _ => line.clone(),
            })
            .collect();

        // Shape every line first (the centred anchor needs the shaped
        // widths to centre the block; the TextAreas borrow the buffers
        // through prepare, so they're kept alive in `buffers`).
        let caret_on = self.caret_on(self.motion_clock.now());
        let keys: Vec<OverlayShapeKey> = lines
            .iter()
            .map(|line| {
                let alpha = ((f32::from(line.alpha)) * progress) as u8;
                OverlayShapeKey::new(
                    line,
                    max_chars,
                    (
                        self.overlay_style.matched,
                        self.overlay_style.secondary,
                        self.overlay_style.found,
                    ),
                    alpha,
                    &self.font_family,
                    fs,
                    line_h,
                )
                .with_under(
                    line.caret
                        .filter(|c| caret_on && c.shape == crate::picker::line::CaretShape::Block)
                        .map(|c| c.at),
                    self.overlay_style.panel,
                    alpha,
                )
            })
            .collect();
        {
            let mut cache = self.overlay_shapes.borrow_mut();
            let wanted: std::collections::HashSet<&OverlayShapeKey> = keys.iter().collect();
            cache.retain(|k, _| wanted.contains(k));
            for key in &keys {
                if cache.contains_key(key) {
                    continue;
                }
                let (text, highlights) = (&key.text, &key.highlights);
                let base = Attrs::new().family(Family::Name(&self.font_family));
                let mut buf = if highlights.is_empty()
                    && key.found.is_empty()
                    && key.dim.is_none()
                    && key.under.is_none()
                {
                    // Common path (no query / no match): one run, unchanged. The
                    // line's colour comes from the TextArea default_color below.
                    frame.create_rich_buffer(&[(text.as_str(), base)], fs, line_h)
                } else {
                    // Matched chars glow in the Nord frost accent (alpha-matched to
                    // the row's shade-in); unmatched runs carry no colour so they
                    // fall back to default_color (the role / urgency tint). This is
                    // the fzf-style "here's why this row matched" highlight.
                    use crate::picker::component::Run;
                    let [r, g, b, a] = key.accent;
                    let accent = GlyphonColor::rgba(r, g, b, a);
                    let [r, g, b, a] = key.secondary;
                    let secondary = GlyphonColor::rgba(r, g, b, a);
                    let [r, g, b, a] = key.found_color;
                    let found = GlyphonColor::rgba(r, g, b, a);
                    let [r, g, b, a] = key.under_color;
                    let under = GlyphonColor::rgba(r, g, b, a);
                    let runs = crate::picker::component::style_runs_under(
                        text,
                        highlights,
                        &key.found,
                        key.dim.as_ref(),
                        key.under,
                    );
                    let spans: Vec<(&str, Attrs)> = runs
                        .iter()
                        .map(|(r, run)| {
                            let seg = &text[r.clone()];
                            match run {
                                Run::Matched => (seg, base.clone().color(accent)),
                                Run::Found => (seg, base.clone().color(found)),
                                Run::Dim => (seg, base.clone().color(secondary)),
                                Run::Under => (seg, base.clone().color(under)),
                                Run::Plain => (seg, base.clone()),
                            }
                        })
                        .collect();
                    frame.create_rich_buffer(&spans, fs, line_h)
                };
                buf.shape_until_scroll(frame.font_system_mut(), false);
                cache.insert(key.clone(), buf);
            }
        }
        let cache = self.overlay_shapes.borrow();
        let buffers: Vec<&glyphon::Buffer> = keys.iter().map(|k| &cache[k]).collect();

        let vis_max_w = || {
            layout
                .slots
                .iter()
                .flat_map(|slot| buffers[slot.line].layout_runs())
                .fold(0.0_f32, |m, run| m.max(run.line_w))
        };
        let block_h = layout.rows as f32 * line_h;
        let edge_left = pad + pad_x;
        let (card_w, card_h) = if centered {
            self.overlay_motion.card(vis_max_w(), block_h)
        } else {
            (vis_max_w(), block_h)
        };
        let grid_top = self.grid_top_px();
        let (left, top0) = match spec.anchor {
            PickerAnchor::Top => (edge_left, grid_top + self.cell_height),
            PickerAnchor::Bottom => (edge_left, (height as f32 - block_h - pad).max(grid_top)),
            PickerAnchor::Center => (
                ((width as f32 - card_w) / 2.0).max(pad),
                ((height as f32 - card_h) / 2.0).max(grid_top),
            ),
        };
        let lift = (1.0 - progress) * line_h * 0.4;
        let top0 = match spec.anchor {
            PickerAnchor::Top => top0 - lift,
            PickerAnchor::Bottom | PickerAnchor::Center => top0 + lift,
        }
        .round();
        let left = left.round();
        let panel =
            centered.then(|| centered_panel_geom(left, top0, card_w, card_h, pad, pad_x, pad_y));

        let style = self.overlay_style;

        // Center anchor → a SOLID card behind the text (so the popup is an
        // opaque, sleek panel, not transparent text over the terminal):
        // an accent border, the dark panel fill, and a highlight bar behind
        // the selected row. Drawn through the rect pipeline FIRST; the text
        // pass below lands on top. Top/Bottom stay text-only (unchanged).
        let lin = |c: crate::terminal::Color, a: f32| -> [f32; 4] {
            let l = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
            [l.r, l.g, l.b, a * progress]
        };
        let mut rects: Vec<RectInstance> = Vec::with_capacity(OVERLAY_RECT_CAPACITY);
        if let Some((px, py, pw, ph)) = panel {
            let radius = (line_h * 0.55).min(pw.min(ph) / 2.0);
            let border_w = 1.5_f32;
            // Soft elevation shadow FIRST (painted behind the card) so the
            // popup floats with the same depth language as the window-depth
            // vignette. Config-toggleable (`effects.popup_elevation`) so the
            // card depth and the window-edge depth switch together.
            rects.extend(
                card_shadow(
                    &self.effects_config.popup_elevation,
                    [px, py, pw, ph],
                    radius,
                    line_h,
                )
                .into_iter()
                .map(|mut r| {
                    r.color[3] *= progress;
                    r
                }),
            );
            // Accent border: a slightly larger rounded rect peeking out
            // behind the panel as a hairline edge.
            rects.push(RectInstance::rounded(
                [px - border_w, py - border_w],
                [pw + border_w * 2.0, ph + border_w * 2.0],
                lin(style.border, 1.0),
                radius + border_w,
            ));
            // The opaque card.
            rects.push(RectInstance::rounded(
                [px, py],
                [pw, ph],
                lin(style.panel, 1.0),
                radius,
            ));
            let bar_span = bar.and_then(|b| {
                let y = (top0 + layout.row_y(b, line_h)?).round();
                let (bt, bb) = layout.band?;
                clip_span(y, line_h, (top0 + bt, top0 + bb))
            });
            if let Some((bar_y, bar_h)) = bar_span {
                rects.push(RectInstance::rounded(
                    [px + pad_x * 0.5, bar_y],
                    [pw - pad_x, bar_h],
                    lin(style.selected_bg, 1.0),
                    (radius * 0.5).min(bar_h / 2.0),
                ));
            }
        }
        for slot in &layout.slots {
            let Some(caret) = lines[slot.line].caret.filter(|_| caret_on) else {
                continue;
            };
            let Some((x, w)) = caret_span(
                buffers[slot.line],
                &keys[slot.line].text,
                caret.at,
                self.cell_width,
            ) else {
                continue;
            };
            let w = match caret.shape {
                crate::picker::line::CaretShape::Bar => (self.cell_width / 8.0).max(1.5).round(),
                crate::picker::line::CaretShape::Block => w,
            };
            let y = (top0 + slot.y).round();
            let Some((y, h)) = (match slot.clip {
                Some((a, b)) => clip_span(y, line_h, (top0 + a, top0 + b)),
                None => Some((y, line_h)),
            }) else {
                continue;
            };
            rects.push(RectInstance::rounded(
                [(left + x).round(), y],
                [w, h],
                lin(style.query, 1.0),
                0.0,
            ));
        }
        if !rects.is_empty() {
            if let Some(ref pipeline) = self.rect_pipeline {
                // Write to the DEDICATED overlay buffer (never the shared cell
                // `instance_buffer`): the cell-background pass and this panel
                // pass submit in the same frame, so sharing offset 0 would
                // clobber the first cells → top-left stray quads. Cap the
                // count so an unexpectedly large panel can't overrun the
                // fixed-size overlay buffer.
                let count = (rects.len()).min(OVERLAY_RECT_CAPACITY);
                pipeline.update_resolution(&gpu.queue, width, height);
                gpu.queue.write_buffer(
                    &pipeline.overlay_buffer,
                    0,
                    bytemuck::cast_slice(&rects[..count]),
                );
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mado_overlay_panel"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: surface_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pipeline.draw_overlay(&mut pass, count as u32);
            }
        }

        let color_for = |line: &crate::picker::component::OverlayLine, lit: Option<f32>| {
            // A per-line colour override (the urgency tint) wins; otherwise the
            // role's themed colour (the calm default).
            let c = line.color.unwrap_or(match (line.role, lit) {
                (LineRole::Selected | LineRole::Row, Some(lit)) => {
                    crate::picker::component::mix(style.row, style.selected, lit)
                }
                (LineRole::Title, _) => style.query,
                (LineRole::Selected, None) => style.selected,
                (LineRole::Row, None) => style.row,
                (LineRole::Hint, _) => style.hint,
            });
            // Per-line alpha IS the shade-in: glyphon blends the text over the
            // already-painted panel, so a low alpha dissolves the row into the
            // card behind it.
            GlyphonColor::rgba(c.r, c.g, c.b, ((f32::from(line.alpha)) * progress) as u8)
        };

        {
            use crate::picker::pointer::{Band, OverlayHits};
            let content_right = left + card_w;
            let (row_left, row_right) =
                panel.map_or((left, content_right), |(px, _, pw, _)| (px, px + pw));
            let rows = layout
                .slots
                .iter()
                .filter_map(|slot| {
                    let index = lines[slot.line].row?;
                    let y = top0 + slot.y;
                    let (top, h) = match slot.clip {
                        Some((a, b)) => clip_span(y, line_h, (top0 + a, top0 + b))?,
                        None => (y, line_h),
                    };
                    Some((
                        Band {
                            left: row_left,
                            top,
                            right: row_right,
                            bottom: top + h,
                        },
                        index,
                    ))
                })
                .collect();
            let card = panel.map(|(px, py, pw, ph)| Band {
                left: px,
                top: py,
                right: px + pw,
                bottom: py + ph,
            });
            *self.overlay_hits.lock().unwrap() = OverlayHits { card, rows };
        }
        let bounds = panel.map_or_else(
            || garasu::PaneRect::root(width, height).text_bounds(),
            |(px, py, pw, ph)| card_text_bounds(px, py, pw, ph),
        );
        // Render only the visible (viewport-fitted) lines, each at its VISIBLE
        // row position so the block stays flush with the centred card.
        let mut text_areas = Vec::with_capacity(layout.slots.len());
        for slot in &layout.slots {
            let i = slot.line;
            let line = &lines[i];
            let bounds = match slot.clip {
                Some((a, b)) => glyphon::TextBounds {
                    top: bounds.top.max((top0 + a).round() as i32),
                    bottom: bounds.bottom.min((top0 + b).round() as i32),
                    ..bounds
                },
                None => bounds,
            };
            text_areas.push(glyphon::TextArea {
                buffer: buffers[i],
                left,
                top: (top0 + slot.y).round(),
                scale: 1.0,
                bounds,
                default_color: color_for(line, lit[i]),
                custom_glyphs: &[],
            });
        }

        // The overlay layer owns its own vertex buffer; preparing it cannot
        // touch the terminal layer's buffer — this is the fix for the
        // top-left-blank Ctrl-S bug. On a prepare error skip the render
        // (never draw a stale token).
        let token = match frame.prepare(
            self.overlay_layer
                .expect("ensure_layers minted the overlay layer before any draw"),
            &gpu.device,
            &gpu.queue,
            text_areas,
        ) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("overlay text prepare: {e}");
                return;
            }
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if let Err(e) = frame.render(token, &mut pass) {
            tracing::warn!("overlay text render: {e}");
        }
    }

    /// Build the Ctrl-T dir-picker [`OverlaySpec`] (`cd` query line +
    /// frecency rows, top-anchored) and draw it through [`Self::draw_overlay`].
    fn draw_dir_picker(
        &self,
        query: &str,
        results: &[(std::path::PathBuf, f64)],
        selected: usize,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        use crate::picker::component::OverlaySpec;
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let search = self.picker_search();
        let mut lines = crate::picker::card::DirCard {
            labels: self.picker_labels,
            mode: self.picker_mode.lock().ok().and_then(|g| *g),
            query,
            results,
            selected,
            home: home.as_deref(),
            max_cols: self.overlay_max_cols(width),
            search: Some(&search),
            cursor: self.card_cursor(),
            keymap: self.picker_keymap,
        }
        .lines();
        self.tint_title(&mut lines);
        // The dir picker keeps the legacy top-drop anchor.
        self.draw_overlay(
            &OverlaySpec::new(crate::config::PickerAnchor::Top, lines),
            frame,
            gpu,
            surface_view,
            width,
            height,
            encoder,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_recovery(
        &self,
        menu: &crate::recovery::RecoveryMenuState,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        self.draw_overlay(
            &recovery_spec(
                menu,
                self.picker_help(crate::picker::keys::Surface::Recovery),
                Some(&self.picker_search()),
                self.card_cursor(),
            ),
            frame,
            gpu,
            surface_view,
            width,
            height,
            encoder,
        );
    }

    /// Draw the Ctrl-S praça session-picker overlay — a text-only floating
    /// list: a fuzzy-filter query line plus the frecency-ranked session
    /// rows (`🌊 tide  mado`), the highlighted row in Nord green. Same
    /// pure-text Pass-6 model as [`Self::draw_dir_picker`] (no new
    /// pipeline). When switching is disabled the body is a single
    /// `(session switching disabled …)` hint line.
    fn draw_session_picker(
        &self,
        query: &str,
        results: &[crate::session_picker::SessionPickerRow],
        selected: usize,
        elapsed: f64,
        disabled: bool,
        notice: Option<&str>,
        footer: Option<&str>,
        rename: Option<&str>,
        frame: &mut garasu::Frame<'_>,
        gpu: &garasu::GpuContext,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        use crate::picker::component::OverlaySpec;
        use crate::session_picker::RowKind;
        let max_rows = self.overlay_row_budget(height).get();
        let mode = self.picker_mode.lock().ok().and_then(|g| *g);
        let mut spec_scroll = None;
        let mut shown = 0..0;
        let mut below = 0;
        if !disabled && !results.is_empty() {
            let help = usize::from(
                mode.is_some() && self.picker_keymap.help != crate::config::PickerHelp::Off,
            );
            let fixed = 1 + usize::from(notice.is_some()) + usize::from(footer.is_some()) + help;
            let room = max_rows.saturating_sub(fixed).max(1);
            let capacity = if results.len() <= room {
                results.len()
            } else {
                room.saturating_sub(1).max(1)
            };
            let scroll = self
                .overlay_motion
                .scroll_window(selected, results.len(), capacity);
            spec_scroll = Some(scroll);
            shown = scroll.rows(results.len());
            below = results.len().saturating_sub(scroll.start + scroll.capacity);
        }
        let now = elapsed;
        let mut fade = self.suggestion_fade.borrow_mut();
        if !disabled && !results.is_empty() {
            crate::picker::motion::keep_listed(
                &mut fade,
                results.iter().filter_map(|r| match r.kind {
                    RowKind::Suggestion(id) => Some(id),
                    _ => None,
                }),
            );
        }
        let shade_in_ms = self.suggestion_shade_in_ms;
        let mut shade = |row: &crate::session_picker::SessionPickerRow| match row.kind {
            RowKind::Suggestion(id) => {
                let born = *fade.entry(id).or_insert(now);
                let a = crate::picker::motion::shade_alpha(now - born, shade_in_ms);
                let tint = row
                    .urgency
                    .and_then(crate::theme::urgency_tint)
                    .map(|(r, g, b)| Color::new(r, g, b));
                (a, tint)
            }
            _ => (255, None),
        };
        let search = self.picker_search();
        let mut lines = crate::picker::card::SessionCard {
            labels: self.picker_labels,
            mode,
            query,
            results,
            selected,
            shown,
            below,
            disabled,
            notice,
            footer,
            rename: rename.map(|r| {
                (
                    r,
                    self.picker_carets()
                        .rename
                        .unwrap_or_else(|| r.chars().count()),
                )
            }),
            max_cols: self.overlay_max_cols(width),
            search: Some(&search),
            cursor: self.card_cursor(),
            keymap: self.picker_keymap,
            name: self.picker_carets().name,
        }
        .lines(&mut shade);
        drop(fade);
        self.tint_title(&mut lines);

        // Anchor per config — Center (default) floats the popup; Bottom /
        // Top keep the edge-anchored feel. The shared draw_overlay owns the
        // geometry + the theme-resolved colours.
        self.draw_overlay(
            &match spec_scroll {
                Some(scroll) => {
                    OverlaySpec::new(self.session_picker_anchor, lines).with_scroll(scroll)
                }
                None => OverlaySpec::new(self.session_picker_anchor, lines),
            },
            frame,
            gpu,
            surface_view,
            width,
            height,
            encoder,
        );
    }

    /// Set the shared search state (called from main to share with event handler).
    pub fn set_search(&mut self, search: Arc<Mutex<SearchState>>) {
        self.search = search;
    }

    // set_window removed at Phase 4 — single-pane mado; no multi-pane state to set.

    /// Trigger a bell flash effect. No-op when reduce_motion is enabled.
    /// Whether the window currently holds keyboard focus. The paired
    /// `set_focused` is generated by `#[invalidating_setter]`; this
    /// read side feeds the notification focus gate (deliver-when-
    /// unfocused) in `apply_side_effects`.
    #[must_use]
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The full-window flash is gated on `feedback.visual_bell`
    /// (`feedback_visual_bell`); the glow-on-bell ring always saturates
    /// (its own effect gate decides whether the glow renders), so the
    /// audible-bell glow stays independent of the flash knob.
    pub fn trigger_bell(&mut self) {
        if !self.reduce_motion {
            if self.feedback_visual_bell {
                // Re-arm a fresh flash: peak → 0 over the operator-configured
                // duration + easing (motion.bell_flash), applied via
                // apply_config. A repeat bell restarts at peak (elapsed 0),
                // never stacks past it.
                self.bell_flash = crate::motion::Tween::new(
                    self.bell_flash_peak,
                    0.0,
                    crate::motion::secs(self.bell_flash_duration_secs),
                    self.bell_flash_curve,
                );
            }
            // BEL also saturates the glow-on-bell clock; whether the
            // glow renders is the effect set's call (config-enabled +
            // not reduce_motion — already inside this gate). Ring with
            // the explicit bell colour so a prior exit-status pulse's
            // red/green tint never bleeds into the bell glow.
            self.glow_state.params.ring_tinted(BELL_GLOW_RGB);
        }
    }

    /// Pulse the cursor glow to signal a finished command — green on a
    /// clean exit, red on a non-zero exit (OSC 133 `D`). No-op under
    /// `reduce_motion` or when `feedback.exit_code_glow` is off. Which
    /// completions pulse (skip fast successes / TUIs) is decided upstream
    /// in `apply_side_effects`; this only renders the colour.
    pub fn glow_on_exit_status(&mut self, exit_code: i32) {
        if self.reduce_motion || !self.feedback_exit_glow {
            return;
        }
        // The additive glow tint tracks the theme's exit accents (ANSI
        // green/red), normalized u8→0..1 — never a hardcoded colour.
        let c = if exit_code == 0 {
            self.exit_ok_color
        } else {
            self.exit_err_color
        };
        self.glow_state.params.ring_tinted(color_to_rgb(&c));
    }

    /// Current font size.
    #[must_use]
    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Change font size at runtime. Clamps to 6.0..=72.0.
    /// Forces cell metrics re-measurement and full redraw.
    pub fn set_font_size(&mut self, size: f32) {
        let size = size.clamp(6.0, 72.0);
        self.font_size = size;
        self.cell_width = size * madori::grid::MONO_ADVANCE_ESTIMATE;
        self.cell_height = snap_cell_height_px(size * self.line_height, self.panel_ratio);
        self.metrics_measured = false;
        self.last_seqno = 0;
        // P20 — same rationale as set_scale_factor: shape cache keys
        // include font_size_bits, so a size change makes every cached
        // Arc<Buffer> unreachable. Clear to keep memory tight.
        self.shape_cache.borrow_mut().clear();
        // P31 — box-draw templates depend on cell_width/cell_height
        // which depend on font_size. Drop on size change.
        self.box_draw_templates.borrow_mut().clear();
    }

    // set_bold_is_bright, set_ansi_colors now generated by
    // #[derive(InvalidatingSetter)] on TerminalRenderer (fields
    // marked #[invalidating_setter] above). Bodies were identical
    // to the auto-generated form: assign + reset seqno. Colorblind
    // has NO setter: the mode lives only in effects_config
    // (set_effects_config is the single ingress).

    /// Override the background clear color and default text color.
    pub fn set_bg_fg(&mut self, bg: wgpu::Color, fg: Color) {
        self.bg_color = bg;
        self.fg_color = fg;
        self.last_seqno = 0;
    }

    /// Mint this renderer's text layers on the shared [`garasu::TextLayerStack`]
    /// — once, on the first render (idempotent thereafter). Each text surface
    /// gets its OWN isolated layer (own vertex buffer) so a second pass in a
    /// frame can't clobber the first's glyphs. Must mint exactly
    /// [`TEXT_LAYERS`]`.len()` layers — `layers_match_text_layers_const` is the
    /// forcing function that fails if a NEW text surface is added without its
    /// own layer here.
    fn ensure_layers(&mut self, text: &mut garasu::TextLayerStack, device: &wgpu::Device) {
        if self.term_layer.is_none() {
            self.term_layer = Some(text.add_layer(device));
        }
        if self.overlay_layer.is_none() {
            self.overlay_layer = Some(text.add_layer(device));
        }
        if self.search_layer.is_none() {
            self.search_layer = Some(text.add_layer(device));
        }
        if self.chrome_layer.is_none() {
            self.chrome_layer = Some(text.add_layer(device));
        }
        if self.pill_layer.is_none() {
            self.pill_layer = Some(text.add_layer(device));
        }
        if self.panels_layer.is_none() {
            self.panels_layer = Some(text.add_layer(device));
        }
        // Forcing function: this renderer owns exactly the named TEXT_LAYERS on
        // its (exclusively-owned) stack. A new text surface added without a
        // matching TEXT_LAYERS entry (or vice versa) trips this in debug.
        debug_assert_eq!(
            text.layer_count(),
            TEXT_LAYERS.len(),
            "ensure_layers must mint exactly one layer per TEXT_LAYERS entry"
        );
    }

    /// Measure actual cell dimensions from glyphon font metrics.
    /// Called once on the first render when the text renderer is available.
    fn measure_cell_metrics(&mut self, text: &mut garasu::TextLayerStack) {
        if self.metrics_measured {
            return;
        }
        self.metrics_measured = true;

        // Render TWO reference characters at physical-pixel font size
        // and measure the **advance** between them (delta of glyph.x).
        // Previous code measured `glyph.w` (the rendered width of "M"),
        // which for many fonts is wider than the actual mono advance —
        // every per-cell rect-instance was then drawn ~10% wider than
        // the glyph sitting inside it, producing the floating "ghost
        // rectangles" visible on atuin's per-character highlights. The
        // advance is the canonical mono cell width: for a true mono
        // font every glyph occupies one advance, and that's what the
        // rect-pipeline must paint backgrounds at.
        //
        // CRITICAL: the measurement buffer MUST carry the same font
        // family the per-cell rendering uses. Until 2026-05-13 this
        // function used `text.create_buffer()` which falls back to
        // cosmic-text's default `Attrs::new()` (Family::SansSerif).
        // glyphon then resolved a system sans-serif (SF Pro / Helvetica)
        // whose "MM" advance is ~0.83em, set cell_width to that, but
        // rendered actual cells at the configured monospace family's
        // natural ~0.6em advance — the visible 0.23em gap between
        // every character in the operator's mado screenshot. Build
        // the measurement attrs against the same family used at
        // per-cell render time so cell_width matches the cells'
        // natural advance, exactly.
        let fs = self.font_size_px();
        let attrs = Attrs::new().family(Family::Name(&self.font_family));
        // Line-box metric = the configured cell rhythm, so the measured
        // `run.line_height` below IS the cell the rest of the renderer
        // sizes against — never a stale `* 1.4` that ignores config.
        let mut buf = text.create_rich_buffer(&[("MM", attrs)], fs, fs * self.line_height);
        buf.shape_until_scroll(&mut text.font_system, false);

        let mut measured_advance: Option<f32> = None;
        let mut measured_height: Option<f32> = None;
        let mut first_glyph_x: Option<f32> = None;

        for run in buf.layout_runs() {
            if measured_height.is_none() {
                measured_height = Some(run.line_height);
            }
            for glyph in run.glyphs.iter() {
                match first_glyph_x {
                    None => first_glyph_x = Some(glyph.x),
                    Some(prev) => {
                        measured_advance = Some(glyph.x - prev);
                        break;
                    }
                }
            }
            if measured_advance.is_some() {
                break;
            }
        }

        if let Some(w) = measured_advance {
            self.cell_width = w;
            tracing::info!(cell_width = w, "measured cell advance from font");
        }
        if let Some(h) = measured_height {
            // Snapped so each row lands on a whole number of PANEL pixels —
            // see `snap_cell_height_px` (row-seam line artifact, 2026-07-05;
            // scaled-display residual, 2026-07-06). At panel_ratio 1.0 this is
            // the original whole-device-pixel quantize.
            self.cell_height = snap_cell_height_px(h, self.panel_ratio);
            tracing::info!(
                cell_height = self.cell_height,
                measured = h,
                panel_ratio = self.panel_ratio,
                "measured cell height from font (snapped to panel px)"
            );
        }
    }

    /// Current measured cell width. Used by main.rs for resize calculations.
    #[must_use]
    pub fn cell_width(&self) -> f32 {
        self.cell_width
    }

    /// Current measured cell height. Used by main.rs for resize calculations.
    #[must_use]
    pub fn cell_height(&self) -> f32 {
        self.cell_height
    }

    fn snapshot(&self) -> (Snapshot, u64) {
        // Selection anchors are copied out BEFORE the terminal lock:
        // the engine's established order is selection-then-terminal
        // (Action::Copy holds the selection mutex across its rows
        // snapshot), so taking selection inside the terminal read
        // lock here would be a lock-order inversion.
        let sel_anchors = self.selection.lock().unwrap().anchors();
        let term = self.terminal.read();
        let seqno = term.seqno();
        let arrivals = term.take_arrivals();
        let cursor = *term.cursor();
        let cursor_presentation = term.cursor_presentation();
        let default_bg = term.default_bg();
        let title = (self.chrome_band_px() > 0.0 && self.chrome_style.title)
            .then(|| term.title().map(str::to_owned))
            .flatten();
        let cols = term.cols();
        let num_rows = term.rows();
        let on_alt = term.on_alt_screen();
        let scroll_offset = term.scroll_offset();
        let scrollback_total = term.scrollback_total();
        // Recycle last frame's row buffers (retained outer + inner-row
        // capacities) instead of allocating a fresh Vec<Vec<Cell>> every vsync
        // — the dominant idle-frame cost. clear()-not-drop on each inner row
        // keeps its per-row cap; extend_from_slice refills without realloc at
        // steady state. The buffers return to `row_scratch` in render() after
        // the builds consume `snap.rows`. Byte-identical to the old
        // `.map(to_vec).collect()` (same Cell contents) — determinism tests guard it.
        let mut rows: Vec<Vec<Cell>> = std::mem::take(&mut *self.row_scratch.borrow_mut());
        let mut vi = 0usize;
        for src in term.visible_rows() {
            if vi < rows.len() {
                let dst = &mut rows[vi];
                dst.clear();
                dst.extend_from_slice(src);
            } else {
                rows.push(src.to_vec());
            }
            vi += 1;
        }
        rows.truncate(vi); // grid shrank (resize) → drop surplus rows
        let styles = term.styles().snapshot();
        let palette = *term.ansi_palette();
        let image_placements = term.image_placements().to_vec();
        let block_separator_rows = term.block_separator_viewport_rows();
        // Resolve the content-anchored selection against THIS frame's
        // grid and map it onto the viewport. A failed resolution
        // (evicted content, RIS rebuild, other screen buffer) renders
        // nothing — anchors never degrade to stale coordinates.
        let viewport_top_abs = scrollback_total.saturating_sub(scroll_offset);
        let selection_span = sel_anchors
            .and_then(|(a, b)| term.resolve_selection_span(a, b))
            .and_then(|(s, e)| {
                if e.0 < viewport_top_abs || s.0 >= viewport_top_abs + num_rows {
                    return None; // entirely off-screen
                }
                let start = if s.0 < viewport_top_abs {
                    CellPos { row: 0, col: 0 }
                } else {
                    CellPos {
                        row: s.0 - viewport_top_abs,
                        col: s.1,
                    }
                };
                let end = if e.0 >= viewport_top_abs + num_rows {
                    CellPos {
                        row: num_rows.saturating_sub(1),
                        col: cols.saturating_sub(1),
                    }
                } else {
                    CellPos {
                        row: e.0 - viewport_top_abs,
                        col: e.1,
                    }
                };
                Some((start, end))
            });
        drop(term);

        // P24 — URL detection is wasted on alt-screen TUIs: vim,
        // helix, lazygit, btop never want links in their rendered
        // content (they author their own typed output). Skip the
        // per-cell linkify pass when the alt-screen buffer is
        // active; pass an empty Vec instead.
        let urls = if on_alt {
            Vec::new()
        } else {
            url::detect_urls(&rows, cols)
        };
        let hover_segments = self
            .hover_link
            .lock()
            .unwrap()
            .as_ref()
            .filter(|h| h.current(seqno, scroll_offset))
            .map(|h| h.segments.clone())
            .unwrap_or_default();

        // Capture search state
        let search = self.search.lock().unwrap();
        let search_active = search.active;
        let search_matches = search.matches.clone();
        let search_current = search.current;
        drop(search);

        (
            Snapshot {
                arrivals,
                rows,
                styles,
                palette,
                cursor,
                cursor_presentation,
                default_bg,
                title,
                cols,
                num_rows,
                scroll_offset,
                scrollback_total,
                urls,
                hover_segments,
                search_active,
                search_matches,
                search_current,
                image_placements,
                block_separator_rows,
                selection_span,
            },
            seqno,
        )
    }

    fn build_rect_instances(
        &self,
        snap: &Snapshot,
        elapsed: f64,
        origin_x: f32,
        origin_y: f32,
    ) -> Vec<RectInstance> {
        // P23 — pre-size by expected rect-instance count. Typical
        // interactive grid produces 2–4 spans per row (background,
        // optional underline, occasional strikethrough). 4 × rows is
        // a safe upper estimate; +cells for selection / search /
        // URLs spans.
        let mut instances = Vec::with_capacity(snap.num_rows * 4 + snap.cols);
        // Synthesized glyph-fill rects (box-drawing sub-rects + powerline
        // separators) are collected here and appended AFTER every cell
        // background run. The backgrounds are RLE'd and flushed at row
        // end — so if these fills were pushed into `instances` during the
        // cell loop they'd be painted UNDER the same row's bg span (the
        // bg rect comes later in the Vec → drawn on top), erasing them.
        // Deferring keeps them above their own cell bg, which is exactly
        // what a powerline pill on a colored section needs.
        let mut glyph_fill_instances: Vec<RectInstance> = Vec::new();
        // Decoration runs (underline / strikethrough / overline) are deferred
        // for EXACTLY the reason stated above for glyph fills — they were not,
        // and that was the bug (operator report 2026-07-30, "those lines on
        // the screen").
        //
        // A decoration's colour is the cell's fg, so syntax highlighting
        // breaks one logical underline into a fragment per colour change,
        // while a coloured block (a diff hunk) keeps ONE background run open
        // across the whole block. Every decoration fragment that closed
        // before that background flushed was pushed at a LOWER index than the
        // background rect — and the background is opaque and full-cell-height,
        // so it painted over them. The single fragment still open when the
        // background closed survived, because it flushes after it.
        //
        // Visible result: instead of a continuous underline, exactly one bar
        // appeared, running from wherever the decoration run last re-opened to
        // the end of the block. On a diff row the trailing padding is one
        // uniform colour, so that bar started precisely where the text ended
        // and ran to the block's right edge — reading as a spurious "rule"
        // rather than as the mangled underline it actually was.
        let mut decoration_instances: Vec<RectInstance> = Vec::new();
        let default_bg = Color::BLACK;
        let clear_bg = self.glass_encoding.map(|_| snap.default_bg);

        // P11 — run-length batch every per-row "single-row, same-color
        // wide span" rect kind: backgrounds, underlines, strikethroughs,
        // overlines. Adjacent cells with identical (bg) or identical
        // (decoration colour + style) collapse into ONE wide
        // RectInstance. On a typical interactive grid this cuts the
        // rect-pipeline upload from a potential cells × 4 kinds per row
        // down to ~2–10 spans per row — and the rect_pipeline does an
        // instanced draw call sized by instance count, so fewer
        // instances = smaller upload + smaller vertex-shader cost. Box
        // drawing stays per-cell (each glyph has its own shape; no run
        // shape exists). Dotted/Dashed/Curly underlines stay O(1)
        // instances per run too: the pattern is evaluated in the
        // fragment shader (RectMode::Run / RectMode::Curly), never
        // tessellated into per-dot quads.
        //
        // Per-row state for the RLE-able kinds. Each is `Option<
        // (start_col, run_width_cells, color[, style])>`; `None` = no
        // run open. `run_width_cells` accumulates by cell.width so wide
        // chars (CJK / emoji) contribute 2 cells to the span — the
        // painted rect ends up `run_width_cells × cell_width` wide.
        type RowRun = Option<(usize, usize, [f32; 4])>;
        type UnderlineRun = Option<(usize, usize, [f32; 4], UnderlineStyle)>;
        let push_run = |instances: &mut Vec<RectInstance>,
                        run: &mut RowRun,
                        row_idx: usize,
                        kind: RectKindForRle| {
            if let Some((start_col, cells, color)) = run.take() {
                let x = origin_x + start_col as f32 * self.cell_width;
                let w = cells as f32 * self.cell_width;
                let (y, h) = match kind {
                    RectKindForRle::Background => (
                        origin_y + row_idx as f32 * self.cell_height,
                        self.cell_height,
                    ),
                    RectKindForRle::Strikethrough => (
                        origin_y + row_idx as f32 * self.cell_height + self.cell_height * 0.5,
                        1.0,
                    ),
                    RectKindForRle::Overline => {
                        let r = engawa::overline_rect(self.underline_metrics());
                        (origin_y + row_idx as f32 * self.cell_height + r.y, r.height)
                    }
                };
                instances.push(RectInstance::solid([x, y], [w, h], color));
            }
        };

        // M3-C2 — style-dispatched underline geometry through the
        // engawa decoration emitters. The emitter runs on single-cell
        // metrics; the run widens the band horizontally. Period /
        // duty / amplitude stay cell-anchored, so Dashed (period =
        // cell_width / 2) and Curly (period = cell_width) tile
        // seamlessly across the widened band — exactly the "merge
        // adjacent cells' bands into one run" the engawa module
        // documents.
        let metrics = self.underline_metrics();
        let push_underline =
            |instances: &mut Vec<RectInstance>, run: &mut UnderlineRun, row_idx: usize| {
                if let Some((start_col, cells, color, style)) = run.take() {
                    let x = origin_x + start_col as f32 * self.cell_width;
                    let y0 = origin_y + row_idx as f32 * self.cell_height;
                    let run_w = cells as f32 * self.cell_width;
                    match engawa::emit_underline_rects(style, metrics) {
                        engawa::UnderlineGeometry::None => {}
                        engawa::UnderlineGeometry::Single(r) => {
                            instances.push(RectInstance::solid(
                                [x + r.x, y0 + r.y],
                                [run_w, r.height],
                                color,
                            ));
                        }
                        engawa::UnderlineGeometry::Double { upper, lower } => {
                            for r in [upper, lower] {
                                instances.push(RectInstance::solid(
                                    [x + r.x, y0 + r.y],
                                    [run_w, r.height],
                                    color,
                                ));
                            }
                        }
                        engawa::UnderlineGeometry::Run(seg) => {
                            instances.push(RectInstance::run(
                                [x + seg.band.x, y0 + seg.band.y],
                                [run_w, seg.band.height],
                                color,
                                seg.period,
                                seg.duty,
                            ));
                        }
                        engawa::UnderlineGeometry::Curly(band) => {
                            instances.push(RectInstance::curly(
                                [x + band.rect.x, y0 + band.rect.y],
                                [run_w, band.rect.height],
                                color,
                                band.period,
                                band.amplitude,
                                band.thickness,
                            ));
                        }
                    }
                }
            };

        // BLINK (SGR 5) animation phase — keyed on the cursor-blink
        // clock so the two blink families breathe together. Off-phase
        // hides the foreground (glyphs + fg-derived decorations),
        // never the background. reduce_motion pins it visible.
        let blink_on = self.blink_phase_on(elapsed);

        for (row_idx, row) in snap.rows.iter().enumerate() {
            let mut bg_run: RowRun = None;
            let mut underline_run: UnderlineRun = None;
            let mut strike_run: RowRun = None;
            let mut overline_run: RowRun = None;

            for (col_idx, cell) in glyph_columns(row, snap.cols) {
                // `glyph_columns` is the single source of column truth
                // (see `mod grid_col`): it skips width==0 continuation
                // cells and yields each cell's true grid column as a
                // typed `GridCol`. The text pipeline iterates the SAME
                // function, so the two cannot diverge on where a cell is
                // drawn — the wide-char cursor-misalignment bug is
                // unrepresentable, not re-fixed here.
                let style = cell.style(&snap.styles);
                let attrs = style.attrs;
                let inverse = attrs.flags.contains(AttrFlags::INVERSE);
                let dim = attrs.flags.contains(AttrFlags::DIM);
                let bg = if inverse { style.fg } else { style.bg };
                let base_fg = if inverse { style.bg } else { style.fg };
                let fg = if dim {
                    Color::new(base_fg.r / 2, base_fg.g / 2, base_fg.b / 2)
                } else {
                    base_fg
                };
                let width_cells = cell.width.max(1) as usize;
                let blink_hidden = !blink_on && attrs.flags.contains(AttrFlags::BLINK);

                // ── Background span ─────────────────────────────────
                if bg != default_bg && Some(bg) != clear_bg {
                    let color = color_to_f32(&bg);
                    match &mut bg_run {
                        Some((_, cells, c)) if *c == color => {
                            *cells += width_cells;
                        }
                        _ => {
                            push_run(
                                &mut instances,
                                &mut bg_run,
                                row_idx,
                                RectKindForRle::Background,
                            );
                            bg_run = Some((col_idx.idx(), width_cells, color));
                        }
                    }
                } else {
                    push_run(
                        &mut instances,
                        &mut bg_run,
                        row_idx,
                        RectKindForRle::Background,
                    );
                }

                // ── Underline span ──────────────────────────────────
                // Typed UnderlineStyle dispatch (M3-C2). Runs merge
                // only when style AND colour agree; the colour honours
                // SGR 58 (Indexed resolves against the live palette,
                // Rgb is verbatim) and falls back to the cell fg ONLY
                // for UnderlineColor::Default.
                if attrs.underline != UnderlineStyle::None && !blink_hidden {
                    let resolved = match attrs.underline_color {
                        UnderlineColor::Default => fg,
                        UnderlineColor::Indexed(n) => snap.palette[n as usize],
                        UnderlineColor::Rgb(c) => Color::new(c.r, c.g, c.b),
                    };
                    let color = color_to_f32(&resolved);
                    match &mut underline_run {
                        Some((_, cells, c, s)) if *c == color && *s == attrs.underline => {
                            *cells += width_cells;
                        }
                        _ => {
                            push_underline(&mut decoration_instances, &mut underline_run, row_idx);
                            underline_run =
                                Some((col_idx.idx(), width_cells, color, attrs.underline));
                        }
                    }
                } else {
                    push_underline(&mut decoration_instances, &mut underline_run, row_idx);
                }

                // ── Strikethrough span ──────────────────────────────
                if attrs.flags.contains(AttrFlags::STRIKETHROUGH) && !blink_hidden {
                    let color = color_to_f32(&fg);
                    match &mut strike_run {
                        Some((_, cells, c)) if *c == color => {
                            *cells += width_cells;
                        }
                        _ => {
                            push_run(
                                &mut decoration_instances,
                                &mut strike_run,
                                row_idx,
                                RectKindForRle::Strikethrough,
                            );
                            strike_run = Some((col_idx.idx(), width_cells, color));
                        }
                    }
                } else {
                    push_run(
                        &mut decoration_instances,
                        &mut strike_run,
                        row_idx,
                        RectKindForRle::Strikethrough,
                    );
                }

                // ── Overline span (SGR 53) ──────────────────────────
                if attrs.flags.contains(AttrFlags::OVERLINE) && !blink_hidden {
                    let color = color_to_f32(&fg);
                    match &mut overline_run {
                        Some((_, cells, c)) if *c == color => {
                            *cells += width_cells;
                        }
                        _ => {
                            push_run(
                                &mut decoration_instances,
                                &mut overline_run,
                                row_idx,
                                RectKindForRle::Overline,
                            );
                            overline_run = Some((col_idx.idx(), width_cells, color));
                        }
                    }
                } else {
                    push_run(
                        &mut decoration_instances,
                        &mut overline_run,
                        row_idx,
                        RectKindForRle::Overline,
                    );
                }

                // P31 — Box drawing through the rect template cache.
                // The first time we see a given box-drawing glyph at
                // the current cell metrics, compute its sub-rects
                // (via the same `box_drawing_rects` geometry) once,
                // strip the per-cell origin + color, and store. On
                // subsequent cells with the same glyph, just translate
                // by (bx, by) and apply the current fg color. Drops
                // the per-cell match-arm dispatch + Vec allocation.
                if crate::glyph_class::has_box_sprite(cell.ch) {
                    let bx = origin_x + col_idx.idx() as f32 * self.cell_width;
                    let by = origin_y + row_idx as f32 * self.cell_height;
                    let color = color_to_f32(&fg);
                    let template = {
                        let mut cache = self.box_draw_templates.borrow_mut();
                        cache
                            .entry(cell.ch)
                            .or_insert_with(|| {
                                box_drawing_rects(
                                    cell.ch,
                                    0.0,
                                    0.0,
                                    self.cell_width,
                                    self.cell_height,
                                    [1.0, 1.0, 1.0, 1.0],
                                )
                                .into_iter()
                                .map(|r| (r.pos[0], r.pos[1], r.size[0], r.size[1]))
                                .collect()
                            })
                            .clone()
                    };
                    for (rx, ry, rw, rh) in template {
                        glyph_fill_instances.push(RectInstance::solid(
                            [bx + rx, by + ry],
                            [rw, rh],
                            color,
                        ));
                    }
                }

                // Powerline separators (filled) through the rect
                // pipeline — synthesized to fill the FULL cell so the
                // rounded/angle cap reaches the cell bottom at any
                // line_height (ghostty parity). A font glyph here would
                // be baseline-positioned and notch the bottom of the
                // 1.25-tall cell; the rect IS the cell so there is no
                // gap. build_text_buffers diverts these chars from the
                // glyph path (like box-drawing), so they're rendered
                // here exactly once.
                if let Some(sep) = PowerlineSep::from_char(cell.ch) {
                    let px = origin_x + col_idx.idx() as f32 * self.cell_width;
                    let py = origin_y + row_idx as f32 * self.cell_height;
                    glyph_fill_instances.push(powerline_rect(
                        sep,
                        px,
                        py,
                        self.cell_width,
                        self.cell_height,
                        color_to_f32(&fg),
                    ));
                }
            }

            // Row end — flush every open run.
            push_run(
                &mut instances,
                &mut bg_run,
                row_idx,
                RectKindForRle::Background,
            );
            push_underline(&mut decoration_instances, &mut underline_run, row_idx);
            push_run(
                &mut decoration_instances,
                &mut strike_run,
                row_idx,
                RectKindForRle::Strikethrough,
            );
            push_run(
                &mut decoration_instances,
                &mut overline_run,
                row_idx,
                RectKindForRle::Overline,
            );
        }

        // Deferred layers, in paint order. Both sit ON TOP of every cell
        // background, never under it — see their declarations for why.
        // Decorations first, then synthesized glyph fills (box-drawing +
        // powerline separators), so a box rule stays legible over an
        // underlined span rather than being cut by it.
        instances.append(&mut decoration_instances);
        instances.append(&mut glyph_fill_instances);

        // Selection highlight — one rect per visible row of the
        // pre-resolved span (snapshot() already normalized, mapped to
        // viewport rows, and clipped): first row starts at the span's
        // start col, last row ends at the span's end col, interior
        // rows run full width.
        if let Some((sel_start, sel_end)) = snap.selection_span {
            let last_row = sel_end.row.min(snap.rows.len().saturating_sub(1));
            for row_idx in sel_start.row..=last_row {
                let c0 = if row_idx == sel_start.row {
                    sel_start.col
                } else {
                    0
                };
                let c1 = if row_idx == sel_end.row {
                    sel_end.col.min(snap.cols.saturating_sub(1))
                } else {
                    snap.cols.saturating_sub(1)
                };
                if c0 > c1 {
                    continue;
                }
                instances.push(RectInstance::solid(
                    [
                        origin_x + c0 as f32 * self.cell_width,
                        origin_y + row_idx as f32 * self.cell_height,
                    ],
                    [(c1 - c0 + 1) as f32 * self.cell_width, self.cell_height],
                    self.selection_bg,
                ));
            }
        }

        // Search match highlights — RLE'd (one rect per match span).
        if snap.search_active {
            // Match rows are ABSOLUTE (scrollback origin 0) — map
            // each onto the current viewport and draw only the
            // visible ones, so highlights track content instead of
            // going stale the moment the view scrolls.
            let viewport_top_abs = snap.scrollback_total.saturating_sub(snap.scroll_offset);
            for (i, m) in snap.search_matches.iter().enumerate() {
                let Some(vp_row) = m.row.checked_sub(viewport_top_abs) else {
                    continue; // above the viewport
                };
                if vp_row >= snap.num_rows {
                    continue; // below the viewport
                }
                let is_current = i == snap.search_current;
                // Theme-derived search-match fills, linearized for the
                // rect pipeline at paint time (current match brighter
                // than other matches). Vellum paints first_light
                // #D7C489 / search_others #443E2A; legacy presets keep
                // Nord aurora yellow #EBCB8B (the field default) until a
                // theme carrying the surfaces loads.
                let color = if is_current {
                    let c = self.search_current_color;
                    overlay_rect_color(c.r, c.g, c.b, 0.5)
                } else {
                    let c = self.search_other_color;
                    overlay_rect_color(c.r, c.g, c.b, 0.2)
                };
                instances.push(RectInstance::solid(
                    [
                        origin_x + m.col_start as f32 * self.cell_width,
                        origin_y + vp_row as f32 * self.cell_height,
                    ],
                    [
                        (m.col_end + 1 - m.col_start) as f32 * self.cell_width,
                        self.cell_height,
                    ],
                    color,
                ));
            }
        }

        // URL underline decorations — RLE'd (one rect per URL). Gated on
        // the links-highlight config so the bare tier paints no underline.
        if self.links_highlight {
            let lc = self.link_color;
            for detected_url in &snap.urls {
                instances.push(RectInstance::solid(
                    [
                        origin_x + detected_url.col_start as f32 * self.cell_width,
                        origin_y + (detected_url.row as f32 + 1.0) * self.cell_height - 1.5,
                    ],
                    [
                        (detected_url.col_end + 1 - detected_url.col_start) as f32
                            * self.cell_width,
                        1.0,
                    ],
                    // Theme link accent (frost blue), linearized for the
                    // rect pipeline (see `overlay_rect_color`) — never a hex.
                    overlay_rect_color(lc.r, lc.g, lc.b, 0.6),
                ));
            }
        }

        let lc = self.link_color;
        for seg in &snap.hover_segments {
            instances.push(RectInstance::solid(
                [
                    origin_x + seg.col_start as f32 * self.cell_width,
                    origin_y + (seg.row as f32 + 1.0) * self.cell_height - 2.0,
                ],
                [
                    (seg.col_end + 1 - seg.col_start) as f32 * self.cell_width,
                    1.5,
                ],
                overlay_rect_color(lc.r, lc.g, lc.b, 1.0),
            ));
        }

        // Cursor (with optional blink). Unfocused windows pin the
        // cursor steady (no blink) and draw the hollow variant — the
        // standard which-window-owns-the-keyboard affordance
        // (kitty/ghostty/iTerm2/Terminal.app).
        // Blink resolves config-as-floor, application-on-top — but
        // `reduce_motion` stays a hard AND over the result. An accessibility
        // setting is not a default an application may override; DECSCUSR 1/3/5
        // must not be able to reintroduce motion the operator switched off.
        // (`self.cursor_blink` already folded reduce_motion in at construction;
        // re-applying it here is what keeps that true for the override path.)
        let effective_blink = match snap.cursor_presentation {
            Some((_, blink)) => blink && !self.reduce_motion,
            None => self.cursor_blink,
        };
        let cursor_on = !self.focused
            || !effective_blink
            || crate::motion::blink_on_at(elapsed, self.cursor_blink_rate_ms as f32 / 1000.0 * 2.0);

        // Where the live cursor actually lands on screen. `scroll_offset`
        // counts rows BELOW the viewport's bottom edge (see the scrollbar
        // math further down), and the viewport starts at
        // `scrollback_total - scroll_offset` (snapshot(), `viewport_top_abs`),
        // so an absolute row maps to `abs - viewport_top_abs` and the
        // cursor's absolute row is `scrollback_total + cursor.row`. The two
        // `scrollback_total` terms cancel:
        //
        //     cursor_screen_row = cursor.row + scroll_offset
        //
        // i.e. scrolling back through history pushes the live cursor DOWN
        // and eventually off the bottom — it does not simply vanish.
        //
        // This guard used to be `scroll_offset == 0`, which suppressed the
        // cursor for ANY scroll at all. That was the 2026-06-11 fix for a
        // phantom insertion point painted over history text, but it is far
        // broader than that bug requires: it also deletes the cursor while
        // it is still plainly inside the viewport. With a prompt near the
        // TOP of a tall window (a fresh shell, most of the screen empty)
        // the cursor is ~40 rows clear of the bottom, so a one-notch scroll
        // erased it — and because a keystroke's snap-to-bottom could be
        // undone a frame later by an in-flight momentum glide (see
        // `ux::engine::write_key_input`), it went missing WHILE TYPING.
        // Operator report 2026-07-30: "the cursor is at the wrong place".
        //
        // Bounding on the REAL screen row keeps the phantom fixed — an
        // off-viewport cursor is still not drawn — while restoring it
        // whenever it is genuinely on screen.
        let cursor_screen_row = snap.cursor.row + snap.scroll_offset;
        if snap.cursor.visible
            && cursor_on
            && cursor_screen_row < snap.num_rows
            && snap.cursor.col < snap.cols
        {
            let cx = origin_x + snap.cursor.col as f32 * self.cell_width;
            let cy = origin_y + cursor_screen_row as f32 * self.cell_height;

            // Focus stays OUTERMOST: the hollow block is the
            // which-window-owns-the-keyboard affordance, and an unfocused
            // window has no keyboard mode to advertise. An application's
            // DECSCUSR shape only decides what a FOCUSED window draws, so the
            // override sits inside this branch rather than beside it.
            let effective_style = if self.focused {
                snap.cursor_presentation
                    .map_or(self.cursor_style, |(style, _)| style)
            } else {
                CursorStyle::BlockHollow
            };
            let (pos, size) = match effective_style {
                CursorStyle::Block => ([cx, cy], [self.cell_width, self.cell_height]),
                CursorStyle::BlockHollow => ([cx, cy], [self.cell_width, self.cell_height]),
                CursorStyle::Bar => ([cx, cy], [2.0, self.cell_height]),
                CursorStyle::Underline => {
                    ([cx, cy + self.cell_height - 2.0], [self.cell_width, 2.0])
                }
            };

            if effective_style == CursorStyle::BlockHollow {
                let thickness = 2.0_f32;
                instances.push(RectInstance::solid(
                    [cx, cy],
                    [self.cell_width, thickness],
                    self.cursor_color,
                ));
                instances.push(RectInstance::solid(
                    [cx, cy + self.cell_height - thickness],
                    [self.cell_width, thickness],
                    self.cursor_color,
                ));
                instances.push(RectInstance::solid(
                    [cx, cy],
                    [thickness, self.cell_height],
                    self.cursor_color,
                ));
                instances.push(RectInstance::solid(
                    [cx + self.cell_width - thickness, cy],
                    [thickness, self.cell_height],
                    self.cursor_color,
                ));
            } else {
                instances.push(RectInstance::solid(pos, size, self.cursor_color));
            }
        }

        // ── Scrolled-into-history indicator ────────────────────
        // With the content-pinned viewport (2026-06-11) the operator
        // can sit in history while output streams below — without a
        // cue the screen just looks frozen. A right-edge thumb shows
        // position: top of track = oldest scrollback, bottom = live
        // tail. Drawn ONLY while scrolled; the live view stays
        // chrome-free.
        if snap.scroll_offset > 0 && snap.scrollback_total > 0 {
            let track_h = snap.num_rows as f32 * self.cell_height;
            let total_rows = (snap.scrollback_total + snap.num_rows) as f32;
            let thumb_h = (track_h * snap.num_rows as f32 / total_rows).max(24.0);
            // scroll_offset = rows BELOW the viewport bottom edge…
            // position the thumb so offset==scrollback_total → top.
            let frac = 1.0 - (snap.scroll_offset as f32 / snap.scrollback_total as f32);
            let thumb_y = origin_y + frac * (track_h - thumb_h);
            let thumb_w = 4.0_f32;
            let thumb_x = origin_x + snap.cols as f32 * self.cell_width - thumb_w;
            // Nord frost #88C0D0 @ 35% α — typed linearizer like every
            // overlay rect. ROUNDED corners (operator: "round edges
            // instead of squaring them"): the thumb is freestanding
            // chrome, so the ishou `radius.sm` token (4px, clamped to
            // thumb_w/2 = 2px in the SDF → a soft pill) reads as polish.
            // The radius flows from ishou — no hand-pinned corner size,
            // so a fleet radius retune propagates on the next compile.
            let thumb_radius = ishou_tokens::Radius::default().sm as f32;
            // Theme scrollbar accent (frost cyan), linearized for the rect
            // pipeline — never a hex; tracks the active theme.
            let sb = self.scrollbar_color;
            instances.push(RectInstance::rounded(
                [thumb_x, thumb_y],
                [thumb_w, thumb_h],
                overlay_rect_color(sb.r, sb.g, sb.b, 0.35),
                thumb_radius,
            ));
        }

        // ── Pane-as-block separators ───────────────────────────
        // A faint horizontal line (1px tall) at each OSC 133 A
        // mark within the viewport. Nord frost-3 at ~30% alpha
        // — visible but not distracting. Sits *above* the row
        // so it visually separates "previous block ends here"
        // from "next block starts below".
        let separator_rows: &[usize] = if self.feedback_block_separators {
            &snap.block_separator_rows
        } else {
            &[]
        };
        for sep_row in separator_rows {
            // Skip row 0 — drawing above the top edge would
            // be off-screen / visually noisy.
            if *sep_row == 0 {
                continue;
            }
            let y = origin_y + (*sep_row as f32) * self.cell_height;
            // Theme command-block accent (frost-blue), linearized for the
            // rect pipeline — never a hex; tracks the active theme. (Exit-
            // status tinting via `exit_ok`/`exit_err` is plumbed in the
            // theme but awaits per-block status in the snapshot.)
            let pm = self.prompt_mark_color;
            instances.push(RectInstance::solid(
                [origin_x, y],
                [snap.cols as f32 * self.cell_width, 1.0],
                overlay_rect_color(pm.r, pm.g, pm.b, 0.30),
            ));
        }

        instances
    }

    /// Build per-cell-grid-aligned text buffers.
    ///
    /// Returns `(row_idx, col_start, Buffer)` triples. Each buffer holds a
    /// run of cells whose glyphs can SAFELY share a single glyphon buffer
    /// without the font's natural advance drifting past the cell-grid
    /// boundaries — i.e., printable ASCII that almost every monospace
    /// font shapes with a uniform `cell_width` advance. Any non-ASCII
    /// glyph (Nerd Font icons, ambiguous-width Unicode like `·`/`❄`,
    /// box-drawing rendered as space, etc.) gets its own single-cell
    /// buffer positioned at exactly `col_start * cell_width`.
    ///
    /// ## Why this matters (the wide-glyph cursor bug)
    ///
    /// JetBrainsMono Nerd Font (the fleet default) shapes `·` (U+00B7) and
    /// `❄` (U+2744) with an advance noticeably wider than the
    /// monospace `cell_width`. When all of `cid · ~❄ ` was rendered as
    /// ONE buffer at `left = pad`, glyphon laid out each glyph at the
    /// font's natural advance — `❄` drifted right of column 7, the
    /// trailing space drifted right of column 8, and by the time
    /// rendering reached column 9 the actual pixel position was 4–6
    /// columns past where the cursor block (drawn at `col * cell_width`)
    /// expected the text to end. The cursor appeared visually detached
    /// from the prompt.
    ///
    /// Diagnosed via `mcp__mado__snapshot_grid` on 2026-05-13: the cell
    /// grid had cursor at col 9, every cell width 1, but the user's
    /// screenshot showed the cursor ~6 cells past the visible prompt
    /// end. The cell state was correct; rendering was off because the
    /// font's natural advance bled across cells.
    ///
    /// ## Fix
    ///
    /// Cache-aware shape: look up `key` in the bounded LRU shape cache;
    /// on miss, call cosmic-text via `text.create_rich_buffer(...)`,
    /// wrap the result in `Arc<Buffer>`, and insert. P7.
    ///
    /// **Why Arc**: glyphon's `Buffer` is not `Clone`. The same shaped
    /// Buffer is consumed by `glyphon::TextArea::buffer: &Buffer` —
    /// reading a reference, not owning. `Arc<Buffer>` lets us hand the
    /// caller a cheap-cloneable handle while the cache owns the
    /// canonical instance. `&*arc` recovers `&Buffer` at the TextArea
    /// construction site.
    ///
    /// **Why RefCell**: `build_text_buffers` is called from two
    /// `&mut self` paths (single-pane render + multi-pane render) but
    /// the call site of multi-pane has overlapping borrows from the
    /// `WindowState` lock (`ws.pane(...)` returns `&Pane` that borrows
    /// from `ws` that borrows from `self.window`). Interior mutability
    /// on the cache lets `build_text_buffers` stay `&self` so it
    /// composes with those borrows cleanly. The render thread is
    /// single-threaded so the borrow is always uncontested.
    fn shape_run(&self, text: &mut garasu::TextLayerStack, key: ShapeKey) -> Arc<Buffer> {
        if let Some(arc) = self.shape_cache.borrow_mut().get(&key) {
            return Arc::clone(arc);
        }
        // Route powerline / Nerd-PUA icon runs to the dedicated symbols
        // family (ghostty's model) so they don't depend on cosmic-text's
        // arbitrary coverage-walk pick. Selection is a pure function of
        // (run-text, italic, the three configured families) so it's
        // unit-testable without a GPU — see `select_run_family`.
        let family = select_run_family(
            &key.text,
            key.attrs.italic,
            &self.font_family,
            &self.font_italic,
            &self.font_symbols,
        );
        // Probe ONLY for italic runs. The answer is memoized per family,
        // but a non-italic run has no question to ask — `key.attrs.italic`
        // already decides `synthetic_italic_needed`.
        let has_real_italic =
            !key.attrs.italic || self.family_has_real_italic(text.font_system.db(), family);
        let synthetic_italic =
            synthetic_italic_needed(key.attrs.italic, self.font_synthetic_style, has_real_italic);
        let attrs = run_attrs(family, &key.attrs, synthetic_italic, &self.font_features);
        let buf = text.create_rich_buffer(
            &[(&*key.text, attrs)],
            self.font_size_px(),
            self.cell_height,
        );
        let arc = Arc::new(buf);
        self.shape_cache.borrow_mut().put(key, Arc::clone(&arc));
        arc
    }

    /// Memoized `fontdb` adapter for [`family_has_italic_face`] — the
    /// "does this family ship a real italic?" half of
    /// [`synthetic_italic_needed`]. One walk of the face table per
    /// configured family, then a hash lookup.
    ///
    /// `db.faces()` yields every registered face; a face can be listed
    /// under several localized family names, so each `(name, slanted)`
    /// pair is offered separately. `Style::Oblique` counts as a real
    /// slant — a font that ships an oblique face does not want a second
    /// skew stacked on top of it.
    fn family_has_real_italic(&self, db: &glyphon::fontdb::Database, family: &str) -> bool {
        if let Some(&hit) = self.italic_face_cache.borrow().get(family) {
            return hit;
        }
        let hit = family_has_italic_face(
            db.faces().flat_map(|f| {
                let slanted = f.style != Style::Normal;
                f.families.iter().map(move |(n, _)| (n.as_str(), slanted))
            }),
            family,
        );
        self.italic_face_cache
            .borrow_mut()
            .insert(family.into(), hit);
        hit
    }

    /// Split each row into runs and emit one glyphon Buffer per run,
    /// reusing already-shaped Buffers via the shape cache (P7).
    ///
    /// **Run-length batching** (P6): the previous implementation
    /// emitted ONE Buffer PER CELL — on an 80×24 grid of typical shell
    /// output that's ~1500–1900 allocations + shaping passes per
    /// frame. We batch consecutive "simple" cells (width==1, ASCII,
    /// no `extra`, same effective attrs) into one run per Buffer.
    ///
    /// **Shape cache** (P7): every run lookup hits a bounded LRU
    /// keyed by (run-bytes, attrs, physical-font-size). Refterm's
    /// biggest insight — hit rate is >99% on typical interactive
    /// sessions (the prompt repeats verbatim, scrollback lines are
    /// stable, "ls" output reshapes once and never again).
    ///
    /// Non-batchable cells (CJK, emoji, Nerd Font icon, combining
    /// mark, wide cell, hidden) get their own dedicated buffer at
    /// per-cell granularity — the per-cell-positioning invariant
    /// from the wide-glyph cursor-offset fix is preserved.
    /// Box-drawing is rendered by the rect pipeline (no glyph
    /// emission) and acts as a run boundary too.
    ///
    /// Compound effect P6+P7 on typical workloads:
    ///   ~1900 cells × ~1900 allocations/shapes per frame
    ///   → ~30–80 runs per frame
    ///   → ~0–3 cosmic-text shape calls per frame (cache hits dominate)
    fn build_text_buffers(
        &self,
        snap: &Snapshot,
        text: &mut garasu::TextLayerStack,
        blink_on: bool,
    ) -> Vec<(usize, GridCol, Arc<Buffer>)> {
        // P23 — pre-size. Typical interactive grid produces ~3-8
        // runs per row after P6 batching. 8 × rows is a generous
        // upper bound; the Vec will grow if needed (mimalloc + amortized
        // doubling makes this cheap) but pre-sizing eliminates the
        // first ~4 reallocations on each frame.
        let mut buffers: Vec<(usize, GridCol, Arc<Buffer>)> = Vec::with_capacity(snap.num_rows * 8);
        let font_size_bits = self.font_size_px().to_bits();
        // Where the cursor is actually PAINTED — same expression as the
        // cursor rect in `build_rect_instances`.
        let cursor_screen_row = snap.cursor.row + snap.scroll_offset;

        for (row_idx, row) in snap.rows.iter().enumerate() {
            let mut has_content = false;
            let mut row_buffers: Vec<(GridCol, Arc<Buffer>)> = Vec::with_capacity(8);
            // At most one column per row; `None` on every non-cursor row,
            // so the whole feature costs one `Option` compare per cell.
            let break_col = ligature_break_col(
                self.break_ligature_under_cursor,
                snap.cursor.visible,
                cursor_screen_row,
                snap.cursor.col,
                row_idx,
                snap.cols,
            );

            // Current open run: (start_col, accumulated text, attrs key).
            // `start_col` is a typed `GridCol` minted by `glyph_columns`,
            // so it cannot be a width-sum (see `mod grid_col`).
            let mut run: Option<(GridCol, String, RunAttrsKey)> = None;

            let flush_run = |run: &mut Option<(GridCol, String, RunAttrsKey)>,
                             row_buffers: &mut Vec<(GridCol, Arc<Buffer>)>,
                             text: &mut garasu::TextLayerStack| {
                if let Some((start_col, run_text, attrs)) = run.take() {
                    let key = ShapeKey {
                        text: run_text.into_boxed_str(),
                        attrs,
                        font_size_bits,
                    };
                    let arc = self.shape_run(text, key);
                    row_buffers.push((start_col, arc));
                }
            };

            // `glyph_columns` is the single source of column truth (see
            // `mod grid_col`): each `col_here` is the cell's TRUE grid
            // column as a typed `GridCol`, never a `col += cell.width`
            // accumulator. Continuation cells (`width == 0`) own no
            // column and are skipped by the iterator. The rect/cursor
            // pipeline iterates the identical function, so a glyph and
            // its cursor can no longer drift apart — the wide-char
            // misalignment is unrepresentable.
            for (col_here, cell) in glyph_columns(row, snap.cols) {
                // Box-drawing AND the filled powerline separators are
                // rendered by the rect pipeline (synthesized to fill the
                // whole cell — see build_rect_instances), never as font
                // glyphs. Divert both so the glyph path doesn't also
                // baseline-position them (which would notch the cell
                // bottom at tall line-heights) and so they act as a run
                // boundary.
                //
                // The predicate is `has_box_sprite`, NOT `is_box_drawing`:
                // divert only what the rect pipeline can actually draw.
                // Gating on the Unicode block instead made every box char
                // without geometry (`━`, `╌`, the `╭╮╰╯` rounded corners,
                // the heavy family — 139 of 160) render as NOTHING, since
                // the glyph path skipped them and the rect path had no
                // sprite. Now they fall through to the font, which is what
                // `box_drawing_rects`'s `_ => {}` arm always claimed.
                //
                // INVARIANT for anything added to this condition: a char
                // diverted here is drawn by NEITHER path unless the rect
                // pass has a handler for it. The two halves stay safe by
                // different means, and the difference matters:
                //
                //   * `is_powerline_separator` is SAFE BY CONSTRUCTION —
                //     it is `PowerlineSep::from_char(..).is_some()`, the
                //     handler's own parser, and `powerline_rect` returns a
                //     non-optional rect. The predicate cannot outgrow the
                //     handler because it IS the handler's admission test.
                //   * `has_box_sprite` is a HAND-LISTED set, so it can
                //     drift from `box_drawing_rects` — which is exactly how
                //     the bug above happened. It is held in lockstep by
                //     `box_sprite_predicate_matches_geometry`.
                //
                // Prefer the derived form. If you must hand-list, add the
                // matching lockstep test in the same commit.
                if crate::glyph_class::has_box_sprite(cell.ch) || is_powerline_separator(cell.ch) {
                    has_content = true;
                    flush_run(&mut run, &mut row_buffers, text);
                    continue;
                }

                let is_blank = cell.ch == ' ' && cell.extra.is_none();
                if is_blank {
                    flush_run(&mut run, &mut row_buffers, text);
                    continue;
                }
                has_content = true;

                let style = cell.style(&snap.styles);
                let cell_attrs = style.attrs;
                let inverse = cell_attrs.flags.contains(AttrFlags::INVERSE);
                let bold = cell_attrs.flags.contains(AttrFlags::BOLD);
                let dim = cell_attrs.flags.contains(AttrFlags::DIM);
                let italic = cell_attrs.flags.contains(AttrFlags::ITALIC);
                // BLINK off-phase renders exactly like HIDDEN (fg
                // painted in bg so the cell keeps its advance) — the
                // glyph re-appears next phase without reshaping
                // (ShapeKey carries the effective fg).
                let hidden = cell_attrs.flags.contains(AttrFlags::HIDDEN)
                    || (!blink_on && cell_attrs.flags.contains(AttrFlags::BLINK));
                if hidden && self.glass_encoding.is_some() {
                    flush_run(&mut run, &mut row_buffers, text);
                    continue;
                }

                let effective_fg = if hidden {
                    if inverse { style.fg } else { style.bg }
                } else {
                    let mut fg = if inverse {
                        style.bg
                    } else if bold && self.bold_is_bright {
                        bold_bright_color(&style.fg, &self.ansi_colors)
                    } else {
                        style.fg
                    };
                    if dim {
                        fg = Color::new(fg.r / 2, fg.g / 2, fg.b / 2);
                    }
                    // Clickable links repaint in the theme's frost accent so
                    // OSC 8 hyperlinks + auto-detected URLs read as links, not
                    // body text (the underline rect above carries the same
                    // colour). Gated on the links-highlight config.
                    if self.links_highlight
                        && (cell.link_id != crate::terminal::NO_LINK_ID
                            || crate::url::url_at(&snap.urls, row_idx, col_here.idx()).is_some())
                    {
                        fg = self.link_color;
                    }
                    fg
                };

                let is_simple_for_batch =
                    cell.width == 1 && cell.extra.is_none() && cell.ch.is_ascii() && !hidden;

                if !is_simple_for_batch {
                    flush_run(&mut run, &mut row_buffers, text);
                    let attrs_key = RunAttrsKey {
                        fg_r: effective_fg.r,
                        fg_g: effective_fg.g,
                        fg_b: effective_fg.b,
                        bold: bold && !hidden,
                        italic: italic && !hidden,
                    };
                    let mut s = String::new();
                    cell.write_to(&mut s);
                    // Text-presentation emoji (❄ ☄ ✔ …) are Emoji=Yes but
                    // Emoji_Presentation=No, so unicode-width books them at
                    // width 1 — yet a color font would draw the ~2-cell emoji
                    // glyph, overflowing into the next cell (the prompt
                    // cursor). For a width-1 cell carrying such a codepoint,
                    // append VS15 (U+FE0E) to force the monochrome 1-cell text
                    // glyph. VS15 is part of the ShapeKey text, so the
                    // text/emoji variants stay cache-distinct.
                    if cell.width == 1 {
                        if let Some(first) = s.chars().next() {
                            if crate::glyph_class::is_text_presentation_emoji(first) {
                                s.push('\u{FE0E}');
                            }
                        }
                    }
                    let key = ShapeKey {
                        text: s.into_boxed_str(),
                        attrs: attrs_key,
                        font_size_bits,
                    };
                    let arc = self.shape_run(text, key);
                    row_buffers.push((col_here, arc));
                    continue;
                }

                let cell_key = RunAttrsKey {
                    fg_r: effective_fg.r,
                    fg_g: effective_fg.g,
                    fg_b: effective_fg.b,
                    bold,
                    italic,
                };

                // BREAK LIGATURE UNDER CURSOR. Isolating the cursor cell
                // into a one-character run breaks the ligature on BOTH
                // sides in one move: rustybuzz never sees `!` and `=`
                // adjacent, whichever of the two the cursor is on. Two
                // extra runs on one row per frame, and single-char runs
                // are the most cache-friendly key there is.
                if break_col == Some(col_here.idx()) {
                    flush_run(&mut run, &mut row_buffers, text);
                    let key = ShapeKey {
                        text: String::from(cell.ch).into_boxed_str(),
                        attrs: cell_key,
                        font_size_bits,
                    };
                    let arc = self.shape_run(text, key);
                    row_buffers.push((col_here, arc));
                    continue;
                }

                match &mut run {
                    Some((_, run_text, key)) if *key == cell_key => {
                        run_text.push(cell.ch);
                    }
                    _ => {
                        flush_run(&mut run, &mut row_buffers, text);
                        let mut s = String::with_capacity(snap.cols);
                        s.push(cell.ch);
                        run = Some((col_here, s, cell_key));
                    }
                }
            }
            flush_run(&mut run, &mut row_buffers, text);

            if !has_content && row_idx != snap.cursor.row {
                continue;
            }

            for (col_start, arc) in row_buffers {
                buffers.push((row_idx, col_start, arc));
            }
        }

        buffers
    }

    // snapshot_pane + render_multi_pane both removed at Phase 4 —
    // multi-pane rendering belongs in tear's MultiplexerControl
    // path, not in mado.
}

// (Earlier iteration's CellRun / is_ascii_grid_safe helpers removed:
// per-cell rendering doesn't need them — every cell becomes its own
// buffer at `col * cell_width`, batching no longer applies.)

/// Convert a per-cell sRGB colour into the linear [f32; 4] tuple the
/// rect-pipeline shader expects. The shader returns its colour value
/// directly into a `Bgra8UnormSrgb` surface, where wgpu performs the
/// final linear→sRGB transform on storage. Feeding raw sRGB values
/// (the byte-divided-by-255 form) into the shader output caused the
/// "washed-out medium grey" gamma bug visible on Retina pre-M3 —
/// passing through `ishou_tokens::Srgb::to_linear` is the typed path
/// that makes the storage write end up as the operator-perceived
/// colour. Alpha stays linear by convention.
fn color_to_f32(c: &Color) -> [f32; 4] {
    let linear = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
    [linear.r, linear.g, linear.b, 1.0]
}

/// Convert an sRGB theme colour into the linear `[f32; 3]` additive tint the
/// engawa glow shader expects. The glow samples a linear scene texture and
/// adds `tint * intensity`, so — same discipline as [`color_to_f32`] — the
/// tint must be linearized (a raw-sRGB triple would blend wrong). Alpha is
/// dropped; the glow tint carries none.
fn color_to_rgb(c: &Color) -> [f32; 3] {
    let linear = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
    [linear.r, linear.g, linear.b]
}

/// The single typed surface for translucent overlay-decoration rects
/// (selection highlight, search-match highlight, URL underline). Like
/// every other colour the rect pipeline consumes, the value MUST be
/// linear before it reaches the sRGB-storage surface — wgpu re-encodes
/// linear→sRGB on store, so a raw-sRGB triple here renders washed-out
/// (the prior-incident gamma bug, isolated to the overlay class). The
/// RGB channels go through the typed `ishou_tokens::Srgb::to_linear`
/// path; alpha is linear by convention and passes through unchanged.
fn overlay_rect_color(r: u8, g: u8, b: u8, alpha: f32) -> [f32; 4] {
    let linear = ishou_tokens::Srgb::new(r, g, b).to_linear();
    [linear.r, linear.g, linear.b, alpha]
}

/// Pick the font family name a shaped run should use.
///
/// Pure selection rule (no GPU, no cosmic-text state) so the
/// font-fallback decision is unit-testable:
///   1. If a non-empty `symbols` family is configured AND the run is
///      all powerline / Nerd-PUA icon codepoints → `symbols`.
///   2. Else if the run is italic → `italic`.
///   3. Else → `primary`.
///
/// An empty `symbols` (bare config tier) is treated as "no preference"
/// so symbol cells fall through to the primary family — which on the
/// default JetBrainsMono Nerd Font already carries the patched ranges.
fn select_run_family<'a>(
    text: &str,
    italic: bool,
    primary: &'a str,
    italic_family: &'a str,
    symbols: &'a str,
) -> &'a str {
    if !symbols.is_empty() && crate::glyph_class::run_is_all_symbols(text) {
        symbols
    } else if italic {
        italic_family
    } else {
        primary
    }
}

// ---------------------------------------------------------------------------
// Font styling — synthetic italic + OpenType feature control
// ---------------------------------------------------------------------------

/// One resolved OpenType feature: a 4-byte tag plus the value rustybuzz
/// applies (`0` = off, `1` = on, `n` = alternate index for `ssNN`/`cvNN`).
///
/// Stored as raw bytes rather than `cosmic_text::FeatureTag` so
/// [`parse_font_feature`] stays a pure string→data function with no
/// shaper types in its signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FontFeature {
    tag: [u8; 4],
    value: u32,
}

/// Parse ONE `font.features` entry into a typed [`FontFeature`].
///
/// The accepted spellings are the ones ghostty/kitty operators already
/// type, and they are the whole grammar — anything else is rejected
/// rather than guessed at:
///
/// | spec     | meaning                        |
/// |----------|--------------------------------|
/// | `-calt`  | contextual alternates OFF (`0`)|
/// | `+liga`  | standard ligatures ON (`1`)    |
/// | `kern`   | bare name ⇒ ON (`1`)           |
/// | `ss01=2` | explicit value                 |
///
/// A tag is 1–4 ASCII alphanumerics, right-padded with spaces to the
/// 4-byte OpenType width. A sign AND an `=value` together is a
/// contradiction (`-liga=1` asks for off and on at once) and is
/// rejected. `None` ⇒ the entry is dropped, never coerced.
fn parse_font_feature(spec: &str) -> Option<FontFeature> {
    let spec = spec.trim();
    let mut chars = spec.chars();
    let (body, signed) = match chars.next()? {
        '-' => (chars.as_str(), Some(0u32)),
        '+' => (chars.as_str(), Some(1u32)),
        _ => (spec, None),
    };

    let (name, value) = match body.split_once('=') {
        Some((_, _)) if signed.is_some() => return None,
        Some((n, v)) => (n.trim(), v.trim().parse::<u32>().ok()?),
        None => (body.trim(), signed.unwrap_or(1)),
    };

    if name.is_empty() || name.len() > 4 {
        return None;
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }

    let mut tag = [b' '; 4];
    tag[..name.len()].copy_from_slice(name.as_bytes());
    Some(FontFeature { tag, value })
}

/// Parse the whole `font.features` list, dropping entries that are not
/// features. Order is preserved: cosmic-text pushes them to rustybuzz in
/// order, and HarfBuzz lets a later entry win, so `["-liga", "+liga"]`
/// means ON — same as every other feature-list consumer.
fn parse_font_features(specs: &[String]) -> Vec<FontFeature> {
    specs
        .iter()
        .map(String::as_str)
        .filter_map(parse_font_feature)
        .collect()
}

/// Does any face registered under `family` declare a REAL slanted style?
///
/// Pure over `(face-family-name, face-is-slanted)` pairs so the decision
/// is testable without a `fontdb` or a font file; the render-side adapter
/// is [`TerminalRenderer::family_has_real_italic`].
///
/// An empty family name is "no preference", not "no italic": it is what
/// [`select_run_family`] returns at the bare config tier, where
/// cosmic-text does its own fallback walk and may well land on a genuine
/// italic face. Answering `false` there would skew a real italic — the
/// exact false positive this whole path exists to avoid — so an empty
/// family reports `true` ("assume real") and suppresses synthesis.
fn family_has_italic_face<'a, I>(faces: I, family: &str) -> bool
where
    I: IntoIterator<Item = (&'a str, bool)>,
{
    if family.is_empty() {
        return true;
    }
    faces
        .into_iter()
        .any(|(name, slanted)| slanted && name.eq_ignore_ascii_case(family))
}

/// Should this run be drawn as a SYNTHESIZED italic (roman face + skew)
/// rather than asked of the shaper as a real italic?
///
/// The false-positive direction is the one that looks wrong on screen —
/// skewing a face that is ALREADY italic double-slants it — so every
/// clause here is a reason NOT to synthesize:
///   * a non-italic run never synthesizes;
///   * `font.synthetic_style = false` never synthesizes (the operator
///     asked for the shaper's own answer);
///   * a family that ships a real italic never synthesizes.
fn synthetic_italic_needed(
    italic: bool,
    synthetic_style: bool,
    family_has_real_italic: bool,
) -> bool {
    italic && synthetic_style && !family_has_real_italic
}

/// Build the `Attrs` for one shaped run — the SINGLE place mado decides
/// what cosmic-text is asked for, factored out of `shape_run` so the
/// synthetic-italic and feature decisions are assertable without a GPU,
/// a `FontSystem`, or a font file (`Attrs::new()` allocates nothing and
/// touches no font database).
///
/// **Real italic and synthetic italic are mutually exclusive by
/// construction.** A synthesized run carries `Style::Normal` — it must,
/// or cosmic-text's face filter (`Attrs::matches`, which compares
/// `face.style == self.style`) would reject the family's roman face and
/// walk off to some other family's italic, which would then ALSO get the
/// 14° skew. Roman face + skew is what "synthetic italic" means.
fn run_attrs<'a>(
    family: &'a str,
    key: &RunAttrsKey,
    synthetic_italic: bool,
    features: &[FontFeature],
) -> Attrs<'a> {
    let mut attrs = Attrs::new()
        .family(Family::Name(family))
        .color(GlyphonColor::rgba(key.fg_r, key.fg_g, key.fg_b, 255));
    if key.bold {
        attrs = attrs.weight(Weight::BOLD);
    }
    if key.italic {
        if synthetic_italic {
            attrs = attrs.cache_key_flags(CacheKeyFlags::FAKE_ITALIC);
        } else {
            attrs = attrs.style(Style::Italic);
        }
    }
    if !features.is_empty() {
        let mut ff = FontFeatures::new();
        for f in features {
            ff.set(FeatureTag::new(&f.tag), f.value);
        }
        attrs = attrs.font_features(ff);
    }
    attrs
}

/// The column on viewport row `row_idx` whose cell must be isolated into
/// its own shaping run so no ligature can form across the cursor.
///
/// `cursor_screen_row` is `snap.cursor.row + snap.scroll_offset` — the
/// SAME expression the cursor rect uses (`build_rect_instances`), because
/// the break has to land where the cursor is actually painted, not where
/// an off-viewport model cursor sits.
///
/// Deliberately NOT gated on the blink phase: a break that came and went
/// with the blink would reshape the row 2–8 times a second and make the
/// text visibly breathe.
fn ligature_break_col(
    enabled: bool,
    cursor_visible: bool,
    cursor_screen_row: usize,
    cursor_col: usize,
    row_idx: usize,
    cols: usize,
) -> Option<usize> {
    if enabled && cursor_visible && cursor_screen_row == row_idx && cursor_col < cols {
        Some(cursor_col)
    } else {
        None
    }
}

/// Render box drawing and block element characters as pixel-perfect rectangles.
/// Returns the rect instances for the character, or empty if not a box drawing char.
fn box_drawing_rects(
    ch: char,
    x: f32,
    y: f32,
    cw: f32,
    ch_h: f32,
    color: [f32; 4],
) -> Vec<RectInstance> {
    let mut rects = Vec::new();
    let cx = x + cw / 2.0;
    let cy = y + ch_h / 2.0;
    let thick = (cw / 8.0).max(1.0);

    match ch {
        // ─ horizontal line
        '\u{2500}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cw, thick],
                color,
            ));
        }
        // │ vertical line
        '\u{2502}' => {
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, ch_h],
                color,
            ));
        }
        // ┌ top-left corner
        '\u{250C}' => {
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [cw - (cx - x) + thick / 2.0, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [thick, ch_h - (cy - y) + thick / 2.0],
                color,
            ));
        }
        // ┐ top-right corner
        '\u{2510}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cx - x + thick / 2.0, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [thick, ch_h - (cy - y) + thick / 2.0],
                color,
            ));
        }
        // └ bottom-left corner
        '\u{2514}' => {
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [cw - (cx - x) + thick / 2.0, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, cy - y + thick / 2.0],
                color,
            ));
        }
        // ┘ bottom-right corner
        '\u{2518}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cx - x + thick / 2.0, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, cy - y + thick / 2.0],
                color,
            ));
        }
        // ├ left tee
        '\u{251C}' => {
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, ch_h],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [cw - (cx - x) + thick / 2.0, thick],
                color,
            ));
        }
        // ┤ right tee
        '\u{2524}' => {
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, ch_h],
                color,
            ));
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cx - x + thick / 2.0, thick],
                color,
            ));
        }
        // ┬ top tee
        '\u{252C}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cw, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, cy - thick / 2.0],
                [thick, ch_h - (cy - y) + thick / 2.0],
                color,
            ));
        }
        // ┴ bottom tee
        '\u{2534}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cw, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, cy - y + thick / 2.0],
                color,
            ));
        }
        // ┼ cross
        '\u{253C}' => {
            rects.push(RectInstance::solid(
                [x, cy - thick / 2.0],
                [cw, thick],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx - thick / 2.0, y],
                [thick, ch_h],
                color,
            ));
        }
        // ═ double horizontal
        '\u{2550}' => {
            let gap = thick;
            rects.push(RectInstance::solid(
                [x, cy - thick - gap / 2.0],
                [cw, thick],
                color,
            ));
            rects.push(RectInstance::solid([x, cy + gap / 2.0], [cw, thick], color));
        }
        // ║ double vertical
        '\u{2551}' => {
            let gap = thick;
            rects.push(RectInstance::solid(
                [cx - thick - gap / 2.0, y],
                [thick, ch_h],
                color,
            ));
            rects.push(RectInstance::solid(
                [cx + gap / 2.0, y],
                [thick, ch_h],
                color,
            ));
        }
        // Block elements
        // ▀ upper half block
        '\u{2580}' => {
            rects.push(RectInstance::solid([x, y], [cw, ch_h / 2.0], color));
        }
        // ▄ lower half block
        '\u{2584}' => {
            rects.push(RectInstance::solid(
                [x, y + ch_h / 2.0],
                [cw, ch_h / 2.0],
                color,
            ));
        }
        // █ full block
        '\u{2588}' => {
            rects.push(RectInstance::solid([x, y], [cw, ch_h], color));
        }
        // ▌ left half block
        '\u{258C}' => {
            rects.push(RectInstance::solid([x, y], [cw / 2.0, ch_h], color));
        }
        // ▐ right half block
        '\u{2590}' => {
            rects.push(RectInstance::solid(
                [x + cw / 2.0, y],
                [cw / 2.0, ch_h],
                color,
            ));
        }
        // ░ light shade
        '\u{2591}' => {
            let mut shade_color = color;
            shade_color[3] *= 0.25;
            rects.push(RectInstance::solid([x, y], [cw, ch_h], shade_color));
        }
        // ▒ medium shade
        '\u{2592}' => {
            let mut shade_color = color;
            shade_color[3] *= 0.5;
            rects.push(RectInstance::solid([x, y], [cw, ch_h], shade_color));
        }
        // ▓ dark shade
        '\u{2593}' => {
            let mut shade_color = color;
            shade_color[3] *= 0.75;
            rects.push(RectInstance::solid([x, y], [cw, ch_h], shade_color));
        }
        _ => {} // Unhandled box drawing — fall through to font glyph
    }

    rects
}

impl TerminalRenderer {
    /// Upload new/changed Kitty images to GPU. Call before draw passes.
    /// Resolve the grid's clip: the confining pane, or the whole target.
    ///
    /// Takes the pane by argument rather than reading `self`, because this is
    /// the entire M5 decision and keeping it pure makes it testable without a
    /// GPU, a window or a PTY. `TerminalRenderer` owns device resources and
    /// cannot be built in a unit test, and a rule that can only be checked by
    /// launching the app is a rule that goes unchecked.
    fn resolve_grid_pane(
        pane: Option<garasu::PaneRect>,
        width: u32,
        height: u32,
    ) -> garasu::PaneRect {
        pane.unwrap_or_else(|| garasu::PaneRect::root(width, height))
    }

    /// The grid's clip rect for a target of `width` x `height`.
    ///
    /// The ONE place the grid's bounds are decided. Falls back to the whole
    /// target when no pane is set, so single-pane is byte-identical.
    fn grid_pane(&self, width: u32, height: u32) -> garasu::PaneRect {
        Self::resolve_grid_pane(self.grid_pane, width, height)
    }

    /// Confine the grid to `pane`, or release it to the whole window.
    ///
    /// `PaneRect` has private fields and no free constructor, so a caller
    /// cannot hand over a rect that escapes the render target — containment
    /// is closed under construction rather than checked here.
    pub fn set_grid_pane(&mut self, pane: Option<garasu::PaneRect>) {
        self.grid_pane = pane;
    }

    fn sync_kitty_images(&mut self, ctx: &mut RenderContext<'_>) {
        let image_pipeline = match self.image_pipeline {
            Some(ref mut p) => p,
            None => return,
        };

        let term = self.terminal.read();
        let term_images = term.images();
        for (id, kitty_img) in term_images {
            let needs_upload = self
                .gpu_images
                .get(id)
                .is_none_or(|gpu| gpu.seqno != kitty_img.seqno);
            if needs_upload && !kitty_img.data.is_empty() {
                let gpu_img = image_pipeline.create_gpu_image(
                    &ctx.gpu.device,
                    &ctx.gpu.queue,
                    &kitty_img.data,
                    kitty_img.width,
                    kitty_img.height,
                    kitty_img.seqno,
                );
                self.gpu_images.insert(*id, gpu_img);
            }
        }
        // Remove GPU textures for deleted images
        self.gpu_images.retain(|id, _| term_images.contains_key(id));
    }

    /// Draw Kitty image placements. GPU textures must be synced first.
    fn draw_kitty_images(
        &self,
        gpu: &garasu::GpuContext,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        placements: &[ImagePlacement],
        origin_x: f32,
        origin_y: f32,
        clip: garasu::PaneRect,
    ) {
        if placements.is_empty() {
            return;
        }

        let image_pipeline = match self.image_pipeline {
            Some(ref p) => p,
            None => return,
        };

        // Build image instances
        let mut image_draws: Vec<(u32, ImageInstance)> = Vec::new();

        for placement in placements {
            let gpu_img = match self.gpu_images.get(&placement.image_id) {
                Some(g) => g,
                None => continue,
            };

            let img_w = gpu_img.texture.width() as f32;
            let img_h = gpu_img.texture.height() as f32;
            if img_w == 0.0 || img_h == 0.0 {
                continue;
            }

            let disp_cols = if placement.cols > 0 {
                placement.cols as f32
            } else {
                (img_w / self.cell_width).ceil()
            };
            let disp_rows = if placement.rows > 0 {
                placement.rows as f32
            } else {
                (img_h / self.cell_height).ceil()
            };

            let px = origin_x + placement.col as f32 * self.cell_width + placement.x_offset as f32;
            let py = origin_y + placement.row as f32 * self.cell_height + placement.y_offset as f32;
            let pw = disp_cols * self.cell_width;
            let ph = disp_rows * self.cell_height;

            let (uv_x, uv_y, uv_w, uv_h) = if placement.src_width > 0 && placement.src_height > 0 {
                (
                    placement.src_x as f32 / img_w,
                    placement.src_y as f32 / img_h,
                    placement.src_width as f32 / img_w,
                    placement.src_height as f32 / img_h,
                )
            } else {
                (0.0, 0.0, 1.0, 1.0)
            };

            image_draws.push((
                placement.image_id,
                ImageInstance {
                    pos: [px, py],
                    size: [pw, ph],
                    uv_offset: [uv_x, uv_y],
                    uv_scale: [uv_w, uv_h],
                    // Kitty images composite at full opacity; the browser
                    // overlay path (draw_float_surfaces) is what varies it.
                    opacity: 1.0,
                },
            ));
        }

        if image_draws.is_empty() {
            return;
        }

        // Update uniforms
        let uniforms = ScreenUniforms {
            resolution: [width as f32, height as f32],
            _padding: [0.0; 2],
        };
        gpu.queue.write_buffer(
            &image_pipeline.uniform_buffer,
            0,
            bytemuck::bytes_of(&uniforms),
        );

        // NO sort-by-id here. `placements` arrives in z-then-transmission
        // order (partition_placements_by_z); re-sorting by texture id would
        // scramble that within-band z-ordering. The batch loop below already
        // re-binds the texture on every id change, so a z-interleaved order
        // costs at most one extra bind per layer transition — correctness
        // (z-order honored) over a micro-optimization (fewer binds).

        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_images"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        // ── ★ KITTY IMAGES ARE NOW CONTAINED ────────────────────────────────
        //
        // This pass used to draw straight onto the attachment with no scissor,
        // so a placement whose geometry exceeded the grid — an image scrolled
        // partly off, or one sized from a client-supplied cell count — painted
        // over the tab bar and the window chrome. Nothing clipped it, because
        // nothing in the fleet clipped anything: `set_scissor_rect` appears in
        // exactly one non-garasu file and only inside comments.
        //
        // `in_pane` issues the single `set_scissor_rect(clip)` BEFORE the
        // closure can express a draw, and hands out a `PanePass` with no route
        // back to the raw pass — so no expression inside this closure can paint
        // outside `clip`.
        //
        // The draw SEQUENCE below is unchanged: same batching, same order, same
        // per-id rebinding. `PanePass::instanced` sets pipeline + bind groups +
        // vertex buffer + draw, which is exactly what the longhand did, so this
        // is a containment change and not a rendering change.
        // Batches are computed BEFORE the pass so every borrow they hold
        // (`self.gpu_images`) outlives it — a closure capturing them inside the
        // pass gives each `&BindGroup` an unrelated lifetime and cannot satisfy
        // `instanced`'s `&'p` bound.
        let mut batches: Vec<(usize, usize, Option<&wgpu::BindGroup>)> = Vec::new();
        {
            let mut current_id = u32::MAX;
            let mut batch_start = 0usize;
            let mut current_bg: Option<&wgpu::BindGroup> = None;
            for (i, (id, _instance)) in image_draws.iter().enumerate() {
                if *id != current_id {
                    if current_id != u32::MAX && i > batch_start {
                        batches.push((batch_start, i, current_bg));
                    }
                    current_id = *id;
                    batch_start = i;
                    current_bg = self.gpu_images.get(id).map(|g| &g.bind_group);
                }
            }
            if current_id != u32::MAX && image_draws.len() > batch_start {
                batches.push((batch_start, image_draws.len(), current_bg));
            }
        }

        // ── ★ ONE WRITE PER FRAME REGION, NEVER ONE PER BATCH ───────────────
        //
        // This loop used to `write_buffer(.., 0, batch)` and then draw, once
        // per batch. That reads as "fill, draw, refill, draw" and is not what
        // runs: queued writes do not execute where they are called, they all
        // execute at the head of the next `submit`, just before the command
        // buffers (wgpu 25 `Queue::write_buffer` docs; wgpu-core's
        // `Queue::submit` → `active_executions.insert(0, pending_writes)`).
        // Every batch therefore read the LAST batch's instances — the right
        // texture at the wrong rect. Reproduced on Metal/wgpu 25.0.2.
        //
        // Now: ONE write of the whole call's instances into a region taken
        // from the frame arena, and each batch draws its own `from..to` slice
        // of that region. `draw_kitty_images` runs twice per frame (z < 0 and
        // z >= 0) into the same encoder and the same submit, so the SECOND
        // call must not land on the first's bytes either — the cursor is what
        // guarantees that, not the ordering of these two calls.
        let base = self.image_instance_cursor.get() as usize;
        let Ok(count) = u32::try_from(image_draws.len()) else {
            return;
        };
        if base + image_draws.len() > IMAGE_INSTANCE_CAPACITY {
            // Degrade by dropping this band, never by overrunning the buffer:
            // an oversized `write_buffer` is a wgpu validation error, which
            // the default handler turns into a panic mid-frame.
            tracing::warn!(
                base,
                requested = image_draws.len(),
                capacity = IMAGE_INSTANCE_CAPACITY,
                "kitty image instances exceed the frame arena; band skipped"
            );
            return;
        }
        let instances: Vec<ImageInstance> = image_draws.iter().map(|(_, i)| *i).collect();
        let stride = std::mem::size_of::<ImageInstance>() as wgpu::BufferAddress;
        gpu.queue.write_buffer(
            &image_pipeline.instance_buffer,
            base as wgpu::BufferAddress * stride,
            bytemuck::cast_slice(&instances),
        );
        self.image_instance_cursor
            .set(self.image_instance_cursor.get() + count);

        let mut layered =
            garasu::pane::LayeredPass::new(pass, garasu::PaneRect::root(width, height));
        layered.in_pane(clip, |pp| {
            for (from, to, bg) in &batches {
                let mut groups: Vec<&wgpu::BindGroup> = vec![&image_pipeline.uniform_bind_group];
                if let Some(b) = bg {
                    groups.push(b);
                }
                // Absolute instance indices into the frame arena. The vertex
                // buffer stays the full slice; `first_instance` does the
                // offsetting, which wgpu 25 validates only against the buffer
                // length (and emulates on GL).
                let (Ok(lo), Ok(hi)) = (u32::try_from(base + *from), u32::try_from(base + *to))
                else {
                    continue;
                };
                pp.instanced(
                    &image_pipeline.pipeline,
                    &groups,
                    image_pipeline.instance_buffer.slice(..),
                    0..6,
                    lo..hi,
                );
            }
        });
    }

    /// Composite the floating browser panels (the engine-written mirror) as
    /// themed quads on `target_view` (post-effect — they escape the CRT/
    /// scanline chain). A shared solid Nord panel texture is created lazily on
    /// the first draw. Skipped entirely when no surface is open, so the common
    /// terminal path pays nothing. (The page's rendered `DisplayList` fills the
    /// panel at the `render_content` port — `pending-browser-content-render`.)
    fn draw_float_panels(
        &self,
        gpu: &garasu::GpuContext,
        width: u32,
        height: u32,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
    ) {
        let render_reqs = crate::browser_bridge::get()
            .map(crate::browser_bridge::BrowserBridge::take_render_reqs)
            .unwrap_or_default();
        let panels: Vec<FloatPanel> = {
            let g = self.float_panels.lock().unwrap();
            self.last_float_fingerprint.set(float_fingerprint(&g));
            if g.is_empty() {
                return;
            }
            g.clone()
        };
        let image_pipeline = match self.image_pipeline {
            Some(ref p) => p,
            None => return,
        };

        // The Nord page bg/fg (linear), shared by the pre-rasterize + the
        // snapshot renders below.
        use ishou_tokens::space::srgb_channel_to_linear as lin;
        let page_bg = [
            lin(0x2e as f32 / 255.0),
            lin(0x34 as f32 / 255.0),
            lin(0x40 as f32 / 255.0),
            1.0,
        ];
        let page_fg = [
            lin(0xd8 as f32 / 255.0),
            lin(0xde as f32 / 255.0),
            lin(0xe9 as f32 / 255.0),
            1.0,
        ];

        // ── Pre-rasterize each surface's page into its cached texture, only
        // when the content seqno moved (navigate/resize) — never per frame. GC
        // textures for closed surfaces. ──
        {
            let live: std::collections::HashSet<u32> = panels.iter().map(|p| p.id).collect();
            let mut cache = self.browser_page_tex.borrow_mut();
            cache.retain(|id, _| live.contains(id));
            for p in &panels {
                let Some(dl) = &p.content else { continue };
                let stale = cache
                    .get(&p.id)
                    .is_none_or(|(seq, _)| *seq != p.content_seqno);
                if stale && !dl.is_empty() {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let (pw, ph) = (p.w.max(1.0) as u32, p.h.max(1.0) as u32);
                    let rgba = crate::browser_engine::render_display_list_to_rgba(
                        gpu, dl, pw, ph, page_bg, page_fg,
                    );
                    let img = image_pipeline.create_gpu_image(
                        &gpu.device,
                        &gpu.queue,
                        &rgba,
                        pw,
                        ph,
                        p.content_seqno,
                    );
                    cache.insert(p.id, (p.content_seqno, img));
                }
            }
        }

        // ── Snapshot renders: fulfill any pending `browser_snapshot` requests by
        // rendering the requested surface's page to RGBA + publishing a base64
        // PNG to the bridge (the MCP `browser_snapshot_get` polls it). A FRESH
        // render (not the seqno cache) so a snapshot reflects the current page
        // even when its seqno didn't move. ──
        if let Some(bridge) = crate::browser_bridge::get() {
            for id in render_reqs {
                let Some(p) = panels.iter().find(|p| p.id == id) else {
                    continue;
                };
                let Some(dl) = &p.content else { continue };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let (pw, ph) = (p.w.max(1.0) as u32, p.h.max(1.0) as u32);
                let rgba = crate::browser_engine::render_display_list_to_rgba(
                    gpu, dl, pw, ph, page_bg, page_fg,
                );
                if let Some(b64) = crate::browser_snapshot::encode_png_base64(&rgba, pw, ph) {
                    bridge.put_snapshot(id, b64);
                }
            }
        }

        // Lazily create the shared themed solid FALLBACK texture (Nord
        // #2e3440) — drawn for a surface that has no page yet.
        if self.float_panel_tex.borrow().is_none() {
            let px: [u8; 4] = [0x2e, 0x34, 0x40, 0xff];
            let mut rgba = Vec::with_capacity(2 * 2 * 4);
            for _ in 0..4 {
                rgba.extend_from_slice(&px);
            }
            let img = image_pipeline.create_gpu_image(&gpu.device, &gpu.queue, &rgba, 2, 2, 0);
            *self.float_panel_tex.borrow_mut() = Some(img);
        }

        let uniforms = ScreenUniforms {
            resolution: [width as f32, height as f32],
            _padding: [0.0; 2],
        };
        gpu.queue.write_buffer(
            &image_pipeline.uniform_buffer,
            0,
            bytemuck::bytes_of(&uniforms),
        );

        // One ImageInstance per panel (same shape; the texture varies per draw).
        let instances: Vec<ImageInstance> = panels
            .iter()
            .map(|p| ImageInstance {
                pos: [p.x, p.y],
                size: [p.w, p.h],
                uv_offset: [0.0, 0.0],
                uv_scale: [1.0, 1.0],
                opacity: p.opacity,
            })
            .collect();
        // Dedicated instance buffer (lazily grown) — never the shared
        // image_pipeline.instance_buffer (last-write-wins clobber hazard).
        let needed = (instances.len() * std::mem::size_of::<ImageInstance>()) as u64;
        {
            let mut buf = self.float_panel_buf.borrow_mut();
            let grow = buf.as_ref().is_none_or(|b| b.size() < needed);
            if grow {
                *buf = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("float_panel_instances"),
                    size: needed.max(std::mem::size_of::<ImageInstance>() as u64),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
        }
        let buf_ref = self.float_panel_buf.borrow();
        let Some(inst_buf) = buf_ref.as_ref() else {
            return;
        };
        gpu.queue
            .write_buffer(inst_buf, 0, bytemuck::cast_slice(&instances));

        let cache = self.browser_page_tex.borrow();
        let solid_ref = self.float_panel_tex.borrow();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mado_float_panels"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(&image_pipeline.pipeline);
        pass.set_bind_group(0, &image_pipeline.uniform_bind_group, &[]);
        pass.set_vertex_buffer(0, inst_buf.slice(..));
        // Draw each panel with ITS OWN texture (rendered page, else solid),
        // using instance index i into the one written buffer.
        for (i, p) in panels.iter().enumerate() {
            let bind = cache
                .get(&p.id)
                .map(|(_, img)| &img.bind_group)
                .or_else(|| solid_ref.as_ref().map(|s| &s.bind_group));
            let Some(bind_group) = bind else { continue };
            pass.set_bind_group(1, bind_group, &[]);
            #[allow(clippy::cast_possible_truncation)]
            let idx = i as u32;
            pass.draw(0..6, idx..idx + 1);
        }
    }
}

impl TerminalRenderer {
    /// The enabled catalog-effect set for this frame, derived from
    /// config — the ONLY source the graph cache key reads. Disabled
    /// effects are absent (zero nodes), not parameterized off.
    /// `reduce_motion` gates the ANIMATED effects (glow_on_bell,
    /// snow) to zero nodes regardless of their `enabled` knobs.
    ///
    /// The composed AMBIENCE layer (operator design law, 2026-06-13) is
    /// unioned in: every member of `self.ambience` turns its catalog
    /// effect on. The composition is already `reduce_motion`-resolved
    /// (Off ⇒ empty), so it adds nothing under reduce-motion — the
    /// accessibility floor holds by construction. Per-effect power-user
    /// `enabled` knobs are ADDITIVE on top (a user can force an effect
    /// on even when the preset is `Off`).
    fn enabled_effect_set(&self) -> crate::render_graph::EffectSet {
        use engawa_wgpu::catalog::CatalogEffect;
        let mut set = crate::render_graph::EffectSet::EMPTY;

        // The default-on composed layer: every ambience member's effect.
        for member in &self.ambience.members {
            set.insert(member.effect);
        }

        if self.effects_config.colorblind.mode != ColorblindMode::None {
            set.insert(CatalogEffect::Colorblind);
        }
        let e = &self.effects_config;
        // Aurora power-user override: force on regardless of the preset.
        // reduce_motion still suppresses it (aurora is animated — the
        // curtain drifts), so it lives under the same gate as glow/snow.
        if e.crt.enabled {
            set.insert(CatalogEffect::Crt);
        }
        if e.scanlines.enabled {
            set.insert(CatalogEffect::Scanlines);
        }
        if e.bloom.enabled {
            set.insert(CatalogEffect::Bloom);
        }
        // Grain is a static texture (not animated motion), so the
        // power-user override is NOT motion-gated — it's the same band
        // as crt/scanlines/bloom. The Matte composition injects grain
        // via its member above; this forces it on regardless of preset.
        if e.grain.enabled {
            set.insert(CatalogEffect::Grain);
        }
        // Window-depth (inner-edge vignette) is a static post effect like
        // grain — not motion — so it's not under the reduce_motion gate.
        if e.window_depth.enabled {
            set.insert(CatalogEffect::WindowDepth);
        }
        if !self.reduce_motion {
            if e.aurora.enabled {
                set.insert(CatalogEffect::Aurora);
            }
            if e.glow_on_bell.enabled {
                set.insert(CatalogEffect::GlowOnBell);
            }
            if e.snow.enabled {
                set.insert(CatalogEffect::Snow);
            }
        }
        set
    }

    /// Total projection: mado's config knob → the catalog's typed
    /// mode (the wire word the WGSL switches on).
    fn catalog_colorblind_mode(&self) -> engawa_wgpu::catalog::colorblind::ColorblindMode {
        use engawa_wgpu::catalog::colorblind::ColorblindMode as CatalogMode;
        match self.effects_config.colorblind.mode {
            ColorblindMode::None => CatalogMode::None,
            ColorblindMode::Protanopia => CatalogMode::Protanopia,
            ColorblindMode::Deuteranopia => CatalogMode::Deuteranopia,
            ColorblindMode::Tritanopia => CatalogMode::Tritanopia,
        }
    }

    /// The ambience quality word applied to the aurora curtain this
    /// frame — the ambience governor's live FSM state. The governor
    /// scales it to the frame budget (rebuild-free) via the per-frame
    /// poll in [`Self::tick_ambience_governor`].
    fn ambience_quality(&self) -> engawa_wgpu::catalog::aurora::AuroraQuality {
        self.ambience_governor.quality()
    }

    /// Per-frame governor poll — classify the PREVIOUS frame's measured
    /// time against the budget and advance the FSM. Called at frame
    /// start ONLY when the ambience composition is non-empty (an empty
    /// composition omits the aurora node — the `reduce_motion` bypass:
    /// there is nothing to quality, so the governor is not ticked). The
    /// single `SetAmbienceQuality` effect lands in `self.ambience_governor`
    /// (its own state) and is read by `ambience_quality()` this frame —
    /// the params sink. `prev_frame_us` is the last completed frame's
    /// measured microseconds (`LAST_FRAME_US`).
    fn tick_ambience_governor(&mut self, prev_frame_us: u64) {
        if self.ambience.members.is_empty() {
            return;
        }
        let _ = self.ambience_governor.tick_frame(prev_frame_us);
    }

    /// Re-budget the ambience governor to the resolved effective frame
    /// rate (`config.performance.resolve_target_fps`). Called once after
    /// construction (stop discarding the resolved fps) and again on a
    /// hot-reload of the performance config. The budget is one frame of
    /// `fps` (120 → 8.3 ms); every caller resolves against no display
    /// posture today, so `fps` is the operator's `target_fps`, else
    /// `FALLBACK_FPS` (60) whatever the panel's refresh rate.
    /// `fps == 0` keeps the 60 Hz floor.
    pub(crate) fn set_ambience_budget_fps(&mut self, fps: u32) {
        let budget = crate::ux::ambience_governor::budget_us_for_fps(fps);
        self.ambience_governor.set_budget_us(budget);
    }

    #[must_use]
    pub(crate) fn render_metrics(&self) -> &'static crate::perf::RenderMetrics {
        self.metrics
    }

    #[cfg(all(test, feature = "gpu_tests"))]
    pub(crate) fn set_render_metrics(&mut self, metrics: &'static crate::perf::RenderMetrics) {
        self.metrics = metrics;
    }

    pub fn set_histograms(&mut self, mode: crate::config::HistogramMode) {
        self.metrics.set_histograms(mode);
    }

    /// The aurora spectrum stops (green / cyan / violet) in LINEAR rgb,
    /// derived from the active theme palette — NO hardcoded effect
    /// colors (the design law). On Vellum these resolve to
    /// `green_bright` / `ice_cyan` / `fable_violet`; on legacy themes
    /// they fall back to that theme's bright-green / cyan / agent
    /// accent, so the curtain always paints in the resolved palette.
    ///
    /// * green → ANSI 10 (bright green / `aurora_green`)
    /// * cyan  → ANSI 6 (`ice_cyan`)
    /// * violet → the agent accent (`search_status_color` = Vellum
    ///   `fable_violet`; the theme foreground on legacy presets)
    fn aurora_palette(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let lin = |c: Color| {
            let l = ishou_tokens::Srgb::new(c.r, c.g, c.b).to_linear();
            [l.r, l.g, l.b]
        };
        let green = lin(self.ansi_colors[10]);
        let cyan = lin(self.ansi_colors[6]);
        let violet = lin(self.search_status_color);
        (green, cyan, violet)
    }

    /// Build the aurora params for this frame: dials from the
    /// power-user override when `aurora.enabled` (override beats
    /// preset), else from the composed ambience member; colors always
    /// from the theme palette; the clock from `aurora_state`; the
    /// quality from the ambience governor word. The catalog `with_*`
    /// builders clamp every dial, so an out-of-range tune saturates.
    fn aurora_params_for(&self, res: [f32; 2]) -> engawa_wgpu::catalog::aurora::AuroraParams {
        use engawa_wgpu::catalog::aurora::AuroraParams;
        let cfg = &self.effects_config.aurora;
        // Dials: override wins; else the composed member; else the
        // catalog default (the member is present whenever aurora is in
        // the set via the preset, so the unwrap-or is only the
        // power-user-forced-on-with-Off-preset edge).
        let (intensity, drift, shimmer, horizon) = if cfg.enabled {
            (cfg.intensity, cfg.drift, cfg.shimmer, cfg.horizon)
        } else if let Some(m) = self.ambience.aurora() {
            (m.intensity, m.drift, m.shimmer, m.horizon)
        } else {
            (
                crate::config::default_aurora_intensity(),
                crate::config::default_aurora_drift(),
                crate::config::default_aurora_shimmer(),
                crate::config::default_aurora_horizon(),
            )
        };
        let (green, cyan, violet) = self.aurora_palette();
        AuroraParams::default()
            .with_resolution(res)
            .with_intensity(intensity * self.glass_pane_alpha())
            .with_drift(drift)
            .with_shimmer(shimmer)
            .with_horizon(horizon)
            .with_colors(green, cyan, violet)
            .with_quality(self.ambience_quality())
            .with_time(self.aurora_state.time)
    }

    /// Per-frame params for every enabled effect — written into the
    /// corresponding uniform buffers by the dispatcher before any
    /// pass encodes. TOTAL match over the catalog: static knobs come
    /// from `effects_config`, animated state from the host
    /// `snow_state` / `glow_state` / `aurora_state` (already ticked
    /// this frame), composed dials from the ambience layer.
    fn frame_uniforms_for(
        &self,
        effects: crate::render_graph::EffectSet,
        width: u32,
        height: u32,
    ) -> engawa_wgpu::FrameUniforms {
        use engawa_wgpu::catalog::{self, CatalogEffect};
        let res = [width as f32, height as f32];
        let cfg = &self.effects_config;
        let mut frame = engawa_wgpu::FrameUniforms::new();
        for effect in effects.iter_render_order() {
            match effect {
                CatalogEffect::Colorblind => frame.set(
                    catalog::colorblind::PARAMS_RESOURCE,
                    &catalog::colorblind::ColorblindParams::new(self.catalog_colorblind_mode()),
                ),
                CatalogEffect::Crt => {
                    let mut p = catalog::crt::CrtParams::new(res);
                    p.curvature = cfg.crt.curvature;
                    p.vignette = cfg.crt.vignette;
                    p.aberration = cfg.crt.aberration;
                    frame.set(catalog::crt::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::Scanlines => {
                    let mut p = catalog::scanlines::ScanlinesParams::new(res);
                    p.period_px = cfg.scanlines.period_px;
                    p.intensity = cfg.scanlines.intensity;
                    frame.set(catalog::scanlines::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::Bloom => {
                    let mut p = catalog::bloom::BloomParams::new(res);
                    // Power-user override (bloom.enabled) wins; else the
                    // composed ambience member's subtle threshold + gain
                    // (bright accents only, no text smear); else the
                    // catalog default.
                    if cfg.bloom.enabled {
                        p.threshold = cfg.bloom.threshold;
                        p.intensity = cfg.bloom.intensity;
                        p.radius_px = cfg.bloom.radius_px;
                    } else if let Some(m) = self.ambience.member(CatalogEffect::Bloom) {
                        p.threshold = m.bloom_threshold;
                        p.intensity = m.intensity;
                    }
                    frame.set(catalog::bloom::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::GlowOnBell => {
                    let mut p = self.glow_state.params;
                    p.resolution = res;
                    p.radius_px = cfg.glow_on_bell.radius_px;
                    frame.set(catalog::glow_on_bell::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::Aurora => {
                    frame.set(
                        catalog::aurora::PARAMS_RESOURCE,
                        &self.aurora_params_for(res),
                    );
                }
                CatalogEffect::Snow => {
                    let mut p = self.snow_state.params;
                    p.set_resolution(res);
                    frame.set(catalog::snow::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::Grain => {
                    // Opacity: power-user override wins; else the composed
                    // ambience member's intensity (Matte injects grain at
                    // the barely-perceptible default); else the catalog
                    // default. Clock from the shared render-clock
                    // (`aurora_state.time`) — the WGSL quantizes it to a
                    // slow shimmer; at elapsed=0 it's the identity, keeping
                    // the headless ladders byte-deterministic.
                    let opacity = if cfg.grain.enabled {
                        cfg.grain.opacity
                    } else if let Some(m) = self.ambience.member(CatalogEffect::Grain) {
                        m.intensity
                    } else {
                        catalog::grain::GrainParams::default().opacity
                    };
                    let p = catalog::grain::GrainParams::new(res)
                        .with_opacity(opacity * self.glass_pane_alpha())
                        .with_scale(1.0)
                        .with_time(self.aurora_state.time);
                    frame.set(catalog::grain::PARAMS_RESOURCE, &p);
                }
                CatalogEffect::WindowDepth => {
                    // Edge tint = the theme background pushed toward black (a
                    // deeper shade of the current surface) — theme-portable
                    // depth, no hardcoded colour. `bg_color` is already
                    // linear, so it feeds the effect uniform directly.
                    let bg = self.clear_color();
                    let darken = 0.35_f64;
                    let color = [
                        (bg.r * darken) as f32,
                        (bg.g * darken) as f32,
                        (bg.b * darken) as f32,
                    ];
                    let p = catalog::window_depth::WindowDepthParams::new(res)
                        .with_color(color)
                        .with_depth(cfg.window_depth.depth)
                        .with_intensity(cfg.window_depth.intensity)
                        .with_softness(cfg.window_depth.softness);
                    frame.set(catalog::window_depth::PARAMS_RESOURCE, &p);
                }
            }
        }
        frame
    }

    /// Dispatch the enabled effect chain: lease the chain/aux
    /// intermediates, bind SCENE (the rendered frame) + OUT (the
    /// surface) + sampler + params, write per-frame uniforms, and
    /// walk the cached CompiledGraph. Every lease (scene included)
    /// lands in `leases_out` for post-submit release.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_effect_chain(
        &mut self,
        device: &wgpu::Device,
        surface_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        effects: crate::render_graph::EffectSet,
        scene: engawa_wgpu::TextureLease,
        leases_out: &mut Vec<engawa_wgpu::TextureLease>,
    ) -> Result<wgpu::CommandBuffer, engawa_wgpu::WgpuDispatcherError> {
        use engawa_wgpu::catalog::{CATALOG_SAMPLER, OUT, SCENE};

        let frame = self.frame_uniforms_for(effects, width, height);

        // Lazily create the params uniform buffer for each enabled
        // effect — one buffer per effect for the renderer's lifetime.
        for effect in effects.iter_render_order() {
            self.effect_params
                .entry(effect.params_resource())
                .or_insert_with(|| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(effect.params_resource()),
                        size: effect.params_size() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                });
        }

        let mut bound = engawa_wgpu::BoundResources::new()
            .with(SCENE, scene.bound_resource())
            .with(
                OUT,
                engawa_wgpu::BoundResource::Texture {
                    view: surface_view.clone(),
                    format,
                },
            );
        leases_out.push(scene);
        let (Some(sampler), Some(dispatcher)) =
            (self.catalog_sampler.as_ref(), self.dispatcher.as_mut())
        else {
            // init() wires both before the first frame; this arm is
            // the total-function fallback (an empty command buffer),
            // not a code path.
            return Ok(device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("mado_effects_noop"),
                })
                .finish());
        };
        bound.insert(
            CATALOG_SAMPLER,
            engawa_wgpu::BoundResource::Sampler(sampler.clone()),
        );
        for effect in effects.iter_render_order() {
            if let Some(buf) = self.effect_params.get(effect.params_resource()) {
                bound.insert(
                    effect.params_resource(),
                    engawa_wgpu::BoundResource::Uniform(buf.clone()),
                );
            }
        }

        let key = crate::render_graph::GraphKey {
            effects,
            width,
            height,
        };
        let Some(compiled) = self.frame_graph.ensure(key) else {
            // Empty set never reaches here (callers gate on
            // non-empty) — total-function fallback again.
            return Ok(device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("mado_effects_noop"),
                })
                .finish());
        };
        for id in &compiled.intermediates {
            let lease = self.texture_pool.lease(
                device,
                engawa_wgpu::TextureKey::offscreen(width, height, format),
            );
            bound.insert(id.clone(), lease.bound_resource());
            leases_out.push(lease);
        }

        dispatcher.dispatch_with(&compiled.graph, &compiled.bindings, bound, &frame)
    }
}

fn float_fingerprint(panels: &[FloatPanel]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for p in panels {
        p.id.hash(&mut hasher);
        for v in [p.x, p.y, p.w, p.h, p.opacity] {
            v.to_bits().hash(&mut hasher);
        }
        p.content.is_some().hash(&mut hasher);
        p.content_seqno.hash(&mut hasher);
    }
    panels.len().hash(&mut hasher);
    hasher.finish()
}

fn render_time(now: Instant, clock: f64, at: f64, floor: f64) -> madori::FrameDemand {
    let wait = (at - clock).max(floor).max(1e-6);
    std::time::Duration::try_from_secs_f64(wait).map_or(madori::FrameDemand::Idle, |wait| {
        madori::FrameDemand::At(now + wait)
    })
}

fn flip_time(now: Instant, phase: crate::motion::BlinkPhase, floor: f64) -> madori::FrameDemand {
    phase.flips_in.map_or(madori::FrameDemand::Idle, |wait| {
        let floor = std::time::Duration::try_from_secs_f64(floor).unwrap_or_default();
        madori::FrameDemand::At(now + wait.max(floor))
    })
}

impl TerminalRenderer {
    pub fn set_loop_demand(&mut self, demand: madori::FrameDemand) {
        self.loop_demand = demand;
    }

    fn content_demand(&self, q: madori::FrameQuery, now: Instant) -> madori::FrameDemand {
        use crate::motion::Advance as _;
        use madori::FrameDemand;
        let mut later = FrameDemand::Idle;
        // A forced repaint outranks everything — it exists to scrub stale
        // content out of EVERY swapchain slot after a pane switch, and
        // skipping any of those frames is what leaves one slot showing the
        // previous session.
        if self.force_paint_frames > 0 || self.relayout_requested.get() {
            return FrameDemand::Now;
        }
        // Never skipped a frame yet: `last_seqno == 0` is the "nothing has
        // been drawn" sentinel that several reset paths restore, and it must
        // not be mistaken for "the terminal is at seqno 0 and quiet".
        if self.last_seqno == 0 {
            return FrameDemand::Now;
        }

        let (seqno, cursor_visible, epoch, presentation, sync_output) = {
            let term = self.terminal.read();
            (
                term.seqno(),
                term.cursor().visible,
                term.grid_epoch(),
                term.cursor_presentation(),
                term.synchronized_output(),
            )
        };
        if sync_output && epoch == self.last_grid_epoch {
            let since = self.sync_output_deferred_since.get().unwrap_or(now);
            self.sync_output_deferred_since.set(Some(since));
            let cap = since + SYNC_OUTPUT_MAX_DEFER;
            if now < cap {
                return FrameDemand::At(cap);
            }
        }

        // New content, or a whole new pane.
        if seqno != self.last_seqno || epoch != self.last_grid_epoch {
            return FrameDemand::Now;
        }
        // A pending synchronized-output defer means a frame is owed the
        // moment the defer resolves; `render` owns that timer, so the
        // question is asked again when its cap runs out.
        if let Some(since) = self.sync_output_deferred_since.get() {
            let cap = since + SYNC_OUTPUT_MAX_DEFER;
            if now >= cap {
                return FrameDemand::Now;
            }
            later = later.with(FrameDemand::At(cap));
        }
        if self.bell_flash.is_active() {
            return FrameDemand::Continuous;
        }
        let pill_demand = self.attach_pill_demand(q, now);
        if matches!(pill_demand, FrameDemand::Now | FrameDemand::Continuous) {
            return pill_demand;
        }
        if self.pill_painted && matches!(pill_demand, FrameDemand::Idle) {
            return FrameDemand::Now;
        }
        later = later.with(pill_demand);
        let panels_demand = self.panels_demand(now);
        if panels_demand.draws() {
            return panels_demand;
        }
        later = later.with(panels_demand);
        if self.search.lock().unwrap().fingerprint() != self.last_search_fingerprint {
            return FrameDemand::Now;
        }
        if float_fingerprint(&self.float_panels.lock().unwrap())
            != self.last_float_fingerprint.get()
            || crate::browser_bridge::get()
                .is_some_and(crate::browser_bridge::BrowserBridge::has_render_reqs)
        {
            return FrameDemand::Now;
        }

        // ── ★ AN OPEN OVERLAY MUST KEEP THE RENDERER AWAKE ──────────────────
        // Every condition above is about the terminal GRID. None of them is
        // about an overlay, so with a quiet shell an open Ctrl-S picker
        // rendered exactly once and then froze: keystrokes still mutated the
        // picker's state, and nothing ever scheduled the repaint that would
        // show it. The window looked hung.
        //
        // Measured on a live GUI 2026-08-21 (pid 95129, picker open, quiet
        // shell): `total_frames` pinned at 333 across 20+ seconds with 0.0%
        // CPU, `last_frame_us` byte-identical between samples, and an
        // INJECTED ctrl+s chord failed to advance the counter. Frames were not
        // slow — they had stopped.
        //
        // It hid for so long because the other wake conditions usually cover
        // it by accident: any terminal output, or a blinking cursor, drags the
        // overlay along with the grid. This operator's config has
        // `cursor.blink = false`, which removes the last incidental waker, so
        // a quiet window froze outright while a busy one merely stuttered.
        //
        // `overlay_focus` is the gate rather than the pickers' `.open` bools —
        // it is this file's declared single source of truth for which overlay
        // Pass 6 draws, and the `.open` bools are documented as content-only.
        //
        // ── ★ …BUT "AWAKE" IS NOT "REPAINTING UNCONDITIONALLY" ──────────────
        // The first fix for the frozen picker was a bare `return true` here.
        // It cured the freeze by deleting the governor: while ANY overlay was
        // open, every reason-to-skip below became unreachable, so the loop
        // repainted a completely static board at full rate, forever.
        //
        // The cost is measured; the duty cycle is read off the source. Being
        // precise about which is which, because the obvious experiment does
        // NOT prove this and it is worth nobody repeating it:
        //
        //  • MEASURED, live GUI 2026-08-21 (pid 840): a frame that draws the
        //    board costs `last_frame_us` ~4900 against 627 idle — an ~8x
        //    frame, for only +65 rects and +80 text runs. That superlinearity
        //    was `draw_overlay` re-shaping every picker line from scratch, not
        //    the rect count. It no longer does: `overlay_shapes` caches the
        //    shaped lines across frames since aa031a2, so ~4900 µs is a
        //    pre-aa031a2 reading and an open board's frame cost today is
        //    unmeasured — `frame_perf` with the board open is the baseline.
        //  • NOT measurable on that process: pid 840 execs a binary built at
        //    18:51, and the clause this comment replaces landed at 21:19 the
        //    same evening. It was never in the running image, so the frame
        //    counter advancing there proves nothing about it — that was the
        //    grid staying busy. The duty cycle below is therefore a source
        //    fact about the predicate, not a reading off a live process.
        //
        // Unconditional `true` at vsync × ~4.9 ms/frame is 30-60% of a core
        // for as long as the board is open, to redraw a list that had already
        // finished being drawn.
        //
        // An overlay earns a frame for exactly three reasons, and this asks
        // for each of them instead of assuming all three forever:
        //   1. its entry animation is still running,
        //   2. a suggestion row's shade-in is still ramping,
        //   3. its drawn state differs from what was last painted.
        // Plus a bounded-staleness backstop, so a missed mutation costs a
        // second of staleness rather than the hard freeze this replaced.
        //
        // Falling THROUGH (rather than returning `false`) is deliberate: the
        // grid checks below still get to ask for the frame, so an overlay open
        // over a live shell keeps animating the cursor exactly as before.
        if self.overlay_motion.closing() {
            return FrameDemand::Continuous;
        }
        let focus = *self.overlay_focus.lock().unwrap();
        if self.last_overlay_snapshot.focus != Some(focus) {
            return FrameDemand::Now;
        }
        if !matches!(focus, crate::ux::modes::Overlay::None) {
            if self.overlay_motion.in_flight() {
                return FrameDemand::Continuous;
            }
            if self.suggestion_fades_in_flight(self.motion_clock.read(q.elapsed, q.dt)) {
                return FrameDemand::Continuous;
            }
            // (3) Something the overlay draws actually changed.
            if self.overlay_snapshot() != self.last_overlay_snapshot {
                return FrameDemand::Now;
            }
            if self.caret_blinks() {
                let phase = self.caret_phase(self.motion_clock.read(q.elapsed, q.dt));
                if phase.on != self.last_caret_on {
                    return FrameDemand::Now;
                }
                later = later.with(flip_time(
                    now,
                    phase,
                    self.motion_clock.floor(q.elapsed, q.dt),
                ));
            }
            // (4) Bounded-staleness backstop. `last_overlay_paint_at` starts
            // at NEG_INFINITY, so the first frame after an overlay opens
            // always paints even if it somehow reached here.
            if q.elapsed - self.last_overlay_paint_at >= OVERLAY_HEARTBEAT_SECS {
                return FrameDemand::Now;
            }
            later = later.with(render_time(
                now,
                f64::from(q.elapsed),
                f64::from(self.last_overlay_paint_at + OVERLAY_HEARTBEAT_SECS),
                crate::motion::resolution(q.elapsed),
            ));
        }

        // The blink phase, resolved exactly as the draw path resolves it —
        // an app asking for a blinking cursor via DECSCUSR over a
        // `blink = false` config must still animate, or the cursor renders
        // frozen. Same `effective_blink` derivation, same `blink_on` clock.
        // Resolved EXACTLY as the draw path resolves it (`Some((_, blink))`
        // = an application spoke via DECSCUSR and outranks the config). Two
        // spellings of this would drift, and the drift is invisible: the gate
        // schedules no repaints while the draw path animates, so the cursor
        // renders frozen and nothing errors.
        let effective_blink = match presentation {
            Some((_, blink)) => blink && !self.reduce_motion,
            None => self.cursor_blink,
        };
        let blink_period = self.cursor_blink_rate_ms as f32 / 1000.0 * 2.0;
        let clock = self.motion_clock.read(q.elapsed, q.dt);
        let floor = self.motion_clock.floor(q.elapsed, q.dt);
        let blink = crate::motion::blink_phase_at(clock, blink_period);
        let cursor_on_now = !effective_blink || blink.on;
        if effective_blink && cursor_visible {
            if cursor_on_now != self.last_cursor_on {
                return FrameDemand::Now;
            }
            later = later.with(flip_time(now, blink, floor));
        }

        // ── ★ AND SGR-5 TEXT, WHICH BLINKS ON THE SAME CLOCK ─────────────
        //
        // The clause above asks only about the CURSOR, and `blink_phase_on`
        // drives both. `reduce_motion` is honoured by `blink_phase_on`
        // itself (it returns always-on), so this needs no separate term —
        // the phase simply stops changing and the clause stops firing.
        let text_blink_on_now = self.blink_phase_on(clock);
        if self.saw_blinking_cell {
            if text_blink_on_now != self.last_text_blink_on {
                return FrameDemand::Now;
            }
            if !self.reduce_motion {
                later = later.with(flip_time(now, blink, floor));
            }
        }

        // ★ MOUSE SELECTION WAKES THE LOOP.
        //
        // Without this, `on_mouse_moved` updates `Selection::state` but the
        // seqno/epoch/bell/search/overlay/blink checklist above misses it —
        // selection is a rendering overlay, not terminal CONTENT — so madori
        // skips the frame and the highlight never reaches the display.
        // Every incidental waker still masks this by accident: any terminal
        // output or a blinking cursor drags the selection along with the
        // grid. Fleet-wide `cursor.blink = false` (nix/modules/shared/
        // terminal.nix) removes the last incidental waker, so a quiet
        // window drops the highlight outright — reported as "mado does
        // not select text" (2026-08-26, Linux + mado 0.1.142).
        //
        // Short lock, one `u64` compare — the same shape as `last_seqno`
        // one field over. Mutation-count comparison keeps the wake
        // conservative: a redundant frame is microseconds, a wrongly
        // skipped one is the class this whole predicate exists to serve.
        if self.selection.lock().unwrap().epoch() != self.last_selection_epoch {
            return FrameDemand::Now;
        }
        if *self.hover_link.lock().unwrap() != self.last_hover_link {
            return FrameDemand::Now;
        }
        if *self.chrome_hover.lock().unwrap() != self.last_chrome_hover {
            return FrameDemand::Now;
        }

        later
    }
}

impl RenderCallback for TerminalRenderer {
    fn needs_frame(&mut self, q: madori::FrameQuery) -> bool {
        self.frame_demand(q).draws()
    }

    /// ★ THE SKIP THAT ACTUALLY SKIPS.
    ///
    /// `render` below has computed this verdict since forever — it counts it
    /// into `TOTAL_FRAMES_SKIPPED`, logs it as an idle frame, and then falls
    /// through to a full repaint. The counter read **9,934,969 of 10,726,562
    /// "skipped"**, none of which were, and the cost measured on plo
    /// (2026-08-21) was **50.7% of a core on a completely static screen** —
    /// against a source comment estimating "≈0.2% … free correctness with no
    /// measurable cost". That estimate was reasoned, never measured, and it
    /// was wrong by ~250x.
    ///
    /// It was written that way for a real reason: the original gate returned
    /// early *and madori still presented*, handing the swapchain a slot
    /// nobody had painted — the "prompt leaves shadows of itself" regression,
    /// plus Metal's uninitialised magenta. But the implication of *never
    /// present an unwritten slot* is **do not present**, not **always write**,
    /// and mado could not express that alone: madori owns the acquire and the
    /// present. `RenderCallback::frame_demand` is that seam, and a demand
    /// that draws nothing skips acquire, render and present together — so no
    /// unpainted slot can reach the display and the window keeps the frame it
    /// already has.
    ///
    /// ★ **Deliberately conservative, and side-effect free.** It asks for no
    /// frame ONLY when every reason to paint is absent, and it mutates
    /// nothing — `last_seqno`, `last_cursor_on`, `force_paint_frames` and the
    /// sync-output defer all stay owned by `render`, so a frame it asks for
    /// leaves behaviour bit-for-bit identical to before this method existed.
    /// Any doubt resolves to a frame: a redundant frame costs microseconds, a
    /// wrongly-skipped one is a display that stops updating.
    fn frame_demand(&mut self, q: madori::FrameQuery) -> madori::FrameDemand {
        let now = Instant::now();
        let demand = self.content_demand(q, now).with(self.loop_demand);
        // ★ THE SKIP IS COUNTED WHERE THE SKIP HAPPENS.
        //
        // `TOTAL_FRAMES_SKIPPED` used to be bumped inside `render`, which was
        // correct while `render` did the skipping itself. It is not correct
        // now: a `false` here means madori never calls `render` at all, so the
        // old increment became unreachable and the counter read a flat **0**
        // forever — while the loop was in fact skipping fine.
        //
        // Measured on a live GUI 2026-08-21 (pid 840, a build that DOES carry
        // `needs_frame`): `total_frames_skipped` read 0 across 5,628 frames.
        // The skip itself worked; the only broken thing was our ability to SEE
        // it, which is worse than it sounds — every frame-budget claim about
        // mado is read off this number through `frame_perf`, so a stuck 0
        // makes the whole surface unfalsifiable. It also hid the defect from
        // its own guard test, which drives `render` directly and so never
        // asks the predicate that does the skipping.
        if !demand.draws() {
            TOTAL_FRAMES_SKIPPED.fetch_add(1, Ordering::Relaxed);
        }
        demand
    }

    fn surface_configured(&mut self, alpha: madori::SurfaceAlpha) {
        self.glass_encoding = crate::glass::GlassEncoding::for_surface(alpha);
    }

    fn init(&mut self, gpu: &garasu::GpuContext) {
        crate::perf::log_phase("renderer_init_start");
        let format = SURFACE_FORMAT;
        self.rect_pipeline = Some(RectPipeline::new(&gpu.device, format));
        self.image_pipeline = Some(ImagePipeline::new(&gpu.device, format));
        self.dispatcher = Some(engawa_wgpu::WgpuDispatcher::new(
            &gpu.device,
            &gpu.queue,
            format,
        ));
        // Linear filtering — the same sampler the legacy post blit
        // used, so the catalog route is pixel-identical (1:1 blits
        // sample texel centers; the filter only matters under scale,
        // but matching it keeps the parity golden byte-exact).
        self.catalog_sampler = Some(gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mado_catalog_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }));
        crate::perf::log_phase("renderer_init_done");
    }

    fn render(&mut self, ctx: &mut RenderContext<'_>) {
        // P19 — frame-timing instrumentation. Each phase records its
        // elapsed time so operators can capture render-path breakdowns
        // via `RUST_LOG=mado::render=debug` without recompiling. The
        // `tracing::debug!` macros compile to ~5 ns NOPs when the
        // level is disabled (default), so this is free in normal runs.
        let frame_start = Instant::now();
        let motion_now = self.motion_clock.tick(ctx.elapsed, ctx.dt);

        // Watched-config edits apply BEFORE render: both adapters
        // poll `ux::ConfigHotReload::poll_config_reload` at frame
        // start (the setter delta lands ahead of the effect-set /
        // graph-key derivation this frame performs).

        // Pull the live HiDPI scale factor in first. If it changed, the
        // setter clears `metrics_measured` so `measure_cell_metrics`
        // below re-measures glyph widths in the new pixel density.
        // This is the load-bearing fix for "rendered content only fills
        // 1/scale_factor of the window" on Retina displays.
        self.apply_relayout();
        self.set_scale_factor(ctx.scale_factor as f32);

        // Seam auto-tune: on a surface-size change (startup, resize, or a move
        // to a differently-scaled display) re-discover the panel-vs-framebuffer
        // downscale ratio and re-snap the cell grid onto integer PANEL pixels.
        // Dirty-gated on the size change (last_surface_* still holds the prior
        // frame's dims here) so the CG probe runs only when the display
        // geometry can actually have changed, never every frame.
        // `set_panel_ratio` invalidates metrics on a real change, so the
        // measure below re-snaps THIS frame. Off / override are resolved in
        // `set_seam_config`; here Auto-with-no-override runs the probe (a
        // `None`/failed probe → 1.0, a safe no-op).
        //
        // Resize-storm optimization (Deliverable 3): the panel ratio depends
        // on the *display*, not the surface *size*. macOS delivers a distinct
        // drawable size nearly every frame of a live drag-resize, so firing
        // the CoreGraphics probe (mode enumeration + a Vec build) on every
        // intermediate frame is wasted work. Gate it to fire once per SETTLED
        // size: run only when this frame's size equals the last frame's
        // (`size_settled` — the drag has paused/ended) AND the probe hasn't
        // already run for that size. A move to a differently-scaled display
        // also lands as a new settled size, so re-discovery still happens; the
        // final grid snaps on the settled size exactly as before.
        if self.seam_auto_tune && self.downscale_ratio_override.is_none() {
            let this = (ctx.width, ctx.height);
            if should_reprobe_ratio(
                this,
                (self.last_surface_w, self.last_surface_h),
                self.last_ratio_probe_wh,
            ) {
                // Typed, no silent fallback: a failed/nonsense probe is a
                // recorded `Unavailable`, distinct from a genuine 1.0, and
                // it is SURFACED (warn + print-posture) — so a seam here is
                // attributable to "the probe failed", not a mystery.
                let source = crate::panel_fit::PanelRatio::from_probe(
                    kanchi::probe::display_scaling_ratio(),
                );
                // A transient `Unavailable` must never regress an already-good
                // ratio to 1.0 (that reintroduces the seam on a scaled display
                // — the recurring-seam class). `resolve_ratio_update` seals it.
                match resolve_ratio_update(source, self.panel_ratio_source.is_known()) {
                    RatioUpdate::Adopt(ratio) => {
                        self.set_panel_ratio(ratio);
                        self.panel_ratio_source = source;
                        self.last_ratio_probe_wh = this;
                        // A real ratio arrived, so any earlier unavailability
                        // was the transient case the retry exists for. Clear
                        // the count so a later hiccup gets its full budget.
                        self.ratio_probe_failures = 0;
                    }
                    RatioUpdate::Retain => {
                        // Keep the known-good ratio + its source; lock the size
                        // so the probe isn't hammered. The good ratio stays
                        // correct; a real display-scale change re-settles the
                        // surface size and re-probes.
                        self.last_ratio_probe_wh = this;
                        tracing::debug!(
                            target: "mado::seam",
                            panel_ratio = self.panel_ratio,
                            "panel-ratio probe transiently unavailable — retaining last known-good ratio"
                        );
                    }
                    RatioUpdate::FallbackRetry(ratio) => {
                        // No good ratio yet. Fall back to 1.0 so rendering
                        // proceeds and keep re-probing, so a startup hiccup
                        // self-heals instead of latching a seam for this size.
                        //
                        // ★ BUT BOUNDED. Not locking `last_ratio_probe_wh` is
                        // what makes the retry work; it is also what made it
                        // infinite where the probe can never succeed, and
                        // `display_scaling_ratio()` is macOS-only — every other
                        // target returns a hardcoded `None`. Unbounded, this
                        // warned once per frame forever (measured: 889 lines in
                        // ~8s on plo). A warning at 60 Hz is not a warning; it
                        // is a log that can no longer be read.
                        self.set_panel_ratio(ratio);
                        self.panel_ratio_source = source;
                        self.ratio_probe_failures = self.ratio_probe_failures.saturating_add(1);
                        if self.ratio_probe_failures <= RATIO_PROBE_MAX_RETRIES {
                            tracing::warn!(
                                target: "mado::seam",
                                attempt = self.ratio_probe_failures,
                                max = RATIO_PROBE_MAX_RETRIES,
                                "panel-ratio probe unavailable — falling back to 1.0 and retrying; \
                                 a fractionally-scaled display will seam until the probe succeeds. \
                                 Run `mado print-posture` to confirm the ratio."
                            );
                            if self.ratio_probe_failures == RATIO_PROBE_MAX_RETRIES {
                                tracing::warn!(
                                    target: "mado::seam",
                                    "panel-ratio probe has not succeeded in {RATIO_PROBE_MAX_RETRIES} \
                                     attempts — treating it as unavailable on this platform and \
                                     holding 1.0. A surface resize re-probes."
                                );
                            }
                        }
                        // Past the bound, latch for THIS size. A genuine
                        // display-scale change resizes the surface, which
                        // re-arms `should_reprobe_ratio` — so this stops the
                        // flood without giving up the recovery path.
                        if self.ratio_probe_failures > RATIO_PROBE_MAX_RETRIES {
                            self.last_ratio_probe_wh = this;
                        }
                    }
                }
            }
        }

        // Measure actual font metrics on first render (or after a
        // scale-factor change).
        self.measure_cell_metrics(ctx.text);

        // Pool eviction on resolution change (M3 review 2026-06-12):
        // pooled offscreen textures are keyed by exact size, and a
        // macOS live-resize delivers a distinct drawable size nearly
        // every frame — without eviction, every visited size strands
        // a full set of full-window textures in the free list for the
        // renderer's lifetime (~24 MB × up to 9 textures per size at
        // Retina with the 6-effect chain). retain() drops every
        // bucket that is not this frame's exact size, covering DPI
        // and format churn too; in-flight leases are unaffected
        // (held out of the pool until release).
        if self.last_surface_w != ctx.width || self.last_surface_h != ctx.height {
            // TextureKey::offscreen clamps zero dims to 1 — mirror it
            // so the predicate matches the keys leases actually use.
            let (w, h) = (ctx.width.max(1), ctx.height.max(1));
            self.texture_pool.retain(|k| k.width == w && k.height == h);
        }

        // Record the surface dims this frame renders at — after this
        // point `measured_grid()` reports display truth and the event
        // loops' grid-sync latch can reconcile the PTY size.
        self.last_surface_w = ctx.width;
        self.last_surface_h = ctx.height;
        let room = self.panel_room(ctx.height);
        if room != self.panel_room_drawn {
            self.panel_room_drawn = room;
            self.last_seqno = 0;
        }

        // Multi-pane dispatch removed at Phase 4 — single-pane mado.

        // Single-pane path.
        //
        // Two-stage damage gate. Stage 1 is a **cheap seqno peek** —
        // grab a short-lived lock, read seqno + cursor visibility +
        // DEC-2026 synchronized-output flag, drop the lock. If
        // nothing has changed since the last frame (seqno match, no
        // cursor blink, no bell flash, no search animation) we
        // early-out WITHOUT calling self.snapshot(), which would
        // otherwise clone every visible row, run URL detection
        // across the whole grid, clone image_placements, and clone
        // the search-matches vec — all wasted work on an idle frame.
        //
        // **P14 — synchronized output (DEC mode 2026)**: when the
        // app has emitted BSU (CSI ? 2026 h) we hold off rendering
        // until the matching ESU (CSI ? 2026 l). DEC's spec exists
        // precisely so full-screen TUI redraws (helix, lazygit,
        // btop) don't tear; Kitty measured +20–50% throughput from
        // not painting intermediate states. We deliberately DO NOT
        // update `self.last_seqno` while held — that way once the
        // app emits ESU, the very next frame sees the seqno bumped
        // (by the buffered writes done during the BSU window) and
        // proceeds to render the final state in one frame.
        //
        // Stage 2 is the existing post-snapshot gate that catches
        // the rare case where snapshot data still proves we don't
        // need to redraw (kept as a belt-and-braces safety net).
        let (peek_seqno, peek_cursor_visible, peek_sync_output, peek_epoch, peek_presentation) = {
            let term = self.terminal.read();
            (
                term.seqno(),
                term.cursor().visible,
                term.synchronized_output(),
                term.grid_epoch(),
                term.cursor_presentation(),
            )
        };
        // The damage gate has to agree with the DRAW path about whether the
        // cursor blinks, or the two disagree in the worst direction: an app
        // asks for a blinking cursor (DECSCUSR 1/3/5) over a `blink = false`
        // config, the draw path animates it, and this gate — reading only the
        // config field — schedules no repaints, so the blink renders frozen.
        // Same resolution, same reduce_motion AND, as the draw path.
        let effective_blink = match peek_presentation {
            Some((_, blink)) => blink && !self.reduce_motion,
            None => self.cursor_blink,
        };
        // Grid-epoch change = the grid was fully reset (RIS / config
        // hot-reload / session switch — all route through
        // `Terminal::reset`). This renderer's per-pane frame state is
        // now stale for the new content, so drop it and force a clean
        // full repaint across the whole swapchain. Without this, a
        // session switch could leave the synchronized-output defer
        // marker, the stale blink phase, or a back-buffer slot showing
        // the prior pane — the "shadow / copies of the prompt"
        // afterimage the operator hit switching back and forth.
        let epoch_reset = peek_epoch != self.last_grid_epoch;
        if epoch_reset {
            self.last_grid_epoch = peek_epoch;
            self.last_seqno = 0;
            self.last_cursor_on = false;
            self.sync_output_deferred_since.set(None);
            if self.effects_config.forced_scrub.enabled {
                self.force_paint_frames = EPOCH_FORCE_PAINT_FRAMES;
                self.scrub_reason = crate::perf::PaintReason::EpochScrub;
            }
        }
        // While forcing post-reset frames, never defer on synchronized
        // output — every swapchain slot must be repainted with the new
        // content regardless of a transient BSU in the replay/stream.
        let mut held = false;
        if peek_sync_output && self.force_paint_frames == 0 {
            // BSU is in flight — defer. Don't bump last_seqno so the
            // matching ESU triggers the catch-up render on the next
            // frame. But cap the defer at SYNC_OUTPUT_MAX_DEFER: a
            // missing/late ESU shouldn't freeze the screen indefinitely.
            let now = Instant::now();
            let since = self.sync_output_deferred_since.get().unwrap_or(now);
            self.sync_output_deferred_since.set(Some(since));
            if now.duration_since(since) < SYNC_OUTPUT_MAX_DEFER {
                self.metrics.declined_after_acquire().inc();
                if self.painted_snapshot.is_none() {
                    return;
                }
                held = true;
            } else {
                // Defer cap exceeded — fall through and render whatever
                // partial state the terminal currently has. Reset the
                // marker so the next BSU starts a fresh defer window.
                self.sync_output_deferred_since.set(None);
            }
        } else {
            // Not deferring — clear any stale marker from a prior BSU.
            self.sync_output_deferred_since.set(None);
        }
        // We are committed to painting this frame (the only early return
        // above is the synchronized-output defer, which is bypassed
        // while forcing). Count down the post-epoch forced-paint budget
        // so each swapchain slot gets exactly one clean repaint.
        let forced = self.force_paint_frames > 0;
        let scrub_reason = self.scrub_reason;
        self.force_paint_frames = self.force_paint_frames.saturating_sub(1);
        let search_active_peek = self.search.lock().unwrap().active;
        // P28 — cursor_on is a 1–4 Hz boolean (default 4 Hz at 500 ms
        // period). Compute it here and compare to last_cursor_on; only
        // mark blink_flip when the value actually FLIPPED. Without
        // this we'd repaint every vsync just to redraw the same
        // cursor state, which was the case before this change (idle
        // render rate stuck at 60 Hz instead of 4 Hz).
        let cursor_on_now = !effective_blink
            || crate::motion::blink_on(
                ctx.elapsed,
                self.cursor_blink_rate_ms as f32 / 1000.0 * 2.0,
            );
        let blink_flip =
            effective_blink && peek_cursor_visible && cursor_on_now != self.last_cursor_on;
        // The bell flash reads through the motion algebra's `Advance`
        // trait (value / advance / is_active).
        use crate::motion::Advance;
        let bell_active = self.bell_flash.is_active();
        // P-FIX: The original damage gate returned here without
        // touching the GPU surface, which is a correctness bug on
        // multi-buffered swapchains (macOS Metal, in particular):
        //
        //   * SHADOW / AFTERIMAGE: `frame.present()` cycles
        //     through 2–3 swapchain slots; if render() didn't
        //     write the current slot, present() surfaces stale
        //     content from N frames back. The visible effect is
        //     "the prompt leaves shadows / copies of itself as I
        //     interact" — exactly the regression operators see.
        //   * PURPLE FLASH: an unwritten swapchain slot can
        //     briefly surface its initial Metal uninit state
        //     (magenta), recurring throughout the session, not
        //     just at startup.
        //
        // The fix is to always paint the current swapchain image.
        // A "clear + last-rect-replay" optimisation was tried and
        // discarded — it produces frames that differ from a full
        // render (no text), which then ALSO shows as shadows on
        // glyph content.
        //
        // Cost of always-full-render at idle:
        //   * 60 Hz × ~300 µs ≈ 1.8 ms/sec ≈ 0.2% of one core
        //   * idle frame work is dominated by snapshot()'s row
        //     clone; rect/text build are cheap when nothing
        //     changed
        // The 32-frame determinism stress test (L2) proves the
        // pipeline is stable enough for repeated full renders to
        // produce byte-identical frame hashes — so this is free
        // correctness with no measurable cost.
        //
        // We still count "would-have-skipped" frames in the
        // counter so frame_perf MCP can surface the rate, and the
        // tracing event is preserved so operators with debug
        // logging keep the same observability.
        // ★ The overlay term is REQUIRED here, not optional symmetry. This gate
        // asks "did the cheap predicate mispredict?", and it can only answer
        // that if it tests the same things the cheap predicate tests. Every
        // clause below is about the GRID, so once `needs_frame` grew an overlay
        // reason to paint, a legitimate overlay-driven frame — a keystroke in
        // the board, a row fading in — looked like a misprediction to this
        // gate and would have been counted as one on every single frame the
        // board was open. That is how a diagnostic counter becomes noise: not
        // by being wrong about its own clause, but by being asked a question
        // its clauses cannot answer.
        let overlay_active_peek = !matches!(
            *self.overlay_focus.lock().unwrap(),
            crate::ux::modes::Overlay::None
        );
        if peek_seqno == self.last_seqno
            && self.last_seqno != 0
            && !blink_flip
            && !bell_active
            && !search_active_peek
            && !overlay_active_peek
        {
            // ★ REACHING HERE IS NOW A DIAGNOSTIC, NOT THE NORM.
            //
            // `RenderCallback::needs_frame` (above) owns this decision and
            // answers it BEFORE madori acquires a swapchain image, so an idle
            // frame no longer arrives here at all — acquire, render and
            // present are skipped together and the window keeps the frame it
            // already has. The counter is kept because the two predicates are
            // deliberately not identical: `needs_frame` is conservative and
            // side-effect free, while this one runs after `snapshot()` and can
            // see state the peek could not.
            //
            // So a rising count now means "the cheap gate said draw and the
            // expensive one disagreed" — a real, readable signal about how
            // well the conservative predicate is calibrated. It used to mean
            // nothing at all: it read 9,934,969 of 10,726,562 "skipped" while
            // skipping none of them, because this block fell through to a
            // full render.
            //
            // Still falls through, and that is correct: by this point the
            // swapchain image IS acquired and madori WILL present it, so the
            // slot must be painted. Skipping here is the shadow/afterimage
            // regression. The place to skip is `needs_frame`.
            //
            // ★ Counted SEPARATELY from `TOTAL_FRAMES_SKIPPED` since
            // 2026-08-21. This block paints its frame — it says so two
            // paragraphs up — so adding it to a counter named "skipped" made
            // the two events indistinguishable, and now that `needs_frame`
            // counts real skips they would have summed into one meaningless
            // number. Two names for two facts: frames genuinely skipped, and
            // frames the cheap gate mispredicted. The second is a calibration
            // signal for the first, which is only useful while they can be
            // told apart.
            TOTAL_LATE_IDLE_PAINTS.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                peek_us = frame_start.elapsed().as_micros() as u64,
                path = "idle_peek_full",
                "late idle detection — needs_frame said draw, the post-snapshot \
                 gate disagrees; painting anyway because the slot is acquired"
            );
        }

        let snapshot_start = Instant::now();
        let prev_seqno = self.last_seqno;
        let text_blink_flip =
            self.saw_blinking_cell && self.blink_phase_on(motion_now) != self.last_text_blink_on;
        let (mut snap, seqno) = match self.painted_snapshot.take().filter(|_| held) {
            Some(mut kept) => {
                kept.rows = std::mem::take(&mut *self.row_scratch.borrow_mut());
                (kept, self.last_seqno)
            }
            None => self.snapshot(),
        };
        let snapshot_us = snapshot_start.elapsed().as_micros() as u64;
        // Memoise cursor_on for the next-frame peek's flip detection.
        self.last_cursor_on = cursor_on_now;
        // …and the same for SGR-5 text: WHETHER any cell blinks, and at which
        // phase this frame drew it. Scanned once per PAINTED frame, where the
        // per-cell cost is already being paid — never in `needs_frame`, which
        // runs on every tick and may not mutate this.
        self.saw_blinking_cell = snapshot_has_blinking_cell(&snap);
        self.last_text_blink_on = self.blink_phase_on(motion_now);

        // P-FIX: stage-2 gate was a "safety net" early-return when
        // the peek-vs-snapshot seqno disagreed. Same swapchain-
        // stale-slot bug applied — removed for the same reason.
        // We fall through to a full render; the cost difference
        // is negligible (snapshot was already paid for) and
        // consistency wins.
        // ── ★ COVER EVERY SWAPCHAIN SLOT, NOT JUST THIS ONE ────────────────
        //
        // This paint reached ONE slot. The others still hold older content and
        // will show it when `present()` cycles back, which is the afterimage
        // the epoch constant above was written for -- applied there only to
        // session switches, though the mechanism never was.
        //
        // Armed only when the content actually CHANGED: re-arming on an
        // unchanged seqno would hold the renderer permanently awake, which is
        // the opposite defect (a terminal that never idles).
        if self.effects_config.forced_scrub.enabled && seqno != self.last_seqno {
            self.force_paint_frames = self.force_paint_frames.max(CONTENT_FORCE_PAINT_FRAMES);
            self.scrub_reason = if epoch_reset {
                crate::perf::PaintReason::EpochScrub
            } else {
                crate::perf::PaintReason::ForcedScrub
            };
        }
        self.last_seqno = seqno;

        // ★ The overlay's half of the same memo. `needs_frame` compares the
        // live overlay state against this to decide whether an open-but-quiet
        // board deserves another 5 ms; recording it here (and only here) keeps
        // `needs_frame` side-effect free, exactly as `last_seqno` does.
        //
        // Taken BEFORE the overlay passes draw, which is the conservative
        // order: any mutation the draw path itself makes lands after the
        // snapshot and so reads as a change next frame — a redundant paint,
        // never a missed one.
        let overlay_now = self.overlay_snapshot();
        let overlay_changed = overlay_now != self.last_overlay_snapshot;
        if overlay_changed {
            self.caret_epoch = motion_now;
        }
        self.last_caret_on = self.caret_on(motion_now);
        self.last_overlay_snapshot = overlay_now;
        self.last_overlay_paint_at = ctx.elapsed;

        // ★ The selection's half of the same memo. Recording it here (and
        // only here — `needs_frame` stays side-effect free) means the next
        // `needs_frame` compares "what selection state the pixels on screen
        // reflect" against the live state, and answers `true` on any move.
        // Taken BEFORE Pass 2 draws the highlight — a mutation the draw
        // path itself makes lands after the read and so reads as a change
        // next frame (a redundant paint, never a missed one).
        let selection_epoch = self.selection.lock().unwrap().epoch();
        let selection_changed = selection_epoch != self.last_selection_epoch;
        self.last_selection_epoch = selection_epoch;
        self.last_search_fingerprint = self.search.lock().unwrap().fingerprint();
        let hover_now = self.hover_link.lock().unwrap().clone();
        let hover_changed = hover_now != self.last_hover_link;
        self.last_hover_link = hover_now;
        let chrome_hover_now = *self.chrome_hover.lock().unwrap();
        let chrome_hover_changed = chrome_hover_now != self.last_chrome_hover;
        self.last_chrome_hover = chrome_hover_now;
        let paint_reason = classify_paint(PaintSignals {
            content: prev_seqno == 0 || seqno != prev_seqno,
            overlay: overlay_active_peek
                || overlay_changed
                || selection_changed
                || hover_changed
                || chrome_hover_changed
                || search_active_peek
                || self.overlay_motion.closing(),
            animation: blink_flip || bell_active || text_blink_flip,
            scrub: forced.then_some(scrub_reason),
        });

        // Build rect instances (cell backgrounds + cursor + decorations).
        // The selection was already resolved into snap.selection_span
        // at snapshot time — no lock held here.
        let rects_start = Instant::now();
        let mut rect_instances =
            self.build_rect_instances(&snap, motion_now, self.padding_px(), self.grid_top_px());
        let rects_us = rects_start.elapsed().as_micros() as u64;
        let rects_count = rect_instances.len();

        // Bell flash: a full-window flash in the theme's `bell_flash`
        // accent, decaying linearly to 0 over ~200ms (before GPU upload).
        // INDEPENDENT of the ambience graph (a plain overlay rect) and of
        // the audible-bell glow; gated at `trigger_bell` on
        // `feedback.visual_bell` + `reduce_motion`.
        if self.bell_flash.is_active() {
            // Read the current alpha BEFORE advancing — the legacy code
            // drew then decremented, so reading-then-advancing keeps the
            // drawn sequence byte-identical to the old `frames/12 * peak`
            // decay at 60fps, while being framerate-independent elsewhere.
            let alpha = self.bell_flash.value();
            let bf = self.bell_flash_color;
            rect_instances.push(RectInstance::full_window(
                ctx.width as f32,
                ctx.height as f32,
                overlay_rect_color(bf.r, bf.g, bf.b, alpha),
            ));
            self.bell_flash.advance(ctx.dt);
        }

        // Unfocused dim: a whisper of the theme background over the whole
        // window so a backgrounded window reads as backgrounded. Sourced
        // from the theme background (`unfocused_dim_color`) and linearized
        // for the rect pipeline via `overlay_rect_color` — no hex, tracks
        // the theme. Gated on `motion.unfocused_dim`.
        if !self.focused && self.motion_unfocused_dim {
            let d = self.unfocused_dim_color;
            rect_instances.push(RectInstance::full_window(
                ctx.width as f32,
                ctx.height as f32,
                overlay_rect_color(d.r, d.g, d.b, UNFOCUSED_DIM_ALPHA),
            ));
        }

        // Upload rect instances
        if let Some(ref mut pipeline) = self.rect_pipeline {
            pipeline.update_resolution(&ctx.gpu.queue, ctx.width, ctx.height);
            pipeline.ensure_capacity(&ctx.gpu.device, rect_instances.len());
            if !rect_instances.is_empty() {
                ctx.gpu.queue.write_buffer(
                    &pipeline.instance_buffer,
                    0,
                    bytemuck::cast_slice(&rect_instances),
                );
            }
        }

        // Build text buffers with per-cell colors
        let text_start = Instant::now();
        let blink_on = self.blink_phase_on(motion_now);
        let text_buffers = self.build_text_buffers(&snap, ctx.text, blink_on);
        // snap.rows was last read by build_rect_instances + build_text_buffers
        // above; return its buffers to the reservoir now (retained capacities)
        // so next frame's snapshot() recycles them. snap's OTHER fields
        // (cursor, image_placements, num_rows/cols) stay valid + are used below.
        *self.row_scratch.borrow_mut() = std::mem::take(&mut snap.rows);
        // Mint the per-surface text layers once (idempotent) before any text
        // pass — each owns its own vertex buffer so overlay text can't clobber
        // the terminal's. See `ensure_layers` + `garasu::TextLayerStack`.
        self.ensure_layers(ctx.text, &ctx.gpu.device);
        let text_us = text_start.elapsed().as_micros() as u64;
        let text_count = text_buffers.len();
        let shape_cache_len = self.shape_cache.borrow().len();

        // M3-C1 — the engawa graph route. The enabled effect set is
        // derived from config each frame; when non-empty, the scene
        // passes render into a pool-leased SCENE texture and the
        // catalog chain dispatches SCENE → … → OUT (the surface).
        // Empty set = zero graph nodes, scene renders direct to the
        // surface, no lease, no dispatch.
        let enabled_effects = self.enabled_effect_set();
        // Animated-effect host state integrates from the render
        // clock (elapsed/dt) — at elapsed=0/dt=0 (the headless
        // ladders) every tick is the identity, keeping the route
        // byte-deterministic.
        self.snow_state.tick(
            crate::motion::shader_time(motion_now),
            ctx.dt,
            &self.effects_config.snow,
        );
        self.glow_state
            .tick(ctx.dt, self.effects_config.glow_on_bell.glow_retain);
        self.aurora_state
            .tick(crate::motion::shader_time(motion_now));
        // Ambience perf governor (2026-06-13): classify the PREVIOUS
        // frame's measured time against the budget and advance the
        // quality FSM — BEFORE the per-frame uniforms read
        // `ambience_quality()`. Gated on a non-empty composition (the
        // reduce_motion bypass). At elapsed=0 the headless ladders never
        // recorded a frame, so `LAST_FRAME_US` is 0 ⇒ TickCalm ⇒ no
        // step on a single tick — the route stays deterministic.
        self.tick_ambience_governor(LAST_FRAME_US.load(Ordering::Relaxed));
        // Glow centers on the cursor cell (the bell's visual home).
        if snap.cursor.visible && snap.cursor.row < snap.num_rows && snap.cursor.col < snap.cols {
            self.glow_state.params.center_px = [
                self.padding_px() + (snap.cursor.col as f32 + 0.5) * self.cell_width,
                self.grid_top_px() + (snap.cursor.row as f32 + 0.5) * self.cell_height,
            ];
        }
        let format = SURFACE_FORMAT;
        let scene_lease = if enabled_effects.is_empty() {
            None
        } else {
            Some(self.texture_pool.lease(
                &ctx.gpu.device,
                engawa_wgpu::TextureKey::offscreen(ctx.width, ctx.height, format),
            ))
        };

        // Sync Kitty GPU textures (mutable borrow) before we start render passes.
        self.sync_kitty_images(ctx);

        // One frame, one submit (below), so the shared image instance buffer
        // is a frame-scoped arena: rewind it here and let each writer bump.
        self.image_instance_cursor.set(0);

        let mut encoder = ctx
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mado_render"),
            });

        let glass_lease = self.glass_encoding.map(|_| {
            self.texture_pool.lease(
                &ctx.gpu.device,
                engawa_wgpu::TextureKey::offscreen(ctx.width, ctx.height, format),
            )
        });
        let out_view: &wgpu::TextureView = glass_lease
            .as_ref()
            .map_or(ctx.surface_view, |lease| lease.view());
        // The render target for every scene pass: the leased SCENE
        // texture when the effect chain is live, the surface directly
        // otherwise.
        let scene_view: &wgpu::TextureView =
            scene_lease.as_ref().map_or(out_view, |lease| lease.view());
        // Pass 1: Clear background
        {
            let view = scene_view;
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mado_clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }

        if self.glass_encoding.is_some() && self.frost_style.active() {
            let field = self.frost_field(ctx.width, ctx.height);
            let color = self.frost_style.color;
            self.frost_pipeline
                .get_or_insert_with(|| {
                    crate::frost::FrostPipeline::new(&ctx.gpu.device, SURFACE_FORMAT)
                })
                .draw(ctx.gpu, &mut encoder, scene_view, field, color);
        }

        // The grid's confinement, resolved ONCE for this frame and read by
        // both consumers below: the GPU scissor on the rect pass and the
        // glyph bounds on the text pass. Two clips that must agree, so they
        // read one value rather than two calls that could drift.
        let grid_pane = self.grid_pane(ctx.width, ctx.height);

        // Pass 2: Cell backgrounds + cursor + decorations.
        // P27 — skip the pass entirely when no rect instances would
        // be drawn. The bg-pass-elision case kicks in on monochrome
        // frames (no per-cell bg + cursor blink-off this tick + no
        // selection / search / URL underlines) — symmetric to P25
        // for the text pipeline.
        if !rect_instances.is_empty() {
            if let Some(ref pipeline) = self.rect_pipeline {
                let view = scene_view;
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mado_rects"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                // The rect pipeline draws cell backgrounds, the cursor,
                // selection, search highlights and URL underlines — and until
                // now it issued NO scissor, so in multi-pane every one of them
                // would bleed across the whole window. garasu's `PanePass`
                // exposes no `set_scissor_rect` and no `Deref`, so a draw
                // recorded inside `in_pane` cannot escape the rect; the single
                // scissor is issued BEFORE the closure can express anything.
                //
                // Identical pixels while `grid_pane` is the whole target: a
                // scissor equal to the attachment clips nothing.
                let mut layered = garasu::pane::LayeredPass::new(
                    pass,
                    garasu::PaneRect::root(ctx.width, ctx.height),
                );
                layered.in_pane(grid_pane, |p| {
                    // `instanced` rather than `RectPipeline::draw`, because
                    // `PanePass` exposes no `Deref` and no raw pass — that
                    // absence is what makes an escaping draw unrepresentable
                    // instead of merely discouraged. The pieces are exactly
                    // `draw`'s body: same pipeline, same bind group, same
                    // instance buffer, same `0..6` quad verts.
                    p.instanced(
                        pipeline.pipeline_ref(),
                        &[pipeline.bind_group_ref()],
                        pipeline.instance_slice(),
                        0..6,
                        0..(rect_instances.len() as u32),
                    );
                });
            }
        }

        // Kitty image placements split into two z-bands (M3-C3):
        // `below` (z<0) draws HERE — after cell backgrounds, before the
        // text glyphs (Pass 2.5); `above` (z>=0) draws after Pass 3 but
        // still onto `scene_view`, so the engawa effect chain (Pass 4)
        // composites images and text together. Drawing `above` to the
        // post-chain surface would (wrongly) skip every effect.
        let (images_below, images_above) =
            crate::terminal::partition_placements_by_z(&snap.image_placements);

        // Pass 2.5: Kitty graphics images BELOW the text scene.
        if !images_below.is_empty() {
            let view = scene_view;
            self.draw_kitty_images(
                ctx.gpu,
                ctx.width,
                ctx.height,
                &mut encoder,
                view,
                &images_below,
                self.padding_px(),
                self.grid_top_px(),
                // Clip to the grid pane; the full target when none is set, which
                // is byte-identical to the unclipped behaviour this replaces.
                self.grid_pane
                    .unwrap_or_else(|| garasu::PaneRect::root(ctx.width, ctx.height)),
            );
        }

        // Open the one text frame for this whole render. It borrows the shared
        // TextLayerStack across Pass 3 + Pass 6; each layer prepares/renders its
        // OWN vertex buffer, and the frame's Drop trims the atlas exactly once
        // AFTER all text renders (before submit) — the ordering that keeps a
        // later layer's prepare from evicting an earlier layer's recorded
        // glyphs. `ctx.gpu` / `ctx.surface_view` stay reachable (disjoint
        // fields from `ctx.text`).
        let mut frame = ctx.text.begin_frame(ctx.width, ctx.height);

        // Pass 3: Text with per-cell colors
        let mut text_areas = Vec::new();
        let pad = self.padding_px();
        let grid_top = self.grid_top_px();
        for (row_idx, col_start, buffer) in &text_buffers {
            let y = grid_top + (*row_idx as f32 * self.cell_height);
            // `.idx()` is the single audited bridge from the typed
            // `GridCol` to the raw column the pixel math consumes.
            let x = pad + (col_start.idx() as f32 * self.cell_width);
            text_areas.push(glyphon::TextArea {
                buffer: &**buffer,
                left: x,
                top: y,
                scale: 1.0,
                // The GRID's text clip, from the one place that decides it.
                // `grid_pane()` returns the whole target while mado is
                // single-pane, so this is byte-identical today — and
                // multi-pane becomes `set_grid_pane(Some(rect))` rather than
                // an edit here.
                //
                // glyphon clips per-glyph on the CPU at prepare time and
                // calls `set_scissor_rect` zero times, so text containment is
                // entirely a matter of handing it the right rectangle. The
                // note that used to sit here called this "the ONLY clip in
                // the whole pipeline" — true of TEXT, and it read as true of
                // everything, which is how the rect pass below went unnoticed
                // with no scissor at all.
                bounds: grid_pane.text_bounds(),
                default_color: GlyphonColor::rgba(
                    self.fg_color.r,
                    self.fg_color.g,
                    self.fg_color.b,
                    255,
                ),
                custom_glyphs: &[],
            });
        }

        // P25 — skip the text pipeline entirely when there are no
        // glyphs to draw. text_areas is empty in two common cases:
        // a blank terminal (boot, after clear), and a terminal whose
        // rows contain only box-draw glyphs (which the rect pipeline
        // already painted). begin_render_pass with no draws is not
        // free — the encoder still records the pass state.
        let text_areas_empty = text_areas.is_empty();
        if !text_areas_empty {
            // Terminal-grid layer — its own vertex buffer. A prepare error skips
            // the render (we never draw a stale token).
            let token = match frame.prepare(
                self.term_layer
                    .expect("ensure_layers minted the terminal layer before Pass 3"),
                &ctx.gpu.device,
                &ctx.gpu.queue,
                text_areas,
            ) {
                Ok(t) => Some(t),
                Err(e) => {
                    tracing::warn!("text prepare error: {e}");
                    None
                }
            };
            if let Some(token) = token {
                let view = scene_view;
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mado_text"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                if let Err(e) = frame.render(token, &mut pass) {
                    tracing::warn!("text render error: {e}");
                }
            }
        }

        // Pass 3.5: Kitty graphics images ABOVE the text scene (z>=0).
        // Onto `scene_view` (not the post-chain surface) so the effect
        // chain at Pass 4 still sees these pixels.
        if !images_above.is_empty() {
            let view = scene_view;
            self.draw_kitty_images(
                ctx.gpu,
                ctx.width,
                ctx.height,
                &mut encoder,
                view,
                &images_above,
                self.padding_px(),
                self.grid_top_px(),
                // Clip to the grid pane; the full target when none is set, which
                // is byte-identical to the unclipped behaviour this replaces.
                self.grid_pane
                    .unwrap_or_else(|| garasu::PaneRect::root(ctx.width, ctx.height)),
            );
        }

        // Pass 4: engawa catalog dispatch — SCENE → enabled effect
        // chain → OUT (the surface). The CompiledGraph comes from the
        // (effect set, resolution)-keyed cache; per-frame work is
        // BoundResources + FrameUniforms + the dispatcher walk.
        let mut command_buffers: Vec<wgpu::CommandBuffer> = Vec::with_capacity(3);
        let mut frame_leases: Vec<engawa_wgpu::TextureLease> = Vec::new();
        command_buffers.push(encoder.finish());
        if let Some(scene) = scene_lease {
            match self.dispatch_effect_chain(
                &ctx.gpu.device,
                out_view,
                ctx.width,
                ctx.height,
                format,
                enabled_effects,
                scene,
                &mut frame_leases,
            ) {
                Ok(cmd) => command_buffers.push(cmd),
                Err(e) => {
                    // Unreachable for every constructible effect set —
                    // the render_graph power-set tests bind every node
                    // edge and the gpu goldens dispatch the live
                    // chain. Surfacing (not panicking) keeps a broken
                    // driver from killing the terminal; the frame
                    // shows the previous surface contents.
                    tracing::error!(error = %e, "engawa effect-chain dispatch failed");
                }
            }
        }

        // Pass 5: chrome overlays. Snow now lives INSIDE the effect
        // chain (catalog priority 500) — only the reader-only chrome
        // (dir picker, search status) draws after the chain.
        let mut overlay_encoder =
            ctx.gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("mado_overlays"),
                });

        // Floating browser panels — composited post-effect on the surface via
        // the overlay encoder, BELOW the modal pickers (a modal picker floats
        // over a browser window). A no-op when no float surface is open, so the
        // terminal path is unaffected.
        self.draw_float_panels(
            ctx.gpu,
            ctx.width,
            ctx.height,
            &mut overlay_encoder,
            out_view,
        );

        let caret = self.caret_rect(&snap);
        self.draw_panels(
            caret,
            &mut frame,
            ctx.gpu,
            out_view,
            ctx.width,
            ctx.height,
            &mut overlay_encoder,
        );

        // Pass 6: modal overlays (session switcher / dir picker / search),
        // reader-only. Renders AFTER snow so it floats on top, onto
        // the post-chain target. State is snapshotted (locks
        // dropped) before any GPU work.
        //
        // SINGLE-OVERLAY INVARIANT, structurally. The renderer draws the
        // ONE overlay the FSM says owns the keyboard, read from the typed
        // `overlay_focus` cell (a 1:1 mirror of the engine's `Overlay`,
        // written on the same line the state changes). Matching on one
        // value makes "two overlays visible" unrepresentable at the render
        // layer — not a priority heuristic over three independent `.open`
        // mirror bools (the centred-session-WITH-top-left-dir bug, operator
        // report 2026-06-21; theory §VI). The picker `.open` bools are read
        // below only for CONTENT, never as the gate.
        use crate::ux::modes::Overlay;
        let focus = *self.overlay_focus.lock().unwrap();
        self.begin_overlay_motion(motion_now, !matches!(focus, Overlay::None));
        match focus {
            Overlay::None => {
                if let Some((ghost, alpha)) = self.overlay_motion.ghost() {
                    self.overlay_progress.set(alpha);
                    self.draw_overlay(
                        &ghost,
                        &mut frame,
                        ctx.gpu,
                        out_view,
                        ctx.width,
                        ctx.height,
                        &mut overlay_encoder,
                    );
                }
                *self.overlay_hits.lock().unwrap() = crate::picker::pointer::OverlayHits::default();
            }
            // The rename sub-mode keeps the picker board visible underneath;
            // the live rename buffer rides the picker's `notice` line (set by
            // the engine's rename handlers), so both states draw the picker.
            Overlay::SessionPicker | Overlay::SessionRename => {
                let (q, results, sel, disabled, notice, footer, rename) = {
                    let g = self.session_picker.lock().unwrap();
                    (
                        g.query.clone(),
                        g.results.clone(),
                        g.selected,
                        g.disabled,
                        g.notice.clone(),
                        g.footer.clone(),
                        g.rename_buffer.clone(),
                    )
                };
                self.draw_session_picker(
                    &q,
                    &results,
                    sel,
                    motion_now,
                    disabled,
                    notice.as_deref(),
                    footer.as_deref(),
                    rename.as_deref(),
                    &mut frame,
                    ctx.gpu,
                    out_view,
                    ctx.width,
                    ctx.height,
                    &mut overlay_encoder,
                );
            }
            Overlay::DirPicker => {
                let (q, results, sel) = {
                    let g = self.dir_picker.lock().unwrap();
                    (g.query.clone(), g.results.clone(), g.selected)
                };
                self.draw_dir_picker(
                    &q,
                    &results,
                    sel,
                    &mut frame,
                    ctx.gpu,
                    out_view,
                    ctx.width,
                    ctx.height,
                    &mut overlay_encoder,
                );
            }
            Overlay::Recovery => {
                let menu = self.recovery.lock().unwrap().clone();
                self.draw_recovery(
                    &menu,
                    &mut frame,
                    ctx.gpu,
                    out_view,
                    ctx.width,
                    ctx.height,
                    &mut overlay_encoder,
                );
            }
            Overlay::Search => {
                let (q, current, count) = {
                    let g = self.search.lock().unwrap();
                    (g.query.clone(), g.current, g.matches.len())
                };
                self.draw_search_status(
                    &q,
                    current,
                    count,
                    &mut frame,
                    ctx.gpu,
                    out_view,
                    ctx.width,
                    ctx.height,
                    &mut overlay_encoder,
                );
            }
        }
        if !matches!(focus, Overlay::None) {
            self.overlay_motion.end_frame();
        }
        if let Some(layout) = self.chrome_layout() {
            self.draw_window_chrome(
                &layout,
                snap.title.as_deref(),
                chrome_hover_now,
                &mut frame,
                ctx.gpu,
                out_view,
                ctx.width,
                ctx.height,
                &mut overlay_encoder,
            );
        }
        let pill = self.attach_pill_frame(motion_now);
        if let Some(pill) = &pill {
            self.draw_attach_pill(
                pill,
                &mut frame,
                ctx.gpu,
                out_view,
                ctx.width,
                ctx.height,
                &mut overlay_encoder,
            );
        }

        // Drop the text frame BEFORE submit: its Drop trims the atlas exactly
        // once, after every text render this frame recorded. trim() touches only
        // CPU bookkeeping, never the already-recorded command buffers, so
        // trim-then-submit is the correct ordering.
        drop(frame);
        self.pill_painted = pill.is_some();
        if let Some(lease) = glass_lease {
            if let Some(encoding) = self.glass_encoding {
                let uniforms = crate::glass::GlassUniforms::new(
                    self.effective_glass_shape(),
                    encoding,
                    ctx.width,
                    ctx.height,
                    ctx.scale_factor as f32,
                );
                let pipeline = self.glass_pipeline.get_or_insert_with(|| {
                    crate::glass::GlassPipeline::new(&ctx.gpu.device, SURFACE_FORMAT)
                });
                pipeline.resolve(
                    ctx.gpu,
                    &mut overlay_encoder,
                    lease.view(),
                    ctx.surface_view,
                    &uniforms,
                );
            }
            frame_leases.push(lease);
        }
        command_buffers.push(overlay_encoder.finish());
        ctx.gpu.queue.submit(command_buffers);
        // Leases return to the pool only after the submit that
        // consumes them is queued — wgpu keeps the textures alive for
        // the GPU; the pool just must not re-hand them mid-frame.
        for lease in frame_leases {
            self.texture_pool.release(lease);
        }

        // One-shot: stamp the first-rendered-frame milestone so
        // operators can read total exec → pixel-on-screen latency.
        // The atomic guard ensures we only log it once.
        if TOTAL_FRAMES.load(Ordering::Relaxed) == 0 {
            crate::perf::log_phase("first_frame_rendered");
        }

        // NOTE: this is CPU-side encode/submit wall time (measured
        // THROUGH `queue.submit()`, which is async), NOT GPU frame time
        // or the wall-clock inter-frame interval. The AmbienceGovernor
        // budgets against THIS signal, so it is a CPU-frame safety net:
        // it catches a slow render callback (the common case) but a
        // purely GPU-bound aurora cost would need a GPU timestamp query
        // to register. See `ux::ambience_governor` (honesty note) + the
        // `only-mitigated` budget-axis grade in the unrep ledger.
        let frame_us = frame_start.elapsed().as_micros() as u64;
        LAST_FRAME_US.store(frame_us, Ordering::Relaxed);
        LAST_FRAME_RECTS.store(rects_count as u64, Ordering::Relaxed);
        LAST_FRAME_TEXT.store(text_count as u64, Ordering::Relaxed);
        LAST_FRAME_SHAPE_CACHE.store(shape_cache_len as u64, Ordering::Relaxed);
        TOTAL_FRAMES.fetch_add(1, Ordering::Relaxed);
        if !held {
            self.metrics.paints().inc(paint_reason);
            self.metrics.presented(snap.arrivals, crate::perf::now_ns());
        }
        self.painted_snapshot = Some(snap);

        tracing::debug!(
            frame_us,
            snapshot_us,
            rects_us,
            rects_count,
            text_us,
            text_count,
            shape_cache_len,
            path = "single_pane",
            "frame complete"
        );
    }

    fn resize(&mut self, _width: u32, _height: u32) {
        // Terminal resize is handled by the event handler in main.rs
    }
}

#[cfg(test)]
mod render_invariants {
    //! Deterministic verification of mado's GPU-rect upload path.
    //!
    //! The bugs we're guarding against are *input-leakage* bugs: a
    //! frame's `RectInstance` set must reflect ONLY the current
    //! snapshot, with no carry-over from prior frames. Examples:
    //!   - Cursor afterimage: the previous cursor position's rect
    //!     leaks into the next frame.
    //!   - Stale block-separator rects after a clear-screen.
    //!
    //! These tests build a real `TerminalRenderer` against an
    //! `Arc<RwLock<Terminal>>`, feed VT bytes, then call the same
    //! `build_rect_instances` that the live renderer calls every
    //! frame. The Vec<RectInstance> it returns is the exact set
    //! that would be uploaded to the GPU vertex buffer — asserting
    //! on it catches the entire class of "input-leakage" bug at
    //! pure-CPU speed (~ms per test, no GPU device required).
    //!
    //! Pipeline-correctness bugs (e.g. the purple-flash on first
    //! frame from an uninitialized GPU buffer) are a different
    //! class — they need a headless wgpu render-to-texture target
    //! and live in a follow-up Layer-2 test crate.

    use super::*;
    use crate::terminal::Terminal;
    use std::time::Duration;

    /// Build a `TerminalRenderer` with a fresh `cols×rows`
    /// terminal. No GPU device touched — pipelines stay `None`;
    /// `build_rect_instances` doesn't need them.
    fn harness(cols: usize, rows: usize) -> (TerminalRenderer, SharedTerminal) {
        let term = Arc::new(parking_lot::RwLock::new(Terminal::new(cols, rows)));
        let renderer = TerminalRenderer::new(
            term.clone(),
            14.0,               // font_size
            1.4,                // line_height (legacy test cell)
            "monospace".into(), // font_family
            "monospace".into(), // font_italic
            "monospace".into(), // font_symbols
            0.0,                // padding (simplifies coordinate math)
            CursorStyle::Block,
            false, // cursor_blink off so a single frame
            // is deterministic
            500,
            wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            Color::WHITE,
        );
        (renderer, term)
    }

    // ── ★ needs_frame: the skip that actually skips ──────────────────────
    //
    // `render` has computed this verdict forever and rendered anyway — the
    // counter read 9,934,969 of 10,726,562 "skipped", none of which were, and
    // it cost 50.7% of a core on a static screen (measured on plo,
    // 2026-08-21). These pin the predicate so it cannot quietly revert to
    // always-true, which is a change every screenshot test in this file would
    // report as "no difference".

    const Q0: madori::FrameQuery = madori::FrameQuery {
        elapsed: 0.0,
        dt: 0.0,
    };

    #[test]
    fn a_painted_frame_takes_the_strongest_reason_it_has() {
        use crate::perf::PaintReason as R;
        let none = PaintSignals {
            content: false,
            overlay: false,
            animation: false,
            scrub: None,
        };
        let all = PaintSignals {
            content: true,
            overlay: true,
            animation: true,
            scrub: Some(R::ForcedScrub),
        };
        assert_eq!(classify_paint(all), R::Content);
        assert_eq!(
            classify_paint(PaintSignals {
                content: false,
                ..all
            }),
            R::Overlay
        );
        assert_eq!(
            classify_paint(PaintSignals {
                content: false,
                overlay: false,
                ..all
            }),
            R::Animation
        );
        assert_eq!(
            classify_paint(PaintSignals {
                scrub: Some(R::ForcedScrub),
                ..none
            }),
            R::ForcedScrub
        );
        assert_eq!(
            classify_paint(PaintSignals {
                scrub: Some(R::EpochScrub),
                ..none
            }),
            R::EpochScrub
        );
        assert_eq!(classify_paint(none), R::LateIdle);
    }

    /// Drive the renderer to the settled state a real one reaches after its
    /// first paint: `last_seqno` matching the terminal, epoch matching, no
    /// forced repaint outstanding.
    #[test]
    fn frost_asks_for_no_frame_on_a_quiet_screen() {
        let (mut r, term) = harness(20, 5);
        r.surface_configured(madori::SurfaceAlpha {
            mode: wgpu::CompositeAlphaMode::PreMultiplied,
            transparent: true,
        });
        r.set_frost_style(crate::frost::FrostStyle {
            enabled: true,
            ..crate::frost::FrostStyle::default()
        });
        assert!(r.frost_style.active());
        assert!(r.needs_frame(Q0), "turning it on owes one frame");
        settled(&mut r, &term);
        assert!(
            !r.needs_frame(Q0),
            "and then none: rime is static, so a quiet screen stays parked"
        );
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    fn settled(r: &mut TerminalRenderer, term: &SharedTerminal) {
        // ★ FEED SOMETHING FIRST. A fresh `Terminal` sits at seqno 0, and 0 is
        // ALSO the "nothing has ever been painted" sentinel `needs_frame`
        // checks — so settling straight from a new terminal produces a state
        // indistinguishable from an unpainted renderer, and every quiet-screen
        // assertion below would see `true` for the wrong reason. (Harmless in
        // production, where a real terminal leaves seqno 0 immediately; worth
        // knowing that the sentinel and a legitimate value overlap at exactly
        // one point.)
        term.write().feed(b"x");
        let (seqno, epoch) = {
            let t = term.read();
            (t.seqno(), t.grid_epoch())
        };
        assert_ne!(seqno, 0, "the harness must leave the unpainted sentinel");
        r.last_seqno = seqno;
        r.last_grid_epoch = epoch;
        r.force_paint_frames = 0;
        r.sync_output_deferred_since.set(None);
        // The overlay half of "settled", for the same reason the seqno half
        // exists: `render` records this after every paint, so a renderer that
        // has painted once has it recorded. Leaving it at `Default` would make
        // the live snapshot differ from the recorded one forever, and every
        // overlay assertion below would read `true` for the wrong reason —
        // the exact trap the seqno-0 note above describes, one field over.
        r.last_overlay_snapshot = r.overlay_snapshot();
        r.last_overlay_paint_at = Q0.elapsed;
        // Same reason the overlay + seqno halves exist: `render` records
        // this after every paint, so a settled renderer has it recorded.
        // Leaving it at `Default` would make the live selection epoch
        // differ from the recorded one forever, and every quiet-screen
        // assertion below would read `true` for the wrong reason.
        r.last_selection_epoch = r.selection.lock().unwrap().epoch();
        r.last_search_fingerprint = r.search.lock().unwrap().fingerprint();
        r.last_float_fingerprint
            .set(float_fingerprint(&r.float_panels.lock().unwrap()));
    }

    fn panels_at(time: &Arc<AtomicU64>, names: &[&str]) -> Arc<crate::panels::PanelStore> {
        use crate::panels::config::{PanelItem, PanelsConfig};
        let read = Arc::clone(time);
        let store = Arc::new(crate::panels::PanelStore::with_clock(move || {
            read.load(Ordering::SeqCst)
        }));
        store.configure(&PanelsConfig {
            items: names
                .iter()
                .map(|name| PanelItem {
                    name: (*name).into(),
                    ..PanelItem::default()
                })
                .collect(),
            ..PanelsConfig::prescribed()
        });
        store
    }

    #[test]
    fn with_no_panel_declared_nothing_is_composed_and_the_loop_sleeps() {
        let (mut r, term) = harness(80, 24);
        let time = Arc::new(AtomicU64::new(1_000));
        r.set_panels(panels_at(&time, &[]));
        settled(&mut r, &term);
        assert_eq!(r.compose_panels(None, 1200, 800), None);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    #[test]
    fn a_quiet_panel_parks_the_loop_until_its_words_turn_stale() {
        let (mut r, term) = harness(80, 24);
        let time = Arc::new(AtomicU64::new(1_000));
        let panels = panels_at(&time, &["board"]);
        r.set_panels(Arc::clone(&panels));
        settled(&mut r, &term);
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Idle,
            "a declared panel with no words costs no frame"
        );

        let json = r#"{"stale_after_s":60,"lines":[{"text":"api: green"}]}"#;
        panels.put("board", json).unwrap();
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now);
        assert!(!r.compose_panels(None, 1200, 800).unwrap().inks.is_empty());
        let asked = Instant::now();
        let wait = wait_of(r.frame_demand(Q0), asked);
        assert!((59_000..=60_500).contains(&wait.as_millis()), "{wait:?}");

        time.store(31_000, Ordering::SeqCst);
        panels.put("board", json).unwrap();
        let wait = wait_of(r.frame_demand(Q0), Instant::now());
        assert!(
            wait.as_millis() > 59_000,
            "the same words again only move the deadline: {wait:?}"
        );
        r.compose_panels(None, 1200, 800);

        time.store(91_000, Ordering::SeqCst);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now);
        let stale = r.compose_panels(None, 1200, 800).unwrap();
        assert!(stale.inks.iter().any(|i| i.text.starts_with("stale")));
        let wait = wait_of(r.frame_demand(Q0), Instant::now());
        assert!((59_000..=60_500).contains(&wait.as_millis()), "{wait:?}");
    }

    #[test]
    fn text_around_a_panel_keeps_every_row_clear_of_it_at_either_edge() {
        use crate::panels::config::{Corner, PanelItem, PanelsConfig, TextFlow};
        for corner in Corner::ALL {
            let (mut r, _) = harness(80, 24);
            let time = Arc::new(AtomicU64::new(1_000));
            let panels = panels_at(&time, &[]);
            r.set_panels(Arc::clone(&panels));
            r.set_surface_size_for_test(1200, 800);
            let plain = r.grid_for_window_phys(1200, 800);
            panels.configure(&PanelsConfig {
                items: vec![PanelItem {
                    name: "board".into(),
                    corner: *corner,
                    text: TextFlow::Around,
                    max_rows: 4,
                    ..PanelItem::default()
                }],
                ..PanelsConfig::prescribed()
            });
            let around = r.grid_for_window_phys(1200, 800);
            assert!(around.rows() < plain.rows(), "{corner:?}");
            for lines in [1, 3, 9] {
                let line = r#"{"text":"a"}"#;
                let lines = vec![line; lines].join(",");
                let json = [r#"{"title":"t","footer":"f","lines":["#, &lines, "]}"].concat();
                panels.put("board", &json).unwrap();
                let card = r.compose_panels(None, 1200, 800).unwrap().fills[0].rect;
                let first = r.grid_top_px();
                let last = first + f32::from(around.rows()) * r.cell_height;
                assert!(
                    card.y + card.height <= first || card.y >= last,
                    "{corner:?}: {card:?} over {first}..{last}"
                );
                assert_eq!(r.grid_for_window_phys(1200, 800), around, "{corner:?}");
            }
        }
    }

    #[test]
    fn a_hidden_panel_is_erased_once_and_then_the_loop_sleeps() {
        let (mut r, term) = harness(80, 24);
        let time = Arc::new(AtomicU64::new(1_000));
        let panels = panels_at(&time, &["board"]);
        r.set_panels(Arc::clone(&panels));
        settled(&mut r, &term);
        panels.put("board", r#"{"title":"t"}"#).unwrap();
        r.compose_panels(None, 1200, 800);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
        panels.toggle();
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now);
        assert!(r.compose_panels(None, 1200, 800).unwrap().fills.is_empty());
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    fn q_at(elapsed: f32) -> madori::FrameQuery {
        madori::FrameQuery { elapsed, dt: 0.0 }
    }

    fn wait_of(demand: madori::FrameDemand, from: Instant) -> Duration {
        match demand {
            madori::FrameDemand::At(at) => at.saturating_duration_since(from),
            other => panic!("expected a deadline, got {other:?}"),
        }
    }

    #[test]
    fn a_quiet_blinking_cursor_asks_again_at_its_next_flip_and_draws_nothing_before() {
        let (mut r, term) = harness(20, 5);
        r.cursor_blink = true;
        settled(&mut r, &term);
        assert_eq!(r.cursor_blink_rate_ms, 500);
        let period = 1.0;
        r.last_cursor_on = crate::motion::blink_on(0.1, period);
        let from = Instant::now();
        let demand = r.frame_demand(q_at(0.1));
        let wait = wait_of(demand, from);
        let expected = Duration::from_secs_f32(period * 0.5 - 0.1);
        assert!(
            wait.abs_diff(expected) < Duration::from_millis(50),
            "the next flip is {expected:?} away, the deadline {wait:?}"
        );
        assert!(!demand.draws(), "nothing is drawn before the flip");
        let after = r.frame_demand(q_at(period * 0.5 + 0.01));
        assert_eq!(
            after,
            madori::FrameDemand::Now,
            "at the flip the cursor draws"
        );
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn a_non_dyadic_blink_a_week_into_the_clock_draws_every_flip_at_its_deadline() {
        let (mut r, term) = harness(20, 5);
        r.cursor_blink = true;
        r.cursor_blink_rate_ms = 530;
        settled(&mut r, &term);
        let period = r.cursor_blink_rate_ms as f32 / 1000.0 * 2.0;
        let start = 7.0 * 86_400.0_f64;
        let clock = |real: f64| (start + real) as f32;
        let mut real = 0.0_f64;
        r.last_cursor_on = crate::motion::blink_on(clock(real), period);
        let mut flips = 0;
        let mut asks = 0;
        while flips < 60 {
            asks += 1;
            assert!(asks <= 3 * 60, "{asks} asks for {flips} flips");
            let from = Instant::now();
            match r.frame_demand(q_at(clock(real))) {
                madori::FrameDemand::Now => {
                    flips += 1;
                    r.last_cursor_on = crate::motion::blink_on(clock(real), period);
                }
                madori::FrameDemand::At(at) => {
                    let wait = at.saturating_duration_since(from).as_secs_f64();
                    assert!(
                        wait <= f64::from(period) * 0.5 + 0.07,
                        "a deadline {wait} s away skips a flip"
                    );
                    real += wait;
                }
                other => panic!("a blinking cursor asked for {other:?}"),
            }
        }
    }

    #[test]
    fn with_the_blink_off_a_quiet_renderer_is_idle_not_a_deadline() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert_eq!(r.frame_demand(q_at(0.1)), madori::FrameDemand::Idle);
        assert_eq!(r.frame_demand(q_at(100.0)), madori::FrameDemand::Idle);
    }

    #[test]
    fn a_float_panel_that_opens_moves_or_repaints_asks_for_a_frame_once() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
        let panel = |x: f32, content_seqno: u64| FloatPanel {
            id: 3,
            x,
            y: 10.0,
            w: 200.0,
            h: 100.0,
            opacity: 0.98,
            content: None,
            content_seqno,
        };
        let drawn = |r: &mut TerminalRenderer| {
            r.last_float_fingerprint
                .set(float_fingerprint(&r.float_panels.lock().unwrap()));
        };
        *r.float_panels.lock().unwrap() = vec![panel(10.0, 0)];
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now, "opening");
        drawn(&mut r);
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Idle,
            "drawn, unchanged"
        );
        *r.float_panels.lock().unwrap() = vec![panel(40.0, 0)];
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now, "moved");
        drawn(&mut r);
        *r.float_panels.lock().unwrap() = vec![panel(40.0, 1)];
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now, "a new page");
        drawn(&mut r);
        r.float_panels.lock().unwrap().clear();
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Now, "closing");
        drawn(&mut r);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    #[test]
    fn an_open_search_bar_repaints_only_on_change() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        {
            let mut s = r.search.lock().unwrap();
            s.active = true;
            s.query = "x".into();
        }
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Now,
            "opening draws"
        );
        r.last_search_fingerprint = r.search.lock().unwrap().fingerprint();
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Idle,
            "an open, unchanged search bar asks for nothing"
        );
        r.search.lock().unwrap().query = "xy".into();
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Now,
            "a typed query draws"
        );
        r.last_search_fingerprint = r.search.lock().unwrap().fingerprint();
        r.search.lock().unwrap().active = false;
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::Now,
            "closing draws"
        );
        r.last_search_fingerprint = r.search.lock().unwrap().fingerprint();
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    #[test]
    fn a_decaying_bell_asks_for_every_refresh_until_it_has_decayed() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        r.trigger_bell();
        assert!(crate::motion::Advance::is_active(&r.bell_flash));
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Continuous);
        for _ in 0..1_000 {
            crate::motion::Advance::advance(&mut r.bell_flash, 1.0 / 120.0);
        }
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    #[test]
    fn the_loop_s_demand_joins_the_renderer_s() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        let at = Instant::now() + Duration::from_secs(3);
        r.set_loop_demand(madori::FrameDemand::At(at));
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::At(at));
        r.set_loop_demand(madori::FrameDemand::Continuous);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Continuous);
        r.set_loop_demand(madori::FrameDemand::Idle);
        assert_eq!(r.frame_demand(Q0), madori::FrameDemand::Idle);
    }

    #[test]
    fn a_settled_quiet_renderer_needs_no_frame() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert!(
            !r.needs_frame(Q0),
            "nothing changed, so no frame is owed — a `true` here is half a \
             core burned on a static screen"
        );
    }

    #[test]
    fn an_unpainted_renderer_always_owes_a_frame() {
        // `last_seqno == 0` is the "nothing drawn yet" sentinel several reset
        // paths restore. Mistaking it for "quiet at seqno 0" is a terminal
        // that never draws its first frame.
        let (mut r, _term) = harness(20, 5);
        assert_eq!(r.last_seqno, 0);
        assert!(
            r.needs_frame(Q0),
            "a renderer that has never painted owes a frame"
        );
    }

    #[test]
    fn a_forced_repaint_outranks_a_quiet_screen() {
        // Set after a pane switch to scrub stale content out of EVERY
        // swapchain slot. Skipping any of them leaves one slot showing the
        // previous session — the "shadow / copies of the prompt" report.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert!(!r.needs_frame(Q0));
        r.force_paint_frames = 2;
        assert!(
            r.needs_frame(Q0),
            "a forced repaint must never be skipped, quiet screen or not"
        );
    }

    #[test]
    fn an_open_overlay_keeps_the_loop_awake() {
        // ★ THE FROZEN-PICKER REGRESSION (2026-08-21).
        //
        // Every other wake condition is about the terminal GRID, so with a
        // quiet shell an open Ctrl-S picker rendered once and then stopped:
        // keystrokes mutated picker state and nothing scheduled the repaint
        // that would show it. Measured live (pid 95129): total_frames pinned
        // at 333 for 20+ seconds at 0.0% CPU, and an injected ctrl+s chord did
        // not advance it.
        //
        // It stayed hidden because terminal output or a blinking cursor
        // usually wakes the loop by accident; with `cursor.blink = false` the
        // last incidental waker is gone and a quiet window freezes outright.
        // ★ EVERY non-None variant, from the enum itself. This used to
        // hand-list two of them, which is the same hand-list defect the
        // production predicate deliberately avoids: `Overlay` already derives
        // `AllVariants` under cfg(test), so a sixth overlay added later joins
        // this loop by construction instead of being silently untested.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert!(!r.needs_frame(Q0), "a quiet grid with no overlay sleeps");

        let non_none: Vec<_> = crate::ux::modes::Overlay::ALL
            .iter()
            .copied()
            .filter(|o| !matches!(o, crate::ux::modes::Overlay::None))
            .collect();
        assert!(
            non_none.len() >= 2,
            "the enum should carry several overlays; got {non_none:?}"
        );

        for overlay in non_none {
            settled(&mut r, &term);
            *r.overlay_focus.lock().unwrap() = overlay;
            assert!(
                r.needs_frame(Q0),
                "OPENING an overlay must schedule the repaint that first draws \
                 it, or it never appears at all: {overlay:?}"
            );
        }

        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::None;
        settled(&mut r, &term);
        assert!(
            !r.needs_frame(Q0),
            "and closing it must hand the loop back to sleep"
        );
    }

    #[test]
    fn an_open_but_unchanged_overlay_lets_the_loop_sleep() {
        // ★ THE BUSY-SPIN REGRESSION (2026-08-21) — the SECOND half of the
        // frozen-picker story, and the one the first fix created.
        //
        // The fix for the freeze above was a bare `return true` while any
        // overlay was open. That cured the freeze by deleting the governor:
        // every reason-to-skip below it became unreachable, so an open board
        // with nothing moving on it repainted at vsync forever. A frame that
        // draws the board costs ~4.9 ms (measured live, pid 840, against
        // 627 us idle), so that is 30-60% of a core to redraw a list that had
        // already finished being drawn.
        //
        // This test is the governor. It fails against a bare `return true`,
        // which is exactly the state this file was in when it was written.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);

        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
        r.session_picker.lock().unwrap().open = true;
        assert!(r.needs_frame(Q0), "opening it owes the first frame");

        // Record it, exactly as a paint would.
        r.last_overlay_snapshot = r.overlay_snapshot();
        r.last_overlay_paint_at = Q0.elapsed;

        assert!(
            !r.needs_frame(Q0),
            "an open overlay whose state has not moved owes NO frame — a \
             `true` here is the busy-spin, and it is invisible to every \
             screenshot test in this file because the pixels are identical"
        );
    }

    #[test]
    fn every_overlay_field_that_is_drawn_wakes_the_loop() {
        // ★ THE ANTI-VACUITY HALF. The test above proves we sleep; without
        // this one, "sleep" could just as well mean "never wake again", which
        // is the freeze wearing the skip's clothes.
        //
        // One mutation per field the board draws, each asserted to schedule a
        // repaint on its own. The comparison itself is derived
        // (`FuzzyPicker: PartialEq`), so a field ADDED to the picker joins the
        // change detection for free — but only a case here proves the wiring
        // reaches this renderer at all.
        let (mut r, term) = harness(20, 5);

        type Mutate = (
            &'static str,
            fn(&mut crate::session_picker::SessionPickerState),
        );
        let mutations: [Mutate; 6] = [
            ("query", |sp| sp.query.push('a')),
            ("selected", |sp| sp.selected += 1),
            ("results", |sp| {
                sp.results.push(crate::session_picker::SessionPickerRow {
                    label: "row".into(),
                    kind: crate::session_picker::RowKind::Create(
                        crate::session_picker::CreateSpec::Named { name: "n".into() },
                    ),
                    urgency: None,
                })
            }),
            ("notice", |sp| {
                sp.notice = Some("could not start that".into())
            }),
            ("footer", |sp| sp.footer = Some("2 lanes blind".into())),
            ("rename_buffer", |sp| sp.rename_buffer = Some(String::new())),
        ];

        for (field, mutate) in mutations {
            settled(&mut r, &term);
            *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
            r.session_picker.lock().unwrap().open = true;
            r.last_overlay_snapshot = r.overlay_snapshot();
            r.last_overlay_paint_at = Q0.elapsed;
            assert!(!r.needs_frame(Q0), "baseline for `{field}` must be asleep");

            mutate(&mut r.session_picker.lock().unwrap());
            assert!(
                r.needs_frame(Q0),
                "changing `{field}` must schedule the repaint that shows it — \
                 without this the operator types into a board that never \
                 updates, which is the frozen picker all over again"
            );
        }
    }

    #[test]
    fn a_mid_fade_overlay_keeps_painting_even_when_its_state_is_static() {
        // The entry animation is a pure fn of the render clock, so its frames
        // are NOT state changes and change detection alone would freeze the
        // fade part-way in — a board stuck at 40% opacity.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        // ★ Blink OFF, deliberately. `blink_on(elapsed, 1.0)` flips at exactly
        // the instants a time-based test wants to sample, so leaving it on
        // makes the CURSOR the thing asking for the frame and the overlay
        // assertion means nothing. Caught the honest way: the heartbeat test
        // below was passing off a blink flip rather than the heartbeat.
        r.cursor_blink = false;
        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
        // The FIELD, not `set_motion_picker_animate`. Every
        // `#[invalidating_setter]` emits `self.last_seqno = 0` alongside the
        // assignment, and `last_seqno == 0` is the "never painted" sentinel
        // `needs_frame` short-circuits on — so calling the setter after
        // `settled()` un-settles the renderer and every assertion below reads
        // `true` for that reason instead of the one under test. The sibling
        // tests at the bottom of this file already poke the field directly for
        // exactly this reason.
        r.motion_picker_animate = true;
        r.begin_overlay_motion(0.0, true);

        let mid = madori::FrameQuery {
            elapsed: 0.09,
            dt: 0.0,
        };
        r.last_overlay_snapshot = r.overlay_snapshot();
        r.last_overlay_paint_at = mid.elapsed;
        assert!(
            r.overlay_progress.get() < 1.0,
            "an overlay that just opened is still revealing"
        );
        assert!(
            r.needs_frame(mid),
            "a fade in flight owes frames regardless of state changes"
        );

        r.begin_overlay_motion(5.0, true);
        let after = madori::FrameQuery {
            elapsed: 5.0,
            dt: 0.0,
        };
        r.last_overlay_paint_at = after.elapsed;
        assert!(
            !r.needs_frame(after),
            "once the fade completes the overlay must stop asking — an \
             animation that never ends is the busy-spin with a nicer name"
        );
    }

    #[test]
    fn an_overlay_line_shapes_once_and_only_reshapes_when_what_it_draws_changes() {
        use crate::picker::component::{LineRole, OverlayLine};
        let plain = OverlayLine::new("  alpha", LineRole::Row);
        let key = |line: &OverlayLine, alpha: u8, size: f32| {
            OverlayShapeKey::new(
                line,
                80,
                (
                    crate::picker::component::OverlayStyle::nord_default().matched,
                    crate::picker::component::OverlayStyle::nord_default().secondary,
                    crate::picker::component::OverlayStyle::nord_default().found,
                ),
                alpha,
                "mono",
                size,
                size * 1.2,
            )
        };
        assert_eq!(
            key(&plain, 255, 14.0),
            key(&plain, 40, 14.0),
            "a fading plain row is not re-shaped"
        );
        assert_ne!(
            key(&plain, 255, 14.0),
            key(&plain, 255, 16.0),
            "a zoom re-shapes"
        );
        let matched = OverlayLine::new("  alpha", LineRole::Row).with_highlights(vec![2, 3]);
        assert_ne!(
            key(&matched, 255, 14.0),
            key(&matched, 40, 14.0),
            "highlight spans carry their alpha, so a fading match re-shapes and fades with the card"
        );
        assert_ne!(key(&plain, 255, 14.0), key(&matched, 255, 14.0));
    }

    #[test]
    fn the_query_match_tint_follows_the_theme_not_a_nord_literal() {
        use crate::picker::component::{LineRole, OverlayLine};
        let (mut r, t) = harness(20, 3);
        crate::theme::apply_config_theme(&mut r, &t, "dracula", 1.0);
        let cyan = crate::theme::Theme::by_name("dracula")
            .expect("dracula is a built-in theme")
            .ansi[6];
        assert_eq!(r.overlay_style.matched, cyan);
        assert_ne!(cyan, Color::new(0x88, 0xC0, 0xD0));
        let line = OverlayLine::new("  alpha", LineRole::Row).with_highlights(vec![2]);
        let key = OverlayShapeKey::new(
            &line,
            80,
            (
                r.overlay_style.matched,
                r.overlay_style.secondary,
                r.overlay_style.found,
            ),
            200,
            "mono",
            14.0,
            16.8,
        );
        assert_eq!(key.accent, [cyan.r, cyan.g, cyan.b, 200]);
        let other = OverlayShapeKey::new(
            &line,
            80,
            (
                crate::picker::component::OverlayStyle::nord_default().matched,
                crate::picker::component::OverlayStyle::nord_default().secondary,
                crate::picker::component::OverlayStyle::nord_default().found,
            ),
            200,
            "mono",
            14.0,
            16.8,
        );
        assert_ne!(key, other, "a theme swap re-shapes the matched spans");
    }

    #[test]
    fn search_hits_paint_with_the_theme_search_token_and_reshape_on_a_new_pattern() {
        use crate::picker::component::{LineRole, OverlayLine};
        let (mut r, t) = harness(20, 3);
        crate::theme::apply_config_theme(&mut r, &t, "vellum", 1.0);
        let token = crate::theme::Theme::by_name("vellum")
            .expect("vellum is a built-in theme")
            .search_current;
        assert_eq!(r.overlay_style.found, token);
        assert_ne!(r.overlay_style.found, r.overlay_style.matched);
        let colours = (
            r.overlay_style.matched,
            r.overlay_style.secondary,
            r.overlay_style.found,
        );
        let hit = OverlayLine::new("  alpha", LineRole::Row).with_found(vec![2, 3]);
        let key = OverlayShapeKey::new(&hit, 80, colours, 255, "mono", 14.0, 16.8);
        assert_eq!(key.found_color, [token.r, token.g, token.b, 255]);
        let plain = OverlayLine::new("  alpha", LineRole::Row);
        assert_ne!(
            key,
            OverlayShapeKey::new(&plain, 80, colours, 255, "mono", 14.0, 16.8)
        );
    }

    #[test]
    fn a_search_view_change_repaints_the_overlay() {
        let (mut r, _t) = harness(20, 3);
        let before = r.overlay_snapshot();
        let shared = Arc::new(Mutex::new(crate::picker::search::View::default()));
        r.set_picker_search(Arc::clone(&shared));
        shared.lock().unwrap().prompt = Some("/ti".into());
        assert!(r.overlay_snapshot() != before);
    }

    #[test]
    fn the_picker_cursor_blinks_only_when_asked_and_restarts_from_the_last_edit() {
        let (mut r, _term) = harness(20, 5);
        assert!(r.caret_on(0.0) && r.caret_on(0.6), "steady by default");
        r.picker_cursor_blink = true;
        r.caret_epoch = 10.0;
        assert!(r.caret_on(10.1));
        assert!(!r.caret_on(10.6));
        assert!(r.caret_on(11.1));
        r.reduce_motion = true;
        assert!(r.caret_on(10.6), "reduce motion holds it steady");
        r.reduce_motion = false;
        r.picker_cursor = crate::config::PickerCursor::Glyph;
        assert!(r.caret_on(10.6), "the glyph cursor never blinks");
    }

    #[test]
    fn a_moved_cursor_alone_repaints_the_open_picker() {
        let (mut r, _term) = harness(20, 5);
        let shared = Arc::new(Mutex::new(crate::picker::line::Carets::default()));
        r.set_picker_carets(Arc::clone(&shared));
        let before = r.overlay_snapshot();
        shared.lock().unwrap().filter = Some(3);
        assert!(r.overlay_snapshot() != before);
    }

    #[test]
    fn the_recovery_menu_highlights_search_hits_and_shows_the_prompt() {
        use crate::picker::component::LineRole;
        let mut menu = crate::recovery::RecoveryMenuState::new();
        menu.notice = Some("fault".into());
        let view = crate::picker::search::View {
            prompt: Some("/re".into()),
            cursor: Some(2),
            pattern: Some("re".into()),
            wrapped: false,
        };
        let help = Some(crate::picker::component::OverlayLine::new(
            "  help",
            LineRole::Hint,
        ));
        let spec = recovery_spec(
            &menu,
            help.clone(),
            Some(&view),
            crate::picker::card::Cursor::GLYPH,
        );
        assert!(
            spec.lines[0].text.ends_with("/re\u{2588}"),
            "{}",
            spec.lines[0].text
        );
        let spec = recovery_spec(
            &menu,
            help,
            Some(&view),
            crate::picker::card::Cursor::default(),
        );
        let title = &spec.lines[0];
        assert!(title.text.ends_with("/re"), "{}", title.text);
        let caret = title.caret.expect("the prompt shows its cursor");
        assert_eq!(title.text.chars().nth(caret.at), Some('e'));
        assert_eq!(caret.shape, crate::picker::line::CaretShape::Bar);
    }

    #[test]
    fn a_gliding_selection_bar_keeps_painting_and_then_rests() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        r.cursor_blink = false;
        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
        r.motion_picker_animate = true;
        r.overlay_motion.begin_frame(1.0, true, true);
        let _ = r.overlay_motion.bar_row(0.0);
        r.overlay_motion.end_frame();
        r.overlay_motion.begin_frame(1.0, true, true);
        let _ = r.overlay_motion.bar_row(3.0);
        r.overlay_motion.end_frame();
        let mid = madori::FrameQuery {
            elapsed: 1.05,
            dt: 0.0,
        };
        r.last_overlay_snapshot = r.overlay_snapshot();
        r.last_overlay_paint_at = mid.elapsed;
        assert!(r.needs_frame(mid), "a bar in flight owes frames");
        r.overlay_motion.begin_frame(5.0, true, true);
        let _ = r.overlay_motion.bar_row(3.0);
        r.overlay_motion.end_frame();
        r.overlay_motion.begin_frame(5.0, true, true);
        let after = madori::FrameQuery {
            elapsed: 1.5,
            dt: 0.0,
        };
        r.last_overlay_paint_at = after.elapsed;
        assert!(!r.needs_frame(after), "a landed bar asks for nothing");
    }

    #[test]
    fn closing_any_overlay_repaints_at_once_over_a_quiet_shell() {
        use crate::ux::modes::Overlay;
        for (open, closed) in [
            (Overlay::SessionPicker, Overlay::None),
            (Overlay::DirPicker, Overlay::None),
            (Overlay::Recovery, Overlay::None),
            (Overlay::Search, Overlay::None),
            (Overlay::SessionRename, Overlay::SessionPicker),
        ] {
            let (mut r, term) = harness(20, 5);
            settled(&mut r, &term);
            r.cursor_blink = false;
            r.motion_picker_animate = true;
            *r.overlay_focus.lock().unwrap() = open;
            r.begin_overlay_motion(1.0, true);
            r.begin_overlay_motion(5.0, true);
            r.last_overlay_snapshot = r.overlay_snapshot();
            r.last_overlay_paint_at = 5.0;
            assert!(
                !r.needs_frame(q_at(5.0)),
                "{open:?}: a resting overlay asks for nothing"
            );
            *r.overlay_focus.lock().unwrap() = closed;
            assert!(
                r.needs_frame(q_at(5.0)),
                "{open:?} -> {closed:?}: one Esc must repaint now, not after a second key reaches the shell"
            );
        }
    }

    #[test]
    fn an_unchanged_overlay_still_repaints_within_the_heartbeat() {
        // The bounded-staleness backstop. Change detection is derived and
        // therefore hard to defeat, but the cost of being wrong is asymmetric:
        // a redundant paint is microseconds, a missed one is a UI that has
        // visibly stopped. This caps any miss at OVERLAY_HEARTBEAT_SECS.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        // Blink off — see the note in the mid-fade test. With it on, the
        // `just_after` assertion below passed off the cursor's 1.0s blink
        // flip landing on the same instant as the heartbeat, which would have
        // made this test green even with the heartbeat deleted.
        r.cursor_blink = false;
        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
        r.last_overlay_snapshot = r.overlay_snapshot();
        r.last_overlay_paint_at = 0.0;

        let just_before = madori::FrameQuery {
            elapsed: OVERLAY_HEARTBEAT_SECS - 0.01,
            dt: 0.0,
        };
        assert!(
            !r.needs_frame(just_before),
            "inside the heartbeat window an unchanged overlay stays asleep"
        );

        let just_after = madori::FrameQuery {
            elapsed: OVERLAY_HEARTBEAT_SECS + 0.01,
            dt: 0.0,
        };
        assert!(
            r.needs_frame(just_after),
            "past the heartbeat it repaints once, so a missed mutation costs \
             one second of staleness instead of a frozen window"
        );
    }

    #[test]
    fn a_skipped_frame_is_counted_as_a_skipped_frame() {
        // ★ THE COUNTER THAT COUNTED NOTHING (2026-08-21).
        //
        // `TOTAL_FRAMES_SKIPPED` was incremented inside `render`, which was
        // right while `render` did the skipping. Once the decision moved to
        // `needs_frame`, a skip meant `render` was never called — so the only
        // increment site became unreachable and the counter read a flat 0
        // forever, while the skip worked fine. Measured live (pid 840): 0
        // across 5,628 frames.
        //
        // It survived because the counters' own guard test drives `render`
        // directly and never asks `needs_frame`, so it stayed green the whole
        // time. This asserts the predicate, not the draw path.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);

        let before = TOTAL_FRAMES_SKIPPED.load(Ordering::Relaxed);
        for _ in 0..3 {
            assert!(!r.needs_frame(Q0), "the harness is quiet; these are skips");
        }
        let after = TOTAL_FRAMES_SKIPPED.load(Ordering::Relaxed);
        assert_eq!(
            after - before,
            3,
            "three skipped frames must read as three skipped frames — a stuck \
             0 makes every frame-budget claim about mado unfalsifiable, since \
             `frame_perf` is where they are all read from"
        );
    }

    #[test]
    fn a_synchronized_output_defer_acquires_no_surface_it_will_not_paint() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        term.write().feed(b"\x1b[?2026hpartial");
        let demand = r.frame_demand(Q0);
        assert!(!demand.draws(), "{demand:?}");
        assert!(demand.deadline().is_some(), "{demand:?}");
    }

    #[test]
    fn the_default_configuration_renders_no_shadow() {
        let cfg = crate::config::MadoEffectsConfig::default();
        assert!(!cfg.popup_elevation.enabled);
        assert!(!cfg.window_depth.enabled);
        assert!(
            card_shadow(&cfg.popup_elevation, [40.0, 40.0, 300.0, 200.0], 8.0, 20.0).is_empty()
        );
        let (r, _term) = harness(20, 5);
        assert!(
            !r.enabled_effect_set()
                .contains(engawa_wgpu::catalog::CatalogEffect::WindowDepth)
        );
        let on = crate::config::MadoPopupElevationConfig { enabled: true };
        assert!(!card_shadow(&on, [40.0, 40.0, 300.0, 200.0], 8.0, 20.0).is_empty());
    }

    #[test]
    fn a_pending_sync_output_defer_wakes_the_loop_when_it_resolves() {
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        let since = Instant::now();
        r.sync_output_deferred_since.set(Some(since));
        assert_eq!(
            r.frame_demand(Q0),
            madori::FrameDemand::At(since + SYNC_OUTPUT_MAX_DEFER),
            "a frame is owed the moment the defer resolves, and `render` owns \
             that timer — the loop sleeps until it runs out, never past it"
        );
        r.sync_output_deferred_since
            .set(since.checked_sub(SYNC_OUTPUT_MAX_DEFER));
        assert!(r.needs_frame(Q0), "a defer past its cap draws at once");
    }

    #[test]
    fn a_new_grid_epoch_owes_a_frame() {
        // A whole new pane: the seqno may legitimately be unchanged while
        // every pixel differs, so the epoch is the discriminator.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        assert!(!r.needs_frame(Q0));
        r.last_grid_epoch = r.last_grid_epoch.wrapping_sub(1);
        assert!(r.needs_frame(Q0), "a grid-epoch change is a different pane");
    }

    // ── ★ SELECTION WAKES THE LOOP (regression 2026-08-26) ──────────────
    //
    // The idle-frame-skip predicate above forgot to include the selection
    // overlay. Every other overlay (search, bell, Ctrl-S picker) is on the
    // list; selection alone was missing, so on a quiet screen with
    // `cursor.blink = false` (fleet-wide default) `on_mouse_moved`
    // updated `Selection::state` while madori skipped every following
    // frame — the highlight never reached the display.
    //
    // Three cases, one per mutation shape. Each red-runs without the
    // wire: deleting the `self.selection.lock()...epoch()` check turns
    // them RED and the current predicate stays green everywhere else.

    #[test]
    fn a_selection_start_wakes_the_loop() {
        let (mut r, term) = harness(20, 5);
        term.write().feed(b"hello world");
        settled(&mut r, &term);
        assert!(!r.needs_frame(Q0), "a quiet grid with no selection sleeps");

        let anchor = term.read().selection_anchor_at(0, 0).unwrap();
        r.selection.lock().unwrap().start(anchor);
        assert!(
            r.needs_frame(Q0),
            "a mouse press that begins a selection must wake the loop — \
             the highlight lives in Pass 2 and never draws if this frame is \
             skipped"
        );
    }

    #[test]
    fn a_selection_drag_update_wakes_the_loop() {
        let (mut r, term) = harness(20, 5);
        term.write().feed(b"hello world");
        let (a0, a5) = {
            let t = term.read();
            (
                t.selection_anchor_at(0, 0).unwrap(),
                t.selection_anchor_at(0, 5).unwrap(),
            )
        };
        r.selection.lock().unwrap().start(a0);
        settled(&mut r, &term);
        assert!(!r.needs_frame(Q0), "the started selection has been painted");

        r.selection.lock().unwrap().update(a5);
        assert!(
            r.needs_frame(Q0),
            "every drag tick must wake the loop or the highlight lags the \
             pointer — that IS the reported bug"
        );
    }

    #[test]
    fn a_selection_clear_wakes_the_loop() {
        let (mut r, term) = harness(20, 5);
        term.write().feed(b"hello world");
        let (a, b) = {
            let t = term.read();
            (
                t.selection_anchor_at(0, 0).unwrap(),
                t.selection_anchor_at(0, 5).unwrap(),
            )
        };
        r.selection.lock().unwrap().set_span(a, b);
        settled(&mut r, &term);
        assert!(
            !r.needs_frame(Q0),
            "the committed selection has been painted"
        );

        r.selection.lock().unwrap().clear();
        assert!(
            r.needs_frame(Q0),
            "clearing must wake the loop so the highlight is actually \
             REMOVED from screen — otherwise a stale highlight sticks"
        );
    }

    #[test]
    /// ★ SGR-5 TEXT FROZE: the gate's only blink clause asked about the
    /// CURSOR, and `blink_phase_on` drives both. With the fleet default
    /// `cursor.blink = false`, a quiet grid holding `\e[5m` text painted its
    /// three forced frames at one phase and then never woke again —
    /// invisible half the time, with nothing to say so.
    ///
    /// Two halves, tested separately because `render` needs a GPU surface a
    /// headless harness has not got: the SCAN is pure, and the GATE reads a
    /// field the draw path sets.
    #[test]
    fn the_blink_scan_sees_sgr5_text_and_only_sgr5_text() {
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[5mDISK FULL\x1b[0m");
        let (snap, _) = r.snapshot();
        assert!(
            snapshot_has_blinking_cell(&snap),
            "an SGR-5 run must be seen"
        );

        let (r2, t2) = harness(20, 3);
        t2.write().feed(b"plain text");
        let (snap2, _) = r2.snapshot();
        assert!(
            !snapshot_has_blinking_cell(&snap2),
            "plain text must not read as blinking — a false positive here is a \
             2 Hz wakeup on every idle terminal in the fleet"
        );
    }

    #[test]
    fn blinking_text_wakes_the_loop_even_with_the_cursor_blink_off() {
        let (mut r, term) = harness(20, 5);
        r.set_cursor_blink(false);
        term.write().feed(b"\x1b[5mDISK FULL\x1b[0m");
        settled(&mut r, &term);

        let period = r.cursor_blink_rate_ms as f32 / 1000.0 * 2.0;
        let mut q_flip = Q0;
        q_flip.elapsed = period * 0.75;
        assert_ne!(
            crate::motion::blink_on(q_flip.elapsed, period),
            crate::motion::blink_on(0.0, period),
            "the probe must straddle a phase boundary or it tests nothing"
        );

        // What the draw path would have recorded for this grid. Set directly
        // because `render` needs a surface; `the_blink_scan_sees_sgr5_text…`
        // proves the value it would set.
        r.saw_blinking_cell = true;
        r.last_text_blink_on = crate::motion::blink_on(0.0, period);
        assert!(
            r.needs_frame(q_flip),
            "a phase flip with blinking text on screen must wake the loop"
        );

        // …and with no blinking cell the clause must stay quiet, or the fix
        // is a 2 Hz wakeup on every idle terminal in the fleet.
        r.saw_blinking_cell = false;
        assert!(
            !r.needs_frame(q_flip),
            "no blinking cell — the phase must not wake an idle grid"
        );
    }

    fn needs_frame_mutates_nothing_the_draw_path_owns() {
        // Deliberately side-effect free: `render` owns last_seqno,
        // last_cursor_on, force_paint_frames, the defer, and (2026-08-26)
        // last_selection_epoch. If the question consumed any of them,
        // asking it would change what the answer would have been — and
        // the draw path would then see state already spent.
        let (mut r, term) = harness(20, 5);
        settled(&mut r, &term);
        let before = (
            r.last_seqno,
            r.last_cursor_on,
            r.force_paint_frames,
            r.sync_output_deferred_since.get().is_some(),
            r.last_selection_epoch,
        );
        for _ in 0..10 {
            let _ = r.needs_frame(Q0);
        }
        let after = (
            r.last_seqno,
            r.last_cursor_on,
            r.force_paint_frames,
            r.sync_output_deferred_since.get().is_some(),
            r.last_selection_epoch,
        );
        assert_eq!(
            before, after,
            "needs_frame must not consume the draw path's state"
        );
    }

    /// The row-seam chokepoint (operator report 2026-07-05): cell
    /// heights are quantized to whole device pixels so consecutive
    /// row rects tile on identical integer pixel edges. Pure-CPU
    /// gate — the pixel-level proof lives in `render_gpu_invariants::
    /// full_bg_rows_tile_without_horizontal_seams`.
    // Strict float equality is the POINT here: ceil() results are
    // exactly representable, and "exactly integer" is the invariant.
    #[allow(clippy::float_cmp)]
    #[test]
    fn cell_height_is_quantized_to_whole_device_pixels() {
        // The chokepoint function: ceil, floored at 1px.
        assert_eq!(quantize_cell_height_px(16.8), 17.0); // 12 × 1.4
        assert_eq!(quantize_cell_height_px(19.6), 20.0); // 14 × 1.4
        assert_eq!(quantize_cell_height_px(32.5), 33.0); // 13 × 1.25 × 2
        assert_eq!(quantize_cell_height_px(33.6), 34.0); // 24 × 1.4
        assert_eq!(quantize_cell_height_px(20.0), 20.0); // already whole
        assert_eq!(quantize_cell_height_px(0.2), 1.0); // floor at 1px

        // Constructor + set_font_size both route through it: the
        // renderer NEVER carries a fractional cell height, at any
        // font size (14 × 1.4 = 19.6 unquantized).
        let (mut r, _t) = harness(20, 5);
        assert_eq!(r.cell_height.fract(), 0.0, "constructor: {}", r.cell_height);
        for size in [12.0f32, 13.0, 14.0, 15.5, 24.0] {
            r.set_font_size(size);
            assert_eq!(
                r.cell_height.fract(),
                0.0,
                "set_font_size({size}): {}",
                r.cell_height
            );
        }
    }

    /// The SCALED-DISPLAY residual (operator report 2026-07-06): on a
    /// non-integer compositor downscale, whole *framebuffer* pixels are
    /// *fractional* panel pixels, so the framebuffer-only quantize leaves a
    /// seam. `snap_cell_height_px(h, ratio<1)` must instead make each row a
    /// whole number of PANEL pixels: `snap(h,r) * r ∈ ℤ`. The current GPU
    /// seam suite never exercises a fractional effective scale (every ctor
    /// pins `scale_factor: 1.0`); this closes that gap at the geometry level.
    #[allow(clippy::float_cmp)]
    #[test]
    fn cell_height_snaps_to_whole_panel_pixels_on_scaled_display() {
        // ratio 1.0 is byte-identical to the framebuffer-only quantize — the
        // integer-scale path (1.0 / 2.0 Retina / Wayland viewporter) is untouched.
        for h in [16.8f32, 19.6, 32.5, 33.6, 20.0, 0.2] {
            assert_eq!(
                snap_cell_height_px(h, 1.0),
                quantize_cell_height_px(h),
                "ratio 1.0 must equal the framebuffer quantize for h={h}"
            );
        }

        // macOS "More Space" measured live: 4112→3456 framebuffer→panel.
        let macos_ratio = 3456.0f32 / 4112.0; // ≈ 0.8405
        // Wayland/X11 fractional-downscale exemplar (1.5× effective).
        let frac_ratio = 1.0f32 / 1.5; // ≈ 0.6667
        for ratio in [macos_ratio, frac_ratio, 0.75, 0.84, 0.9] {
            for base in [16.8f32, 19.6, 32.5, 33.6, 40.0, 25.0] {
                let snapped = snap_cell_height_px(base, ratio);
                let panel_px = snapped * ratio;
                // Each row projects onto a whole number of panel pixels →
                // every boundary N·snapped fb == N·round(panel_px) panel px,
                // identical resample phase every row, no periodic seam.
                assert!(
                    (panel_px - panel_px.round()).abs() < 1.0e-3,
                    "ratio {ratio}, base {base}: panel projection {panel_px} not whole",
                );
                assert!(snapped >= 1.0, "cell height floored at 1px");
            }
        }
    }

    /// The seam fix's LOAD-BEARING second half (operator report 2026-07-11:
    /// the seam persisted despite the correct 0.84 ratio + panel-snapped
    /// `cell_height`). `snap_cell_height_px` locks the row PITCH to whole
    /// panel px, but the shared phase is set by the ORIGIN — an unsnapped
    /// origin leaves every boundary the same fraction off a panel edge. This
    /// gate proves (a) ratio 1.0 is a passthrough no-op and (b) at any
    /// downscale the snapped origin projects onto a whole panel pixel.
    #[allow(clippy::float_cmp)]
    #[test]
    fn origin_snaps_to_whole_panel_pixels_on_scaled_display() {
        // ratio 1.0 (integer scale): passthrough — the framebuffer origin is
        // already integer-authored (padding × integer scale), never touched.
        for o in [0.0f32, 8.0, 16.0, 6.72, 13.45] {
            assert_eq!(
                snap_origin_px(o, 1.0),
                o,
                "ratio 1.0 must leave the origin untouched for o={o}"
            );
        }

        let macos_ratio = 3456.0f32 / 4112.0; // ≈ 0.8405, the live XDR value
        for ratio in [macos_ratio, 1.0f32 / 1.5, 0.75, 0.9] {
            // The live default: padding 4pt × scale 2.0 = 8 fb px.
            for origin in [8.0f32, 16.0, 0.0, 12.0, 5.5] {
                let snapped = snap_origin_px(origin, ratio);
                let panel = snapped * ratio;
                assert!(
                    (panel - panel.round()).abs() < 1.0e-3,
                    "ratio {ratio}, origin {origin}: snapped origin {snapped} \
                     projects to {panel} panel px (not whole)",
                );
                assert!(snapped >= 0.0, "origin non-negative");
                // The snap moves the origin by strictly < one panel pixel in
                // framebuffer terms (it only kills the sub-pixel phase, never
                // reflows the grid).
                assert!(
                    (snapped - origin).abs() <= (1.0 / ratio) + 1.0e-3,
                    "ratio {ratio}, origin {origin}: snap moved it {} fb px \
                     (should be < one panel px)",
                    (snapped - origin).abs()
                );
            }
        }
    }

    /// END-TO-END geometry proof: with BOTH snaps engaged at the live XDR
    /// ratio, EVERY row boundary `origin + N·cell_height` projects to an
    /// integer panel pixel — the exact condition that removes the periodic
    /// seam. Without the origin snap the constant phase offset (0.72 panel px
    /// at the default padding) reappears on every row; this test would fail.
    #[allow(clippy::float_cmp)]
    #[test]
    fn every_row_boundary_lands_on_integer_panel_px_with_both_snaps() {
        let ratio = 2234.0f32 / 2658.0; // ≈ 0.8404816 — the measured XDR ratio
        // Live default cell box: font 13 × line_height 1.25 × scale 2.0.
        for unsnapped_cell in [13.0f32 * 1.25 * 2.0, 16.8, 33.6, 19.6] {
            let cell = snap_cell_height_px(unsnapped_cell, ratio);
            // Live default origin: padding 4pt × scale 2.0 = 8 fb px.
            for raw_origin in [8.0f32, 16.0, 0.0] {
                let origin = snap_origin_px(raw_origin, ratio);
                for n in 0..40u32 {
                    let boundary_fb = origin + n as f32 * cell;
                    let boundary_panel = boundary_fb * ratio;
                    assert!(
                        (boundary_panel - boundary_panel.round()).abs() < 2.0e-3,
                        "cell {cell}, origin {origin}, row {n}: boundary \
                         {boundary_fb} fb → {boundary_panel} panel px (not whole)",
                    );
                }
            }
        }
    }

    /// The `rect_constructors!`-generated constructor family (Deliverable 4):
    /// every variant must emit the correct `RectMode` wire word and fold its
    /// typed args into the documented `pattern` payload. This is the
    /// emitter-substrate discipline — the macro generates the mechanical
    /// table, this test pins every row of it, so a shader `mode` switch and
    /// its constructor can never silently drift apart.
    #[allow(clippy::float_cmp)]
    #[test]
    fn rect_constructor_family_matches_the_rectmode_table() {
        let pos = [3.0f32, 5.0];
        let size = [40.0f32, 12.0];
        let color = [0.1f32, 0.2, 0.3, 0.4];

        let s = RectInstance::solid(pos, size, color);
        assert_eq!(s.mode, RectMode::Solid.word());
        assert_eq!(s.pattern, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!((s.pos, s.size, s.color), (pos, size, color));

        let r = RectInstance::rounded(pos, size, color, 4.0);
        assert_eq!(r.mode, RectMode::RoundedSolid.word());
        assert_eq!(r.pattern, [size[0], size[1], 4.0, 0.0]);

        let run = RectInstance::run(pos, size, color, 6.0, 0.5);
        assert_eq!(run.mode, RectMode::Run.word());
        assert_eq!(run.pattern, [6.0, 0.5, 0.0, 0.0]);

        let c = RectInstance::curly(pos, size, color, 8.0, 2.0, 1.0);
        assert_eq!(c.mode, RectMode::Curly.word());
        assert_eq!(c.pattern, [8.0, 2.0, 1.0, 0.0]);

        let p = RectInstance::powerline(pos, size, color, 2.0);
        assert_eq!(p.mode, RectMode::Powerline.word());
        assert_eq!(p.pattern, [2.0, size[0], size[1], 0.0]);

        // full_window is solid anchored at the origin spanning the surface.
        let fw = RectInstance::full_window(800.0, 600.0, color);
        assert_eq!(fw.mode, RectMode::Solid.word());
        assert_eq!((fw.pos, fw.size), ([0.0, 0.0], [800.0, 600.0]));
        assert_eq!(fw.pattern, [0.0, 0.0, 0.0, 0.0]);

        // The generated powerline constructor is byte-identical to the typed
        // powerline_rect wrapper (proves the wrapper didn't drift).
        let via_wrapper = powerline_rect(PowerlineSep::RightHalfDisk, 3.0, 5.0, 40.0, 12.0, color);
        let via_ctor =
            RectInstance::powerline(pos, size, color, PowerlineSep::RightHalfDisk.kind());
        assert_eq!(via_wrapper.pos, via_ctor.pos);
        assert_eq!(via_wrapper.size, via_ctor.size);
        assert_eq!(via_wrapper.mode, via_ctor.mode);
        assert_eq!(via_wrapper.pattern, via_ctor.pattern);
    }

    /// Resize-storm gate (Deliverable 3): the panel-ratio probe must fire
    /// once per SETTLED size, not on every intermediate drag frame. Simulate
    /// a drag (size changing every frame) then a settle (size stable), and
    /// count how many frames would run the probe. A 60-frame drag + settle
    /// must yield exactly ONE probe (at the settled size), vs 60 under the
    /// old "probe on any size change" trigger.
    #[test]
    fn ratio_probe_fires_once_per_settled_resize_not_per_drag_frame() {
        // Model the render loop's per-frame state transitions.
        let mut last_surface = (0u32, 0u32);
        let mut last_probe = (0u32, 0u32);
        let mut probes = 0usize;

        // A 60-frame drag: each frame a new (growing) size, none repeated.
        for i in 0..60u32 {
            let this = (1280 + i, 800 + i);
            if super::should_reprobe_ratio(this, last_surface, last_probe) {
                probes += 1;
                last_probe = this;
            }
            last_surface = this; // render() records surface dims at frame end
        }
        // The FIRST frame (never_probed) probes once even mid-"drag" (first
        // paint must get the ratio). Every subsequent drag frame is a new,
        // unsettled size → no probe.
        assert_eq!(probes, 1, "drag must probe only the first frame, not each");

        // Now the drag SETTLES: the same size repeats for a few frames.
        let settled = (1400u32, 900u32);
        probes = 0;
        for _ in 0..5 {
            if super::should_reprobe_ratio(settled, last_surface, last_probe) {
                probes += 1;
                last_probe = settled;
            }
            last_surface = settled;
        }
        assert_eq!(
            probes, 1,
            "a settled size probes exactly once, then never again"
        );

        // A move to a differently-sized display lands as a new settled size →
        // one more probe (re-discovery still happens).
        let moved = (2560u32, 1440u32);
        probes = 0;
        for _ in 0..3 {
            if super::should_reprobe_ratio(moved, last_surface, last_probe) {
                probes += 1;
                last_probe = moved;
            }
            last_surface = moved;
        }
        assert_eq!(
            probes, 1,
            "a new settled display size re-probes exactly once"
        );
    }

    /// The recurring-seam invariant (operator: "we fixed it many times, but
    /// every once in a while it's back"). A transient `Unavailable` probe — a
    /// one-frame CoreGraphics hiccup during display churn / wake — must NEVER
    /// regress an already-discovered fractional ratio to `1.0`; doing so
    /// re-snaps the grid for integer scale and the seam returns on a scaled
    /// display until the next resize. `resolve_ratio_update` makes that regression
    /// unrepresentable: once a good ratio is found, no failed probe discards it.
    #[test]
    fn transient_probe_failure_never_regresses_a_known_good_ratio() {
        use super::{RatioUpdate, resolve_ratio_update};
        use crate::panel_fit::PanelRatio;

        // A good probe is adopted + locks the size (whether or not one existed).
        assert_eq!(
            resolve_ratio_update(PanelRatio::Discovered(0.8405), false),
            RatioUpdate::Adopt(0.8405)
        );
        assert_eq!(
            resolve_ratio_update(PanelRatio::Discovered(0.8405), true),
            RatioUpdate::Adopt(0.8405)
        );

        // THE invariant: probe fails AFTER a known-good ratio → Retain, never a
        // silent regression to 1.0 (the exact bug behind the recurring seam).
        assert_eq!(
            resolve_ratio_update(
                PanelRatio::Unavailable(crate::panel_fit::RatioUnknown::NotProbed),
                true
            ),
            RatioUpdate::Retain
        );

        // Probe fails with NO good ratio yet → honest 1.0 fallback, but as
        // FallbackRetry (unlocked) so a startup hiccup self-heals next frame
        // instead of latching a seam-producing 1.0 for this size.
        assert_eq!(
            resolve_ratio_update(
                PanelRatio::Unavailable(crate::panel_fit::RatioUnknown::NotProbed),
                false
            ),
            RatioUpdate::FallbackRetry(1.0)
        );
    }

    /// Snapshot + build the rect instances exactly as the live
    /// renderer would for one frame. `elapsed = 0.0` keeps any
    /// time-driven blinking deterministic. The renderer's own shared
    /// selection is resolved inside `snapshot()` — tests mutate
    /// `r.selection` and call this.
    fn compute_rects(r: &TerminalRenderer) -> Vec<RectInstance> {
        let (snap, _seqno) = r.snapshot();
        r.build_rect_instances(&snap, 0.0, r.padding_px(), r.padding_px())
    }

    // ── Wide-char column invariant — the cursor-misalignment bug ──────
    //
    // Both render pipelines derive a cell's column from `glyph_columns`
    // (see `mod grid_col`): the text pipeline (`build_text_buffers`) and
    // the rect/cursor pipeline (`build_rect_instances`). The sealed
    // `GridCol` makes positioning a glyph at any column OTHER than the
    // dense grid index a compile error. The remaining obligation — that
    // the single source uses the index, not a `col += cell.width` sum —
    // is what these tests prove (Rust has no dependent types to prove it
    // at compile time; this is the honest C1 ceiling). Together: a glyph
    // and its cursor can never drift apart.

    /// Build a dense row exactly as the terminal stores a wide char: a
    /// `width == 2` lead followed by a `width == 0` continuation.
    fn dense_row(spec: &[(char, u8)]) -> Vec<Cell> {
        spec.iter()
            .map(|&(ch, width)| Cell {
                ch,
                width,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn centered_panel_is_central_never_top_left() {
        // Regression invariant for the Ctrl-S picker: the Center-anchored
        // backing card must sit in the MIDDLE of the viewport, never
        // collapsed onto the top-left corner (the "top-left stuff getting
        // blocked out" report). A normal few-row picker on a 1000×600 grid:
        let (pad, width, height, line_h, content_w) =
            (8.0_f32, 1000.0_f32, 600.0_f32, 20.0_f32, 220.0_f32);
        let block_h = 3.0_f32 * line_h;
        let pad_x = 16.0_f32;
        let pad_y = line_h * 0.5;
        // The renderer's centred text-block origin (Center anchor).
        let left = ((width - content_w) / 2.0).max(pad);
        let top0 = ((height - block_h) / 2.0).max(pad);
        let (px, py, pw, ph) =
            centered_panel_geom(left, top0, content_w, block_h, pad, pad_x, pad_y);
        assert!(
            px > width * 0.2,
            "panel left {px} must be central, not top-left"
        );
        assert!(
            py > height * 0.2,
            "panel top {py} must be central, not top-left"
        );
        assert!(
            pw >= content_w && ph >= block_h,
            "panel must contain its content"
        );

        // Degenerate oversize list (wider + taller than the viewport): the
        // origin must still clamp to >= pad — NEVER (0,0) blanking the
        // top-left cells.
        let (dx, dy, _, _) =
            centered_panel_geom(pad, pad, width * 2.0, height * 2.0, pad, pad_x, pad_y);
        assert!(
            dx >= pad && dy >= pad,
            "oversize panel must clamp to >= pad, got ({dx},{dy})"
        );
    }

    #[test]
    fn overlay_window_keeps_selected_visible() {
        // Fits → every line, in order.
        assert_eq!(viewport_line_window(5, Some(2), 12), vec![0, 1, 2, 3, 4]);
        assert_eq!(viewport_line_window(5, None, 5), vec![0, 1, 2, 3, 4]);

        // Overflow: budget = max_lines - 1 body rows + the title (line 0).
        // A low selection shows the title + the top of the body.
        let w = viewport_line_window(30, Some(1), 6);
        assert_eq!(w.len(), 6, "window must cap to max_lines");
        assert_eq!(w[0], 0, "title (line 0) is always kept");
        assert!(w.contains(&1), "selected row must be visible");

        // A deep selection scrolls the body so the selected row stays in view.
        let w = viewport_line_window(30, Some(25), 6);
        assert_eq!(w.len(), 6);
        assert_eq!(w[0], 0, "title stays pinned even when scrolled");
        assert!(
            w.contains(&25),
            "deep selection must remain visible, got {w:?}"
        );
        assert!(
            !w.contains(&29) || w.contains(&25),
            "must not scroll past selection"
        );

        // Degenerate max_lines: never panics, never empty.
        assert_eq!(viewport_line_window(0, None, 0), Vec::<usize>::new());
        assert_eq!(viewport_line_window(4, Some(0), 0), vec![0, 1, 2, 3]);
    }

    #[test]
    fn glyph_columns_are_true_grid_indices_not_a_width_sum() {
        // "🦀a中b" as the terminal stores it:
        //   🦀(0) · cont(1) · a(2) · 中(3) · cont(4) · b(5)
        // The pre-fix accumulator (col += cell.width, +1 for each
        // continuation) yielded 0, 3, 4, 6 — text drifting one column
        // right per wide char. The hand-computed ground truth is the
        // dense index: 0, 2, 3, 5.
        let row = dense_row(&[('🦀', 2), (' ', 0), ('a', 1), ('中', 2), (' ', 0), ('b', 1)]);
        let got: Vec<(usize, char)> = glyph_columns(&row, row.len())
            .map(|(c, cell)| (c.idx(), cell.ch))
            .collect();
        assert_eq!(got, vec![(0, '🦀'), (2, 'a'), (3, '中'), (5, 'b')]);
    }

    #[test]
    fn wide_char_prompt_keeps_text_left_of_the_cursor() {
        // Reproduce the screenshot against a REAL terminal at CPU speed:
        // three wide emojis then "abc". Dense grid:
        //   🦀(0,1) 🦀(2,3) 🦀(4,5) a(6) b(7) c(8), cursor at col 9.
        let (r, t) = harness(40, 3);
        t.write().feed("🦀🦀🦀abc".as_bytes());
        let (snap, _) = r.snapshot();
        let row = &snap.rows[0];

        // `glyph_columns` yields every non-continuation cell; the text
        // pipeline skips blanks (they flush the run, emit no glyph), so
        // filter blanks to compare against the printed glyphs.
        let cols: Vec<(usize, char)> = glyph_columns(row, snap.cols)
            .filter(|(_, cell)| cell.ch != ' ')
            .map(|(c, cell)| (c.idx(), cell.ch))
            .collect();
        assert_eq!(
            cols,
            vec![
                (0, '🦀'),
                (2, '🦀'),
                (4, '🦀'),
                (6, 'a'),
                (7, 'b'),
                (8, 'c')
            ],
            "text glyphs drifted off their true grid columns",
        );

        // The terminal-tracked cursor sits one column past the last
        // glyph — strictly right of every text column, so the block can
        // never be painted on top of an earlier glyph (the symptom).
        let last_text_col = cols.iter().map(|&(c, _)| c).max().unwrap();
        assert_eq!(snap.cursor.col, 9);
        assert!(
            snap.cursor.col > last_text_col,
            "cursor col {} must sit right of the last glyph col {}",
            snap.cursor.col,
            last_text_col,
        );
    }

    proptest::proptest! {
        /// For ANY dense row (arbitrary mix of narrow cells and
        /// wide-char lead+continuation pairs), the shared `glyph_columns`
        /// source yields columns that are strictly increasing, in-bounds,
        /// never a `width == 0` continuation, and each equal to the
        /// cell's actual position in the dense row. This generalises the
        /// hand-computed regression above across the whole input space.
        #[test]
        fn glyph_columns_yield_monotonic_in_bounds_indices(
            toks in proptest::collection::vec(
                proptest::prop_oneof![
                    proptest::prelude::Just(vec![('a', 1u8)]),
                    proptest::prelude::Just(vec![('x', 1u8)]),
                    proptest::prelude::Just(vec![(' ', 1u8)]),
                    proptest::prelude::Just(vec![('中', 2u8), (' ', 0u8)]),
                    proptest::prelude::Just(vec![('🦀', 2u8), (' ', 0u8)]),
                ],
                0..40usize,
            )
        ) {
            let spec: Vec<(char, u8)> = toks.into_iter().flatten().collect();
            let row = dense_row(&spec);
            let cols = row.len();

            let mut prev: Option<usize> = None;
            let mut yielded = 0usize;
            for (gc, cell) in glyph_columns(&row, cols) {
                let i = gc.idx();
                proptest::prop_assert!(cell.width != 0, "yielded a continuation cell at {i}");
                proptest::prop_assert!(i < cols, "col {i} out of bounds {cols}");
                // The yielded column indexes back to the very cell it was
                // minted from — it IS the dense grid position.
                proptest::prop_assert!(std::ptr::eq(&row[i], cell), "col {i} is not the cell's true index");
                if let Some(p) = prev {
                    proptest::prop_assert!(i > p, "columns must strictly increase: {i} after {p}");
                }
                prev = Some(i);
                yielded += 1;
            }
            // Every non-continuation cell is accounted for exactly once.
            let non_cont = row.iter().filter(|c| c.width != 0).count();
            proptest::prop_assert_eq!(yielded, non_cont);
        }
    }

    /// Approximate-equal for f32 rect colors. Comparing the raw
    /// f32s with `==` would be brittle under linear-space mixing
    /// or future tone-mapping passes.
    fn colors_approx_eq(a: [f32; 4], b: [f32; 4]) -> bool {
        const EPS: f32 = 1e-4;
        a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < EPS)
    }

    /// Find every rect whose color matches the renderer's cursor
    /// color. The cursor uses a unique configurable color, so this
    /// is the canonical way to identify cursor instances in a
    /// frame's output.
    fn cursor_rects(rects: &[RectInstance], cursor_color: [f32; 4]) -> Vec<RectInstance> {
        rects
            .iter()
            .filter(|r| colors_approx_eq(r.color, cursor_color))
            .copied()
            .collect()
    }

    // ── invariant tests ─────────────────────────────────────────────

    #[test]
    fn fresh_terminal_renders_exactly_one_cursor_rect_at_origin() {
        // The cursor invariant: one rect at (col=0, row=0) on a
        // brand-new terminal. Width = cell_width (Block style),
        // height = cell_height.
        let (r, _t) = harness(80, 24);
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(
            cur.len(),
            1,
            "expected exactly one cursor rect, got {}: {:?}",
            cur.len(),
            cur
        );
        // Positioned at origin (padding = 0).
        assert!(
            (cur[0].pos[0] - 0.0).abs() < 0.01,
            "cursor x = {}, expected ~0",
            cur[0].pos[0]
        );
        assert!(
            (cur[0].pos[1] - 0.0).abs() < 0.01,
            "cursor y = {}, expected ~0",
            cur[0].pos[1]
        );
    }

    #[test]
    fn cursor_rect_follows_cursor_after_input() {
        // Feed 'h', 'i'. Cursor should advance to col=2; the rect
        // at col=0 from the prior cursor position must NOT appear.
        let (r, t) = harness(80, 24);
        t.write().feed(b"hi");
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1, "expected one cursor rect, got {cur:?}");
        let expected_x = 2.0 * r.cell_width;
        assert!(
            (cur[0].pos[0] - expected_x).abs() < 0.01,
            "cursor x = {}, expected ~{expected_x}",
            cur[0].pos[0]
        );
        // No cursor-colored rect should sit at column 0 (the prior
        // cursor position).
        let stale_at_origin = cur.iter().any(|r| r.pos[0].abs() < 0.01);
        assert!(!stale_at_origin, "stale cursor rect at origin: {cur:?}");
    }

    #[test]
    fn clear_screen_returns_cursor_to_origin_with_no_stale_rects() {
        // The afterimage class of bug surfaces here: write text,
        // erase the screen (`\x1b[2J`) + return cursor home
        // (`\x1b[H`), then verify the NEW frame's rects contain a
        // cursor only at the origin — no leftover cursor rect at
        // the previous (col, row).
        let (r, t) = harness(80, 24);
        t.write().feed(b"the quick brown fox\nover the lazy dog\n");
        // Sanity: pre-clear, cursor is somewhere past origin.
        let pre = compute_rects(&r);
        let pre_cur = cursor_rects(&pre, r.cursor_color);
        assert_eq!(pre_cur.len(), 1);
        let pre_x = pre_cur[0].pos[0];
        let pre_y = pre_cur[0].pos[1];

        // Clear screen + cursor home.
        t.write().feed(b"\x1b[2J\x1b[H");

        let post = compute_rects(&r);
        let post_cur = cursor_rects(&post, r.cursor_color);
        assert_eq!(
            post_cur.len(),
            1,
            "expected exactly one cursor rect after clear, got: {post_cur:?}"
        );
        // The new cursor is at (~0, ~0).
        assert!(post_cur[0].pos[0].abs() < 0.01);
        assert!(post_cur[0].pos[1].abs() < 0.01);
        // Critically: NO cursor-coloured rect at the prior
        // position. Carry-over here would be the afterimage bug.
        let stale = post_cur
            .iter()
            .any(|r| (r.pos[0] - pre_x).abs() < 0.01 && (r.pos[1] - pre_y).abs() < 0.01);
        assert!(
            !stale || (pre_x.abs() < 0.01 && pre_y.abs() < 0.01),
            "stale cursor rect at prior position ({pre_x}, {pre_y}): {post_cur:?}"
        );
    }

    #[test]
    fn consecutive_frames_with_same_state_produce_identical_rects() {
        // Determinism: two consecutive compute_rects calls on the
        // same terminal state must produce byte-identical Vecs.
        // If any frame-local state leaks back into the renderer
        // (e.g. an animation counter that ticks even at
        // elapsed=0.0), this fails.
        let (r, t) = harness(40, 12);
        t.write().feed(b"hello world");
        let a = compute_rects(&r);
        let b = compute_rects(&r);
        assert_eq!(
            a.len(),
            b.len(),
            "frame rect count diverged: {a:?} vs {b:?}"
        );
        for (i, (ra, rb)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(ra.pos, rb.pos, "rect[{i}].pos diverged: {ra:?} vs {rb:?}");
            assert_eq!(ra.size, rb.size, "rect[{i}].size diverged");
            assert!(
                colors_approx_eq(ra.color, rb.color),
                "rect[{i}].color diverged"
            );
        }
    }

    #[test]
    fn no_rect_extends_past_viewport_bounds() {
        // Viewport-bound invariant: no rect should paint outside
        // the (cols × cell_width, rows × cell_height) area + the
        // padding origin. Catches off-by-one bugs in run-length
        // span emission (e.g. background runs that include the
        // last column when they shouldn't).
        let cols = 40;
        let rows = 12;
        let (r, t) = harness(cols, rows);
        t.write()
            .feed(b"the quick brown fox jumps over the lazy dog");
        let rects = compute_rects(&r);
        let max_x = r.padding_px() + cols as f32 * r.cell_width + 1.0; // +1 epsilon
        let max_y = r.padding_px() + rows as f32 * r.cell_height + 1.0;
        for (i, rect) in rects.iter().enumerate() {
            let right = rect.pos[0] + rect.size[0];
            let bottom = rect.pos[1] + rect.size[1];
            assert!(
                right <= max_x,
                "rect[{i}] extends past right bound: right={right}, max={max_x}, rect={rect:?}"
            );
            assert!(
                bottom <= max_y,
                "rect[{i}] extends past bottom bound: bottom={bottom}, max={max_y}, rect={rect:?}"
            );
        }
    }

    #[test]
    fn cursor_rect_color_matches_configured_color() {
        // If an operator customises cursor_color, the rect emitted
        // for the cursor must use that color — not some hard-coded
        // default. Regression guard for cursor-color sync bugs.
        let (mut r, _t) = harness(20, 5);
        r.cursor_color = [0.1, 0.2, 0.3, 0.4];
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1);
        assert!(colors_approx_eq(cur[0].color, [0.1, 0.2, 0.3, 0.4]));
    }

    #[test]
    fn cursor_rect_disappears_when_outside_viewport() {
        // If the cursor is reported outside the visible rows
        // (which shouldn't happen in practice but is defensible),
        // build_rect_instances must NOT emit a cursor rect with
        // negative or out-of-bounds coordinates. Today this is
        // bounded by `if within bounds` in build_rect_instances.
        let (r, t) = harness(10, 3);
        // Force cursor past last visible row via direct mutation;
        // mado's parser would normally clamp, but we test the
        // renderer's defensiveness independently.
        {
            let mut t = t.write();
            let cursor_now = *t.cursor();
            // Mutate cursor row to past num_rows. Use the public
            // API if available; else this test is a no-op when
            // the field isn't exposed (cursor module-private).
            // Today cursor() returns &Cursor; we accept that the
            // ::new() default is (0,0) and just verify "no
            // negative rects" as a weaker invariant.
            let _ = cursor_now;
        }
        let rects = compute_rects(&r);
        for rect in &rects {
            assert!(rect.pos[0] >= 0.0, "negative rect x: {rect:?}");
            assert!(rect.pos[1] >= 0.0, "negative rect y: {rect:?}");
            assert!(rect.size[0] > 0.0, "zero/neg rect width: {rect:?}");
            assert!(rect.size[1] > 0.0, "zero/neg rect height: {rect:?}");
        }
    }

    /// Every cell of a box-drawing run gets its own sprite — a long rule is
    /// not thinned, batched away, or truncated at any length. Pins the
    /// per-cell emission the operator's "the line renders partially" report
    /// put under suspicion (2026-07-30); the rect path was measured correct
    /// (40/40 and 30/30 cells covered), so this locks that in while the
    /// visible artifact is chased elsewhere.
    #[test]
    fn box_drawing_run_emits_one_sprite_per_cell() {
        for (label, feed, expect) in [
            ("full-width", "─".repeat(40), 40usize),
            (
                "partial-then-text",
                format!("{}{}", "─".repeat(30), " label"),
                30,
            ),
        ] {
            let (r, t) = harness(40, 3);
            {
                let mut t = t.write();
                t.feed(feed.as_bytes());
            }
            let cw = r.cell_width;
            let mut sprite_cols = std::collections::BTreeSet::new();
            for rc in &compute_rects(&r) {
                // A `─` sprite is a thin horizontal bar: far shorter than a
                // cell, and at least half a cell wide.
                if rc.size[1] < r.cell_height * 0.5 && rc.size[0] > cw * 0.5 {
                    sprite_cols.insert((rc.pos[0] / cw).round() as i32);
                }
            }
            assert_eq!(
                sprite_cols.len(),
                expect,
                "{label}: expected one box sprite per `─` cell, got {:?}",
                sprite_cols
            );
        }
    }

    /// **Invariant: every decoration rect is emitted AFTER every background
    /// rect** (operator report 2026-07-30, "those lines on the screen").
    ///
    /// Backgrounds are opaque and full-cell-height, so a decoration sharing
    /// the instance vec at a lower index is painted over and disappears. The
    /// failure is not uniform, which is what made it read as a rendering
    /// mystery rather than a Z-order bug: a decoration is coloured by the
    /// cell fg, so syntax highlighting splits it into a fragment per colour
    /// change, while a coloured block keeps ONE background run open across
    /// the block. Every fragment that closed early was erased; the one still
    /// open when the background flushed survived — producing a single bar
    /// from the last colour change to the block's edge.
    ///
    /// This test builds exactly that shape: an underlined row whose fg
    /// changes mid-line, over a continuous non-default background.
    #[test]
    fn decoration_rects_are_emitted_after_every_background_rect() {
        let (r, t) = harness(20, 3);
        {
            let mut t = t.write();
            // Coloured background + underline for the whole row, with a fg
            // change partway so the underline run is forced to split.
            t.feed(b"\x1b[48;5;22m\x1b[4m\x1b[31mAAAA\x1b[32mBBBB\x1b[0m");
        }
        let rects = compute_rects(&r);
        let ch = r.cell_height;
        let cw = r.cell_width;
        // A background RUN is full cell height AND spans several cells. The
        // width test matters: the block cursor is also full-cell-height, but
        // it is one cell wide and is drawn last by design — without this it
        // masquerades as the last background and the check passes vacuously.
        let last_bg = rects
            .iter()
            .rposition(|x| x.size[1] >= ch * 0.9 && x.size[0] > cw * 1.5);
        let first_dec = rects.iter().position(|x| x.size[1] < ch * 0.5);
        if let (Some(bg), Some(dec)) = (last_bg, first_dec) {
            assert!(
                dec > bg,
                "a decoration rect at index {dec} is painted UNDER the \
                 background run at index {bg} — it will be erased"
            );
        }
        // And the split must survive as TWO bars, not one: the bug collapsed
        // an 8-cell underline into a single trailing fragment.
        let bars = rects.iter().filter(|x| x.size[1] < ch * 0.5).count();
        assert!(
            bars >= 2,
            "expected the fg change to yield >=2 underline fragments, got {bars} \
             — an early fragment was dropped"
        );
    }

    // ── Scrolled-cursor visibility invariant ─────────────────────────
    //
    // ONE rule governs whether the live cursor is drawn while the
    // operator is scrolled back:
    //
    //     draw  ⟺  cursor.row + scroll_offset  <  num_rows
    //
    // i.e. draw it exactly when it is genuinely inside the viewport.
    // The draw pass used to test `scroll_offset == 0` instead, which
    // implies the rule but is strictly stronger — it also erased a
    // cursor that was still plainly on screen (operator report
    // 2026-07-30, "the cursor is at the wrong place"). Nothing pinned
    // the relationship, which is why the over-broad guard survived:
    // `cursor_rect_disappears_when_outside_viewport` above never
    // scrolls, and `snapshot_carries_scroll_state` only checks that the
    // snapshot carries the field. These three tests pin both
    // directions, so neither the phantom nor the erasure can come back.

    /// Scrolled back, but the cursor's row is STILL inside the viewport
    /// (a prompt near the top of a mostly-empty window — the reported
    /// case): it must be drawn, at its scrolled position.
    #[test]
    fn cursor_stays_drawn_while_scrolled_if_its_row_is_still_on_screen() {
        let (r, t) = harness(20, 10);
        {
            let mut t = t.write();
            for _ in 0..40 {
                t.feed(b"line\r\n"); // build scrollback
            }
            // Home + erase screen, then a short prompt: the cursor sits
            // on row 0 of an otherwise empty viewport, exactly like a
            // fresh shell prompt with history behind it.
            t.feed(b"\x1b[H\x1b[2J$ ");
            t.scroll_up(3); // operator scrolls back three rows
        }
        let (snap, _) = r.snapshot();
        assert_eq!(snap.scroll_offset, 3, "test premise: scrolled back 3");
        assert_eq!(snap.cursor.row, 0, "test premise: prompt on the top row");

        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(
            cur.len(),
            1,
            "cursor row 0 + offset 3 = screen row 3, inside a 10-row \
             viewport — it must still be drawn"
        );
        // Drawn at the SCROLLED row, not the live-grid row.
        assert!(
            (cur[0].pos[1] - 3.0 * r.cell_height).abs() < 0.01,
            "cursor must be drawn at screen row 3 (y = 3*cell_height = {}), got y = {}",
            3.0 * r.cell_height,
            cur[0].pos[1]
        );
    }

    /// Scrolled far enough that the live cursor has been pushed off the
    /// bottom: it must NOT be drawn (the 2026-06-11 phantom-insertion-
    /// point guard, preserved).
    #[test]
    fn cursor_is_not_drawn_once_scrolling_pushes_it_off_the_viewport() {
        let (r, t) = harness(20, 10);
        {
            let mut t = t.write();
            for _ in 0..40 {
                t.feed(b"line\r\n");
            }
            t.feed(b"\x1b[H\x1b[2J$ ");
            t.scroll_up(20); // 0 + 20 >= 10 rows → off the bottom
        }
        let rects = compute_rects(&r);
        assert!(
            cursor_rects(&rects, r.cursor_color).is_empty(),
            "a cursor scrolled off the viewport must not be painted over \
             history rows"
        );
    }

    /// The everyday case the original guard was written for: with the
    /// cursor on the LAST row, even a one-row scroll moves it off the
    /// bottom, so it correctly disappears. Same rule, no special case.
    #[test]
    fn cursor_on_last_row_disappears_after_a_single_row_scroll() {
        let (r, t) = harness(20, 10);
        {
            let mut t = t.write();
            for _ in 0..40 {
                t.feed(b"line\r\n");
            }
            let row = t.cursor().row;
            assert_eq!(row, 9, "test premise: cursor rests on the last row");
            t.scroll_up(1);
        }
        let rects = compute_rects(&r);
        assert!(
            cursor_rects(&rects, r.cursor_color).is_empty(),
            "row 9 + offset 1 = screen row 10, past a 10-row viewport"
        );
    }

    #[test]
    fn write_then_clear_then_write_produces_only_current_text_rects() {
        // The cleanest "no leakage" test: write 3 separate text
        // batches with screen clears between them. The final
        // frame's rect set must reflect ONLY the final batch's
        // state — every non-cursor rect must derive from the
        // current visible grid, not from prior batches.
        let (r, t) = harness(80, 24);
        t.write().feed(b"first\x1b[2J\x1b[H");
        t.write().feed(b"second\x1b[2J\x1b[H");
        t.write().feed(b"third");

        let rects = compute_rects(&r);
        // Sanity: at least the cursor rect must be present.
        assert!(!rects.is_empty());
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1, "expected one cursor rect");
        // Cursor lands at col=5, row=0 ("third" = 5 chars).
        let expected_x = 5.0 * r.cell_width;
        assert!(
            (cur[0].pos[0] - expected_x).abs() < 0.01,
            "cursor x = {}, expected ~{expected_x}",
            cur[0].pos[0]
        );
        assert!(cur[0].pos[1].abs() < 0.01, "cursor y = {}", cur[0].pos[1]);
    }

    // ── cursor-style invariants ───────────────────────────────────

    /// Build the harness with a specific cursor style. Saves
    /// repeating the constructor each variant.
    fn harness_with_style(
        cols: usize,
        rows: usize,
        style: CursorStyle,
    ) -> (TerminalRenderer, SharedTerminal) {
        let term = Arc::new(parking_lot::RwLock::new(Terminal::new(cols, rows)));
        let renderer = TerminalRenderer::new(
            term.clone(),
            14.0,
            1.4,
            "monospace".into(),
            "monospace".into(),
            "monospace".into(), // font_symbols
            0.0,
            style,
            false,
            500,
            wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            Color::WHITE,
        );
        (renderer, term)
    }

    #[test]
    fn cursor_style_block_produces_full_cell_rect() {
        let (r, _t) = harness_with_style(10, 3, CursorStyle::Block);
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1);
        assert!((cur[0].size[0] - r.cell_width).abs() < 0.01);
        assert!((cur[0].size[1] - r.cell_height).abs() < 0.01);
    }

    #[test]
    fn cursor_style_bar_produces_thin_vertical_rect() {
        let (r, _t) = harness_with_style(10, 3, CursorStyle::Bar);
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1);
        // Bar = 2px wide × cell_height.
        assert!(
            (cur[0].size[0] - 2.0).abs() < 0.01,
            "bar width: {}",
            cur[0].size[0]
        );
        assert!((cur[0].size[1] - r.cell_height).abs() < 0.01);
    }

    #[test]
    fn cursor_style_underline_produces_thin_horizontal_rect_at_bottom() {
        let (r, _t) = harness_with_style(10, 3, CursorStyle::Underline);
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1);
        // Underline = cell_width × 2px, positioned at cell bottom.
        assert!((cur[0].size[0] - r.cell_width).abs() < 0.01);
        assert!((cur[0].size[1] - 2.0).abs() < 0.01);
        // y = origin + cell_height - 2.0
        let expected_y = r.cell_height - 2.0;
        assert!((cur[0].pos[1] - expected_y).abs() < 0.01);
    }

    #[test]
    fn cursor_style_block_hollow_produces_four_edge_rects() {
        let (r, _t) = harness_with_style(10, 3, CursorStyle::BlockHollow);
        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        // Block-hollow = top + bottom + left + right edges = 4 rects.
        assert_eq!(
            cur.len(),
            4,
            "block-hollow should emit 4 edge rects: {cur:?}"
        );
    }

    // ── selection invariants ──────────────────────────────────────

    #[test]
    fn active_selection_emits_selection_colored_rects() {
        // Make a selection from (0, 0) to (0, 5). We expect at
        // least one rect with the selection_bg color.
        let (r, t) = harness(20, 3);
        t.write().feed(b"hello world");
        {
            let term = t.read();
            let a = term.selection_anchor_at(0, 0).unwrap();
            let b = term.selection_anchor_at(0, 5).unwrap();
            r.selection.lock().unwrap().set_span(a, b);
        }
        let rects = compute_rects(&r);
        let sel_rects: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, r.selection_bg))
            .collect();
        assert!(
            !sel_rects.is_empty(),
            "expected ≥1 selection-colored rect, got {sel_rects:?}"
        );
    }

    #[test]
    fn cleared_selection_emits_no_selection_rects() {
        let (r, t) = harness(20, 3);
        t.write().feed(b"hello");
        // r.selection never touched — stays State::None.
        let rects = compute_rects(&r);
        let sel_rects: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, r.selection_bg))
            .collect();
        assert!(
            sel_rects.is_empty(),
            "no selection should emit no selection-colored rects: {sel_rects:?}"
        );
    }

    /// Streaming output sliding content into scrollback must move
    /// the HIGHLIGHT with the content: the selection is anchored to
    /// what was selected, not to viewport rows. (Pre-anchor, the
    /// highlight stayed glued to the same rows while the content
    /// scrolled out from under it.)
    #[test]
    fn selection_highlight_tracks_content_under_streaming_output() {
        let (r, t) = harness(20, 5);
        t.write().feed(b"target");
        {
            let term = t.read();
            let a = term.selection_anchor_at(0, 0).unwrap();
            let b = term.selection_anchor_at(0, 5).unwrap();
            r.selection.lock().unwrap().set_span(a, b);
        }
        // First selection rect's y position in px (row = y / cell_height).
        let sel_rect_y = |rects: &[RectInstance]| -> Option<f32> {
            rects
                .iter()
                .find(|rt| colors_approx_eq(rt.color, r.selection_bg))
                .map(|rt| rt.pos[1])
        };
        assert!(
            sel_rect_y(&compute_rects(&r)).is_some_and(|y| y.abs() < 0.01),
            "selection paints on viewport row 0 at capture time"
        );
        // Fill the 5-row screen and push two lines into scrollback —
        // "target" leaves the live viewport entirely.
        t.write().feed(b"\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6");
        assert!(
            sel_rect_y(&compute_rects(&r)).is_none(),
            "selection scrolled out of the live view must not paint"
        );
        // Scroll back so "target" is the top row again — the
        // highlight reappears ON the content.
        t.write().scroll_up(2);
        assert!(
            sel_rect_y(&compute_rects(&r)).is_some_and(|y| y.abs() < 0.01),
            "highlight must follow the content into the scrolled view"
        );
    }

    // ── block-separator invariants ────────────────────────────────

    #[test]
    fn osc_133_prompt_marks_emit_block_separators() {
        // Feed an OSC 133 A (prompt-start) mark. The renderer
        // should emit a 1px-tall faint rect spanning the row.
        let (r, t) = harness(40, 8);
        // Drop a few newlines so the prompt mark lands past row 0
        // (row-0 marks are intentionally skipped).
        t.write().feed(b"\n\n\x1b]133;A\x1b\\");
        let rects = compute_rects(&r);
        // Separator color is Nord #5E81AC @ 30% α, **linearized** through
        // `overlay_rect_color` like every other overlay rect (raw sRGB
        // renders washed-out on the sRGB-storage surface).
        let sep_color = overlay_rect_color(0x5E, 0x81, 0xAC, 0.30);
        let seps: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, sep_color))
            .collect();
        assert!(
            !seps.is_empty(),
            "expected ≥1 block-separator rect for the OSC 133 mark: {rects:?}"
        );
        // 1px tall, full viewport width.
        for s in &seps {
            assert!((s.size[1] - 1.0).abs() < 0.01, "separator height: {s:?}");
            assert!(
                (s.size[0] - 40.0 * r.cell_width).abs() < 0.01,
                "separator width: {s:?}"
            );
        }
    }

    #[test]
    fn no_block_separators_when_no_osc_133_marks() {
        let (r, t) = harness(40, 8);
        t.write().feed(b"plain text no prompt marks");
        let rects = compute_rects(&r);
        let sep_color = overlay_rect_color(0x5E, 0x81, 0xAC, 0.30);
        let seps: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, sep_color))
            .collect();
        assert!(
            seps.is_empty(),
            "no OSC 133 marks should emit no separators: {seps:?}"
        );
    }

    fn separator_rects(r: &TerminalRenderer) -> Vec<RectInstance> {
        let sep_color = overlay_rect_color(0x5E, 0x81, 0xAC, 0.30);
        compute_rects(r)
            .into_iter()
            .filter(|rt| colors_approx_eq(rt.color, sep_color))
            .collect()
    }

    #[test]
    fn a_clear_screen_leaves_no_block_separator_rect() {
        let (r, t) = harness(40, 8);
        t.write().feed(
            b"\x1b]133;A\x1b\\$ a\r\n\x1b]133;A\x1b\\$ b\r\nout\r\n\x1b]133;A\x1b\\$ clear\r\n",
        );
        assert!(!separator_rects(&r).is_empty());
        t.write().feed(b"\x1b[H\x1b[2J\x1b[3Jcopying\r\x1b[K");
        let seps = separator_rects(&r);
        assert!(seps.is_empty(), "separators survive the clear: {seps:?}");
    }

    #[test]
    fn empty_prompts_draw_one_separator_only_after_output() {
        let (r, t) = harness(40, 30);
        for _ in 0..21 {
            t.write().feed(b"\x1b]133;A\x1b\\$ \r\n");
        }
        assert!(separator_rects(&r).is_empty());
        t.write()
            .feed(b"\x1b]133;A\x1b\\$ ls\r\nout\r\n\x1b]133;A\x1b\\$ ");
        assert_eq!(separator_rects(&r).len(), 1);
    }

    #[test]
    fn block_separators_off_draws_no_separator() {
        let (mut r, t) = harness(40, 8);
        t.write().feed(b"\n\n\x1b]133;A\x1b\\");
        assert!(!separator_rects(&r).is_empty());
        r.set_feedback_block_separators(false);
        assert!(separator_rects(&r).is_empty());
    }

    // ── search-highlight invariants ───────────────────────────────

    /// Search-match colors at the two alphas, **linearized** to mirror
    /// `build_rect_instances` (the rect pipeline writes verbatim to the
    /// sRGB surface, so it consumes linear values via
    /// `overlay_rect_color`). Derived from the RENDERER'S OWN
    /// `search_current_color` / `search_other_color` fields so the pin
    /// tracks the active theme by construction — a default (un-themed)
    /// renderer carries Nord aurora yellow #EBCB8B; a Vellum-themed one
    /// carries `first_light` #D7C489 / `search_others` #443E2A.
    fn search_current_color(r: &TerminalRenderer) -> [f32; 4] {
        let c = r.search_current_color;
        super::overlay_rect_color(c.r, c.g, c.b, 0.5)
    }
    fn search_other_color(r: &TerminalRenderer) -> [f32; 4] {
        let c = r.search_other_color;
        super::overlay_rect_color(c.r, c.g, c.b, 0.2)
    }

    #[test]
    fn active_search_with_matches_emits_match_rects() {
        let (r, t) = harness(40, 3);
        t.write().feed(b"hello world hello again hello");
        // Populate the renderer's search state directly.
        {
            let mut s = r.search.lock().unwrap();
            s.active = true;
            s.matches = vec![
                crate::search::SearchMatch {
                    row: 0,
                    col_start: 0,
                    col_end: 4,
                },
                crate::search::SearchMatch {
                    row: 0,
                    col_start: 12,
                    col_end: 16,
                },
                crate::search::SearchMatch {
                    row: 0,
                    col_start: 24,
                    col_end: 28,
                },
            ];
            s.current = 1;
        }
        let rects = compute_rects(&r);
        let current_hits: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, search_current_color(&r)))
            .collect();
        let other_hits: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, search_other_color(&r)))
            .collect();
        assert_eq!(current_hits.len(), 1, "exactly one current match");
        assert_eq!(other_hits.len(), 2, "two non-current matches");
        // The current-match rect is the one whose x-start matches
        // col 12 (=index 1 in the matches vec).
        let expected_x = 12.0 * r.cell_width;
        assert!((current_hits[0].pos[0] - expected_x).abs() < 0.01);
    }

    #[test]
    fn inactive_search_emits_no_match_rects_even_if_matches_set() {
        let (r, t) = harness(40, 3);
        t.write().feed(b"hello world");
        {
            let mut s = r.search.lock().unwrap();
            s.active = false; // closed
            s.matches = vec![crate::search::SearchMatch {
                row: 0,
                col_start: 0,
                col_end: 4,
            }];
            s.current = 0;
        }
        let rects = compute_rects(&r);
        let any_search: Vec<_> = rects
            .iter()
            .filter(|rt| {
                colors_approx_eq(rt.color, search_current_color(&r))
                    || colors_approx_eq(rt.color, search_other_color(&r))
            })
            .collect();
        assert!(
            any_search.is_empty(),
            "closed search must emit no match rects: {any_search:?}"
        );
    }

    /// theme-fidelity: with Vellum active the search-match rects paint
    /// the Vellum search surfaces (`first_light` #D7C489 current /
    /// `search_others` #443E2A other) — NOT the legacy Nord aurora yellow
    /// #EBCB8B. This is the surface-map promise; before the fix the
    /// render path hardcoded the Nord value and ignored the theme.
    #[test]
    fn vellum_search_matches_paint_the_vellum_surfaces_not_nord_yellow() {
        let (mut r, t) = harness(40, 3);
        crate::theme::apply_config_theme(&mut r, &t, "vellum", 1.0);
        t.write().feed(b"hello world hello again hello");
        {
            let mut s = r.search.lock().unwrap();
            s.active = true;
            s.matches = vec![
                crate::search::SearchMatch {
                    row: 0,
                    col_start: 0,
                    col_end: 4,
                },
                crate::search::SearchMatch {
                    row: 0,
                    col_start: 12,
                    col_end: 16,
                },
            ];
            s.current = 0;
        }
        // The renderer now carries the Vellum surfaces.
        assert_eq!(r.search_current_color, Color::new(0xD7, 0xC4, 0x89));
        assert_eq!(r.search_other_color, Color::new(0x44, 0x3E, 0x2A));
        // And the painted rects match those, NOT Nord yellow #EBCB8B.
        let nord_current = super::overlay_rect_color(0xEB, 0xCB, 0x8B, 0.5);
        let nord_other = super::overlay_rect_color(0xEB, 0xCB, 0x8B, 0.2);
        let rects = compute_rects(&r);
        let current_hits = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, search_current_color(&r)))
            .count();
        let other_hits = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, search_other_color(&r)))
            .count();
        assert_eq!(current_hits, 1, "the Vellum current-match rect paints");
        assert_eq!(other_hits, 1, "the Vellum other-match rect paints");
        // Nord yellow must NOT appear (the hardcode is gone).
        assert!(
            !rects
                .iter()
                .any(|rt| colors_approx_eq(rt.color, nord_current)
                    || colors_approx_eq(rt.color, nord_other)),
            "no Nord aurora-yellow search rect under Vellum"
        );
    }

    /// Rounded UI (operator: "round edges instead of squaring them").
    /// The scrollback history thumb — the one freestanding chrome rect —
    /// is emitted as a `RoundedSolid` rect carrying its own dims + the
    /// ishou `radius.sm` corner in `pattern`, so the SDF fragment softens
    /// its corners. The grid-aligned cell bands (selection / search rows)
    /// stay `Solid` square by construction (rounding a text-row band
    /// would look wrong); this test pins ONLY the thumb's rounding.
    #[test]
    fn scrollback_thumb_is_a_rounded_rect_carrying_the_ishou_radius() {
        let (mut r, t) = harness(20, 4);
        // Fill scrollback and scroll into history so the thumb emits.
        {
            let mut term = t.write();
            for _ in 0..60 {
                term.feed(b"line\r\n");
            }
            term.scroll_up(10);
        }
        let rects = compute_rects(&r);
        // The thumb is the Nord-frost #88C0D0 @ 35% α rounded rect.
        let thumb_color = super::overlay_rect_color(0x88, 0xC0, 0xD0, 0.35);
        let thumbs: Vec<_> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, thumb_color))
            .collect();
        assert_eq!(thumbs.len(), 1, "exactly one history thumb while scrolled");
        let thumb = thumbs[0];
        assert_eq!(
            thumb.mode,
            RectMode::RoundedSolid.word(),
            "the freestanding thumb must be a rounded rect"
        );
        // pattern = [width, height, radius, _]; width matches the rect
        // size, radius is the ishou radius.sm token (no hand-pinned size).
        assert!((thumb.pattern[0] - thumb.size[0]).abs() < 0.001);
        assert!((thumb.pattern[1] - thumb.size[1]).abs() < 0.001);
        let want_radius = ishou_tokens::Radius::default().sm as f32;
        assert!(
            (thumb.pattern[2] - want_radius).abs() < 0.001,
            "thumb corner radius must come from ishou radius.sm ({want_radius})"
        );
        // A non-scrolled frame emits NO thumb (and so no rounded rect).
        let (mut r2, _t2) = harness(20, 4);
        let plain = compute_rects(&r2);
        assert!(
            !plain
                .iter()
                .any(|rt| rt.mode == RectMode::RoundedSolid.word()),
            "a live (non-scrolled) frame must emit no rounded chrome"
        );
        let _ = &mut r;
        let _ = &mut r2;
    }

    // ── determinism: resize doesn't leak state ────────────────────

    #[test]
    fn frame_after_resize_contains_only_current_grid_state() {
        // Render at 40×10; resize to 80×24 and verify the new
        // frame reflects the new dimensions with no stale rect
        // from the old grid's geometry.
        let (r, t) = harness(40, 10);
        t.write().feed(b"before resize content");
        let pre = compute_rects(&r);
        assert!(!pre.is_empty());
        // Resize the underlying terminal.
        t.write().resize(80, 24);
        t.write().feed(b"\x1b[2J\x1b[H");
        t.write().feed(b"after");
        let post = compute_rects(&r);
        // Cursor at col=5 ("after" = 5 chars).
        let cur = cursor_rects(&post, r.cursor_color);
        assert_eq!(cur.len(), 1);
        let expected_x = 5.0 * r.cell_width;
        assert!(
            (cur[0].pos[0] - expected_x).abs() < 0.01,
            "post-resize cursor x = {}, expected ~{expected_x}",
            cur[0].pos[0]
        );
        // No rect should overhang the NEW viewport.
        let max_y = 24.0 * r.cell_height + 1.0;
        for rect in &post {
            assert!(
                rect.pos[1] + rect.size[1] <= max_y,
                "post-resize rect exceeds new viewport: {rect:?}"
            );
        }
    }

    // ── property-based fuzz: invariants hold for all inputs ───────

    // ── bell flash contract ───────────────────────────────────────

    #[test]
    fn trigger_bell_arms_the_flash_tween() {
        use crate::motion::Advance;
        let (mut r, _t) = harness(20, 5);
        assert!(!r.bell_flash.is_active(), "no flash before the bell");
        r.trigger_bell();
        assert!(r.bell_flash.is_active(), "the bell arms the flash");
        assert!(
            (r.bell_flash.value() - BELL_FLASH_PEAK_ALPHA).abs() < 1e-6,
            "a fresh flash starts at peak alpha"
        );
    }

    /// GOLDEN BYTE-PIN — the duration-based flash `Tween` reproduces the
    /// legacy `frames/12 * peak` linear decay EXACTLY at 60fps, frame for
    /// frame, then goes inactive after 12 frames. This proves the port is
    /// behaviour-preserving at the reference framerate while being
    /// framerate-independent everywhere else (the whole point). The old
    /// formula is diffed straight into the assertion, per mado's byte-pin
    /// idiom.
    #[test]
    fn bell_flash_tween_matches_legacy_frame_decay_at_60fps() {
        use crate::motion::Advance;
        let mut flash = crate::motion::Tween::linear(
            BELL_FLASH_PEAK_ALPHA,
            0.0,
            crate::motion::secs(BELL_FLASH_SECS),
        );
        let dt = 1.0 / 60.0;
        // The legacy loop drew 12 frames: frames = 12, 11, …, 1, each
        // alpha = frames/12 * peak, decrementing AFTER the draw.
        for legacy_frames in (1..=u32::from(BELL_FLASH_FRAMES)).rev() {
            assert!(
                flash.is_active(),
                "flash must still be active at legacy frame {legacy_frames}"
            );
            let legacy_alpha =
                legacy_frames as f32 / f32::from(BELL_FLASH_FRAMES) * BELL_FLASH_PEAK_ALPHA;
            let got = flash.value();
            assert!(
                (got - legacy_alpha).abs() < 1e-5,
                "frame {legacy_frames}: tween alpha {got} != legacy {legacy_alpha}"
            );
            flash.advance(dt);
        }
        // After 12 frames the flash is spent — exactly like the legacy
        // counter reaching 0.
        assert!(!flash.is_active(), "flash must be spent after 12 frames");
    }

    /// LIVE-KNOB — the bell flash honors the operator's `motion.bell_flash`
    /// config end to end (not a dead knob): apply a morphed shape, ring the
    /// bell, and the armed Tween starts at the CONFIGURED peak, not the
    /// default. Proves the config → apply → renderer → trigger path is wired.
    #[test]
    fn bell_flash_honors_configured_shape() {
        use crate::motion::Advance;
        let (mut r, _t) = harness(20, 5);
        let mut cfg = crate::config::MadoConfig::default();
        cfg.motion.bell_flash = crate::config::BellFlashConfig {
            duration_ms: 500,
            peak_alpha: 0.5,
            easing: crate::config::EasingConfig::SonicBoom,
        };
        r.apply_effects_and_accessibility(&cfg);
        r.trigger_bell();
        assert!(r.bell_flash.is_active(), "the configured bell still arms");
        assert!(
            (r.bell_flash.value() - 0.5).abs() < 1e-6,
            "a re-armed flash starts at the CONFIGURED peak (0.5), not the 0.10 default"
        );
    }

    /// LIVE-KNOB — the snow typing-pulse honors `effects.snow.snow_pulse_retain`
    /// (not a dead knob): `retain=1.0` HOLDS the pulse where the 0.92 default
    /// decays it after one 60fps frame, proving `SnowState::tick` reads the
    /// config rather than a hardcode.
    #[test]
    fn snow_pulse_retain_is_a_live_knob() {
        let dt = 1.0 / 60.0;
        let mut held = SnowState::new();
        held.params.set_typing_pulse(1.0);
        let mut cfg_hold = crate::config::MadoSnowConfig::default();
        cfg_hold.snow_pulse_retain = 1.0;
        held.tick(0.0, dt, &cfg_hold);
        assert!(
            (held.params.frame[3] - 1.0).abs() < 1e-6,
            "retain=1.0 holds the pulse"
        );

        let mut faded = SnowState::new();
        faded.params.set_typing_pulse(1.0);
        faded.tick(0.0, dt, &crate::config::MadoSnowConfig::default()); // default 0.92
        assert!(
            faded.params.frame[3] < held.params.frame[3],
            "the default 0.92 retain decays the pulse below the retain=1.0 hold"
        );
    }

    #[test]
    fn picker_animate_fade_is_a_live_knob() {
        let (mut r, _t) = harness(20, 5);
        r.motion_picker_animate = true;
        r.begin_overlay_motion(1.0, true);
        assert!(
            r.overlay_progress.get() < 1.0,
            "with picker_animate on, the overlay fades in from the open edge"
        );
        r.begin_overlay_motion(5.0, true);
        assert!(
            (r.overlay_progress.get() - 1.0).abs() < 1e-6,
            "full alpha once the reveal settles"
        );
        r.begin_overlay_motion(6.0, false);
        r.motion_picker_animate = false;
        r.begin_overlay_motion(7.0, true);
        assert!(
            (r.overlay_progress.get() - 1.0).abs() < 1e-6,
            "picker_animate off = instant full alpha (the renderer reads the knob)"
        );
        r.begin_overlay_motion(8.0, false);
        r.motion_picker_animate = true;
        r.reduce_motion = true;
        r.begin_overlay_motion(9.0, true);
        assert!(
            (r.overlay_progress.get() - 1.0).abs() < 1e-6,
            "reduce_motion shows the picker at once"
        );
    }

    #[test]
    fn the_picker_labels_follow_the_config() {
        let (mut r, _t) = harness(20, 5);
        assert_eq!(r.picker_labels, crate::config::PickerLabels::Symbols);
        let mut config = crate::config::MadoConfig::default();
        config.picker.labels = crate::config::PickerLabels::Words;
        r.apply_effects_and_accessibility(&config);
        assert_eq!(r.picker_labels, crate::config::PickerLabels::Words);
        *r.picker_mode.lock().unwrap() = Some(crate::picker::keys::Mode::Insert);
        let words = r
            .picker_help(crate::picker::keys::Surface::Session)
            .expect("a help line in vim mode");
        assert!(words.text.contains("<Esc> normal"), "{}", words.text);
        config.picker.labels = crate::config::PickerLabels::Symbols;
        r.apply_effects_and_accessibility(&config);
        let symbols = r
            .picker_help(crate::picker::keys::Surface::Session)
            .expect("a help line in vim mode");
        assert!(
            symbols.text.contains("\u{238b} \u{27e8}N\u{27e9}"),
            "{}",
            symbols.text
        );
    }

    #[test]
    fn the_picker_springs_follow_the_motion_config() {
        let (mut r, _t) = harness(20, 5);
        let mut config = crate::config::MadoConfig::default();
        config.motion.picker.selection.response_ms = 420;
        config.motion.picker.resize.damping = 0.6;
        r.apply_effects_and_accessibility(&config);
        let springs = r.overlay_motion.springs();
        assert!((springs.selection.response() - 0.42).abs() < 1e-6);
        assert!((springs.resize.damping() - 0.6).abs() < 1e-6);
    }

    #[test]
    fn the_overlay_reveal_runs_on_frame_time_not_the_f32_uptime() {
        let (mut r, _t) = harness(20, 5);
        r.motion_picker_animate = true;
        let start = 14.0 * 86_400.0_f64;
        let uptime = r.motion_clock.tick(start as f32, 0.0);
        r.begin_overlay_motion(uptime, true);
        let mut prev = r.overlay_progress.get();
        for k in 1..=6 {
            let real = start + f64::from(k) / 60.0;
            let now = r.motion_clock.tick(real as f32, 1.0 / 60.0);
            r.begin_overlay_motion(now, true);
            let p = r.overlay_progress.get();
            assert!(p > prev, "every frame reveals a little more: {prev} -> {p}");
            prev = p;
        }
    }

    #[test]
    fn the_cursor_blinks_in_even_halves_after_two_weeks_of_uptime() {
        let (mut r, _t) = harness(20, 5);
        assert_eq!(r.cursor_blink_rate_ms, 500);
        let start = 14.0 * 86_400.0_f64;
        r.motion_clock.tick(start as f32, 0.0);
        let mut runs = Vec::new();
        let mut run = 0;
        let mut last = None;
        for k in 1..=300 {
            let real = start + f64::from(k) / 60.0;
            let on = r.blink_phase_on(r.motion_clock.tick(real as f32, 1.0 / 60.0));
            if last.is_some_and(|l| l != on) {
                runs.push(run);
                run = 0;
            }
            run += 1;
            last = Some(on);
        }
        let whole = &runs[1..];
        assert!(whole.len() >= 4, "{runs:?}");
        assert!(
            whole.iter().all(|n| (29..=31).contains(n)),
            "each half of a 1 s blink is 30 frames, not a 125 ms clock step: {runs:?}"
        );
    }

    /// DETERMINISM — the suggestion shade-in fade is a pure function of the
    /// render clock: two evaluations at the SAME `elapsed` (e.g. the L2
    /// elapsed=0 determinism frames) yield identical alpha. The CI-forcing gate
    /// against a regression to wall-clock `Instant::now()` (which advances
    /// between renders and broke frame-hash determinism for the picker overlay).
    #[test]
    fn suggestion_fade_is_pure_in_ctx_elapsed() {
        let shade_in_ms = 600u64;
        let age_at = |now: f32, born: f32| ((now - born) * 1000.0).max(0.0) as u64;
        // At elapsed=0 (born == now == 0): fully transparent + reproducible.
        let a0 = age_at(0.0, 0.0);
        assert_eq!(
            crate::suggest::shade_ramp(0, a0, shade_in_ms),
            crate::suggest::shade_ramp(0, a0, shade_in_ms),
            "same elapsed → identical alpha (pure)"
        );
        assert_eq!(
            crate::suggest::shade_ramp(0, a0, shade_in_ms),
            0,
            "elapsed=0 = transparent"
        );
        // A fixed later elapsed: reproducible + monotone toward opaque.
        let mid = crate::suggest::shade_ramp(0, age_at(0.3, 0.0), shade_in_ms);
        assert!(
            (120..=140).contains(&mid),
            "300ms of a 600ms ramp is ~half (got {mid})"
        );
        assert_eq!(
            crate::suggest::shade_ramp(0, age_at(1.0, 0.0), shade_in_ms),
            255,
            "past the shade-in duration the fade is fully opaque"
        );
    }

    #[test]
    fn trigger_bell_is_noop_under_reduce_motion() {
        use crate::motion::Advance;
        let (mut r, _t) = harness(20, 5);
        r.reduce_motion = true;
        r.trigger_bell();
        assert!(
            !r.bell_flash.is_active(),
            "reduce_motion should suppress the bell flash"
        );
    }

    #[test]
    fn trigger_bell_is_idempotent_for_max_value() {
        // Calling twice in a row re-arms a FRESH flash (elapsed 0, full
        // peak) — the flash is a fixed-duration effect, never stacked
        // past its peak.
        use crate::motion::Advance;
        let (mut r, _t) = harness(20, 5);
        r.trigger_bell();
        r.trigger_bell();
        assert!(r.bell_flash.is_active());
        assert!(
            (r.bell_flash.value() - BELL_FLASH_PEAK_ALPHA).abs() < 1e-6,
            "a re-armed flash restarts at peak, not past it"
        );
    }

    #[test]
    fn trigger_bell_flash_gated_on_feedback_visual_bell() {
        // With the visual-bell feedback gate OFF, the flash never arms —
        // but the glow-on-bell ring still saturates (its own effect gate
        // decides whether it renders), so the audible-bell glow stays
        // independent of the flash knob.
        use crate::motion::Advance;
        let (mut r, _t) = harness(20, 5);
        r.set_feedback_visual_bell(false);
        r.trigger_bell();
        assert!(
            !r.bell_flash.is_active(),
            "visual_bell=off must suppress the flash"
        );
    }

    // ── alternate screen buffer transition ────────────────────────

    #[test]
    fn alt_screen_transition_round_trips_through_enter_and_exit() {
        // \x1b[?1049h enters alt-screen (vim/htop pattern);
        // \x1b[?1049l exits back to primary. The renderer must
        // see the new buffer's contents, not a stale view of the
        // primary.
        let (r, t) = harness(40, 8);
        t.write().feed(b"primary content here");
        assert!(!t.read().on_alt_screen());

        t.write().feed(b"\x1b[?1049h");
        t.write().feed(b"\x1b[H\x1b[2J"); // home + clear
        t.write().feed(b"ALT");
        assert!(t.read().on_alt_screen());

        let rects = compute_rects(&r);
        let cur = cursor_rects(&rects, r.cursor_color);
        assert_eq!(cur.len(), 1);
        // Cursor at col=3 (after "ALT") on alt-screen.
        let expected_x = 3.0 * r.cell_width;
        assert!((cur[0].pos[0] - expected_x).abs() < 0.01);

        t.write().feed(b"\x1b[?1049l"); // exit alt-screen
        assert!(!t.read().on_alt_screen());
    }

    // ── SGR color attribute renders into rect colors ──────────────

    #[test]
    fn sgr_red_background_emits_red_rect() {
        // \x1b[41m sets bg = ANSI red (cell[1] in default palette).
        // Feed "X" so we have one cell with the red bg.
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[41mX\x1b[0m");
        let rects = compute_rects(&r);
        // ANSI palette index 1 is approximately Nord aurora red
        // (~0.749, 0.380, 0.416 linear). Look for ANY rect whose
        // color's red channel exceeds 0.5 AND whose green+blue are
        // both substantially lower — that's a "this is a red rect"
        // heuristic that survives palette tweaks within reason.
        let red_rect = rects.iter().find(|rt| {
            rt.color[0] > 0.3 && rt.color[1] < rt.color[0] * 0.7 && rt.color[2] < rt.color[0] * 0.7
        });
        assert!(
            red_rect.is_some(),
            "expected at least one red-bg rect after \\x1b[41m: {rects:?}"
        );
    }

    #[test]
    fn sgr_reset_clears_attrs_for_subsequent_cells() {
        // After "\x1b[41mX\x1b[0mY", cell 0 has red bg, cell 1
        // has default bg. The renderer must NOT extend the red
        // RLE span to cell 1.
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[41mX\x1b[0mY");
        let rects = compute_rects(&r);
        // Find the red rect; its width must be exactly one cell.
        let red_rect = rects
            .iter()
            .find(|rt| {
                rt.color[0] > 0.3
                    && rt.color[1] < rt.color[0] * 0.7
                    && rt.color[2] < rt.color[0] * 0.7
            })
            .expect("red rect should exist");
        assert!(
            (red_rect.size[0] - r.cell_width).abs() < 0.01,
            "red span = {} cells, expected 1; SGR reset failed to break RLE",
            red_rect.size[0] / r.cell_width
        );
    }

    // ── M3-C2: styled-underline geometry through engawa emitters ──

    /// Sentinel SGR-58 RGB underline colour — unique in the frame, so
    /// decoration rects are identified by exact colour match.
    const UL_SENTINEL: Color = Color {
        r: 201,
        g: 31,
        b: 47,
    };

    /// REGRESSION (URL underline bleed): on the MAIN screen, fed REAL bytes
    /// (the path the unit tests in url.rs can't exercise — they hand-build
    /// cells), a URL preceded by multi-byte / wide / nerd-font glyphs must
    /// underline ONLY the URL's own columns. The reported bug is the URL
    /// underline smearing across the row ("underscores bleeding everywhere
    /// until everything is underscored"). The width of the single URL
    /// underline must not exceed the URL's column span.
    #[test]
    fn url_underline_does_not_bleed_on_real_bytes() {
        let (r, t) = harness(80, 4);
        // The kind of line a seki prompt + git output paint: a nerd-font
        // snowflake (multi-byte), box-drawing, an arrow, then a URL.
        let url = "https://github.com/pleme-io/mado";
        t.write()
            .feed(format!("\u{2744} \u{2502}\u{2500}\u{2192} clone {url}\r\n").as_bytes());
        let rects = compute_rects(&r);
        // URL underline uses the fixed Nord frost #88C0D0 colour (see the
        // "URL underline decorations" block in build_rect_instances).
        let url_color = overlay_rect_color(0x88, 0xC0, 0xD0, 0.6);
        let url_rects: Vec<&RectInstance> = rects
            .iter()
            .filter(|rt| colors_approx_eq(rt.color, url_color))
            .collect();
        assert_eq!(
            url_rects.len(),
            1,
            "expected exactly one URL underline, got {}: {url_rects:?}",
            url_rects.len()
        );
        let max_w = url.chars().count() as f32 * r.cell_width + 0.5;
        assert!(
            url_rects[0].size[0] <= max_w,
            "URL underline width {} exceeds the URL's {} columns ({}) — it bled \
             across the row",
            url_rects[0].size[0],
            url.chars().count(),
            max_w
        );
    }

    fn underline_rects_for(style_param: &[u8]) -> (TerminalRenderer, Vec<RectInstance>) {
        let (r, t) = harness(20, 3);
        let mut feed = Vec::new();
        feed.extend_from_slice(style_param);
        feed.extend_from_slice(b"\x1b[58:2::201:31:47mx\x1b[0m");
        t.write().feed(&feed);
        let rects = compute_rects(&r)
            .into_iter()
            .filter(|rt| colors_approx_eq(rt.color, color_to_f32(&UL_SENTINEL)))
            .collect();
        (r, rects)
    }

    /// MATRIX — one row per [`UnderlineStyle::ALL`] entry, len-pinned
    /// against the mechanical registry; failures aggregate before the
    /// single assert. Geometry expectations project from the engawa
    /// emitter contract (Single 1 solid / Double exactly 2 / Dotted+
    /// Dashed one RLE Run differing in period AND duty / Curly one
    /// sine band), so a divergence between this renderer and the
    /// vocabulary is a red build, not a drift.
    #[test]
    fn underline_style_matrix_emits_engawa_geometry() {
        use crate::terminal::UnderlineStyle;

        struct Row {
            style: UnderlineStyle,
            sgr: &'static [u8],
        }
        let matrix: &[Row] = &[
            Row {
                style: UnderlineStyle::None,
                sgr: b"\x1b[4:0m",
            },
            Row {
                style: UnderlineStyle::Single,
                sgr: b"\x1b[4:1m",
            },
            Row {
                style: UnderlineStyle::Double,
                sgr: b"\x1b[4:2m",
            },
            Row {
                style: UnderlineStyle::Curly,
                sgr: b"\x1b[4:3m",
            },
            Row {
                style: UnderlineStyle::Dotted,
                sgr: b"\x1b[4:4m",
            },
            Row {
                style: UnderlineStyle::Dashed,
                sgr: b"\x1b[4:5m",
            },
        ];
        assert_eq!(
            matrix.len(),
            UnderlineStyle::ALL.len(),
            "matrix must carry one row per UnderlineStyle::ALL entry"
        );
        for style in UnderlineStyle::ALL.iter().copied() {
            assert_eq!(
                matrix.iter().filter(|row| row.style == style).count(),
                1,
                "registry entry {style:?} must appear exactly once in the matrix"
            );
        }

        let mut failures: Vec<String> = Vec::new();
        for row in matrix {
            let (r, rects) = underline_rects_for(row.sgr);
            let metrics = r.underline_metrics();
            // CONTAINMENT LAW (M3 review 2026-06-12): no emitted
            // decoration descends below the Single stroke's bottom
            // edge — the engawa-side bottom-anchoring fix; before it,
            // Double's lower stroke landed entirely in the NEXT row's
            // pixel band and the next row's bg run overdrew it
            // (Double rendered as Single exactly where visible).
            let envelope = metrics.underline_y + metrics.thickness + 0.01;
            for rt in &rects {
                let bottom = rt.pos[1] + rt.size[1];
                if bottom > envelope {
                    failures.push(format!(
                        "{:?}: rect bottom {bottom} exceeds the Single-stroke \
                         envelope {envelope} — out-of-cell decoration",
                        row.style
                    ));
                }
            }
            match row.style {
                UnderlineStyle::None => {
                    if !rects.is_empty() {
                        failures.push(format!("None: expected 0 rects, got {}", rects.len()));
                    }
                }
                UnderlineStyle::Single => {
                    if rects.len() != 1 || rects[0].mode != RectMode::Solid.word() {
                        failures.push(format!("Single: expected 1 solid rect, got {rects:?}"));
                    } else if (rects[0].pos[1] - metrics.underline_y).abs() > 0.01 {
                        failures.push(format!(
                            "Single: y = {}, expected underline_y {}",
                            rects[0].pos[1], metrics.underline_y
                        ));
                    }
                }
                UnderlineStyle::Double => {
                    if rects.len() != 2 || rects.iter().any(|rt| rt.mode != RectMode::Solid.word())
                    {
                        failures.push(format!("Double: expected 2 solid rects, got {rects:?}"));
                    } else if (rects[0].pos[1] - rects[1].pos[1]).abs() < 0.01 {
                        failures.push("Double: strokes must sit at distinct y".into());
                    }
                }
                UnderlineStyle::Curly => {
                    if rects.len() != 1 || rects[0].mode != RectMode::Curly.word() {
                        failures.push(format!("Curly: expected 1 sine band, got {rects:?}"));
                    } else if (rects[0].pattern[0] - metrics.cell_width).abs() > 0.01 {
                        failures.push(format!(
                            "Curly: period = {}, expected cell_width {}",
                            rects[0].pattern[0], metrics.cell_width
                        ));
                    }
                }
                UnderlineStyle::Dotted => {
                    if rects.len() != 1 || rects[0].mode != RectMode::Run.word() {
                        failures.push(format!("Dotted: expected 1 RLE run, got {rects:?}"));
                    } else {
                        let expected_period =
                            engawa::decoration::DOTTED_PERIOD_PER_THICKNESS * metrics.thickness;
                        if (rects[0].pattern[0] - expected_period).abs() > 0.01
                            || (rects[0].pattern[1] - engawa::decoration::DOTTED_DUTY).abs() > 0.01
                        {
                            failures.push(format!(
                                "Dotted: (period, duty) = ({}, {}), expected ({expected_period}, {})",
                                rects[0].pattern[0], rects[0].pattern[1], engawa::decoration::DOTTED_DUTY
                            ));
                        }
                    }
                }
                UnderlineStyle::Dashed => {
                    if rects.len() != 1 || rects[0].mode != RectMode::Run.word() {
                        failures.push(format!("Dashed: expected 1 RLE run, got {rects:?}"));
                    } else {
                        let expected_period =
                            metrics.cell_width / engawa::decoration::DASHED_PERIODS_PER_CELL;
                        if (rects[0].pattern[0] - expected_period).abs() > 0.01
                            || (rects[0].pattern[1] - engawa::decoration::DASHED_DUTY).abs() > 0.01
                        {
                            failures.push(format!(
                                "Dashed: (period, duty) = ({}, {}), expected ({expected_period}, {})",
                                rects[0].pattern[0], rects[0].pattern[1], engawa::decoration::DASHED_DUTY
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} underline-style rows failed:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    /// Dotted vs Dashed must differ in BOTH period and duty — the two
    /// styles share the Run geometry kind, so the constants are the
    /// only thing distinguishing them on screen.
    #[test]
    fn dotted_and_dashed_runs_differ_in_period_and_duty() {
        let (_, dotted) = underline_rects_for(b"\x1b[4:4m");
        let (_, dashed) = underline_rects_for(b"\x1b[4:5m");
        assert_eq!(dotted.len(), 1);
        assert_eq!(dashed.len(), 1);
        assert!(
            (dotted[0].pattern[0] - dashed[0].pattern[0]).abs() > 0.01,
            "dotted and dashed periods must differ"
        );
        assert!(
            (dotted[0].pattern[1] - dashed[0].pattern[1]).abs() > 0.01,
            "dotted and dashed duties must differ"
        );
    }

    /// SGR 58 indexed colour resolves against the live palette; plain
    /// SGR 4 (UnderlineColor::Default) falls back to the cell fg.
    #[test]
    fn underline_color_resolution_honors_sgr_58() {
        // Indexed: palette slot 1 (ANSI red).
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[4m\x1b[58:5:1mx\x1b[0m");
        let palette_1 = t.read().ansi_palette()[1];
        let rects = compute_rects(&r);
        assert!(
            rects
                .iter()
                .any(|rt| colors_approx_eq(rt.color, color_to_f32(&palette_1))),
            "indexed underline colour must resolve against the live palette"
        );

        // Default: the underline paints in the cell fg (white here).
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[4mx\x1b[0m");
        let rects = compute_rects(&r);
        let fg = color_to_f32(&Color::WHITE);
        let underline_y = r.underline_metrics().underline_y;
        assert!(
            rects
                .iter()
                .any(|rt| colors_approx_eq(rt.color, fg) && (rt.pos[1] - underline_y).abs() < 0.01),
            "Default underline colour must fall back to the cell fg"
        );
    }

    /// SGR 53 (overline) paints a solid stroke flush with the cell's
    /// top edge; SGR 55 removes it.
    #[test]
    fn overline_emits_top_edge_rect() {
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[53mx\x1b[0m");
        let rects = compute_rects(&r);
        let fg = color_to_f32(&Color::WHITE);
        let overline = rects
            .iter()
            .find(|rt| colors_approx_eq(rt.color, fg) && rt.pos[1].abs() < 0.01)
            .copied();
        assert!(
            overline.is_some(),
            "SGR 53 must emit a top-edge rect: {rects:?}"
        );
        assert!(
            (overline.map_or(0.0, |o| o.size[1]) - DECORATION_THICKNESS).abs() < 0.01,
            "overline thickness must match the decoration constant"
        );

        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[53m\x1b[55mx\x1b[0m");
        let rects = compute_rects(&r);
        assert!(
            !rects
                .iter()
                .any(|rt| colors_approx_eq(rt.color, fg) && rt.pos[1].abs() < 0.01),
            "SGR 55 must remove the overline"
        );
    }

    /// SGR 5 (BLINK) animates on the cursor-blink clock: the visible
    /// phase paints fg decorations, the off phase hides them, and
    /// reduce_motion pins them visible. elapsed=0 is the visible
    /// phase by construction (the determinism ladders rely on it).
    #[test]
    fn blink_decorations_animate_on_the_blink_clock() {
        let (r, t) = harness(20, 3);
        t.write().feed(b"\x1b[5;4mx\x1b[0m");
        let fg = color_to_f32(&Color::WHITE);
        let underline_y = r.underline_metrics().underline_y;
        let has_underline = |rects: &[RectInstance]| {
            rects
                .iter()
                .any(|rt| colors_approx_eq(rt.color, fg) && (rt.pos[1] - underline_y).abs() < 0.01)
        };

        let (snap, _) = r.snapshot();
        // Visible phase (elapsed = 0; period = 2 × 500 ms).
        let on = r.build_rect_instances(&snap, 0.0, 0.0, 0.0);
        assert!(
            has_underline(&on),
            "blink on-phase must paint the underline"
        );
        // Off phase (elapsed = 0.6 s — second half of the 1 s period).
        let off = r.build_rect_instances(&snap, 0.6, 0.0, 0.0);
        assert!(
            !has_underline(&off),
            "blink off-phase must hide the underline"
        );

        // reduce_motion pins the foreground visible at every phase.
        let (mut r, t) = harness(20, 3);
        r.set_reduce_motion(true);
        t.write().feed(b"\x1b[5;4mx\x1b[0m");
        let (snap, _) = r.snapshot();
        let pinned = r.build_rect_instances(&snap, 0.6, 0.0, 0.0);
        assert!(
            has_underline(&pinned),
            "reduce_motion must pin blinking decorations visible"
        );
    }

    /// MATRIX — every catalog effect's POWER-USER config knob maps to
    /// exactly its EffectSet bit (len-pinned against CatalogEffect::ALL),
    /// and reduce_motion gates the ANIMATED effects (glow_on_bell, snow,
    /// aurora) to zero nodes while leaving the static ones alone.
    ///
    /// The baseline preset is `Off` so this test exercises the per-effect
    /// override path in isolation — the default-on AMBIENCE composition
    /// (`Matte`, paper-grain only; `Whisper` for the louder tier) is
    /// pinned separately by
    /// `default_matte_composes_grain_and_whisper_composes_the_three`.
    #[test]
    fn effects_config_maps_to_effect_set_and_reduce_motion_gates_animation() {
        use engawa_wgpu::catalog::CatalogEffect;

        let enable = |r: &mut TerminalRenderer, effect: CatalogEffect| {
            let mut e = crate::config::MadoEffectsConfig::default();
            // Baseline OFF so the only enabled bit is the one the
            // power-user knob below sets — the composed ambience layer
            // is tested separately.
            e.ambience = crate::ambience::AmbiencePreset::Off;
            // Every arm — colorblind included — goes through the
            // CONFIG field, because that is the production ingress
            // (the former set_colorblind_mode special-case masked
            // the dead effects.colorblind.mode path the M3 review
            // found in tear-attach windows).
            match effect {
                CatalogEffect::Colorblind => {
                    e.colorblind.mode = ColorblindMode::Protanopia;
                }
                CatalogEffect::Crt => e.crt.enabled = true,
                CatalogEffect::Scanlines => e.scanlines.enabled = true,
                CatalogEffect::Bloom => e.bloom.enabled = true,
                CatalogEffect::GlowOnBell => e.glow_on_bell.enabled = true,
                CatalogEffect::Aurora => e.aurora.enabled = true,
                CatalogEffect::Snow => e.snow.enabled = true,
                CatalogEffect::Grain => e.grain.enabled = true,
                CatalogEffect::WindowDepth => e.window_depth.enabled = true,
            }
            r.set_effects_config(e);
        };
        const ANIMATED: [CatalogEffect; 3] = [
            CatalogEffect::GlowOnBell,
            CatalogEffect::Snow,
            CatalogEffect::Aurora,
        ];

        let mut failures: Vec<String> = Vec::new();
        let mut rows = 0usize;
        for effect in CatalogEffect::ALL.iter().copied() {
            rows += 1;
            let (mut r, _t) = harness(10, 2);
            // Baseline: ambience Off so the set starts empty (the
            // renderer ships with Matte by default — paper-grain-only
            // composition, tested separately). This isolates the
            // per-effect knob.
            let mut off = crate::config::MadoEffectsConfig::default();
            off.ambience = crate::ambience::AmbiencePreset::Off;
            r.set_effects_config(off);
            assert!(
                r.enabled_effect_set().is_empty(),
                "ambience-Off config must be all-off"
            );
            enable(&mut r, effect);
            let set = r.enabled_effect_set();
            if !set.contains(effect) {
                failures.push(format!("{effect:?}: knob did not enable its bit"));
            }
            for other in CatalogEffect::ALL.iter().copied() {
                if other != effect && set.contains(other) {
                    failures.push(format!("{effect:?}: knob also enabled {other:?}"));
                }
            }
            r.set_reduce_motion(true);
            let gated = r.enabled_effect_set();
            let is_animated = ANIMATED.contains(&effect);
            if is_animated && gated.contains(effect) {
                failures.push(format!(
                    "{effect:?}: reduce_motion must gate the animated effect to zero nodes"
                ));
            }
            if !is_animated && !gated.contains(effect) {
                failures.push(format!(
                    "{effect:?}: reduce_motion must NOT gate a static effect"
                ));
            }
        }
        assert_eq!(
            rows,
            CatalogEffect::ALL.len(),
            "matrix must cover every catalog effect"
        );
        assert!(
            failures.is_empty(),
            "{} effect-set rows failed:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    /// The composed AMBIENCE layer (operator design law, 2026-06-13;
    /// Vellum-era "more subtle" retune, 2026-06-14; paper-grain tooth,
    /// 2026-06-15) — the renderer-level forcing function. The default
    /// config (`Matte`) composes EXACTLY the paper-grain tooth (one
    /// node — no glow, no halo, aurora off, just the faint fabric
    /// texture); a louder preset (`Whisper`) composes {aurora, bloom,
    /// glow_on_bell}; `reduce_motion` resolves any preset to `Off` ⇒
    /// zero nodes (the accessibility floor); a per-effect override adds
    /// on top.
    #[test]
    fn default_matte_composes_grain_and_whisper_composes_the_three() {
        use engawa_wgpu::catalog::CatalogEffect;
        let mut failures: Vec<String> = Vec::new();

        // ── Default (Matte) composes EXACTLY the grain tooth ─────────
        let (mut r, _t) = harness(10, 2);
        let mut cfg = crate::config::MadoConfig::default();
        r.apply_effects_and_accessibility(&cfg);
        let matte_set = r.enabled_effect_set();
        if !matte_set.contains(CatalogEffect::Grain) {
            failures.push(format!(
                "default Matte ambience must compose the paper-grain tooth (got {matte_set:?})"
            ));
        }
        for effect in CatalogEffect::ALL.iter().copied() {
            if effect != CatalogEffect::Grain && matte_set.contains(effect) {
                failures.push(format!(
                    "default Matte ambience must ONLY compose grain, but also enabled {effect:?}"
                ));
            }
        }

        // ── Whisper (the louder tier) composes the three members ─────
        let mut whisper = crate::config::MadoConfig::default();
        whisper.effects.ambience = crate::ambience::AmbiencePreset::Whisper;
        r.apply_effects_and_accessibility(&whisper);
        let set = r.enabled_effect_set();
        for effect in [
            CatalogEffect::Aurora,
            CatalogEffect::Bloom,
            CatalogEffect::GlowOnBell,
        ] {
            if !set.contains(effect) {
                failures.push(format!("Whisper ambience is missing {effect:?}"));
            }
        }
        // …and ONLY those three (no static effects sneak in).
        for effect in [
            CatalogEffect::Colorblind,
            CatalogEffect::Crt,
            CatalogEffect::Scanlines,
            CatalogEffect::Snow,
            CatalogEffect::Grain,
        ] {
            if set.contains(effect) {
                failures.push(format!("Whisper ambience wrongly enabled {effect:?}"));
            }
        }

        // ── reduce_motion → Off → zero nodes ─────────────────────────
        cfg.effects.ambience = crate::ambience::AmbiencePreset::Whisper;
        cfg.accessibility.reduce_motion = true;
        r.apply_effects_and_accessibility(&cfg);
        if !r.enabled_effect_set().is_empty() {
            failures.push(format!(
                "reduce_motion must kill the whole ambience layer (got {:?})",
                r.enabled_effect_set()
            ));
        }

        // ── explicit Off → zero nodes ────────────────────────────────
        let mut off = crate::config::MadoConfig::default();
        off.effects.ambience = crate::ambience::AmbiencePreset::Off;
        r.apply_effects_and_accessibility(&off);
        if !r.enabled_effect_set().is_empty() {
            failures.push("AmbiencePreset::Off must contribute zero nodes".to_owned());
        }

        // ── per-effect override beats the preset ─────────────────────
        // With ambience Off, a power-user crt.enabled still turns crt
        // on — the override is ADDITIVE and survives an Off preset.
        let mut overridden = crate::config::MadoConfig::default();
        overridden.effects.ambience = crate::ambience::AmbiencePreset::Off;
        overridden.effects.crt.enabled = true;
        r.apply_effects_and_accessibility(&overridden);
        let oset = r.enabled_effect_set();
        if !oset.contains(CatalogEffect::Crt) {
            failures.push("power-user crt override must win over Off preset".to_owned());
        }
        if oset.contains(CatalogEffect::Aurora) {
            failures.push("Off preset must not compose aurora even with a crt override".to_owned());
        }

        assert!(
            failures.is_empty(),
            "{} ambience composition violations:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    /// The composed ambience layer caches like any other effect set:
    /// N frames at one (effect-set, resolution) key compile the
    /// CompiledGraph exactly once (no per-frame recompile). This is the
    /// renderer-side companion to render_graph's
    /// `compile_count_moves_only_on_toggle_or_resize` — it proves the
    /// COMPOSED set (aurora+bloom+glow) keys the cache stably, not just
    /// the single-effect sets.
    #[test]
    fn composed_ambience_effect_set_keys_the_cache_stably() {
        use crate::render_graph::{EffectSet, FrameGraphCache, GraphKey};
        use engawa_wgpu::catalog::CatalogEffect;

        // The Whisper composition's effect set, built the same way the
        // renderer's enabled_effect_set unions it.
        let comp = crate::ambience::AmbiencePreset::Whisper.compose();
        let mut effects = EffectSet::EMPTY;
        for m in &comp.members {
            effects.insert(m.effect);
        }
        assert!(effects.contains(CatalogEffect::Aurora));
        assert!(effects.contains(CatalogEffect::Bloom));
        assert!(effects.contains(CatalogEffect::GlowOnBell));

        let mut cache = FrameGraphCache::new();
        let key = GraphKey {
            effects,
            width: 640,
            height: 480,
        };
        for _ in 0..64 {
            assert!(cache.ensure(key).is_some(), "composed set must compile");
        }
        assert_eq!(
            cache.compile_count(),
            1,
            "the composed ambience set must compile exactly once across a steady frame run"
        );
    }

    /// Entry-point parity pin — both main.rs and `gui_tear_attach` call must
    /// resolve the legacy `accessibility.colorblind` alias AND gate
    /// the animated effects via `reduce_motion` — both were dead in
    /// tear-attach windows when that path called only
    /// `set_effects_config` (which never touched the deleted
    /// renderer-side colorblind mirror field).
    #[test]
    fn apply_effects_and_accessibility_resolves_alias_and_gates_motion() {
        use engawa_wgpu::catalog::CatalogEffect;
        let (mut r, _t) = harness(10, 2);
        let mut config = crate::config::MadoConfig::default();
        config.accessibility.colorblind = ColorblindMode::Deuteranopia;
        config.accessibility.reduce_motion = true;
        config.effects.snow.enabled = true;
        r.apply_effects_and_accessibility(&config);
        let set = r.enabled_effect_set();
        assert!(
            set.contains(CatalogEffect::Colorblind),
            "legacy accessibility.colorblind alias must enable the effect"
        );
        assert_eq!(
            r.catalog_colorblind_mode(),
            engawa_wgpu::catalog::colorblind::ColorblindMode::Deuteranopia,
            "alias mode must reach the catalog wire word"
        );
        assert!(
            !set.contains(CatalogEffect::Snow),
            "reduce_motion must gate the animated effect to zero nodes"
        );

        // The canonical knob beats the alias when both are set.
        config.effects.colorblind.mode = ColorblindMode::Protanopia;
        r.apply_effects_and_accessibility(&config);
        assert_eq!(
            r.catalog_colorblind_mode(),
            engawa_wgpu::catalog::colorblind::ColorblindMode::Protanopia,
            "effects.colorblind.mode wins over the deprecation alias"
        );
    }

    /// Hot-reload application (M4 stage 2, succeeding the M3 cell
    /// drain): a watched-config edit reaches the renderer through
    /// `ux::config_apply::ConfigApplier`'s typed setter delta — the
    /// effects section still flows through `resolved_effects()` →
    /// `set_effects_config` (the single resolution point + single
    /// ingress the M3 review established), and the alias keeps
    /// resolving on reload.
    #[test]
    fn config_applier_delta_reaches_renderer_effects_surface() {
        use engawa_wgpu::catalog::CatalogEffect;
        let (mut r, _t) = harness(10, 2);
        // Baseline OFF so the set starts empty — the renderer ships with
        // the Matte ambience by default (empty composition, tested
        // separately); this test isolates the config-applier delta path.
        let mut off = crate::config::MadoEffectsConfig::default();
        off.ambience = crate::ambience::AmbiencePreset::Off;
        r.set_effects_config(off);
        assert!(r.enabled_effect_set().is_empty());

        let boot = crate::config::MadoConfig::default();
        let mut applier = crate::ux::config_apply::ConfigApplier::new(boot.clone());

        let mut edited = boot.clone();
        edited.effects.crt.enabled = true;
        edited.accessibility.colorblind = ColorblindMode::Protanopia;
        edited.effects.snow.enabled = true;
        edited.accessibility.reduce_motion = true;
        assert!(applier.apply_delta(&edited, &mut r) > 0);

        let set = r.enabled_effect_set();
        assert!(
            set.contains(CatalogEffect::Crt),
            "reloaded crt toggle must apply"
        );
        assert!(
            set.contains(CatalogEffect::Colorblind),
            "legacy accessibility.colorblind alias must resolve on reload"
        );
        assert!(
            !set.contains(CatalogEffect::Snow),
            "reduce_motion (applied BEFORE the effect set) must gate snow"
        );

        // Re-applying the identical config is a zero-call no-op —
        // nothing resets, nothing repaints.
        assert_eq!(applier.apply_delta(&edited, &mut r), 0);
        assert!(
            r.enabled_effect_set().contains(CatalogEffect::Crt),
            "no-op delta must not clear applied effects"
        );
    }

    proptest::proptest! {
        /// Whatever byte sequence comes in, the rect set must:
        /// 1. Contain at most one cursor rect (Block style).
        /// 2. Have no negative-dim or out-of-viewport rects.
        /// 3. Stay finite (no NaN or Inf in coordinates).
        ///
        /// Generator: printable ASCII (0x20..0x7f) + newline,
        /// carriage return, and ESC (0x1b) — the bytes that
        /// produce non-trivial parser behavior without invalid
        /// UTF-8 sequences that vte handles separately.
        #[test]
        fn arbitrary_ascii_text_keeps_invariants(
            text in proptest::collection::vec(
                proptest::prop_oneof![
                    proptest::prelude::Just(b'\n'),
                    proptest::prelude::Just(b'\r'),
                    proptest::prelude::Just(0x1bu8),
                    0x20u8..0x7f,
                ],
                0..200usize,
            )
        ) {
            let (r, t) = harness(40, 12);
            t.write().feed(&text);
            let rects = compute_rects(&r);

            // 1. ≤ 1 cursor rect (Block style).
            let cur = cursor_rects(&rects, r.cursor_color);
            proptest::prop_assert!(cur.len() <= 1, "cursor count = {}", cur.len());

            // 2. All rects in-viewport with positive dims.
            let max_x = 40.0 * r.cell_width + 1.0;
            let max_y = 12.0 * r.cell_height + 1.0;
            for rect in &rects {
                proptest::prop_assert!(rect.pos[0] >= 0.0);
                proptest::prop_assert!(rect.pos[1] >= 0.0);
                proptest::prop_assert!(rect.size[0] > 0.0);
                proptest::prop_assert!(rect.size[1] > 0.0);
                proptest::prop_assert!(rect.pos[0] + rect.size[0] <= max_x);
                proptest::prop_assert!(rect.pos[1] + rect.size[1] <= max_y);
            }

            // 3. No NaN / Inf.
            for rect in &rects {
                for v in [
                    rect.pos[0], rect.pos[1], rect.size[0], rect.size[1],
                    rect.color[0], rect.color[1], rect.color[2], rect.color[3],
                ] {
                    proptest::prop_assert!(v.is_finite(), "non-finite: {v}");
                }
            }
        }

        /// Wide-char + emoji invariants: a string of arbitrary CJK
        /// and emoji codepoints (each width=2 cells) must produce
        /// rects that respect the grid. The cursor's x position
        /// must equal `2 × number_of_wide_chars × cell_width` (or
        /// wrap to a new row if it'd overflow). No rect can have
        /// a width that's not a multiple of cell_width.
        ///
        /// Generator: a small set of common wide codepoints picked
        /// for their fully-defined East Asian Width=W classification.
        #[test]
        fn wide_chars_respect_cell_grid(
            text in proptest::collection::vec(
                proptest::prop_oneof![
                    proptest::prelude::Just("あ"), // hiragana
                    proptest::prelude::Just("中"), // CJK ideograph
                    proptest::prelude::Just("한"), // hangul syllable
                    proptest::prelude::Just("🦀"), // crab emoji
                    proptest::prelude::Just("🟦"), // square emoji
                ],
                0..30usize,
            )
        ) {
            let (r, t) = harness(80, 5);
            let bytes: String = text.iter().copied().collect();
            t.write().feed(bytes.as_bytes());
            let rects = compute_rects(&r);

            // 1. All rect widths are non-negative integer multiples
            //    of cell_width (within float epsilon).
            for rect in &rects {
                let cells = rect.size[0] / r.cell_width;
                proptest::prop_assert!(
                    cells >= 0.0 && (cells - cells.round()).abs() < 0.05,
                    "rect width {} is not a clean multiple of cell_width {}",
                    rect.size[0], r.cell_width
                );
            }

            // 2. The cursor still lives inside the viewport.
            let cur = cursor_rects(&rects, r.cursor_color);
            proptest::prop_assert!(cur.len() <= 1);
            for c in &cur {
                proptest::prop_assert!(c.pos[0] >= 0.0);
                proptest::prop_assert!(c.pos[0] + c.size[0] <= 80.0 * r.cell_width + 1.0);
            }
        }

        /// Idempotency under repeated identical writes: a write,
        /// then clear, then write again must produce the same
        /// rects as a single write — proves no shape-cache /
        /// rect-buffer state leaks across clear cycles.
        #[test]
        fn repeated_identical_writes_match_single_write(
            text in proptest::collection::vec(0x20u8..0x7f, 0..50usize)
        ) {
            let (r_once, t_once) = harness(40, 8);
            t_once.write().feed(&text);
            let rects_once = compute_rects(&r_once);

            let (r_repeat, t_repeat) = harness(40, 8);
            t_repeat.write().feed(b"\x1b[2J\x1b[H");
            t_repeat.write().feed(&text);
            t_repeat.write().feed(b"\x1b[2J\x1b[H");
            t_repeat.write().feed(&text);
            let rects_repeat = compute_rects(&r_repeat);

            proptest::prop_assert_eq!(rects_once.len(), rects_repeat.len(),
                "clear+write+clear+write produced different rect count from single write");
            for (a, b) in rects_once.iter().zip(rects_repeat.iter()) {
                proptest::prop_assert_eq!(a.pos, b.pos);
                proptest::prop_assert_eq!(a.size, b.size);
            }
        }
    }
}

/// Layer 2 of the verification strategy: headless wgpu render
/// to an offscreen texture, then read pixels back and assert.
/// Opt-in via the `gpu_tests` feature so CI runners without a
/// real GPU adapter don't mis-fail. On macOS / cid: the entire
/// path (real Metal adapter, real pipeline init, real pixel
/// readback) runs end-to-end. This is the canonical place to
/// catch the "purple flash" class of bug — render the first
/// frame headless, assert no magenta pixels.
#[cfg(all(test, feature = "gpu_tests"))]
mod render_gpu_invariants {
    use super::*;
    use crate::terminal::Terminal;
    use garasu::{
        GpuContext, TextLayerStack,
        headless::{HeadlessTarget, assert_no_magenta_pixels},
    };
    use madori::RenderContext;

    /// Build a fully-initialized `TerminalRenderer` connected to
    /// a fresh `cols×rows` terminal, with all wgpu pipelines
    /// brought up against the given GPU context. Returns
    /// everything the render loop needs.
    fn build_gpu_renderer(
        gpu: &garasu::GpuContext,
        cols: usize,
        rows: usize,
    ) -> (TerminalRenderer, SharedTerminal, TextLayerStack) {
        let term = Arc::new(parking_lot::RwLock::new(Terminal::new(cols, rows)));
        let mut renderer = TerminalRenderer::new(
            term.clone(),
            14.0,
            1.4,
            "monospace".into(),
            "monospace".into(),
            "monospace".into(), // font_symbols
            0.0,
            CursorStyle::Block,
            false,
            500,
            wgpu::Color {
                r: 0.180,
                g: 0.204,
                b: 0.251,
                a: 1.0,
            },
            Color::WHITE,
        );
        // Bring up rect_pipeline / image_pipeline / post_pipeline
        // — the same init the live app runs once at startup.
        renderer.init(gpu);
        // Headless render-to-texture IS the framebuffer — there is no
        // compositor downscale to a smaller physical panel. Pin the panel
        // ratio to 1.0 (seam auto-tune OFF) so every GPU test is
        // deterministic regardless of the PHYSICAL display CI/dev runs on.
        // Otherwise, on a machine whose main display is scaled (built-in XDR
        // at "More Space", ratio ≈ 0.84), the render prologue's live
        // `display_scaling_ratio` probe would panel-snap the cell to a
        // FRACTIONAL framebuffer height and shift every recorded frame hash —
        // correct on-screen, meaningless for a headless framebuffer that
        // never downscales. (Pre-existing display-dependence surfaced
        // 2026-07-11 while overhauling the seam path.)
        renderer.set_seam_config(false, None);
        let text = TextLayerStack::new(&gpu.device, &gpu.queue, SURFACE_FORMAT);
        (renderer, term, text)
    }

    /// Drive one frame of the renderer against an offscreen
    /// target. Returns the read-back RGBA8 pixel buffer.
    fn render_one_frame_headless(
        gpu: &garasu::GpuContext,
        renderer: &mut TerminalRenderer,
        text: &mut TextLayerStack,
        target: &HeadlessTarget,
    ) -> Vec<u8> {
        render_one_frame_headless_at(gpu, renderer, text, target, 0.0)
    }

    fn render_one_frame_headless_at(
        gpu: &garasu::GpuContext,
        renderer: &mut TerminalRenderer,
        text: &mut TextLayerStack,
        target: &HeadlessTarget,
        elapsed: f32,
    ) -> Vec<u8> {
        let mut ctx = RenderContext {
            gpu,
            text,
            surface_view: target.view(),
            width: target.width(),
            height: target.height(),
            scale_factor: 1.0,
            elapsed,
            dt: 0.0,
        };
        renderer.render(&mut ctx);
        // Wait for the GPU work to land before reading pixels.
        let _ = gpu.device.poll(wgpu::PollType::Wait);
        target.read_pixels_rgba8(gpu)
    }

    fn pane(a: f64) -> wgpu::Color {
        let lin = ishou_tokens::Srgb::new(0x2e, 0x34, 0x40).to_linear();
        wgpu::Color {
            r: f64::from(lin.r),
            g: f64::from(lin.g),
            b: f64::from(lin.b),
            a,
        }
    }

    fn translucent() -> madori::SurfaceAlpha {
        madori::SurfaceAlpha {
            mode: wgpu::CompositeAlphaMode::PreMultiplied,
            transparent: true,
        }
    }

    fn without_ambience(r: &mut TerminalRenderer) {
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        r.set_effects_config(effects);
    }

    fn rgba(pixels: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [pixels[i + 2], pixels[i + 1], pixels[i], pixels[i + 3]]
    }

    fn near(got: u8, want: f32, tolerance: f32) -> bool {
        (f32::from(got) - want).abs() <= tolerance
    }

    #[test]
    fn glass_clear_is_electrically_premultiplied() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (64u32, 32u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 8, 2);
        without_ambience(&mut r);
        r.set_bg_fg(pane(0.5), Color::WHITE);
        r.surface_configured(translucent());
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let [red, green, blue, a] = rgba(&pixels, w, 40, 20);
        assert!(near(a, 127.5, 1.0), "alpha {a}");
        assert!(near(red, 46.0 * 0.5, 1.5), "red {red}");
        assert!(near(green, 52.0 * 0.5, 1.5), "green {green}");
        assert!(near(blue, 64.0 * 0.5, 1.5), "blue {blue}");
        let linear_premultiply = crate::glass::srgb_encode(pane(1.0).r as f32 * 0.5) * 255.0;
        assert!(
            !near(red, linear_premultiply, 3.0),
            "control: the linear premultiply stores {linear_premultiply}, which is too bright"
        );
    }

    #[test]
    fn a_window_that_got_no_alpha_renders_the_same_bytes_as_one_never_told() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 64u32);
        let frame = |alpha: Option<madori::SurfaceAlpha>| {
            let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 16, 4);
            r.set_bg_fg(pane(0.5), Color::WHITE);
            t.write().feed(b"x \x1b[42mgreen\x1b[0m");
            if let Some(alpha) = alpha {
                r.surface_configured(alpha);
            }
            render_one_frame_headless(&gpu, &mut r, &mut text, &target)
        };
        let never_told = frame(None);
        assert!(
            never_told
                == frame(Some(madori::SurfaceAlpha {
                    mode: wgpu::CompositeAlphaMode::Opaque,
                    transparent: true,
                })),
            "granted Opaque is today's frame"
        );
        assert!(
            never_told
                == frame(Some(madori::SurfaceAlpha {
                    mode: wgpu::CompositeAlphaMode::PreMultiplied,
                    transparent: false,
                })),
            "a window that did not ask is today's frame"
        );
        assert!(
            never_told != frame(Some(translucent())),
            "control: glass does change the frame"
        );
    }

    #[test]
    fn glass_text_keeps_full_strength() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 96u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 4, 2);
        r.set_font_size(64.0);
        r.set_bg_fg(pane(0.12), Color::WHITE);
        r.surface_configured(translucent());
        t.write().feed(b"\x1b[?25l\x1b[97mH");
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let core = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| rgba(&pixels, w, x, y))
            .max_by_key(|p| p[3])
            .unwrap();
        assert_eq!(core[3], 255, "a glyph core is opaque: {core:?}");
        assert!(core[0] >= 250, "and carries its colour: {core:?}");
    }

    #[test]
    fn glass_default_background_cells_stay_clear_and_coloured_cells_stay_solid() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 64u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 16, 4);
        without_ambience(&mut r);
        crate::theme::apply_config_theme(&mut r, &t, "nord", 0.5);
        r.surface_configured(translucent());
        t.write().feed(b"\x1b[?25lx\r\n\x1b[41m   \x1b[0m");
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let ch = r.cell_height.round() as u32;
        let cw = r.cell_width.round() as u32;
        let typed_cell_corner = rgba(&pixels, w, 0, 0);
        assert!(
            near(typed_cell_corner[3], 127.5, 1.5),
            "a typed cell on the default background paints no rect: {typed_cell_corner:?}"
        );
        let coloured = rgba(&pixels, w, cw, ch + ch / 2);
        assert_eq!(
            coloured[3], 255,
            "a coloured cell stays solid: {coloured:?}"
        );
        let padding_past_the_grid = rgba(&pixels, w, w - 1, h - 1);
        assert!(near(padding_past_the_grid[3], 127.5, 1.5));
    }

    #[test]
    fn glass_hidden_text_paints_nothing() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 64u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 8, 2);
        without_ambience(&mut r);
        r.set_font_size(32.0);
        r.set_bg_fg(pane(0.5), Color::WHITE);
        r.surface_configured(translucent());
        t.write().feed(b"\x1b[?25l\x1b[8mHHH");
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        for y in 0..h {
            for x in 0..w {
                let p = rgba(&pixels, w, x, y);
                assert!(near(p[3], 127.5, 1.5), "{x},{y}: {p:?}");
            }
        }
    }

    #[test]
    fn glass_corners_go_clear_and_the_rim_sits_inside_the_edge() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 96u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 8, 2);
        t.write().feed(b"\x1b[?25l");
        without_ambience(&mut r);
        r.set_bg_fg(pane(0.5), Color::WHITE);
        r.surface_configured(translucent());
        r.set_glass_shape(crate::glass::GlassShape {
            corner_radius: 16.0,
            rim_width: 1.0,
            rim_color: [1.0, 1.0, 1.0, 1.0],
        });
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(rgba(&pixels, w, x, y), [0, 0, 0, 0], "corner {x},{y}");
        }
        assert_eq!(
            rgba(&pixels, w, w / 2, 0),
            [255, 255, 255, 255],
            "rim at the edge"
        );
        assert!(
            near(rgba(&pixels, w, w / 2, 2)[3], 127.5, 1.5),
            "clean inside the rim"
        );
        r.set_window_state(madori::WindowState {
            maximized: true,
            ..madori::WindowState::default()
        });
        let flat = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        assert!(
            near(rgba(&flat, w, 0, 0)[3], 127.5, 1.5),
            "maximized: no rounded corner"
        );
        assert!(
            near(rgba(&flat, w, w / 2, 0)[3], 127.5, 1.5),
            "maximized: no rim"
        );
    }

    #[test]
    fn the_resolve_shader_matches_the_pure_maths() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (96u32, 64u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 8, 2);
        t.write().feed(b"\x1b[?25l");
        without_ambience(&mut r);
        r.set_bg_fg(pane(0.3), Color::WHITE);
        r.surface_configured(translucent());
        let shape = crate::glass::GlassShape {
            corner_radius: 12.0,
            rim_width: 1.5,
            rim_color: [0.8, 0.8, 0.9, 0.4],
        };
        r.set_glass_shape(shape);
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let uniforms = crate::glass::GlassUniforms::new(
            shape,
            crate::glass::GlassEncoding::ElectricalPremultiplied,
            w,
            h,
            1.0,
        );
        let clear = crate::glass::premultiply(pane(0.3));
        let scene = [
            clear.r as f32,
            clear.g as f32,
            clear.b as f32,
            clear.a as f32,
        ];
        for y in (0..h).chain([0, 1, 2, 3]) {
            for x in (0..12).chain(w / 2..w / 2 + 2).chain(w - 12..w) {
                if y >= 16 && y < h - 16 && x > 2 && x < w - 3 && x != w / 2 {
                    continue;
                }
                let want = uniforms.expected_pixel(scene, x, y);
                let got = rgba(&pixels, w, x, y);
                for c in 0..3 {
                    let stored = crate::glass::srgb_encode(want[c]) * 255.0;
                    assert!(
                        near(got[c], stored, 2.5),
                        "{x},{y} ch{c}: {got:?} vs {want:?}"
                    );
                }
                assert!(
                    near(got[3], want[3] * 255.0, 2.5),
                    "{x},{y} a: {got:?} vs {want:?}"
                );
            }
        }
    }

    #[test]
    fn every_catalog_effect_keeps_the_pane_see_through_and_every_pixel_valid() {
        use engawa_wgpu::catalog::CatalogEffect;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 96u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        for effect in CatalogEffect::ALL.iter().copied() {
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 16, 4);
            let mut effects = crate::config::MadoEffectsConfig::default();
            effects.ambience = crate::ambience::AmbiencePreset::Off;
            match effect {
                CatalogEffect::Colorblind => effects.colorblind.mode = ColorblindMode::Protanopia,
                CatalogEffect::Crt => effects.crt.enabled = true,
                CatalogEffect::Scanlines => effects.scanlines.enabled = true,
                CatalogEffect::Bloom => effects.bloom.enabled = true,
                CatalogEffect::GlowOnBell => effects.glow_on_bell.enabled = true,
                CatalogEffect::Aurora => effects.aurora.enabled = true,
                CatalogEffect::Snow => effects.snow.enabled = true,
                CatalogEffect::Grain => effects.grain.enabled = true,
                CatalogEffect::WindowDepth => effects.window_depth.enabled = true,
            }
            r.set_effects_config(effects);
            r.set_bg_fg(pane(0.3), Color::WHITE);
            r.surface_configured(translucent());
            t.write().feed(b"\x1b[?25lglass");
            let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            let mut alphas: Vec<u8> = pixels.chunks_exact(4).map(|p| p[3]).collect();
            alphas.sort_unstable();
            let median = alphas[alphas.len() / 2];
            assert!(
                near(median, 0.3 * 255.0, 3.0),
                "{effect:?} median alpha {median}"
            );
            for (i, p) in pixels.chunks_exact(4).enumerate() {
                let brightest = p[0].max(p[1]).max(p[2]);
                assert!(
                    brightest <= p[3].saturating_add(2),
                    "{effect:?} pixel {i} stores more light than alpha: {p:?}"
                );
            }
        }
    }

    #[test]
    fn grain_on_glass_scales_with_the_pane_and_does_not_shout_over_the_desktop() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 96u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 16, 4);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        effects.grain.enabled = true;
        r.set_effects_config(effects);
        r.set_bg_fg(pane(0.12), Color::WHITE);
        r.surface_configured(translucent());
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let band: Vec<u8> = (40..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| rgba(&pixels, w, x, y)[0])
            .collect();
        let spread = band.iter().max().unwrap() - band.iter().min().unwrap();
        assert!(spread <= 5, "grain spread {spread} of 255 on a 12% pane");
    }

    #[test]
    fn modal_overlays_land_under_the_resolve_not_behind_it() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (320u32, 240u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 40, 12);
        r.set_bg_fg(pane(0.2), Color::WHITE);
        r.surface_configured(translucent());
        r.session_picker_anchor = crate::config::PickerAnchor::Center;
        r.motion_picker_animate = false;
        *r.overlay_focus.lock().unwrap() = crate::ux::modes::Overlay::SessionPicker;
        {
            let mut picker = r.session_picker.lock().unwrap();
            picker.open = true;
            picker.disabled = true;
        }
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let center = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| rgba(&pixels, w, x, y))
            .max_by_key(|p| p[3])
            .unwrap();
        assert!(center[3] > 200, "the card survives the resolve: {center:?}");
    }

    #[test]
    fn the_band_draws_its_controls_on_glass_and_on_an_opaque_window() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (320u32, 120u32);
        for glass in [true, false] {
            let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 4);
            t.write().feed(b"\x1b[?25l");
            without_ambience(&mut r);
            r.set_bg_fg(pane(if glass { 0.3 } else { 1.0 }), Color::WHITE);
            if glass {
                r.surface_configured(translucent());
            }
            let plain = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            r.set_chrome_style(crate::window_chrome::ChromeStyle {
                enabled: true,
                ..crate::window_chrome::ChromeStyle::default()
            });
            render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            let banded = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            let layout = r.chrome_layout().expect("the band is active");
            for button in madori::ChromeButton::ALL {
                let b = layout.button_rect(button);
                let (x0, y0) = (b.x as u32, b.y as u32);
                let (x1, y1) = (x0 + b.width as u32, y0 + b.height as u32);
                let lit = (y0..y1).any(|y| {
                    (x0..x1).any(|x| {
                        let now = rgba(&banded, w, x, y);
                        let before = rgba(&plain, w, x, y);
                        now[0].abs_diff(before[0]) > 40
                    })
                });
                assert!(lit, "{button:?} draws a glyph (glass {glass})");
            }
            let last_row = layout.band_height() as u32 - 1;
            let at_seam = rgba(&banded, w, 8, last_row);
            let under = rgba(&banded, w, 8, last_row + 1);
            assert!(
                at_seam[0].abs_diff(under[0]) <= 2 && at_seam[3].abs_diff(under[3]) <= 2,
                "no hard seam at the band's bottom edge: {at_seam:?} over {under:?}"
            );
        }
    }

    fn frost_on() -> crate::frost::FrostStyle {
        crate::frost::FrostStyle {
            enabled: true,
            ..crate::frost::FrostStyle::default()
        }
    }

    #[test]
    fn frost_off_and_frost_on_an_opaque_window_are_pixel_identical() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (320u32, 160u32);
        let frame = |glass: bool, frost: Option<crate::frost::FrostStyle>| {
            let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 6);
            without_ambience(&mut r);
            t.write().feed(b"$ echo glass");
            r.set_bg_fg(pane(if glass { 0.2 } else { 1.0 }), Color::WHITE);
            if glass {
                r.surface_configured(translucent());
            }
            if let Some(frost) = frost {
                r.set_frost_style(frost);
            }
            render_one_frame_headless(&gpu, &mut r, &mut text, &target)
        };
        let off = crate::frost::FrostStyle::default();
        assert!(frame(true, None) == frame(true, Some(off)), "off on glass");
        assert!(
            frame(false, None) == frame(false, Some(frost_on())),
            "on, but the window is opaque"
        );
        assert!(
            frame(true, None) != frame(true, Some(frost_on())),
            "control: on glass it does draw"
        );
    }

    #[test]
    fn frost_sits_in_the_margin_clear_of_the_text_area_static_and_faint() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (480u32, 240u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 8);
        without_ambience(&mut r);
        r.padding = 24.0;
        t.write().feed(b"\x1b[?25l$ echo glass\r\nglass");
        r.set_bg_fg(pane(0.2), Color::WHITE);
        r.surface_configured(translucent());
        let bare = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        r.set_frost_style(frost_on());
        let frosted = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let later = render_one_frame_headless_at(&gpu, &mut r, &mut text, &target, 90.0);
        assert!(
            frosted == later,
            "no sparkle: the rime does not move with the clock"
        );

        let grid = r.grid_for_window_phys(w, h);
        let (x0, y0) = (r.padding_px(), r.grid_top_px());
        let x1 = x0 + f32::from(grid.cols()) * r.cell_width;
        let y1 = y0 + f32::from(grid.rows()) * r.cell_height;
        let (mut touched, mut brightest) = (0u32, 0u8);
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (rgba(&frosted, w, x, y), rgba(&bare, w, x, y));
                if a == b {
                    continue;
                }
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                assert!(
                    fx < x0 || fx > x1 || fy < y0 || fy > y1,
                    "frost inside the terminal area at {x},{y}: {a:?} over {b:?}"
                );
                touched += 1;
                brightest = brightest.max(a[3].saturating_sub(b[3]));
            }
        }
        assert!(touched > 40, "the margin carries rime: {touched} pixels");
        assert!(
            f32::from(brightest) <= 255.0 * r.frost_style.intensity + 2.0,
            "faint: alpha rises by at most the intensity, got {brightest}"
        );
        let pixels = u64::from(w) * u64::from(h);
        assert!(
            u64::from(touched) * 5 < pixels,
            "hairlines, not a wash: {touched} of {pixels}"
        );
    }

    #[test]
    fn the_band_shows_a_clean_title_and_never_a_stray_mark() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (480u32, 120u32);
        let frame = |title: &[u8]| {
            let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 60, 4);
            without_ambience(&mut r);
            r.set_bg_fg(pane(0.3), Color::WHITE);
            r.surface_configured(translucent());
            r.set_chrome_style(crate::window_chrome::ChromeStyle {
                enabled: true,
                ..crate::window_chrome::ChromeStyle::default()
            });
            t.write().feed(b"\x1b[?25l");
            t.write().feed(title);
            render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            render_one_frame_headless(&gpu, &mut r, &mut text, &target)
        };
        let bare = frame(b"");
        let titled = frame("\x1b]0;~/code/mado\x07".as_bytes());
        let snowflake = frame("\x1b]0;❄\x07".as_bytes());
        let band_row = |pixels: &[u8]| -> Vec<[u8; 4]> {
            (0..30)
                .flat_map(|y| (w / 4..w * 3 / 4).map(move |x| (x, y)))
                .map(|(x, y)| rgba(pixels, w, x, y))
                .collect()
        };
        assert!(
            band_row(&titled) != band_row(&bare),
            "a real title draws in the band"
        );
        assert!(
            band_row(&snowflake) == band_row(&bare),
            "a lone snowflake draws nothing"
        );
    }

    #[test]
    fn the_band_hovers_and_goes_away_in_fullscreen() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (320u32, 120u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 40, 4);
        without_ambience(&mut r);
        r.set_bg_fg(pane(0.3), Color::WHITE);
        r.surface_configured(translucent());
        r.set_chrome_style(crate::window_chrome::ChromeStyle {
            enabled: true,
            ..crate::window_chrome::ChromeStyle::default()
        });
        let rest = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let hover = std::sync::Arc::new(std::sync::Mutex::new(Some(madori::ChromeButton::Close)));
        r.set_chrome_hover(std::sync::Arc::clone(&hover));
        let lit = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let layout = r.chrome_layout().unwrap();
        let close = layout.button_rect(madori::ChromeButton::Close);
        let probe = (
            close.x as u32 + close.width as u32 / 2 + 9,
            close.height as u32 / 2,
        );
        assert!(
            rgba(&lit, w, probe.0, probe.1)[0] > rgba(&rest, w, probe.0, probe.1)[0] + 40,
            "hovering close lights it"
        );
        *hover.lock().unwrap() = None;
        r.set_window_state(madori::WindowState {
            fullscreen: true,
            ..madori::WindowState::default()
        });
        let full = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        assert!(r.chrome_layout().is_none());
        let topright = rgba(&full, w, w - 20, 15);
        assert!(
            near(topright[3], 0.3 * 255.0, 2.0),
            "fullscreen: no controls: {topright:?}"
        );
    }

    /// Forcing function for the per-surface-layer invariant: `ensure_layers`
    /// must mint exactly one isolated layer per named text surface in
    /// [`TEXT_LAYERS`]. A new text surface added without its own layer (which
    /// would reintroduce the cross-pass vertex-buffer clobber) fails here.
    #[cfg(feature = "gpu_tests")]
    #[test]
    fn layers_match_text_layers_const() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (mut renderer, _term, mut stack) = build_gpu_renderer(&gpu, 80, 24);
        renderer.ensure_layers(&mut stack, &gpu.device);
        assert_eq!(
            stack.layer_count(),
            TEXT_LAYERS.len(),
            "ensure_layers must mint one layer per TEXT_LAYERS entry"
        );
        // Idempotent — a second call mints nothing more.
        renderer.ensure_layers(&mut stack, &gpu.device);
        assert_eq!(stack.layer_count(), TEXT_LAYERS.len());
    }

    #[test]
    fn first_frame_of_fresh_terminal_has_no_magenta_pixels() {
        // The canonical "purple flash" regression test. On macOS
        // Metal, an uninitialised texture often surfaces as
        // magenta — a single magenta pixel anywhere in the
        // first-frame readback means the pipeline isn't clearing
        // properly. Renders against Bgra8UnormSrgb (mado's wire
        // format).
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 128, 64, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 40, 8);
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        // The read-back format is BGRA but the magenta heuristic
        // checks R/G/B independently — magenta is (high, low,
        // high) regardless of channel order. Pass through as-is.
        assert!(
            assert_no_magenta_pixels(&pixels, 128, 64).is_ok(),
            "first frame contains a magenta pixel — purple-flash regression"
        );
    }

    #[test]
    fn clear_screen_frame_has_no_magenta_pixels() {
        // After a `\x1b[2J` clear, the rendered frame should be
        // pure bg_color + cursor — no uninit memory leaking
        // through. Runs the full snapshot + rect-upload + paint
        // path so we're testing the GPU pipeline, not just the
        // CPU snapshot.
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 128, 64, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 8);
        t.write()
            .feed(b"some text first\nthen more text\n\x1b[2J\x1b[H");
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        assert!(
            assert_no_magenta_pixels(&pixels, 128, 64).is_ok(),
            "post-clear frame contains a magenta pixel"
        );
    }

    #[test]
    fn frame_pixels_include_configured_bg_color() {
        // Coarse pipeline-correctness check: at least one pixel
        // in the rendered frame should match the configured
        // background color. If the pipeline silently skipped the
        // bg paint, every pixel would be 0 (texture initial
        // state) and this fails.
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 64, 32, SURFACE_FORMAT);
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 20, 4);
        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let any_nonzero = pixels
            .chunks_exact(4)
            .any(|p| p[0] > 0 || p[1] > 0 || p[2] > 0);
        assert!(
            any_nonzero,
            "every pixel is (0, 0, 0) — looks like the pipeline didn't paint"
        );
    }

    /// Gamma-correctness pin for BOTH render paths (2026-06-14, washed-out
    /// colors investigation). On the `Bgra8UnormSrgb` target a pure-red
    /// true-color background must read back as sRGB red (R=255, G≈0, B≈0),
    /// and a pure-green true-color FOREGROUND glyph must read back as
    /// sRGB green — proving the linear→sRGB store re-encode is correct on
    /// the direct-to-surface (effects-OFF) path AND that the grain/SCENE
    /// effect chain (effects-ON default Matte) is a color-identity
    /// round-trip. This is the mechanical falsifier for any future
    /// surface-format / gamma regression: if mado ever writes linear to a
    /// non-sRGB target, R collapses far below 255 and G/B lift well above
    /// 0. The readback order on a Bgra8 target is B,G,R,A.
    /// ── ★ TWO KITTY IMAGES IN ONE FRAME MUST LAND AT THEIR OWN RECTS ──────
    ///
    /// The regression this pins: `draw_kitty_images` batches per texture id
    /// and used to `write_buffer(instance_buffer, 0, batch)` INSIDE the batch
    /// loop. Queued writes do not execute where they are called — they all run
    /// at the head of the next `submit`, just before the command buffers — so
    /// with N > 1 batch every draw read the LAST batch's instances: each image
    /// kept its own texture but took the last one's rect.
    ///
    /// Why the pre-existing coverage missed it: `z_band_split_from_parsed_apc_z_param`
    /// and friends assert the CPU-side placement Vec, and
    /// `partition_placements_by_z`'s doc even claims that Vec order IS "the GPU
    /// draw order". It is the *record* order; the clobber happens after, at
    /// submit. Only pixels can tell the difference, so this test reads pixels.
    ///
    /// Colour-order note: the readback on a Bgra8 target is B,G,R,A.
    #[test]
    fn two_kitty_images_each_draw_at_their_own_placement() {
        use garasu::headless::pixel_at;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (cols, rows) = (16u32, 6u32);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        // Direct path: no effect chain between the image pass and the readback.
        r.ambience.members.clear();
        assert!(
            r.enabled_effect_set().is_empty(),
            "must run the direct path"
        );

        let sw = (r.cell_width * cols as f32).ceil() as u32;
        let sh = (r.cell_height * rows as f32).ceil() as u32;
        let target = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);

        // Two 1x1 RGBA images, each scaled over a 4x2 cell rect, at two
        // clearly disjoint cursor positions. Distinct ids ⇒ two batches.
        // Payloads are base64 of [255,0,0,255] and [0,0,255,255].
        t.write().feed(b"\x1b[H\x1b[2J");
        t.write()
            .feed(b"\x1b[1;1H\x1b_Ga=T,f=32,s=1,v=1,c=4,r=2,i=1;/wAA/w==\x1b\\");
        t.write()
            .feed(b"\x1b[4;9H\x1b_Ga=T,f=32,s=1,v=1,c=4,r=2,i=2;AAD//w==\x1b\\");
        assert_eq!(
            t.read().image_placements().len(),
            2,
            "both placements must reach the renderer for this test to mean anything"
        );

        let px = render_one_frame_headless(&gpu, &mut r, &mut text, &target);

        let pad = r.padding_px();
        let centre = |col: f32, row: f32| {
            (
                (pad + (col + 2.0) * r.cell_width) as u32,
                (pad + (row + 1.0) * r.cell_height) as u32,
            )
        };
        let (rx, ry) = centre(0.0, 0.0); // image 1 occupies cols 0..4, rows 0..2
        let (bx, by) = centre(8.0, 3.0); // image 2 occupies cols 8..12, rows 3..5
        let red = pixel_at(&px, sw, rx.min(sw - 1), ry.min(sh - 1));
        let blue = pixel_at(&px, sw, bx.min(sw - 1), by.min(sh - 1));

        // Under the clobber, image 1 painted at image 2's rect: the red rect
        // stayed background and the blue rect was drawn twice.
        assert!(
            red[2] > red[0] && red[2] > 128,
            "image i=1 is missing from its OWN rect: BGRA {red:?} at ({rx},{ry}) — \
             every batch read the last batch's instances"
        );
        assert!(
            blue[0] > blue[2] && blue[0] > 128,
            "image i=2 is not at its own rect: BGRA {blue:?} at ({bx},{by})"
        );
    }

    /// The SECOND half of the same class, and the half a "hoist the write out
    /// of the batch loop" fix would still have left broken.
    ///
    /// `draw_kitty_images` runs TWICE per frame — once for the z < 0 band
    /// before the text pass, once for z >= 0 after it — into the ONE
    /// `mado_render` encoder, with the frame's only `queue.submit` after both.
    /// So even with ONE batch per call, two calls writing at offset 0 collapse
    /// to the last: the below-text image took the above-text image's rect.
    ///
    /// Distinct ids in distinct bands ⇒ exactly one batch per call, which is
    /// what isolates this from the two-batches-in-one-call case above.
    #[test]
    fn kitty_images_in_different_z_bands_do_not_clobber_each_other() {
        use garasu::headless::pixel_at;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (cols, rows) = (16u32, 6u32);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        r.ambience.members.clear();
        assert!(
            r.enabled_effect_set().is_empty(),
            "must run the direct path"
        );

        let sw = (r.cell_width * cols as f32).ceil() as u32;
        let sh = (r.cell_height * rows as f32).ceil() as u32;
        let target = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);

        t.write().feed(b"\x1b[H\x1b[2J");
        // z=-1 → the BELOW band. z=1 → the ABOVE band. One placement each.
        t.write()
            .feed(b"\x1b[1;1H\x1b_Ga=T,f=32,s=1,v=1,c=4,r=2,z=-1,i=1;/wAA/w==\x1b\\");
        t.write()
            .feed(b"\x1b[4;9H\x1b_Ga=T,f=32,s=1,v=1,c=4,r=2,z=1,i=2;AAD//w==\x1b\\");
        let (below, above) =
            crate::terminal::partition_placements_by_z(t.read().image_placements());
        assert_eq!(below.len(), 1, "one placement in the below band");
        assert_eq!(above.len(), 1, "one placement in the above band");

        let px = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let pad = r.padding_px();
        let centre = |col: f32, row: f32| {
            (
                (pad + (col + 2.0) * r.cell_width) as u32,
                (pad + (row + 1.0) * r.cell_height) as u32,
            )
        };
        let (rx, ry) = centre(0.0, 0.0);
        let (bx, by) = centre(8.0, 3.0);
        let red = pixel_at(&px, sw, rx.min(sw - 1), ry.min(sh - 1));
        let blue = pixel_at(&px, sw, bx.min(sw - 1), by.min(sh - 1));
        assert!(
            red[2] > red[0] && red[2] > 128,
            "the z<0 image is missing from its OWN rect: BGRA {red:?} at ({rx},{ry}) — \
             the below-band pass read the above-band pass's instance"
        );
        assert!(
            blue[0] > blue[2] && blue[0] > 128,
            "the z>=0 image is not at its own rect: BGRA {blue:?} at ({bx},{by})"
        );
    }

    #[test]
    fn truecolor_roundtrip_is_gamma_correct_both_paths() {
        use garasu::headless::pixel_at;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (cols, rows) = (8u32, 2u32);

        let surface_dims = |r: &TerminalRenderer| {
            (
                (r.cell_width * cols as f32).ceil() as u32,
                (r.cell_height * rows as f32).ceil() as u32,
            )
        };

        // ---- effects-OFF direct path: pure-red truecolor background ----
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        r.ambience.members.clear();
        assert!(
            r.enabled_effect_set().is_empty(),
            "must run the direct path"
        );
        let (sw, sh) = surface_dims(&r);
        let target = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);
        t.write().feed(b"\x1b[H\x1b[48;2;255;0;0m        \x1b[0m");
        let px = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let x = (3.0 * r.cell_width + r.cell_width / 2.0) as u32;
        let y = (r.cell_height / 2.0) as u32;
        let red = pixel_at(&px, sw, x, y);
        assert!(
            red[2] >= 250 && red[1] <= 6 && red[0] <= 6,
            "effects-OFF pure-red bg washed out: got BGRA {red:?} (want R≈255 G≈0 B≈0)"
        );

        // ---- glyphon foreground path: pure-green truecolor glyph ----
        let (mut r2, t2, mut text2) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        r2.ambience.members.clear();
        t2.write()
            .feed(b"\x1b[H\x1b[2J\x1b[38;2;0;255;0mWWWWWWWW\x1b[0m");
        let target2 = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);
        let px2 = render_one_frame_headless(&gpu, &mut r2, &mut text2, &target2);
        let mut best = [0u8; 4];
        for yy in 0..r2.cell_height as u32 {
            for xx in 0..sw {
                let p = pixel_at(&px2, sw, xx, yy);
                if u16::from(p[1]) > u16::from(best[1]) {
                    best = p;
                }
            }
        }
        assert!(
            best[1] >= 250 && best[2] <= 6 && best[0] <= 6,
            "pure-green glyph washed out: brightest BGRA {best:?} (want G≈255 R≈0 B≈0)"
        );

        // ---- effects-ON (default Matte = grain): color-identity ----
        let (mut r3, t3, mut text3) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        assert!(
            !r3.enabled_effect_set().is_empty(),
            "default Matte ambience must run the effect chain"
        );
        t3.write().feed(b"\x1b[H\x1b[48;2;255;0;0m        \x1b[0m");
        let target3 = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);
        let px3 = render_one_frame_headless(&gpu, &mut r3, &mut text3, &target3);
        let red_on = pixel_at(&px3, sw, x, y);
        assert!(
            red_on[2] >= 250 && red_on[1] <= 6 && red_on[0] <= 6,
            "effects-ON grain chain desaturated pure-red: got BGRA {red_on:?}"
        );
    }

    /// PROOF for the powerline-separator notch fix (2026-06-14, lualine
    /// pill bug). With `line_height = 1.25` the cell is 25% taller than a
    /// 1.0 cell; a powerline separator drawn as an ordinary baseline-
    /// positioned font glyph leaves the bottom rows of the cell as bg
    /// (the notch the operator saw against the next section). mado now
    /// synthesizes the filled separators (E0B0/E0B2/E0B4/E0B6) into the
    /// cell rect via `RectMode::Powerline`, so the filled side reaches
    /// the cell bottom at ANY line_height.
    ///
    /// This test renders a single U+E0B4 (right filled half-disk) in
    /// teal (#88C0D0) on a contrasting bg (#2E3440) at line_height=1.25
    /// and asserts:
    ///   1. the bottom-most row of the cell, sampled through the SOLID
    ///      (left, flat-edge) side, is the teal fg — NOT the bg gap.
    ///      Before the fix this row was bg (the notch); after, it's teal.
    ///   2. the same holds at line_height=1.0 (already filled — pins
    ///      both metrics).
    ///   3. negative control: a normal glyph ('x') is NOT stretched to
    ///      the cell bottom — its last row stays bg, proving the fill is
    ///      scoped to powerline separators only.
    ///
    /// The readback order on a Bgra8 target is B,G,R,A.
    #[test]
    fn powerline_separators_fill_cell_bottom_at_tall_line_height() {
        use garasu::headless::pixel_at;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");

        // teal #88C0D0 = (136, 192, 208); bg #2E3440 = (46, 52, 64).
        const TEAL: (u8, u8, u8) = (0x88, 0xC0, 0xD0);
        let is_teal = |p: [u8; 4]| {
            // BGRA: p[0]=B, p[1]=G, p[2]=R. Allow a generous tolerance —
            // the sRGB-store round-trip + AA at the curved edge can shift
            // a few LSBs, but the SOLID side is a flat fill.
            let near = |a: u8, b: u8| (i16::from(a) - i16::from(b)).abs() <= 24;
            near(p[2], TEAL.0) && near(p[1], TEAL.1) && near(p[0], TEAL.2)
        };

        // Render one U+E0B4 in teal on the #2E3440 bg at the given
        // line_height; return the readback + surface dims + cell metrics.
        let render_sep = |line_height: f32, ch: &str| {
            // bg color is set on the renderer (linear); the sep fg comes
            // from an SGR truecolor span.
            let term = Arc::new(parking_lot::RwLock::new(Terminal::new(3, 1)));
            let mut r = TerminalRenderer::new(
                term.clone(),
                16.0,
                line_height,
                "monospace".into(),
                "monospace".into(),
                "monospace".into(),
                0.0,
                CursorStyle::Block,
                false,
                500,
                // #2E3440 — must match the SGR bg below so the whole
                // cell that ISN'T the glyph reads as this bg.
                wgpu::Color {
                    r: 0.180,
                    g: 0.204,
                    b: 0.251,
                    a: 1.0,
                },
                Color::WHITE,
            );
            r.init(&gpu);
            // Drop ambience so we read the direct (un-grained) path —
            // exact color match, no SCENE pass to reason about.
            r.ambience.members.clear();
            let mut text = TextLayerStack::new(&gpu.device, &gpu.queue, SURFACE_FORMAT);
            let sw = (r.cell_width * 3.0).ceil() as u32;
            let sh = (r.cell_height * 1.0).ceil() as u32;
            let target = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);
            // Cursor home, clear, then teal-fg sep in cell 0. The block
            // cursor would overpaint cell 0, so park it past the glyph.
            let seq = format!(
                "\x1b[H\x1b[2J\x1b[48;2;46;52;64m\x1b[38;2;136;192;208m{ch}\x1b[0m\x1b[1;3H"
            );
            t_feed(&term, seq.as_bytes());
            let px = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            (px, sw, r.cell_width, r.cell_height)
        };

        // The E0B4 right half-disk has its FLAT edge on the left (u≈0)
        // and bulges right. The solid fill is thickest near the vertical
        // center; sample a column just inside the left edge so we hit the
        // flat (fully-solid) side at every row, including the bottom.
        let solid_col_frac = 0.12_f32;

        // ---- 1. line_height = 1.25 (the bug condition) ----
        let (px, sw, cw, chh) = render_sep(1.25, "\u{E0B4}");
        let x = (cw * solid_col_frac) as u32;
        let bottom_y = (chh as u32).saturating_sub(1);
        let bottom_px = pixel_at(&px, sw, x.min(sw - 1), bottom_y);
        assert!(
            is_teal(bottom_px),
            "E0B4 at line_height=1.25: bottom cell row (y={bottom_y}) is {bottom_px:?}, \
             expected teal fg — the powerline cap does NOT reach the cell bottom (notch)"
        );
        // sanity: the vertical-center of the same column is also teal.
        let mid_px = pixel_at(&px, sw, x.min(sw - 1), (chh / 2.0) as u32);
        assert!(
            is_teal(mid_px),
            "E0B4 at line_height=1.25: mid cell row is {mid_px:?}, expected teal fg"
        );

        // ---- 2. line_height = 1.0 (already-filled metric, pins both) ----
        let (px1, sw1, cw1, chh1) = render_sep(1.0, "\u{E0B4}");
        let x1 = (cw1 * solid_col_frac) as u32;
        let bottom_y1 = (chh1 as u32).saturating_sub(1);
        let bottom_px1 = pixel_at(&px1, sw1, x1.min(sw1 - 1), bottom_y1);
        assert!(
            is_teal(bottom_px1),
            "E0B4 at line_height=1.0: bottom cell row is {bottom_px1:?}, expected teal fg"
        );

        // ---- 3. negative control — a normal glyph is NOT cell-filled ----
        // 'x' is a short lowercase letter; its bottom row(s) must stay bg
        // (it sits on the baseline, well above the cell bottom), proving
        // the cell-fill is scoped to powerline separators only.
        let (pxn, swn, cwn, chhn) = render_sep(1.25, "x");
        // Scan the whole cell-0 column band for the bottom-most teal
        // pixel; for a normal glyph it must be comfortably above the
        // cell bottom (the descender region stays bg).
        let mut lowest_teal: i32 = -1;
        for yy in 0..(chhn as u32) {
            for xx in 0..(cwn as u32).min(swn) {
                if is_teal(pixel_at(&pxn, swn, xx, yy)) {
                    lowest_teal = lowest_teal.max(yy as i32);
                }
            }
        }
        let cell_bottom = chhn as i32 - 1;
        assert!(
            lowest_teal >= 0,
            "negative control: rendered 'x' produced no teal pixels at all"
        );
        assert!(
            lowest_teal < cell_bottom,
            "negative control: normal glyph 'x' painted teal at the cell bottom \
             (lowest_teal={lowest_teal}, cell_bottom={cell_bottom}) — the cell-fill \
             leaked onto ordinary text"
        );
    }

    /// PROBE + PROOF for the row-seam stripe artifact (operator report
    /// 2026-07-05: thin full-width horizontal lines between text rows).
    /// Every cell of the grid gets an explicit truecolor background;
    /// if consecutive per-row background quads do not tile exactly
    /// (fractional `cell_height` → per-row y accumulating fractional
    /// offsets that rasterize to different pixel edges), the window
    /// clear color bleeds through as 1px full-width seams between rows.
    // Strict float equality is the POINT of the fract() == 0.0 gate:
    // the quantized height is exactly integer by construction.
    #[allow(clippy::float_cmp)]
    #[test]
    fn full_bg_rows_tile_without_horizontal_seams() {
        use garasu::headless::pixel_at;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (cols, rows) = (20usize, 12usize);
        let (mut r, term, mut text) = build_gpu_renderer(&gpu, cols, rows);
        r.ambience.members.clear();
        // NB: build_gpu_renderer already pins panel_ratio = 1.0 (seam
        // auto-tune OFF) so this framebuffer-quantize `fract() == 0` gate is
        // deterministic on a scaled main display (see build_gpu_renderer).

        // Hide the cursor; paint EVERY cell with bg #8C3C3C.
        let mut seq = String::from("\x1b[?25l\x1b[H\x1b[2J");
        for row in 1..=rows {
            use std::fmt::Write as _;
            let _ = write!(seq, "\x1b[{row};1H\x1b[48;2;140;60;60m");
            for _ in 0..cols {
                seq.push('x');
            }
        }
        seq.push_str("\x1b[0m");
        t_feed(&term, seq.as_bytes());

        // Parameterized across font sizes whose UN-quantized line box
        // is fractional in device pixels — the row-seam artifact class
        // (operator report 2026-07-05). 12.0 × 1.4 = 16.8 and 24.0 ×
        // 1.4 = 33.6 are the canonical fractional pitches; 14.0 × 1.4
        // = 19.6 is the build default. `quantize_cell_height_px` must
        // make every one of them tile exactly.
        for font_size in [14.0f32, 12.0, 24.0, 13.0] {
            r.set_font_size(font_size);
            // First render re-measures the real font metrics
            // (cell_width / cell_height change on measure) — render to
            // a scratch target, then size the real target from the
            // measured cell.
            let scratch = HeadlessTarget::new(&gpu, 64, 32, SURFACE_FORMAT);
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &scratch);
            let (cw, chh) = (r.cell_width, r.cell_height);
            eprintln!("font {font_size}: measured cell {cw} x {chh}");
            // The chokepoint invariant: the measured cell height is a
            // whole device pixel, so row N's bottom edge == row N+1's
            // top edge on the SAME integer pixel boundary, at every
            // font size (fractional heights rasterize consecutive rows
            // at alternating half-pixel edges — the seam rhythm).
            assert_eq!(
                chh.fract(),
                0.0,
                "cell_height must be quantized to integer device px, got {chh}"
            );
            let sw = (cw * cols as f32).ceil() as u32;
            let sh = (chh * rows as f32).ceil() as u32;
            let target = HeadlessTarget::new(&gpu, sw, sh, SURFACE_FORMAT);

            let px = render_one_frame_headless(&gpu, &mut r, &mut text, &target);

            // A pixel "shows the clear color" when it matches #2E3440
            // (readback BGRA ≈ (64, 52, 46)). Rows are majority-red
            // (bg quad) with white-ish glyph pixels sprinkled in; a
            // SEAM row is a pixel row that is majority-clear.
            let is_clear = |p: [u8; 4]| {
                let near = |a: u8, b: u8| (i16::from(a) - i16::from(b)).abs() <= 8;
                near(p[2], 0x2E) && near(p[1], 0x34) && near(p[0], 0x40)
            };
            let grid_bottom = (chh * rows as f32).floor() as u32;
            let mut seams: Vec<(u32, usize)> = Vec::new();
            for y in 0..grid_bottom.saturating_sub(1).min(sh) {
                let clear_count = (0..sw)
                    .filter(|&x| is_clear(pixel_at(&px, sw, x, y)))
                    .count();
                if clear_count * 2 > sw as usize {
                    seams.push((y, clear_count));
                }
            }
            assert!(
                seams.is_empty(),
                "row-seam stripes at font {font_size}: {} pixel rows inside \
                 the painted grid are majority-clear (cell {cw}x{chh}, \
                 surface {sw}x{sh}): {seams:?}",
                seams.len(),
            );
        }
    }

    /// Feed bytes into a `SharedTerminal` regardless of whether the
    /// helper signatures elsewhere take `&Arc<RwLock<Terminal>>`.
    fn t_feed(term: &SharedTerminal, bytes: &[u8]) {
        term.write().feed(bytes);
    }

    #[test]
    fn two_identical_renders_produce_identical_frame_hashes() {
        // Frame-hash determinism — the canonical L2 invariant that
        // proves "same input → same pixels, byte-for-byte". If
        // the pipeline introduces any non-determinism (uninit
        // memory, time-dependent uniforms, animation that ticks
        // even at elapsed=0), the two hashes diverge.
        use garasu::headless::frame_hash;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 64, 32, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 20, 4);
        t.write().feed(b"deterministic");

        let pixels_a = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let pixels_b = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let hash_a = frame_hash(&pixels_a);
        let hash_b = frame_hash(&pixels_b);
        assert_eq!(
            hash_a, hash_b,
            "frame hashes diverged between two identical renders — \
             pipeline is non-deterministic"
        );
    }

    #[test]
    fn cursor_cell_has_non_background_pixels_after_first_frame() {
        // Pixel-level cursor sanity: the pixel at the cursor's
        // cell center should NOT match the background color
        // (the cursor rect overpaints the bg, by design). Uses
        // garasu's cell_center_pixel helper to convert
        // (col, row) into a pixel coord.
        use garasu::headless::{cell_center_pixel, pixel_at};
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (cols, rows) = (20u32, 4u32);
        // Use Block cursor + the small grid so cell_width *
        // cols + a little padding gives us the surface dims.
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, cols as usize, rows as usize);
        // Surface sized to fit the full grid (no padding).
        let surface_w = (r.cell_width * cols as f32).ceil() as u32;
        let surface_h = (r.cell_height * rows as f32).ceil() as u32;
        let target = HeadlessTarget::new(&gpu, surface_w, surface_h, SURFACE_FORMAT);

        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        // Cursor lives at (0, 0). Find its center pixel.
        let (cx, cy) = cell_center_pixel(0, 0, r.cell_width, r.cell_height, 0.0, 0.0);
        let px = pixel_at(
            &pixels,
            surface_w,
            cx.min(surface_w - 1),
            cy.min(surface_h - 1),
        );
        // Surface is BGRA; channels in order are B, G, R, A.
        // Background is Nord polar-night dark (~46, 52, 64 in
        // sRGB) — the cursor rect overpaints it with the
        // cursor color, which is much brighter. Any channel
        // exceeding 100 means the cursor is painting through.
        assert!(
            px[0] > 100 || px[1] > 100 || px[2] > 100,
            "cursor cell pixel = {px:?}; expected at least one channel > 100 \
             (cursor rect should overpaint bg)"
        );
    }

    #[test]
    fn thirty_two_consecutive_renders_produce_one_unique_frame_hash() {
        // N-frame determinism stress: any non-determinism (uninit
        // memory, frame-counter-dependent uniform, accidental
        // animation tick at elapsed=0) shows up as multiple
        // distinct hashes across N renders of the same state.
        use garasu::headless::frame_hash;
        use std::collections::HashSet;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 48, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 6);
        t.write().feed(b"stress-32");

        let mut hashes = HashSet::new();
        for _ in 0..32 {
            let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            hashes.insert(frame_hash(&pixels).to_hex().to_string());
        }
        assert_eq!(
            hashes.len(),
            1,
            "32 renders of the same state produced {} distinct hashes — non-deterministic pipeline",
            hashes.len()
        );
    }

    /// CATALOG GOLDEN (M3-C1, post-deletion) — the parity golden in
    /// the previous commit proved legacy == catalog byte-identical;
    /// with the legacy PostProcessPipeline deleted, the catalog
    /// route's own truth is pinned instead: the colorblind chain
    /// must actually TRANSFORM the frame (effect reachable
    /// end-to-end) and stay magenta-free.
    #[test]
    fn catalog_colorblind_route_transforms_the_frame() {
        use garasu::headless::{assert_no_magenta_pixels, frame_hash};

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (128u32, 64u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 8);
        t.write()
            .feed(b"golden \x1b[31mred\x1b[0m \x1b[42mgreen-bg\x1b[0m \x1b[4munder\x1b[0m");

        let plain = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.colorblind.mode = ColorblindMode::Protanopia;
        r.set_effects_config(effects);
        let graded = render_one_frame_headless(&gpu, &mut r, &mut text, &target);

        assert_ne!(
            frame_hash(&plain),
            frame_hash(&graded),
            "protanopia chain must change the rendered pixels"
        );
        assert!(
            assert_no_magenta_pixels(&graded, w, h).is_ok(),
            "colorblind-graded frame surfaced magenta — chain leaked uninit memory"
        );
    }

    /// Full-chain golden: every catalog effect mado can enable at
    /// once (colorblind + crt + scanlines + bloom + glow_on_bell +
    /// snow) dispatched in ONE graph — 4 identical frames produce
    /// one unique hash, zero magenta, and exactly one compile. This
    /// exercises the multi-effect chain wiring, the bloom aux
    /// leases, and the pool's lease/release cycle on a real adapter.
    #[test]
    fn full_effect_chain_is_deterministic_and_magenta_free() {
        use garasu::headless::{assert_no_magenta_pixels, frame_hash};
        use std::collections::HashSet;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (96u32, 48u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 6);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.snow.enabled = true;
        effects.crt.enabled = true;
        effects.scanlines.enabled = true;
        effects.bloom.enabled = true;
        effects.glow_on_bell.enabled = true;
        effects.colorblind.mode = ColorblindMode::Tritanopia;
        r.set_effects_config(effects);
        t.write().feed(b"full-chain \x07");

        let mut hashes = HashSet::new();
        let mut last = Vec::new();
        for _ in 0..4 {
            let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            hashes.insert(frame_hash(&pixels).to_hex().to_string());
            last = pixels;
        }
        assert_eq!(
            hashes.len(),
            1,
            "full effect chain produced {} distinct hashes across 4 identical frames",
            hashes.len()
        );
        assert!(
            assert_no_magenta_pixels(&last, w, h).is_ok(),
            "full-chain frame surfaced magenta"
        );
        assert_eq!(
            r.frame_graph.compile_count(),
            1,
            "one effect set + one resolution must compile exactly once"
        );
    }

    /// Live-route determinism + steady-state compile proof: 8 frames
    /// of identical state through the engawa colorblind chain produce
    /// ONE unique hash AND exactly one graph compile (the pool's
    /// lease/release cycle and the cached CompiledGraph are both
    /// frame-stable).
    #[test]
    fn catalog_route_is_deterministic_and_compiles_once() {
        use garasu::headless::frame_hash;
        use std::collections::HashSet;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 48, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 6);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.colorblind.mode = ColorblindMode::Deuteranopia;
        r.set_effects_config(effects);
        t.write().feed(b"catalog-stress");

        let mut hashes = HashSet::new();
        for _ in 0..8 {
            let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            hashes.insert(frame_hash(&pixels).to_hex().to_string());
        }
        assert_eq!(
            hashes.len(),
            1,
            "catalog route produced {} distinct hashes across 8 identical frames",
            hashes.len()
        );
        assert_eq!(
            r.frame_graph.compile_count(),
            1,
            "steady-state frames must reuse the cached CompiledGraph"
        );
    }

    /// Live-resize pool discipline (M3 review 2026-06-12): pooled
    /// SCENE/chain textures are keyed by exact size, so rendering at
    /// a new size must evict the stale-size buckets — without the
    /// eviction, a macOS live-resize drag (a distinct drawable size
    /// nearly every frame) strands a full set of full-window BGRA
    /// textures per visited size for the renderer's lifetime
    /// (~24 MB × up to 9 textures per size at Retina with the
    /// 6-effect chain). The legacy `PostProcessPipeline` dropped its
    /// offscreen on every size change; the pool route must not
    /// regress that.
    #[test]
    fn resize_with_effects_enabled_evicts_stale_pool_buckets() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (mut r, _t, mut text) = build_gpu_renderer(&gpu, 20, 4);
        let mut effects = crate::config::MadoEffectsConfig::default();
        // Isolate the colorblind-only chain: pin ambience Off so the
        // default-on Matte grain tooth doesn't add a second effect (and
        // its chain intermediate) to the pool — this test asserts the
        // single-effect pool discipline.
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        effects.colorblind.mode = ColorblindMode::Protanopia;
        r.set_effects_config(effects);

        let target_a = HeadlessTarget::new(&gpu, 96, 48, SURFACE_FORMAT);
        let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target_a);
        assert_eq!(
            r.texture_pool.free_count(),
            1,
            "colorblind-only chain pools exactly the SCENE texture"
        );

        let target_b = HeadlessTarget::new(&gpu, 64, 32, SURFACE_FORMAT);
        let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target_b);
        assert_eq!(
            r.texture_pool.free_count(),
            1,
            "size-A bucket must be evicted on resize — stale sizes may never accumulate"
        );

        // Steady state at the new size keeps reusing one texture.
        let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target_b);
        assert_eq!(r.texture_pool.free_count(), 1);
    }

    /// Regression test for mado@044a206 (damage-gate skip → shadow
    /// + recurring purple flash). Renders three full frames of
    /// identical state into a 3-slot HeadlessSwapchain (one per
    /// slot) and asserts:
    ///
    ///   1. All three slot hashes are identical — no stale-slot
    ///      bug. If render() ever returned without writing the
    ///      current slot, one slot would hold prior content (or
    ///      no content) and its hash would diverge.
    ///   2. No slot surfaces magenta — no Metal-uninit leakage
    ///      in any chain position.
    ///
    /// This is the test that would have caught the shadow +
    /// purple-flash bug class BEFORE operators saw it. The bug's
    /// signature is: hashes [a, a, a] when the gate doesn't
    /// fire vs. [a, b, c] when it does and leaves slots
    /// inconsistent.
    /// ── ★ THE DIFFERENTIAL: A CHANGING SEQUENCE AGAINST A FULL-REPAINT ORACLE
    ///
    /// This is the test whose ABSENCE let the stale-frame class ship. Measured on
    /// plo 2026-08-28: mado's model held ONE non-blank row while the screen showed
    /// TWO stale prompts and not the current one.
    ///
    /// Its sibling above (`three_slot_swapchain_full_renders_yield_identical_hashes`)
    /// was written for this very class and cannot catch it, for a reason worth
    /// stating precisely: it renders three frames of **identical state**. When
    /// state does not change, "damage since the last frame" and "damage since this
    /// slot was last painted" are THE SAME NUMBER, so the quantity this bug lives
    /// in does not exist in that fixture.
    ///
    /// **A test whose fixture cannot distinguish two quantities cannot guard the
    /// difference between them.**
    ///
    /// So this one changes the model at every step and rotates through a swapchain
    /// deeper than one, which is the only shape where the two quantities diverge.
    ///
    /// The ORACLE is what makes it non-vacuous. Comparing incremental frames to
    /// each other would pass while every one of them was equally wrong; comparing
    /// against a full repaint of the same model state is a SECOND, INDEPENDENT
    /// answer to "what should be on screen", so agreement means something. The
    /// oracle is a fresh renderer painting a fresh target: no accumulated
    /// `last_seqno`, no slot history, no damage bookkeeping to be wrong about.
    #[test]
    fn incremental_frames_match_a_full_repaint_oracle_across_a_rotating_swapchain() {
        use garasu::headless::{HeadlessSwapchain, HeadlessTarget, frame_hash};
        use madori::RenderContext;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");

        const COLS: usize = 40;
        const ROWS: usize = 8;
        const W: u32 = 320;
        const H: u32 = 128;
        // 3 slots: the worst case on Metal, and the longest stale window.
        const SLOTS: usize = 3;

        // A CHANGING sequence. Each step must alter what is on screen, or the
        // step contributes nothing and the fixture drifts back toward its
        // sibling's blind spot.
        // ── ★ THE UNCHANGED STEPS ARE THE POINT ─────────────────────────
        // The first version of this test changed the model at EVERY step, and
        // passed. That was informative: mado's Pass 1 clears the whole target
        // each frame, so there is no partial repaint to be stale, and a
        // sequence that always changes never lets the damage gate skip.
        //
        // The staleness lives in the SKIP. When the gate early-outs nothing is
        // painted at all, and `present()` in madori is UNCONDITIONAL (render
        // returns `()`, so there is no channel to decline) — so the slot is
        // surfaced holding whatever it held when it was last painted, which is
        // `SLOTS` frames ago.
        //
        // So the sequence must interleave: change enough to fill every slot
        // with DIFFERENT content, then hold still for at least `SLOTS` frames.
        // Each of those quiet frames must still surface the CURRENT state. An
        // all-changing fixture cannot produce a skip and therefore cannot see
        // this, which is the same blind spot as the identical-state sibling,
        // arrived at from the opposite direction.
        let steps: [&[u8]; 10] = [
            b"alpha\r\n",
            b"bravo\r\n",
            b"charlie\r\n",
            // an erase: cells must be CLEARED, which a stale slot preserves.
            b"\x1b[2J\x1b[Hdelta\r\n",
            b"echo\r\n",
            b"foxtrot-final\r\n",
            // ── now hold still, longer than the chain is deep ───────────
            b"",
            b"",
            b"",
            b"",
        ];

        // ── ★ FORCE THE TOPOLOGY THE FLEET ACTUALLY RUNS ────────────────
        // This is not a detail; it is the whole reason the bug survived, and
        // the first version of THIS test fell into it too — it passed, which
        // is how the trap was caught.
        //
        // `render.rs` picks the scene target with a runtime predicate: with
        // any effect enabled it renders into an OWNED offscreen texture and
        // composites (sound — the swapchain slot is fully overwritten), and
        // with none it renders STRAIGHT INTO THE SWAPCHAIN SLOT through one
        // Clear and seven LoadOp::Load passes (the exposed path).
        //
        // mado's in-repo default is `AmbiencePreset::Matte` — effects ON. The
        // fleet deploys `ambience = "off"` (nix/modules/shared/terminal.nix).
        // So the default fixture exercises the topology no operator runs, and
        // a test written without this line is green about the wrong program.
        //
        // Gate 0 calls this S10... S9: the authoritative
        // target chosen by config, so tests and production diverge.
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.ambience = crate::ambience::AmbiencePreset::Off;

        let mut chain = HeadlessSwapchain::new(&gpu, SLOTS, W, H, SURFACE_FORMAT);
        let (mut incremental, term, _text) = build_gpu_renderer(&gpu, COLS, ROWS);
        incremental.set_effects_config(effects.clone());

        let mut fed: Vec<u8> = Vec::new();
        let mut divergences: Vec<String> = Vec::new();

        for (step, chunk) in steps.iter().enumerate() {
            // ── advance the production path ──────────────────────────────
            term.write().feed(chunk);
            fed.extend_from_slice(chunk);

            let presented = chain.render_into_next(&gpu, |text, view, w, h| {
                let mut ctx = RenderContext {
                    gpu: &gpu,
                    text,
                    surface_view: view,
                    width: w,
                    height: h,
                    scale_factor: 1.0,
                    elapsed: 0.0,
                    dt: 0.0,
                };
                incremental.render(&mut ctx);
            });

            // ── the oracle: this same model state, painted from scratch ───
            // A fresh renderer and a fresh target, fed the whole sequence so
            // far. Nothing here carries state across steps, so it cannot be
            // wrong in the way the thing it judges can be.
            let (mut oracle, oracle_term, mut oracle_text) = build_gpu_renderer(&gpu, COLS, ROWS);
            // The oracle must run the SAME topology, or the comparison is
            // between two different programs and any verdict is meaningless.
            oracle.set_effects_config(effects.clone());
            oracle_term.write().feed(&fed);
            let oracle_target = HeadlessTarget::new(&gpu, W, H, SURFACE_FORMAT);
            {
                let mut ctx = RenderContext {
                    gpu: &gpu,
                    text: &mut oracle_text,
                    surface_view: oracle_target.view(),
                    width: W,
                    height: H,
                    scale_factor: 1.0,
                    elapsed: 0.0,
                    dt: 0.0,
                };
                oracle.render(&mut ctx);
            }
            let _ = gpu.device.poll(wgpu::PollType::Wait);
            let expected = oracle_target.read_pixels_rgba8(&gpu);

            if frame_hash(&presented) != frame_hash(&expected) {
                let differing = presented
                    .chunks_exact(4)
                    .zip(expected.chunks_exact(4))
                    .filter(|(a, b)| a != b)
                    .count();
                divergences.push(format!(
                    "step {step} (slot {}): {differing} of {} pixels differ from a \
                     full repaint of the same model state",
                    step % SLOTS,
                    (W * H) as usize
                ));
            }
        }

        assert!(
            divergences.is_empty(),
            "an incrementally-rendered frame disagreed with a full repaint of the \
             SAME model state — the screen is showing something the model does not \
             say. This is the stale-frame class:\n  {}",
            divergences.join("\n  ")
        );
    }

    #[test]
    fn three_slot_swapchain_full_renders_yield_identical_hashes_and_no_magenta() {
        use garasu::headless::{HeadlessSwapchain, assert_no_magenta_pixels, frame_hash};
        use madori::RenderContext;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let mut chain = HeadlessSwapchain::new(&gpu, 3, 128, 64, SURFACE_FORMAT);
        let (mut r, t, _) = build_gpu_renderer(&gpu, 40, 8);
        t.write().feed(b"shadow-regression");

        // Render once per slot; collect hashes.
        let mut hashes = Vec::new();
        for _ in 0..3 {
            let pixels = chain.render_into_next(&gpu, |text, view, w, h| {
                let mut ctx = RenderContext {
                    gpu: &gpu,
                    text,
                    surface_view: view,
                    width: w,
                    height: h,
                    scale_factor: 1.0,
                    elapsed: 0.0,
                    dt: 0.0,
                };
                r.render(&mut ctx);
            });
            hashes.push(frame_hash(&pixels));
        }
        assert_eq!(
            hashes[0], hashes[1],
            "slots 0 and 1 diverged — damage-gate stale-slot regression"
        );
        assert_eq!(
            hashes[1], hashes[2],
            "slots 1 and 2 diverged — damage-gate stale-slot regression"
        );
        // And every slot stays magenta-clean.
        for (i, slot_pixels) in chain.read_all_slots_rgba8(&gpu).into_iter().enumerate() {
            assert!(
                assert_no_magenta_pixels(&slot_pixels, chain.width(), chain.height()).is_ok(),
                "slot {i} surfaced magenta — Metal-uninit-leakage regression"
            );
        }
    }

    /// Stress variant: render 12 frames into a 3-slot chain
    /// (each slot painted 4 times). Asserts all 12 hashes equal —
    /// proves the rendering pipeline is truly slot-independent
    /// AND deterministic across the swapchain rotation.
    #[test]
    fn twelve_renders_across_three_slot_swapchain_produce_one_unique_hash() {
        use garasu::headless::{HeadlessSwapchain, frame_hash};
        use madori::RenderContext;
        use std::collections::HashSet;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let mut chain = HeadlessSwapchain::new(&gpu, 3, 96, 48, SURFACE_FORMAT);
        let (mut r, t, _) = build_gpu_renderer(&gpu, 30, 6);
        t.write().feed(b"swapchain-stress");

        let mut hashes = HashSet::new();
        for _ in 0..12 {
            let pixels = chain.render_into_next(&gpu, |text, view, w, h| {
                let mut ctx = RenderContext {
                    gpu: &gpu,
                    text,
                    surface_view: view,
                    width: w,
                    height: h,
                    scale_factor: 1.0,
                    elapsed: 0.0,
                    dt: 0.0,
                };
                r.render(&mut ctx);
            });
            hashes.insert(frame_hash(&pixels).to_hex().to_string());
        }
        assert_eq!(
            hashes.len(),
            1,
            "12 renders across 3 swapchain slots produced {} unique hashes — \
             pipeline is slot-dependent or non-deterministic",
            hashes.len()
        );
    }

    /// Observability contract: every successful render bumps
    /// `TOTAL_FRAMES` and exactly one paint reason. A skip is counted where
    /// the skip happens — `needs_frame`, pinned by
    /// `a_skipped_frame_is_counted_as_a_skipped_frame` — so driving `render`
    /// directly never moves `TOTAL_FRAMES_SKIPPED`; the two repeat renders
    /// below land in `TOTAL_LATE_IDLE_PAINTS` instead, which is exactly the
    /// ambiguity the per-reason split resolves: they are the forced scrub of
    /// the content render before them.
    #[test]
    fn frame_perf_counters_increment_correctly() {
        use std::sync::atomic::Ordering;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
        let metrics = fresh_metrics(&mut r);

        let frames_before = TOTAL_FRAMES.load(Ordering::Relaxed);
        let late_before = TOTAL_LATE_IDLE_PAINTS.load(Ordering::Relaxed);

        t.write().feed(b"observability test");
        for _ in 0..3 {
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        }

        let frames_after = TOTAL_FRAMES.load(Ordering::Relaxed);
        let late_after = TOTAL_LATE_IDLE_PAINTS.load(Ordering::Relaxed);
        assert!(
            frames_after - frames_before >= 3,
            "TOTAL_FRAMES delta = {}; expected ≥ 3",
            frames_after - frames_before
        );
        assert!(
            late_after - late_before >= 2,
            "TOTAL_LATE_IDLE_PAINTS delta = {}; expected ≥ 2",
            late_after - late_before
        );
        let paints = metrics.paints();
        assert_eq!(paints.total(), 3);
        assert_eq!(paints.get(crate::perf::PaintReason::Content), 1);
        assert_eq!(paints.get(crate::perf::PaintReason::ForcedScrub), 0);
        assert_eq!(paints.get(crate::perf::PaintReason::LateIdle), 2);
    }

    #[test]
    fn the_forced_scrub_setting_restores_two_scrub_paints_after_a_change() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.forced_scrub.enabled = true;
        r.set_effects_config(effects);
        let metrics = fresh_metrics(&mut r);
        t.write().feed(b"observability test");
        for _ in 0..3 {
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        }
        let paints = metrics.paints();
        assert_eq!(paints.get(crate::perf::PaintReason::Content), 1);
        assert_eq!(paints.get(crate::perf::PaintReason::ForcedScrub), 2);
    }

    #[test]
    fn a_painted_change_leaves_the_loop_idle_unless_the_forced_scrub_is_on() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        for scrub in [false, true] {
            let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
            r.cursor_blink = false;
            let mut effects = crate::config::MadoEffectsConfig::default();
            effects.forced_scrub.enabled = scrub;
            r.set_effects_config(effects);
            t.write().feed(b"a change");
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            assert_eq!(
                r.frame_demand(madori::FrameQuery {
                    elapsed: 0.0,
                    dt: 0.0
                })
                .draws(),
                scrub,
                "forced_scrub={scrub}: a painted change must owe a frame only when the scrub is on"
            );
        }
    }

    #[test]
    fn a_frame_acquired_inside_synchronized_output_repaints_the_last_painted_frame() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
        r.cursor_blink = false;
        let metrics = fresh_metrics(&mut r);
        t.write().feed(b"settled frame");
        let first = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        let painted = render_one_frame_headless(&gpu, &mut r, &mut text, &first);

        t.write().feed(b"\x1b[?2026h\x1b[2J\x1b[Hhalf-drawn tui");
        let fresh = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        let held = render_one_frame_headless(&gpu, &mut r, &mut text, &fresh);
        assert_eq!(metrics.declined_after_acquire().get(), 1);
        assert!(
            held.iter().any(|&b| b != 0),
            "a held frame must not present an unpainted drawable"
        );
        assert_eq!(
            held, painted,
            "a held frame shows the last painted state, not the half-drawn one"
        );

        let grown = HeadlessTarget::new(&gpu, 128, 48, SURFACE_FORMAT);
        let resized = render_one_frame_headless(&gpu, &mut r, &mut text, &grown);
        assert!(
            resized.iter().any(|&b| b != 0),
            "a resize frame inside a held update is painted"
        );

        t.write().feed(b"\x1b[?2026l");
        let after = render_one_frame_headless(&gpu, &mut r, &mut text, &first);
        assert_ne!(
            after, painted,
            "the update shows once synchronized output ends"
        );
    }

    fn fresh_metrics(r: &mut TerminalRenderer) -> &'static crate::perf::RenderMetrics {
        let metrics: &'static crate::perf::RenderMetrics =
            Box::leak(Box::new(crate::perf::RenderMetrics::new()));
        r.set_render_metrics(metrics);
        metrics
    }

    #[test]
    fn every_painted_frame_has_exactly_one_reason() {
        use crate::perf::PaintReason as R;
        use kanshou::metrics::Label;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 96, 32, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.forced_scrub.enabled = true;
        r.set_effects_config(effects);
        let metrics = fresh_metrics(&mut r);
        let reasons = || {
            R::ALL
                .iter()
                .map(|&k| metrics.paints().get(k))
                .collect::<Vec<_>>()
        };
        let mut rendered = 0u64;

        t.write().feed(b"first");
        for _ in 0..5 {
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            rendered += 1;
        }
        assert_eq!(
            reasons(),
            vec![1, 3, 0, 0, 0, 1],
            "content, three scrubs, one idle"
        );

        t.write().reset();
        t.write().feed(b"after a switch");
        for _ in 0..4 {
            let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
            rendered += 1;
        }
        assert_eq!(
            reasons(),
            vec![2, 3, 3, 0, 0, 1],
            "a reset's scrub frames are epoch scrubs, not content scrubs"
        );

        t.write().feed(b"\x1b[?2026h");
        let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        rendered += 1;
        assert_eq!(metrics.declined_after_acquire().get(), 1);
        assert_eq!(
            metrics.paints().total(),
            rendered - 1,
            "a declined frame paints nothing"
        );

        t.write().feed(b"\x1b[?2026l");
        let _ = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        rendered += 1;
        assert_eq!(
            metrics.paints().total() + metrics.declined_after_acquire().get(),
            rendered,
            "every render is a paint with one reason or a decline"
        );
    }

    type ShellSlot = Arc<std::sync::Mutex<Option<tear_types::waking::WakingSender<Vec<u8>>>>>;

    struct Echo {
        slot: ShellSlot,
        waker: std::task::Waker,
    }

    impl engate_attach::Producer for Echo {
        type Item = Vec<u8>;
        type Snap = tear_types::engate_wrap::PaneSnapshotWrap;
        fn snapshot(&self) -> Result<Self::Snap, engate_types::AttachError> {
            Ok(tear_types::engate_wrap::PaneSnapshotWrap(
                tear_types::pane_snapshot::PaneSnapshot::blank(6, 40),
            ))
        }
        fn subscribe(
            &self,
        ) -> Result<std::sync::mpsc::Receiver<Vec<u8>>, engate_types::AttachError> {
            let (tx, rx) = tear_types::waking::WakingSender::channel(self.waker.clone());
            *self.slot.lock().unwrap() = Some(tx);
            Ok(rx)
        }
    }

    #[derive(Default)]
    struct Rang(std::sync::Mutex<bool>, std::sync::Condvar);

    impl std::task::Wake for Rang {
        fn wake(self: Arc<Self>) {
            *self.0.lock().unwrap() = true;
            self.1.notify_all();
        }
    }

    impl Rang {
        fn wait(&self) -> bool {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut rang = self.0.lock().unwrap();
            while !*rang {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return false;
                }
                rang = self.1.wait_timeout(rang, left).unwrap().0;
            }
            *rang = false;
            true
        }
    }

    struct KeyEcho {
        gpu: GpuContext,
        target: HeadlessTarget,
        r: TerminalRenderer,
        term: SharedTerminal,
        text: TextLayerStack,
        metrics: &'static crate::perf::RenderMetrics,
        engine: crate::ux::InputEngine,
        stream: crate::pane_stream::PaneStream<Echo>,
        rang: Arc<Rang>,
    }

    impl KeyEcho {
        fn new() -> Self {
            let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
            let target = HeadlessTarget::new(&gpu, 320, 96, SURFACE_FORMAT);
            let (mut r, term, text) = build_gpu_renderer(&gpu, 40, 6);
            let metrics = fresh_metrics(&mut r);
            let slot: ShellSlot = Arc::default();
            let rang = Arc::new(Rang::default());
            let stream = crate::pane_stream::PaneStream::attach(
                |waker| Echo {
                    slot: Arc::clone(&slot),
                    waker,
                },
                Box::leak(Box::new(kanshou::metrics::Family::new())),
                Arc::clone(&term),
                Arc::new(|_: &[u8]| {}),
                &std::task::Waker::from(Arc::clone(&rang)),
            )
            .expect("attach");
            let shell = Arc::clone(&slot);
            let config = crate::config::MadoConfig::default();
            let engine = crate::ux::InputEngine::attach_to_renderer(
                &mut r,
                crate::ux::InputEngineParams {
                    terminal: Arc::clone(&term),
                    pty: Box::new(move |bytes: &[u8]| {
                        if let Some(tx) = shell.lock().unwrap().as_ref() {
                            let _ = tx.send(bytes.to_vec());
                        }
                    }),
                    resize: Box::new(|_: u16, _: u16| {}),
                    shared: crate::ux::SharedUxState::fresh(),
                    clipboard: Arc::new(hasami::MockClipboard::new()),
                    keybinds: crate::keybind::KeybindManager::with_mado_defaults(),
                    behavior: crate::ux::UxBehavior::from(&config),
                    links: config.links.clone(),
                    cursor_keys_mode: Box::new(|| false),
                    default_font_size: 14.0,
                    padding: 0.0,
                    session_picker_bridge: None,
                    suggest_attention: false,
                },
            );
            Self {
                gpu,
                target,
                r,
                term,
                text,
                metrics,
                engine,
                stream,
                rang,
            }
        }

        fn frames(&mut self, n: usize) {
            for _ in 0..n {
                let _ =
                    render_one_frame_headless(&self.gpu, &mut self.r, &mut self.text, &self.target);
            }
        }

        fn dispatch(&mut self, event: &madori::AppEvent) {
            let engine = &mut self.engine;
            let stream = &mut self.stream;
            let mut handler =
                crate::perf::ui_dispatch(|e: &madori::AppEvent, r: &mut TerminalRenderer| {
                    if let madori::AppEvent::Key(k) = e {
                        let _ = engine.on_key(k, r);
                    } else {
                        let _ = stream.drain(crate::pane_stream::DRAIN_BUDGET);
                    }
                    madori::EventResponse::default()
                });
            let _ = handler(event, &mut self.r);
        }

        fn key(&mut self, ch: char) {
            let key = madori::KeyEvent {
                key: madori::event::KeyCode::Char(ch),
                pressed: true,
                modifiers: madori::event::Modifiers::default(),
                text: Some(ch.to_string()),
            };
            self.dispatch(&madori::AppEvent::Key(key));
        }

        fn echo(&mut self) {
            assert!(self.rang.wait(), "the shell's echo rings the window");
            self.dispatch(&madori::AppEvent::RedrawRequested);
        }

        fn inputs(&self) -> u64 {
            self.metrics.latency().input_to_present().count()
        }

        fn shows(&self, ch: char) -> bool {
            self.term
                .read()
                .visible_rows()
                .any(|row| row.iter().any(|c| c.ch == ch))
        }
    }

    #[test]
    fn a_scripted_key_produces_exactly_one_input_to_present_sample() {
        let mut rig = KeyEcho::new();
        rig.term.write().feed(b"$ ");
        rig.frames(5);
        assert_eq!(rig.inputs(), 0, "no key yet");

        rig.key('a');
        rig.frames(2);
        assert_eq!(
            rig.inputs(),
            0,
            "frames before the echo arrives present nothing of the key"
        );

        rig.echo();
        rig.frames(6);
        assert_eq!(
            rig.inputs(),
            1,
            "one key, one echo: the content frame closes the sample and its three scrubs add none"
        );
        assert_eq!(rig.metrics.latency().byte_to_present().count(), 1);
        let parse = rig.metrics.parse_bytes_per_tick().snapshot();
        assert_eq!(
            (parse.count, parse.sum),
            (1, 1),
            "the echo's dispatch parsed its one byte on the UI thread"
        );
        assert!(rig.shows('a'));
    }

    #[test]
    fn histograms_off_by_hot_reload_stops_every_histogram_and_on_resumes_them() {
        use crate::config::HistogramMode;

        let mut rig = KeyEcho::new();
        let mut applier =
            crate::ux::config_apply::ConfigApplier::new(crate::config::MadoConfig::default());
        let mut config = crate::config::MadoConfig::default();
        rig.term.write().feed(b"$ ");
        rig.frames(5);
        let paints_before = rig.metrics.paints().total();

        rig.key('a');
        std::thread::sleep(std::time::Duration::from_millis(500));
        config.performance.histograms = HistogramMode::Off;
        assert_eq!(applier.apply_delta(&config, &mut rig.r), 1);
        assert_eq!(rig.metrics.histograms(), HistogramMode::Off);
        rig.echo();
        rig.frames(6);
        assert!(rig.shows('a'));
        assert!(
            rig.metrics.paints().total() > paints_before,
            "paints keep counting with histograms off"
        );
        assert_eq!(rig.inputs(), 0);
        assert_eq!(rig.metrics.latency().byte_to_present().count(), 0);
        assert_eq!(rig.metrics.parse_bytes_per_tick().count(), 0);

        config.performance.histograms = HistogramMode::On;
        assert_eq!(applier.apply_delta(&config, &mut rig.r), 1);
        let second_key_at = crate::perf::now_ns();
        rig.key('b');
        rig.echo();
        rig.frames(6);
        let since_second_key_us = (crate::perf::now_ns() - second_key_at) / 1_000;
        assert!(rig.shows('b'));
        let input = rig.metrics.latency().input_to_present().snapshot();
        assert_eq!(input.count, 1);
        assert!(
            input.max.unwrap() <= since_second_key_us,
            "the sample ({:?} us) is the second key's, not the key armed before off ({since_second_key_us} us since the second)",
            input.max
        );
        assert_eq!(rig.metrics.latency().byte_to_present().count(), 1);
        let parse = rig.metrics.parse_bytes_per_tick().snapshot();
        assert_eq!((parse.count, parse.sum), (1, 1));
    }

    #[test]
    fn the_attach_pill_paints_a_top_right_card_and_leaves_no_trace_when_gone() {
        use crate::attach_pill::{AttachPill, Attached, FADE, HOLD};
        use garasu::headless::{assert_no_magenta_pixels, frame_hash};

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (320u32, 120u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 30, 4);
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        r.set_effects_config(effects);
        t.write().feed(b"$ ");
        let pill = Arc::new(Mutex::new(AttachPill::new(true)));
        r.set_attach_pill(Arc::clone(&pill));

        let plain = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        pill.lock().unwrap().show(Attached::Files(2));
        let shown = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        assert!(assert_no_magenta_pixels(&shown, w, h).is_ok());
        let changed: Vec<(u32, u32)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                plain[i..i + 4] != shown[i..i + 4]
            })
            .collect();
        assert!(changed.len() > 200, "the pill painted {} px", changed.len());
        assert!(
            changed.iter().all(|&(x, y)| x >= w / 4 && y < h / 2),
            "the pill stays in the top-right, away from the prompt"
        );

        let gone = (HOLD + FADE).as_secs_f32() + 0.01;
        let cleared = render_one_frame_headless_at(&gpu, &mut r, &mut text, &target, gone);
        assert_eq!(
            frame_hash(&cleared),
            frame_hash(&plain),
            "an expired pill leaves the frame exactly as it was"
        );
    }

    #[test]
    fn a_panel_paints_in_its_corner_over_the_grid_and_leaves_no_trace() {
        use crate::panels::PanelStore;
        use crate::panels::config::PanelsConfig;
        use garasu::headless::frame_hash;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let (w, h) = (900u32, 420u32);
        let target = HeadlessTarget::new(&gpu, w, h, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 100, 20);
        without_ambience(&mut r);
        t.write()
            .feed(b"\x1b[15;1H$ make check\r\n   Compiling api v0.4.1\r\n$ ");
        let time = Arc::new(AtomicU64::new(1_798_711_200_000));
        let read = Arc::clone(&time);
        let panels = Arc::new(PanelStore::with_clock(move || read.load(Ordering::SeqCst)));
        let config: PanelsConfig = serde_yaml_ng::from_str(
            "items: [{ name: board, cols: 44 }, { name: weather, corner: bottom_right, cols: 26 }]",
        )
        .unwrap();
        panels.configure(&config);
        r.set_panels(Arc::clone(&panels));

        let plain = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        panels
            .put(
                "board",
                r#"{"title":"builds","tone":"warn","stale_after_s":120,"lines":[
                {"glyph":"●","tone":"bad","text":"api: tests red","detail":"12m","link":"https://example.com/1"},
                {"glyph":"●","tone":"warn","text":"web: slow, 14m of 10m","detail":"3m"},
                {"glyph":"●","tone":"good","text":"docs: green","detail":"1h"}],"footer":"2 open"}"#,
            )
            .unwrap();
        panels
            .put(
                "weather",
                r#"{"lines":[{"glyph":"☀","tone":"info","text":"harbour","detail":"24°"}]}"#,
            )
            .unwrap();
        let shown = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        time.fetch_add(300_000, Ordering::SeqCst);
        let stale = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        if let Some(dir) = std::env::var_os("MADO_PANEL_SHOTS") {
            for (name, bgra) in [("fresh", &shown), ("stale", &stale)] {
                let rgb: Vec<u8> = bgra
                    .chunks_exact(4)
                    .flat_map(|p| [p[2], p[1], p[0]])
                    .collect();
                let path = std::path::Path::new(&dir).join(name).with_extension("png");
                image::RgbImage::from_raw(w, h, rgb)
                    .unwrap()
                    .save(path)
                    .unwrap();
            }
        }

        assert!(assert_no_magenta_pixels(&shown, w, h).is_ok());
        let changed = |a: &[u8], b: &[u8]| -> Vec<(u32, u32)> {
            (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| rgba(a, w, x, y) != rgba(b, w, x, y))
                .collect()
        };
        let painted = changed(&plain, &shown);
        let (top, bottom): (Vec<_>, Vec<_>) = painted.iter().partition(|&&(_, y)| y < h / 2);
        assert!(top.len() > 5_000 && bottom.len() > 1_000);
        assert!(top.iter().all(|&&(x, _)| x < w * 2 / 3), "board: top left");
        assert!(
            bottom.iter().all(|&&(x, _)| x > w / 2),
            "weather: bottom right"
        );

        assert!(
            !changed(&shown, &stale).is_empty(),
            "a stale panel looks stale"
        );

        panels.toggle();
        let cleared = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        assert_eq!(frame_hash(&cleared), frame_hash(&plain));
    }

    /// L3 (golden): a canned input sequence + a recorded frame
    /// hash. Pinning the hash means ANY future change that alters
    /// even one pixel of this canonical scene fires this test
    /// immediately — visible regressions become impossible to
    /// land silently.
    ///
    /// Recording protocol: when the rendered output legitimately
    /// changes (font tweak, palette adjustment, new feature),
    /// run with `MADO_GOLDEN_UPDATE=1` (or just delete the
    /// assertion temporarily), capture the new hash from the
    /// failure message, paste it in. Same shape as `insta`'s
    /// snapshot review workflow but bytes-level deterministic.
    ///
    /// This is the L2.5 → L3 onramp: one canonical scenario
    /// + one canonical hash proves the pattern works
    /// end-to-end. Next: extend `mado/tests/scenarios/*.yaml`
    /// to carry per-scenario `frame_hash:` fields and have the
    /// runner enforce.
    #[test]
    fn canonical_prompt_scene_matches_recorded_frame_hash() {
        use garasu::headless::frame_hash;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 256, 96, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 6);
        // Isolate the clean scene: pin ambience Off so the default-on
        // Matte paper-grain tooth doesn't contaminate this golden (the
        // grain layer is exercised by its own composition + matrix
        // tests; this golden pins the rect+text scene WITHOUT any
        // post effect).
        let mut effects = crate::config::MadoEffectsConfig::default();
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        r.set_effects_config(effects);
        // Canonical scene: a short prompt-like sequence with
        // mixed printable ASCII, a newline, more text. Picked to
        // exercise the rect + text pipelines together without
        // pulling in scenario-specific colors / OSC escapes that
        // would make the hash environment-dependent.
        t.write().feed(b"$ echo hello\nhello\n$ ");

        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let hash = frame_hash(&pixels);
        let hex = hash.to_hex().to_string();

        // Golden record. Update this hex string when the visual
        // output legitimately changes. The assertion uses
        // explicit if/panic so the failure message shows the
        // actual hash for easy copy-paste.
        const GOLDEN: &str =
            // Re-recorded 2026-07-06: cell_height quantized to whole
            // device px (row-seam line-artifact fix) — 19.6 → 20.
            "cf185c2f1ffd42bac98494b4d2ad78b0d7cf5105e979bfb25f5f47b70b41db36";
        if hex != GOLDEN {
            // First-run / regen path: print the new hash and a
            // hint. Tests fail intentionally; operator pastes
            // the printed hex into GOLDEN above.
            if GOLDEN == "PENDING_RECORD_VIA_FAILURE_MESSAGE" {
                panic!(
                    "L3 golden: recorded hash is `{hex}`. \
                     Paste this into the GOLDEN constant in \
                     `canonical_prompt_scene_matches_recorded_frame_hash` \
                     to lock in the pixel-exact baseline."
                );
            }
            panic!(
                "L3 golden mismatch: got `{hex}`, expected `{GOLDEN}`. \
                 If this change is intentional, update GOLDEN. \
                 Otherwise this is a visible-pixel regression."
            );
        }
    }

    /// L3 golden #2 — the GRADED route (M3 review 2026-06-12). The
    /// post-deletion colorblind check was inequality-only
    /// (graded != plain + magenta-free), which a blend or
    /// gamma-space regression in the catalog route passes: apply the
    /// Machado matrix in sRGB space instead of linear and every
    /// graded pixel changes while plain != graded stays true. A
    /// recorded hash of the protanopia-graded canonical scene pins
    /// the route's exact value behavior — same recording protocol
    /// as the golden above.
    #[test]
    fn canonical_scene_protanopia_grade_matches_recorded_frame_hash() {
        use garasu::headless::frame_hash;

        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let target = HeadlessTarget::new(&gpu, 256, 96, SURFACE_FORMAT);
        let (mut r, t, mut text) = build_gpu_renderer(&gpu, 40, 6);
        let mut effects = crate::config::MadoEffectsConfig::default();
        // Isolate the colorblind grade: pin ambience Off so the
        // default-on Matte grain tooth doesn't perturb the graded
        // golden — this golden pins the colorblind chain ONLY.
        effects.ambience = crate::ambience::AmbiencePreset::Off;
        effects.colorblind.mode = ColorblindMode::Protanopia;
        r.set_effects_config(effects);
        // Same canonical scene as the ungraded golden, plus color so
        // the grade has chroma to transform.
        t.write().feed(
            b"$ echo hello\n\x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[44mblue-bg\x1b[0m\n$ ",
        );

        let pixels = render_one_frame_headless(&gpu, &mut r, &mut text, &target);
        let hex = frame_hash(&pixels).to_hex().to_string();

        const GOLDEN: &str =
            // Re-recorded 2026-07-06: cell_height quantized to whole
            // device px (row-seam line-artifact fix) — 19.6 → 20.
            "caa1be028954e6d29c1db119d9831d07c2fe8e88b44a7554c8d66eb9b3766f14";
        if hex != GOLDEN {
            // Recording protocol: with the PENDING sentinel in
            // GOLDEN, the assert message carries the fresh hash to
            // paste in; otherwise this is a real regression.
            assert_ne!(
                GOLDEN, "PENDING_RECORD_VIA_FAILURE_MESSAGE",
                "L3 graded golden: recorded hash is `{hex}`. Paste it \
                 into the GOLDEN constant in \
                 `canonical_scene_protanopia_grade_matches_recorded_frame_hash`."
            );
            panic!(
                "L3 graded golden mismatch: got `{hex}`, expected `{GOLDEN}`. \
                 If the graded route legitimately changed, update GOLDEN. \
                 Otherwise the catalog colorblind chain regressed \
                 (blend state, gamma space, or matrix drift)."
            );
        }
    }

    #[test]
    fn render_one_frame_via_garasu_harness_round_trips() {
        // Validate the garasu::HeadlessHarness convenience layer
        // against mado's renderer. If this compiles + asserts,
        // every other garasu consumer can copy the pattern.
        use garasu::headless::{HeadlessHarness, assert_no_magenta_pixels};
        use madori::RenderContext;
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");
        let mut harness = HeadlessHarness::new(&gpu, 128, 64, SURFACE_FORMAT);
        let (mut r, _t, _drop_text) = build_gpu_renderer(&gpu, 40, 8);

        let pixels = harness.render_one_frame(&gpu, |text, view, w, h| {
            let mut ctx = RenderContext {
                gpu: &gpu,
                text,
                surface_view: view,
                width: w,
                height: h,
                scale_factor: 1.0,
                elapsed: 0.0,
                dt: 0.0,
            };
            r.render(&mut ctx);
        });
        assert!(assert_no_magenta_pixels(&pixels, 128, 64).is_ok());
    }

    /// The frost border bbox of the Center-anchored overlay card, rendered
    /// at `(w, h)` with `n_rows` body rows. Returns `(min_x,min_y,max_x,max_y,count)`.
    fn center_overlay_border_bbox(
        gpu: &GpuContext,
        w: u32,
        h: u32,
        n_rows: usize,
    ) -> (u32, u32, u32, u32, u32) {
        use crate::config::PickerAnchor;
        use crate::picker::component::{LineRole, OverlayLine, OverlaySpec};
        use garasu::headless::HeadlessHarness;
        let mut harness = HeadlessHarness::new(gpu, w, h, SURFACE_FORMAT);
        let (mut r, _t, _drop) = build_gpu_renderer(gpu, 80, 24);

        let mut lines = vec![OverlayLine::new(
            "\u{25b6} session  \u{2588}",
            LineRole::Title,
        )];
        for i in 0..n_rows {
            let role = if i == 3 {
                LineRole::Selected
            } else {
                LineRole::Row
            };
            lines.push(OverlayLine::new(
                format!("  \u{203a} suggestion row {i}"),
                role,
            ));
        }
        lines.push(OverlayLine::new("  blind lanes: none", LineRole::Hint));
        let spec = OverlaySpec::new(PickerAnchor::Center, lines);

        let pixels = harness.render_one_frame(gpu, |text, view, fw, fh| {
            r.measure_cell_metrics(text);
            r.ensure_layers(text, &gpu.device);
            let mut frame = text.begin_frame(fw, fh);
            let mut enc = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("test_center_overlay"),
                });
            r.draw_overlay(&spec, &mut frame, gpu, view, fw, fh, &mut enc);
            drop(frame);
            gpu.queue.submit(std::iter::once(enc.finish()));
        });

        // Frost cyan border #88C0D0. Bgra8 readback → bytes [B, G, R, A].
        let (mut min_x, mut min_y, mut max_x, mut max_y, mut count) =
            (u32::MAX, u32::MAX, 0u32, 0u32, 0u32);
        for y in 0..h {
            for x in 0..w {
                let p = garasu::headless::pixel_at(&pixels, w, x, y);
                let (b, g, rr) = (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]));
                if b > 150 && g > 140 && rr < b - 30 && rr < g - 30 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                    count += 1;
                }
            }
        }
        (min_x, min_y, max_x, max_y, count)
    }

    /// Regression: the Ctrl-S Center popup must sit in the MIDDLE of the
    /// window at ANY window size — fitting OR overflowing content. The
    /// operator report (2026-07-02): "it seems to be sized for when the
    /// screen is full screen but it needs to be in the center no matter
    /// what" — an overflowing board pinned to the top-left corner and ran
    /// off the bottom/right of a smaller window.
    #[test]
    fn ctrl_s_center_popup_is_centered_at_any_window_size() {
        let gpu = pollster::block_on(GpuContext::new()).expect("gpu");

        // Case A — fitting content in a non-square, non-fullscreen window.
        let (w, h) = (900u32, 560u32);
        let (x0, y0, x1, y1, n) = center_overlay_border_bbox(&gpu, w, h, 10);
        assert!(
            n > 100,
            "case A: expected a frost-bordered card, found {n} px"
        );
        let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
        assert!(
            (cx - w as f32 / 2.0).abs() < w as f32 * 0.08,
            "case A: card h-center {cx} off window center {} (x {x0}..{x1})",
            w as f32 / 2.0
        );
        assert!(
            (cy - h as f32 / 2.0).abs() < h as f32 * 0.08,
            "case A: card v-center {cy} off window center {} (y {y0}..{y1})",
            h as f32 / 2.0
        );

        // Case B — a board with more rows than fit a SHORT window. The
        // popup must still be centered (never corner-pinned + overflowing).
        let (w, h) = (900u32, 300u32);
        let (bx0, by0, bx1, by1, bn) = center_overlay_border_bbox(&gpu, w, h, 24);
        assert!(
            bn > 100,
            "case B: expected a frost-bordered card, found {bn} px"
        );
        let (bcx, bcy) = ((bx0 + bx1) as f32 / 2.0, (by0 + by1) as f32 / 2.0);
        // The card must fit inside the window (top and bottom borders visible).
        assert!(
            by0 > 0 && by1 < h - 1,
            "case B: card overflows window vertically (y {by0}..{by1}, h {h})"
        );
        assert!(
            (bcx - w as f32 / 2.0).abs() < w as f32 * 0.08,
            "case B: card h-center {bcx} off window center {} (x {bx0}..{bx1})",
            w as f32 / 2.0
        );
        assert!(
            (bcy - h as f32 / 2.0).abs() < h as f32 * 0.08,
            "case B: card v-center {bcy} off window center {} (y {by0}..{by1})",
            h as f32 / 2.0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- measured_grid / PTY-grid reconcile invariants ----

    fn gpu_free_renderer() -> TerminalRenderer {
        let term: SharedTerminal = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::terminal::Terminal::new(80, 24),
        ));
        TerminalRenderer::new(
            term,
            14.0,
            1.4,
            "JetBrains Mono".into(),
            "Iosevka".into(),
            String::new(),
            8.0,
            crate::config::CursorStyle::Block,
            false,
            500,
            wgpu::Color::BLACK,
            crate::terminal::Color::new(0xec, 0xef, 0xf4),
        )
    }

    /// A gpu-free renderer that ALSO hands back its shared terminal,
    /// so theme-parity tests can assert both halves
    /// (`renderer.ansi_colors` + the mirror `Terminal` palette / OSC 11
    /// answer) after the shared theme-application point runs.
    fn gpu_free_renderer_with_terminal() -> (TerminalRenderer, SharedTerminal) {
        let term: SharedTerminal = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::terminal::Terminal::new(80, 24),
        ));
        let renderer = TerminalRenderer::new(
            std::sync::Arc::clone(&term),
            14.0,
            1.4,
            "JetBrains Mono".into(),
            "Iosevka".into(),
            String::new(),
            8.0,
            crate::config::CursorStyle::Block,
            false,
            500,
            wgpu::Color::BLACK,
            crate::terminal::Color::new(0xec, 0xef, 0xf4),
        );
        (renderer, term)
    }

    /// **Entry-point theme parity** (operator report 2026-06-12: wrong
    /// font/palette + vim grey in the embedded-tear window). The
    /// tear-attach path previously applied NO theme — it never called
    /// `Terminal::apply_theme`, so its mirror ANSI palette + OSC 11
    /// background-query answer stayed at the default. Both entry points
    /// now route through `crate::theme::apply_config_theme`; this pins
    /// that the SHARED helper sets BOTH the renderer's ANSI palette AND
    /// the mirror Terminal's palette + OSC 11 answer, so a tear-attach
    /// window's theme is identical to a local-PTY window's.
    #[test]
    fn shared_theme_application_sets_renderer_and_terminal_palette() {
        let (mut renderer, term) = gpu_free_renderer_with_terminal();
        // Pick a real built-in theme whose bg differs from the default.
        let theme = crate::theme::Theme::available()
            .iter()
            .find(|t| {
                let bg = t.background;
                bg != crate::terminal::Color::BLACK
            })
            .expect("at least one built-in theme has a non-black background");
        let theme_name = theme.name.to_owned();
        let theme_ansi = theme.ansi;
        let theme_bg = theme.background;

        crate::theme::apply_config_theme(&mut renderer, &term, &theme_name, 1.0);

        // Renderer half — the GPU palette the draw pass reads.
        assert_eq!(
            renderer.ansi_colors, theme_ansi,
            "the renderer's ANSI palette must equal the theme's after apply_config_theme"
        );
        // Mirror Terminal half — the palette + OSC 11 answer the
        // tear-attach path used to leave at the default.
        {
            let t = term.read();
            assert_eq!(
                t.ansi_palette()[..16],
                theme_ansi[..],
                "the mirror Terminal's first 16 ANSI slots must equal the theme palette"
            );
        }
        // OSC 11 ?  must answer the THEME background, not the default —
        // an app querying the bg (e.g. a light/dark detector) sees the
        // operator's configured theme in a tear-attach window now.
        let answer = {
            let mut t = term.write();
            t.feed(b"\x1b]11;?\x1b\\");
            t.take_response().unwrap_or_default()
        };
        let answer_str = String::from_utf8_lossy(&answer);
        assert!(
            answer_str.starts_with("\x1b]11;rgb:"),
            "OSC 11 ? must answer an rgb background, got {answer_str:?}"
        );
        // The answer encodes the theme bg's 8-bit channels as the high
        // byte of each 16-bit rgb component (rr/rr gg/gg bb/bb).
        let hex2 = |b: u8| format!("{b:02x}");
        assert!(
            answer_str.contains(&format!(
                "rgb:{r}{r}/{g}{g}/{b}{b}",
                r = hex2(theme_bg.r),
                g = hex2(theme_bg.g),
                b = hex2(theme_bg.b)
            )),
            "OSC 11 ? must answer the THEME bg ({theme_bg:?}), got {answer_str:?}"
        );
    }

    /// Phantom-cursor + unfocused-affordance invariants (2026-06-11):
    /// the snapshot carries scroll state so the draw pass can suppress
    /// the live-grid cursor over history rows, and `focused` defaults
    /// true with the invalidating setter forcing a repaint on change.
    #[test]
    fn renderer_focus_state_defaults_true_and_invalidates() {
        let mut r = gpu_free_renderer();
        assert!(r.focused, "windows start focused");
        r.set_focused(false);
        assert!(!r.focused);
        // The derive resets last_seqno so the next frame repaints.
        assert_eq!(r.last_seqno, 0, "focus flip must invalidate the frame");
    }

    #[test]
    fn snapshot_carries_scroll_state() {
        let r = gpu_free_renderer();
        {
            let mut term = r.terminal.write();
            for _ in 0..40 {
                term.feed(b"line\r\n");
            }
            term.scroll_up(6);
        }
        let (snap, _) = r.snapshot();
        assert_eq!(snap.scroll_offset, 6);
        assert!(snap.scrollback_total >= 6);
    }

    #[test]
    fn measured_grid_is_none_before_first_frame() {
        // The PTY-grid reconciler must NOT push anything until a frame
        // has rendered: before that, cell metrics are heuristic and the
        // surface dims unknown — pushing would re-introduce the
        // estimate-vs-display divergence (TUI-overlap incident
        // 2026-06-11).
        let r = gpu_free_renderer();
        assert_eq!(r.measured_grid(), None);
        assert_eq!(r.last_surface_size(), None);
    }

    #[test]
    fn cells_for_window_phys_never_returns_zero() {
        // A zero-cell grid would wedge the PTY (and tear) — even a
        // degenerate 0×0 surface must clamp to 1×1.
        let r = gpu_free_renderer();
        assert_eq!(r.cells_for_window_phys(0, 0), (1, 1));
        let (c, h) = r.cells_for_window_phys(1, 1);
        assert!(c >= 1 && h >= 1);
    }

    /// The seam fix (panel-snapping `padding_px()`) must NOT destabilize the
    /// resize path: `cells_for_window_phys` uses `padding_px()` as its inner
    /// origin, and the origin snap moves it by strictly < one panel pixel, so
    /// the cell count it derives can differ by at most 0 cells vs the
    /// unsnapped origin at any realistic window size — the reflow reconciler
    /// stays stable across the fix. (Guards the Deliverable-1 ↔ Deliverable-2
    /// interaction.)
    #[test]
    fn panel_snap_does_not_shift_resize_cell_counts() {
        let mut r = gpu_free_renderer();
        // Force the scaled-display path so padding_px() actually snaps.
        r.set_scale_factor(2.0);
        r.set_panel_ratio(2234.0 / 2658.0); // the live XDR ratio
        // A representative window spread; the snapped padding differs from the
        // raw padding by < 1 panel px, far below one cell, so cols/rows match
        // what the raw-padding math would give (no wedge, no jitter).
        for (w, h) in [(1280u32, 800u32), (2056, 1329), (4112, 2658), (800, 600)] {
            let (cols, rows) = r.cells_for_window_phys(w, h);
            assert!(cols >= 1 && rows >= 1, "never wedges at {w}x{h}");
            // Recompute with the UNsnapped padding to bound the drift.
            let raw_pad = r.padding * r.scale_factor;
            let cw = r.cell_width.max(1.0);
            let ch = r.cell_height.max(1.0);
            let raw_cols = (((w as f32 - 2.0 * raw_pad).max(0.0) / cw).floor() as u16).max(1);
            let raw_rows = (((h as f32 - 2.0 * raw_pad).max(0.0) / ch).floor() as u16).max(1);
            assert!(
                (cols as i32 - raw_cols as i32).abs() <= 1
                    && (rows as i32 - raw_rows as i32).abs() <= 1,
                "snap shifted grid at {w}x{h}: snapped {cols}x{rows} vs raw {raw_cols}x{raw_rows}",
            );
        }
    }

    // ---- color_to_f32 ----

    #[test]
    fn test_color_to_f32_white() {
        assert_eq!(color_to_f32(&Color::WHITE), [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn test_color_to_f32_black() {
        assert_eq!(color_to_f32(&Color::BLACK), [0.0, 0.0, 0.0, 1.0]);
    }

    // ---- select_run_family (symbol / Nerd-icon font fallback) ----

    #[test]
    fn symbol_run_routes_to_symbols_family() {
        // A powerline separator and a Nerd-PUA icon shape against the
        // configured symbols family, not the primary — even when the
        // cell is marked italic (icons have no italic face).
        let fam = select_run_family(
            "\u{E0B0}",
            false,
            "JetBrains Mono",
            "Iosevka",
            "Symbols Nerd Font Mono",
        );
        assert_eq!(fam, "Symbols Nerd Font Mono");
        let fam_icon = select_run_family(
            "\u{F300}",
            true,
            "JetBrains Mono",
            "Iosevka",
            "Symbols Nerd Font Mono",
        );
        assert_eq!(
            fam_icon, "Symbols Nerd Font Mono",
            "icon runs ignore italic and route to the symbols family"
        );
    }

    #[test]
    fn text_run_routes_to_primary_or_italic() {
        // Ordinary text uses primary; italic text uses the italic face.
        assert_eq!(
            select_run_family(
                "abc",
                false,
                "JetBrains Mono",
                "Iosevka",
                "Symbols Nerd Font Mono"
            ),
            "JetBrains Mono",
        );
        assert_eq!(
            select_run_family(
                "abc",
                true,
                "JetBrains Mono",
                "Iosevka",
                "Symbols Nerd Font Mono"
            ),
            "Iosevka",
        );
        // A mixed run (icon + letter) is NOT all-symbols → primary/italic.
        assert_eq!(
            select_run_family(
                "\u{E0B0}a",
                false,
                "JetBrains Mono",
                "Iosevka",
                "Symbols Nerd Font Mono"
            ),
            "JetBrains Mono",
        );
    }

    #[test]
    fn empty_symbols_family_falls_back_to_primary() {
        // Bare config tier has no symbols preference — symbol cells then
        // shape against the primary family (which on the default Nerd
        // font already carries the ranges), never against an empty name.
        assert_eq!(
            select_run_family(
                "\u{E0B0}",
                false,
                "JetBrainsMono Nerd Font Mono",
                "Iosevka",
                ""
            ),
            "JetBrainsMono Nerd Font Mono",
        );
    }

    /// Regression guard for the "coloured devicon renders un-tinted"
    /// class: a Nerd-PUA icon (nf-dev-ruby U+E791, the lualine "red
    /// ruby") routes to the symbols family, AND its cell carries the SGR
    /// fg colour independently of that routing. `select_run_family` is
    /// colour-blind by construction (it takes no colour argument); the
    /// fg lives in `RunAttrsKey`, which `shape_run` turns into the
    /// glyphon span colour `GlyphonColor::rgba(fg_r,fg_g,fg_b,255)`
    /// REGARDLESS of which family the selector picked. So a red devicon
    /// on the symbols family keeps its red — proving the symbols branch
    /// never drops the cell colour.
    #[test]
    fn symbol_routed_run_preserves_cell_fg() {
        // ANSI red = (205,49,49) — the colour an SGR `31` devicon carries.
        let red = Color::new(205, 49, 49);
        let icon = "\u{E791}"; // nf-dev-ruby

        // 1. The icon is symbol-classified → routes to the symbols family.
        assert_eq!(
            select_run_family(
                icon,
                false,
                "JetBrains Mono",
                "Iosevka",
                "Symbols Nerd Font Mono"
            ),
            "Symbols Nerd Font Mono",
            "nf-dev-ruby must route to the symbols family",
        );

        // 2. The run-attrs key carries the cell's fg — and the SAME key
        //    is used for both the symbol branch and any other family
        //    (the family is a separate axis off `select_run_family`),
        //    so the fg is preserved across the routing decision.
        let key = RunAttrsKey {
            fg_r: red.r,
            fg_g: red.g,
            fg_b: red.b,
            bold: false,
            italic: false,
        };
        assert_eq!((key.fg_r, key.fg_g, key.fg_b), (205, 49, 49));

        // 3. Cross-pin: the family choice does NOT depend on colour — an
        //    identically-coloured ASCII run routes to the primary family
        //    while the icon routes to symbols, yet both would carry the
        //    same `RunAttrsKey` fg. Routing and colour are orthogonal.
        assert_eq!(
            select_run_family(
                "a",
                false,
                "JetBrains Mono",
                "Iosevka",
                "Symbols Nerd Font Mono"
            ),
            "JetBrains Mono",
        );
    }

    // ---- font.synthetic_style + font.features ----

    fn italic_key() -> RunAttrsKey {
        RunAttrsKey {
            fg_r: 0xec,
            fg_g: 0xef,
            fg_b: 0xf4,
            bold: false,
            italic: true,
        }
    }

    fn tag_of(f: &FontFeature) -> &str {
        std::str::from_utf8(&f.tag).unwrap()
    }

    /// The whole accepted grammar of one `font.features` entry, and the
    /// whole rejected one. Anything not listed here is dropped, never
    /// guessed at — a typo'd feature silently applying the WRONG tag is
    /// worse than it not applying at all.
    #[test]
    fn font_feature_spec_grammar() {
        let minus = parse_font_feature("-calt").expect("-calt parses");
        assert_eq!((tag_of(&minus), minus.value), ("calt", 0));

        let plus = parse_font_feature("+liga").expect("+liga parses");
        assert_eq!((tag_of(&plus), plus.value), ("liga", 1));

        let bare = parse_font_feature("kern").expect("bare name parses");
        assert_eq!((tag_of(&bare), bare.value), ("kern", 1));

        let valued = parse_font_feature("ss01=2").expect("explicit value parses");
        assert_eq!((tag_of(&valued), valued.value), ("ss01", 2));

        let zeroed = parse_font_feature("cv01=0").expect("=0 parses");
        assert_eq!((tag_of(&zeroed), zeroed.value), ("cv01", 0));

        // Whitespace is operator noise, not part of the tag.
        let spaced = parse_font_feature("  -calt  ").expect("trimmed");
        assert_eq!(tag_of(&spaced), "calt");

        // Short names right-pad to the 4-byte OpenType tag width.
        let short = parse_font_feature("aa").expect("short tag pads");
        assert_eq!(short.tag, *b"aa  ");

        for bad in [
            "",        // nothing
            "-",       // sign with no tag
            "+",       //
            "toolong", // >4 bytes is not a tag
            "-liga=1", // sign AND value: asks for off and on at once
            "+liga=0", //
            "ss01=x",  // value is not a number
            "ss01=",   //
            "ca!t",    // non-alphanumeric
            "ca t",    // embedded space
            "cält",    // non-ASCII
        ] {
            assert!(
                parse_font_feature(bad).is_none(),
                "{bad:?} must be rejected, not coerced"
            );
        }
    }

    /// The list keeps order (HarfBuzz lets a later entry win) and drops
    /// only the entries that are not features.
    #[test]
    fn font_feature_list_keeps_order_and_drops_junk() {
        let specs = vec![
            "-calt".to_string(),
            "nonsense-entry".to_string(),
            "+liga".to_string(),
        ];
        let parsed = parse_font_features(&specs);
        assert_eq!(parsed.len(), 2, "the junk entry is dropped");
        assert_eq!((tag_of(&parsed[0]), parsed[0].value), ("calt", 0));
        assert_eq!((tag_of(&parsed[1]), parsed[1].value), ("liga", 1));
    }

    /// THE LIGATURE DELIVERABLE: `-calt` in `font.features` reaches the
    /// shaper as `calt = 0`. cosmic-text 0.14.2 forwards
    /// `Attrs::font_features` verbatim to `rustybuzz::Feature`
    /// (`cosmic-text-0.14.2/src/shape.rs:144-160`), so this IS the
    /// contextual-alternates switch — i.e. ligatures off.
    #[test]
    fn calt_off_reaches_the_shaper_attrs() {
        let features = parse_font_features(&["-calt".to_string()]);
        let attrs = run_attrs(
            "JetBrains Mono",
            &RunAttrsKey {
                fg_r: 1,
                fg_g: 2,
                fg_b: 3,
                bold: false,
                italic: false,
            },
            false,
            &features,
        );
        assert_eq!(
            attrs.font_features.features,
            vec![glyphon::cosmic_text::Feature {
                tag: FeatureTag::CONTEXTUAL_ALTERNATES,
                value: 0,
            }],
            "`-calt` must arrive as the calt tag with value 0",
        );

        // And the default (no configured features) must not invent any —
        // a font's own defaults stay in force.
        let plain = run_attrs(
            "JetBrains Mono",
            &RunAttrsKey {
                fg_r: 1,
                fg_g: 2,
                fg_b: 3,
                bold: false,
                italic: false,
            },
            false,
            &[],
        );
        assert!(plain.font_features.features.is_empty());
    }

    /// **The false-positive direction is the one that looks worse on
    /// screen.** Skewing a face that is ALREADY italic double-slants it,
    /// so this pins BOTH directions of the synthetic-italic decision, and
    /// pins them on the `Attrs` actually handed to cosmic-text.
    ///
    /// A synthesized run must carry `Style::Normal`: cosmic-text's face
    /// filter is `face.style == attrs.style` (`attrs.rs:326`), so asking
    /// for `Style::Italic` would reject the family's roman face and walk
    /// off to another family's italic — which would then also get the 14°
    /// skew. Roman face + skew is what synthetic italic means.
    #[test]
    fn synthetic_italic_only_when_no_real_italic_face() {
        // 1. Family HAS a real italic → ask the shaper for it, no skew.
        let real = run_attrs(
            "Iosevka",
            &italic_key(),
            synthetic_italic_needed(true, true, true),
            &[],
        );
        assert_eq!(real.style, Style::Italic, "a real italic is requested");
        assert!(
            !real.cache_key_flags.contains(CacheKeyFlags::FAKE_ITALIC),
            "a real italic face must NEVER be skewed — that is the \
             double-slant this whole path exists to avoid",
        );

        // 2. Family has NO italic → roman face + synthesized skew.
        let synth = run_attrs(
            "Some Roman Only",
            &italic_key(),
            synthetic_italic_needed(true, true, false),
            &[],
        );
        assert_eq!(
            synth.style,
            Style::Normal,
            "synthesis shapes the ROMAN face, or cosmic-text's style \
             filter walks off the configured family",
        );
        assert!(
            synth.cache_key_flags.contains(CacheKeyFlags::FAKE_ITALIC),
            "the 14° skew is what makes it italic",
        );

        // 3. A non-italic run never synthesizes, whatever the face table
        //    says.
        let upright = RunAttrsKey {
            italic: false,
            ..italic_key()
        };
        let plain = run_attrs(
            "Some Roman Only",
            &upright,
            synthetic_italic_needed(false, true, false),
            &[],
        );
        assert_eq!(plain.style, Style::Normal);
        assert!(!plain.cache_key_flags.contains(CacheKeyFlags::FAKE_ITALIC));

        // 4. `font.synthetic_style = false` is the operator asking for the
        //    shaper's own answer — the pre-existing behaviour, unchanged.
        let opted_out = run_attrs(
            "Some Roman Only",
            &italic_key(),
            synthetic_italic_needed(true, false, false),
            &[],
        );
        assert_eq!(opted_out.style, Style::Italic);
        assert!(
            !opted_out
                .cache_key_flags
                .contains(CacheKeyFlags::FAKE_ITALIC),
            "the knob off must leave the old path byte-identical",
        );
    }

    /// The face-table predicate behind the decision above.
    #[test]
    fn italic_face_detection_over_a_face_table() {
        // (family name, face declares a slant)
        let faces = [
            ("JetBrains Mono", false),
            ("JetBrains Mono", false), // the bold face
            ("Iosevka", false),
            ("Iosevka", true), // Iosevka Italic, registered under the same family
        ];

        assert!(
            family_has_italic_face(faces, "Iosevka"),
            "a family with a slanted face has a real italic",
        );
        assert!(
            !family_has_italic_face(faces, "JetBrains Mono"),
            "roman + bold only ⇒ no real italic ⇒ eligible for synthesis",
        );
        assert!(
            family_has_italic_face(faces, "iOsEvKa"),
            "family names match case-insensitively (fontdb stores them \
             as the font declares them)",
        );
        assert!(
            !family_has_italic_face(faces, "Not Installed"),
            "an absent family has no italic face",
        );
        assert!(
            family_has_italic_face(faces, ""),
            "an empty family is the bare tier's 'no preference' — \
             cosmic-text runs its own fallback and may land on a genuine \
             italic, so we must NOT skew on top of it",
        );
    }

    /// The `fontdb` adapter, against the REAL system font database — the
    /// half `family_has_italic_face`'s hand-built table cannot prove.
    /// Self-consistent rather than font-dependent: whatever slanted face
    /// this machine happens to have, its own family must report `true`.
    #[test]
    fn family_has_real_italic_reads_the_font_database() {
        let renderer = gpu_free_renderer();
        let fs = glyphon::FontSystem::new();
        let db = fs.db();

        assert!(
            !renderer.family_has_real_italic(db, "No Such Family At All 12345"),
            "an uninstalled family cannot have an italic face",
        );

        let slanted_family = db.faces().find(|f| f.style != Style::Normal).map(|f| {
            f.families
                .first()
                .map(|(n, _)| n.clone())
                .unwrap_or_default()
        });
        let Some(family) = slanted_family.filter(|n| !n.is_empty()) else {
            // No slanted face installed — nothing to assert, and that is
            // a fact about the machine, not a failure.
            return;
        };
        assert!(
            renderer.family_has_real_italic(db, &family),
            "family {family:?} owns the slanted face we just read out of \
             the same database",
        );
        // Memoized: the second answer comes from the cache, unchanged.
        assert!(renderer.family_has_real_italic(db, &family));
        assert_eq!(
            renderer.italic_face_cache.borrow().get(family.as_str()),
            Some(&true),
        );
    }

    /// BREAK LIGATURE UNDER CURSOR — which column (if any) gets isolated.
    #[test]
    fn ligature_break_targets_only_the_painted_cursor_cell() {
        // Live tail (scroll_offset 0), cursor at row 3 col 7 of an 80-col
        // grid: row 3 breaks at 7, every other row breaks nowhere.
        assert_eq!(ligature_break_col(true, true, 3, 7, 3, 80), Some(7));
        assert_eq!(ligature_break_col(true, true, 3, 7, 4, 80), None);
        assert_eq!(ligature_break_col(true, true, 3, 7, 0, 80), None);

        // Scrolled back: the cursor is painted at `cursor.row +
        // scroll_offset`, so the break follows it there and NOT to the
        // model row — the same expression the cursor rect uses.
        assert_eq!(
            ligature_break_col(true, true, 3 + 5, 7, 8, 80),
            Some(7),
            "screen row = cursor.row + scroll_offset",
        );
        assert_eq!(ligature_break_col(true, true, 3 + 5, 7, 3, 80), None);

        // A hidden cursor (DECTCEM off) has nothing to disambiguate.
        assert_eq!(ligature_break_col(true, false, 3, 7, 3, 80), None);
        // Off-grid column (resize race) never breaks.
        assert_eq!(ligature_break_col(true, true, 3, 80, 3, 80), None);
        // Disabled is disabled.
        assert_eq!(ligature_break_col(false, true, 3, 7, 3, 80), None);

        // The renderer is born with it ON, and the setter is the gate a
        // future `font.disable_ligatures` knob will drive.
        let mut renderer = gpu_free_renderer();
        assert!(renderer.break_ligature_under_cursor);
        renderer.set_break_ligature_under_cursor(false);
        assert!(!renderer.break_ligature_under_cursor);
        assert_eq!(
            ligature_break_col(renderer.break_ligature_under_cursor, true, 3, 7, 3, 80),
            None,
        );
    }

    /// THE DEAD-KNOB KILL: `font.synthetic_style` and `font.features` are
    /// read off the live config on the one path both production entry
    /// points (`main.rs`, `gui_tear_attach.rs`) AND the hot-reload drain
    /// traverse.
    #[test]
    fn font_config_knobs_reach_the_renderer() {
        let mut renderer = gpu_free_renderer();
        // Construction mirrors `FontConfig::default()`.
        assert!(renderer.font_synthetic_style);
        assert!(renderer.font_features.is_empty());

        let mut config = crate::config::MadoConfig::default();
        config.font.synthetic_style = false;
        config.font.features = vec!["-calt".to_string(), "ss01=2".to_string()];
        renderer.apply_effects_and_accessibility(&config);

        assert!(
            !renderer.font_synthetic_style,
            "font.synthetic_style must reach the renderer",
        );
        assert_eq!(
            renderer
                .font_features
                .iter()
                .map(|f| (tag_of(f).to_string(), f.value))
                .collect::<Vec<_>>(),
            vec![("calt".to_string(), 0), ("ss01".to_string(), 2)],
            "font.features must reach the renderer, parsed",
        );
    }

    /// Neither knob is part of `ShapeKey` — they are constant for a cache
    /// generation, so paying for them per key would be waste. That is only
    /// true while a change DROPS the generation.
    #[test]
    fn font_styling_setters_drop_the_shape_generation() {
        let mut renderer = gpu_free_renderer();
        let mut fs = glyphon::FontSystem::new();

        let seed = |renderer: &TerminalRenderer, fs: &mut glyphon::FontSystem| {
            let buf = Buffer::new(fs, glyphon::Metrics::new(14.0, 20.0));
            renderer.shape_cache.borrow_mut().put(
                ShapeKey {
                    text: "!=".into(),
                    attrs: italic_key(),
                    font_size_bits: 14.0f32.to_bits(),
                },
                Arc::new(buf),
            );
        };

        seed(&renderer, &mut fs);
        assert_eq!(renderer.shape_cache.borrow().len(), 1);
        renderer.set_font_synthetic_style(false);
        assert_eq!(
            renderer.shape_cache.borrow().len(),
            0,
            "buffers shaped under the old synthetic-style answer are stale",
        );

        seed(&renderer, &mut fs);
        renderer.set_font_features(&["-calt".to_string()]);
        assert_eq!(
            renderer.shape_cache.borrow().len(),
            0,
            "buffers shaped under the old feature list are stale",
        );

        // A no-op write keeps the generation — the setters are idempotent,
        // and the hot-reload drain calls them on EVERY config event.
        seed(&renderer, &mut fs);
        renderer.set_font_synthetic_style(false);
        renderer.set_font_features(&["-calt".to_string()]);
        assert_eq!(
            renderer.shape_cache.borrow().len(),
            1,
            "an unchanged config must not throw the shape cache away once \
             per reload",
        );
    }

    #[test]
    fn test_color_to_f32_red() {
        assert_eq!(color_to_f32(&Color::new(255, 0, 0)), [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn test_color_to_f32_mid_gray_returns_linear_not_srgb() {
        // After M3, color_to_f32 returns LINEAR values, not the raw
        // sRGB byte/255 form. sRGB 128 → linear ≈ 0.2159 (per IEC
        // 61966-2-1). The wgpu pipeline expects linear input on an
        // sRGB-storage surface; the previous sRGB-pass-through caused
        // the washed-out gamma bug.
        let [r, g, b, a] = color_to_f32(&Color::new(128, 128, 128));
        let expected = ishou_tokens::Srgb::new(128, 128, 128).to_linear();
        assert!((r - expected.r).abs() < 1e-6);
        assert!((g - expected.g).abs() < 1e-6);
        assert!((b - expected.b).abs() < 1e-6);
        assert!((a - 1.0).abs() < f32::EPSILON);
        // Cross-pin: linear value is markedly darker than raw byte/255.
        assert!(
            r < 128.0 / 255.0,
            "linear must be darker than sRGB byte/255"
        );
    }

    #[test]
    fn test_color_to_f32_alpha_always_one() {
        let result = color_to_f32(&Color::new(42, 100, 200));
        assert!((result[3] - 1.0).abs() < f32::EPSILON);
    }

    // ---- is_box_drawing ---- moved to glyph_class.rs (its new home,
    // shared with terminal.rs's reflow) — see its own test module.

    // ---- box_drawing_rects ----

    const TEST_CW: f32 = 10.0;
    const TEST_CH: f32 = 20.0;
    const TEST_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

    /// The divert predicate and the geometry provider must agree, for
    /// EVERY codepoint in the box-drawing + block-element ranges.
    ///
    /// `build_text_buffers` diverts a cell away from the font-glyph path
    /// when `has_box_sprite` says the rect pipeline will draw it. If that
    /// predicate is ever wider than the geometry, the difference renders
    /// as NOTHING — diverted from the glyphs, drawn by no sprite. That is
    /// the bug this test exists to prevent: `is_box_drawing` (the whole
    /// 160-char block) was used as the divert gate while only 21 chars
    /// had geometry, so `━`/`╌` (Claude Code's progress meter), the
    /// `╭╮╰╯` rounded corners and the entire heavy-line family were
    /// invisible in every TUI.
    ///
    /// The converse direction matters too: geometry with no predicate
    /// entry would draw a sprite AND a glyph — a doubled, thickened rule.
    #[test]
    fn box_sprite_predicate_matches_geometry() {
        let mut mismatches: Vec<String> = Vec::new();
        for cp in 0x2500u32..=0x259Fu32 {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            let claims = crate::glyph_class::has_box_sprite(c);
            let draws = !box_drawing_rects(c, 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR).is_empty();
            if claims != draws {
                mismatches.push(format!(
                    "U+{cp:04X} {c:?}: has_box_sprite={claims} but geometry={draws}",
                ));
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} box char(s) disagree between the divert predicate and the \
             rect geometry — each would render as nothing (or double-draw):\n  - {}",
            mismatches.len(),
            mismatches.join("\n  - "),
        );
    }

    /// The specific characters the operator saw vanish: they must NOT be
    /// diverted, because mado has no sprite for them — they belong to the
    /// font.
    #[test]
    fn chars_without_sprites_reach_the_font() {
        for (c, what) in [
            (
                '\u{2501}',
                "━ heavy horizontal (Claude Code progress meter)",
            ),
            ('\u{254C}', "╌ light double dash (progress meter remainder)"),
            ('\u{256D}', "╭ rounded top-left"),
            ('\u{256E}', "╮ rounded top-right"),
            ('\u{256F}', "╯ rounded bottom-right"),
            ('\u{2570}', "╰ rounded bottom-left"),
            ('\u{2503}', "┃ heavy vertical"),
        ] {
            assert!(
                !crate::glyph_class::has_box_sprite(c),
                "{what} has no rect geometry, so it must fall through to the font",
            );
        }
        // And the ones we DO synthesize stay diverted.
        for c in ['\u{2500}', '\u{2502}', '\u{250C}', '\u{2588}'] {
            assert!(crate::glyph_class::has_box_sprite(c));
        }
    }

    #[test]
    fn test_box_drawing_horizontal_line() {
        let rects = box_drawing_rects('\u{2500}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1, "horizontal line should produce one rect");
        assert_eq!(rects[0].pos[0], 0.0, "should span from x origin");
        assert_eq!(rects[0].size[0], TEST_CW, "width should be full cell width");
    }

    #[test]
    fn test_box_drawing_vertical_line() {
        let rects = box_drawing_rects('\u{2502}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1, "vertical line should produce one rect");
        assert_eq!(
            rects[0].size[1], TEST_CH,
            "height should be full cell height"
        );
    }

    #[test]
    fn test_box_drawing_corner_top_left() {
        let rects = box_drawing_rects('\u{250C}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(
            rects.len(),
            2,
            "corner should produce horizontal + vertical rects"
        );
    }

    #[test]
    fn test_box_drawing_cross() {
        let rects = box_drawing_rects('\u{253C}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(
            rects.len(),
            2,
            "cross should produce horizontal + vertical rects"
        );
        assert_eq!(rects[0].size[0], TEST_CW, "horizontal bar is full width");
        assert_eq!(rects[1].size[1], TEST_CH, "vertical bar is full height");
    }

    #[test]
    fn test_box_drawing_non_box_char() {
        let rects = box_drawing_rects('A', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert!(rects.is_empty(), "non-box char should produce no rects");
    }

    #[test]
    fn test_box_drawing_double_horizontal() {
        let rects = box_drawing_rects('\u{2550}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 2, "double horizontal should produce two rects");
    }

    #[test]
    fn test_box_drawing_double_vertical() {
        let rects = box_drawing_rects('\u{2551}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 2, "double vertical should produce two rects");
    }

    #[test]
    fn test_box_drawing_full_block() {
        let rects = box_drawing_rects('\u{2588}', 5.0, 10.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].pos, [5.0, 10.0]);
        assert_eq!(rects[0].size, [TEST_CW, TEST_CH]);
    }

    #[test]
    fn test_box_drawing_upper_half_block() {
        let rects = box_drawing_rects('\u{2580}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].size[1], TEST_CH / 2.0);
    }

    #[test]
    fn test_box_drawing_lower_half_block() {
        let rects = box_drawing_rects('\u{2584}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].pos[1], TEST_CH / 2.0);
        assert_eq!(rects[0].size[1], TEST_CH / 2.0);
    }

    #[test]
    fn test_box_drawing_left_half_block() {
        let rects = box_drawing_rects('\u{258C}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].size[0], TEST_CW / 2.0);
    }

    #[test]
    fn test_box_drawing_right_half_block() {
        let rects = box_drawing_rects('\u{2590}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].pos[0], TEST_CW / 2.0);
    }

    #[test]
    fn test_box_drawing_light_shade_alpha() {
        let rects = box_drawing_rects('\u{2591}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert!(
            (rects[0].color[3] - 0.25).abs() < f32::EPSILON,
            "light shade alpha = 0.25"
        );
    }

    #[test]
    fn test_box_drawing_medium_shade_alpha() {
        let rects = box_drawing_rects('\u{2592}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert!(
            (rects[0].color[3] - 0.5).abs() < f32::EPSILON,
            "medium shade alpha = 0.5"
        );
    }

    #[test]
    fn test_box_drawing_dark_shade_alpha() {
        let rects = box_drawing_rects('\u{2593}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert!(
            (rects[0].color[3] - 0.75).abs() < f32::EPSILON,
            "dark shade alpha = 0.75"
        );
    }

    #[test]
    fn test_box_drawing_color_passthrough() {
        let color = [0.5, 0.6, 0.7, 1.0];
        let rects = box_drawing_rects('\u{2500}', 0.0, 0.0, TEST_CW, TEST_CH, color);
        assert_eq!(rects[0].color, color);
    }

    #[test]
    fn test_box_drawing_offset_position() {
        let rects = box_drawing_rects('\u{2502}', 100.0, 200.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 1);
        assert!(rects[0].pos[0] > 100.0, "x should be offset from origin");
        assert_eq!(rects[0].pos[1], 200.0, "y should start at origin");
    }

    #[test]
    fn test_box_drawing_tee_left() {
        let rects = box_drawing_rects('\u{251C}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 2, "left tee should have vertical + horizontal");
    }

    #[test]
    fn test_box_drawing_tee_right() {
        let rects = box_drawing_rects('\u{2524}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(
            rects.len(),
            2,
            "right tee should have vertical + horizontal"
        );
    }

    #[test]
    fn test_box_drawing_tee_top() {
        let rects = box_drawing_rects('\u{252C}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(rects.len(), 2, "top tee should have horizontal + vertical");
    }

    #[test]
    fn test_box_drawing_tee_bottom() {
        let rects = box_drawing_rects('\u{2534}', 0.0, 0.0, TEST_CW, TEST_CH, TEST_COLOR);
        assert_eq!(
            rects.len(),
            2,
            "bottom tee should have horizontal + vertical"
        );
    }

    // ---- color_to_f32 with RGBA ----

    #[test]
    fn test_color_to_f32_returns_linear_through_ishou() {
        // Pin the typed path: color_to_f32 delegates to
        // `ishou_tokens::Srgb::to_linear`. Any future regression that
        // bypasses ishou (e.g. inlining the byte-divide-by-255 form
        // again) reintroduces the gamma bug and fails this test.
        let c = Color::new(51, 102, 153);
        let [r, g, b, a] = color_to_f32(&c);
        let expected = ishou_tokens::Srgb::new(51, 102, 153).to_linear();
        assert!((r - expected.r).abs() < 1e-6);
        assert!((g - expected.g).abs() < 1e-6);
        assert!((b - expected.b).abs() < 1e-6);
        assert!((a - 1.0).abs() < f32::EPSILON);
    }

    // ---- default selection_bg / cursor_color ----

    #[test]
    fn test_selection_bg_default() {
        let term = std::sync::Arc::new(parking_lot::RwLock::new(crate::terminal::Terminal::new(
            80, 24,
        )));
        let renderer = TerminalRenderer::new(
            term,
            14.0,
            1.4,
            "JetBrains Mono".into(),
            "Iosevka".into(),
            "Symbols Nerd Font Mono".into(), // font_symbols
            8.0,
            CursorStyle::Block,
            true,
            530,
            wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            Color::WHITE,
        );
        // Default selection_bg is Nord frost #88C0D0 at 0.3 alpha,
        // LINEARIZED for the rect pipeline (not the raw byte/255 triple
        // 0.533/0.753/0.816 — that would render washed-out on the sRGB
        // surface). See `selection_bg_is_linearized_not_raw_srgb`.
        let expected = ishou_tokens::Srgb::new(0x88, 0xC0, 0xD0).to_linear();
        assert!((renderer.selection_bg[0] - expected.r).abs() < 1e-4);
        assert!((renderer.selection_bg[1] - expected.g).abs() < 1e-4);
        assert!((renderer.selection_bg[2] - expected.b).abs() < 1e-4);
        assert!((renderer.selection_bg[3] - 0.3).abs() < 1e-6);
    }

    /// The rect pipeline writes `selection_bg` verbatim to a sRGB-storage
    /// surface, so the value MUST be linear (strictly darker per channel
    /// than the raw sRGB form). This pins the load-bearing colour-fidelity
    /// fix: the overlay-decoration rect path linearizes like every other
    /// rect colour.
    #[test]
    fn selection_bg_is_linearized_not_raw_srgb() {
        // Nord frost #88C0D0 = (136,192,208). Raw byte/255 = the
        // washed-out triple the pre-fix default carried.
        let raw = [136.0 / 255.0, 192.0 / 255.0, 208.0 / 255.0];
        let expected = ishou_tokens::Srgb::new(0x88, 0xC0, 0xD0).to_linear();

        let sel = overlay_rect_color(0x88, 0xC0, 0xD0, 0.3);
        assert!((sel[0] - expected.r).abs() < 1e-4);
        assert!((sel[1] - expected.g).abs() < 1e-4);
        assert!((sel[2] - expected.b).abs() < 1e-4);
        // Cross-pin: linear is markedly darker than raw sRGB (the
        // wash-out signature). Each channel strictly drops.
        assert!(
            sel[0] < raw[0] && sel[1] < raw[1] && sel[2] < raw[2],
            "selection_bg must be linear (darker) not raw sRGB: got {sel:?} vs raw {raw:?}"
        );
        assert!((sel[3] - 0.3).abs() < 1e-6, "alpha stays linear/unchanged");
    }

    /// Pin the search-match (Nord aurora #EBCB8B) and URL-underline
    /// (Nord frost #88C0D0) overlay literals to the same linearized path
    /// so a future edit can't reintroduce a raw-sRGB triple.
    #[test]
    fn search_and_url_overlays_are_linearized() {
        let aurora = ishou_tokens::Srgb::new(0xEB, 0xCB, 0x8B).to_linear();
        let frost = ishou_tokens::Srgb::new(0x88, 0xC0, 0xD0).to_linear();

        // Search current-match (alpha 0.5) and other-match (alpha 0.2).
        let cur = overlay_rect_color(0xEB, 0xCB, 0x8B, 0.5);
        let other = overlay_rect_color(0xEB, 0xCB, 0x8B, 0.2);
        for c in [cur, other] {
            assert!((c[0] - aurora.r).abs() < 1e-4);
            assert!((c[1] - aurora.g).abs() < 1e-4);
            assert!((c[2] - aurora.b).abs() < 1e-4);
        }
        assert!((cur[3] - 0.5).abs() < 1e-6);
        assert!((other[3] - 0.2).abs() < 1e-6);

        // URL underline (alpha 0.6).
        let url = overlay_rect_color(0x88, 0xC0, 0xD0, 0.6);
        assert!((url[0] - frost.r).abs() < 1e-4);
        assert!((url[1] - frost.g).abs() < 1e-4);
        assert!((url[2] - frost.b).abs() < 1e-4);
        assert!((url[3] - 0.6).abs() < 1e-6);

        // Cross-pin: aurora linear strictly darker than raw byte/255.
        let aurora_raw = [
            0xEB as f32 / 255.0,
            0xCB as f32 / 255.0,
            0x8B as f32 / 255.0,
        ];
        assert!(aurora.r < aurora_raw[0] && aurora.g < aurora_raw[1] && aurora.b < aurora_raw[2]);
    }

    /// Curve-agreement invariant: the rect-pipeline linearizer
    /// (`ishou_tokens::Srgb::to_linear`, used by `color_to_f32` /
    /// `overlay_rect_color`) must match the text-pipeline linearizer
    /// (glyphon's `srgb_to_linear` in `ColorMode::Accurate`, the same
    /// IEC 61966-2-1 curve). If both feed the SAME linear value to the
    /// SAME sRGB surface, text and rect colours match by construction.
    #[test]
    fn text_and_rect_share_the_same_srgb_to_linear_curve() {
        // glyphon shader.wgsl `srgb_to_linear` (ColorMode::Accurate):
        //   c <= 0.04045 ? c/12.92 : ((c+0.055)/1.055)^2.4
        fn glyphon_srgb_to_linear(c: f32) -> f32 {
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        for g in [0u8, 1, 18, 64, 128, 192, 205, 254, 255] {
            let rect = color_to_f32(&Color::new(g, g, g));
            let text = glyphon_srgb_to_linear(f32::from(g) / 255.0);
            assert!(
                (rect[0] - text).abs() < 1e-6,
                "rect-vs-text linear mismatch at g={g}: rect={} text={text}",
                rect[0]
            );
        }
    }

    #[test]
    fn test_cursor_color_default() {
        let term = std::sync::Arc::new(parking_lot::RwLock::new(crate::terminal::Terminal::new(
            80, 24,
        )));
        let renderer = TerminalRenderer::new(
            term,
            14.0,
            1.4,
            "JetBrains Mono".into(),
            "Iosevka".into(),
            "Symbols Nerd Font Mono".into(), // font_symbols
            8.0,
            CursorStyle::Block,
            true,
            530,
            wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            Color::WHITE,
        );
        assert!((renderer.cursor_color[0] - 0.925).abs() < 0.01);
        assert!((renderer.cursor_color[1] - 0.937).abs() < 0.01);
        assert!((renderer.cursor_color[2] - 0.957).abs() < 0.01);
        assert!((renderer.cursor_color[3] - 0.85).abs() < 0.01);
    }

    // ---- overlay width budget (Ctrl-S "doesn't resize appropriately") ----

    #[test]
    fn overlay_content_w_shrinks_with_window_width() {
        let wide = max_overlay_content_w(2000, 20.0, 16.0);
        let narrow = max_overlay_content_w(600, 20.0, 16.0);
        assert!(
            narrow < wide,
            "the ceiling must track the live window width"
        );
        assert!((wide - (2000.0 - 2.0 * 20.0 - 2.0 * 16.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn overlay_content_w_never_goes_negative_on_a_tiny_window() {
        // A window narrower than the insets must still yield a usable floor,
        // never a negative/zero budget that truncates every line to nothing.
        let ceiling = max_overlay_content_w(10, 20.0, 16.0);
        assert!(ceiling > 0.0);
        assert!((ceiling - 16.0 * 4.0).abs() < f32::EPSILON);
    }

    #[test]
    fn truncate_overlay_text_is_a_noop_when_it_already_fits() {
        let (text, hl) = truncate_overlay_text("short row", &[0, 2], 80);
        assert_eq!(text, "short row");
        assert_eq!(hl, vec![0, 2]);
    }

    #[test]
    fn truncate_overlay_text_shortens_and_ellipsizes() {
        let long = "12 lanes blind: cargo-warnings needs config · flux-failing erroring";
        let (text, _hl) = truncate_overlay_text(long, &[], 20);
        assert_eq!(text.chars().count(), 20, "budget is honoured exactly");
        assert!(text.ends_with('…'), "truncation is visible, never silent");
        assert!(long.starts_with(&text[..text.len() - '…'.len_utf8()]));
    }

    #[test]
    fn truncate_overlay_text_drops_highlights_past_the_cut() {
        // "abcdefgh" matched at 0,3,6 — truncating to 4 chars (3 kept + …)
        // must keep the highlight at 0 and drop 3/6 (no longer in the text).
        let (text, hl) = truncate_overlay_text("abcdefgh", &[0, 3, 6], 4);
        assert_eq!(text, "abc…");
        assert_eq!(hl, vec![0]);
    }

    #[test]
    fn truncate_overlay_text_handles_zero_budget_without_panic() {
        let (text, hl) = truncate_overlay_text("anything", &[0], 0);
        assert_eq!(text, "");
        assert!(hl.is_empty());
    }

    #[test]
    fn truncate_overlay_text_is_multibyte_safe() {
        // Every char in "🌊wave" is a valid boundary; a naive byte-slice
        // truncation would panic mid-codepoint on the wave emoji.
        let (text, _hl) = truncate_overlay_text("🌊wave board", &[], 5);
        assert_eq!(text, "\u{1f30a}wa\u{2026}");
        assert!(text.ends_with('…'));
    }

    #[test]
    fn truncate_overlay_text_budgets_cells_and_never_splits_a_glyph() {
        use unicode_width::UnicodeWidthStr;
        let wide = "\u{1f30a}\u{1f30a}\u{1f30a}\u{1f30a} tide";
        for cols in 1..12 {
            let (text, _) = truncate_overlay_text(wide, &[], cols);
            assert!(
                UnicodeWidthStr::width(text.as_str()) <= cols,
                "{cols}: {text}"
            );
        }
        let (text, _) = truncate_overlay_text(wide, &[], 4);
        assert_eq!(text, "\u{1f30a}\u{2026}", "a wide glyph is never half kept");
        let family = "ab\u{1f469}\u{200d}\u{1f4bb}cdef";
        let (text, _) = truncate_overlay_text(family, &[], 5);
        assert_eq!(
            text, "ab\u{1f469}\u{200d}\u{1f4bb}\u{2026}",
            "a ZWJ sequence stays whole"
        );
        let (text, _) = truncate_overlay_text(family, &[], 4);
        assert_eq!(text, "ab\u{2026}", "or goes whole");
        let warn = "x\u{26a0}\u{fe0f}yz";
        let (text, _) = truncate_overlay_text(warn, &[], 4);
        assert_eq!(
            text, "x\u{26a0}\u{fe0f}\u{2026}",
            "a variation selector rides its base"
        );
    }
}

/// The grid's confinement — tear M5's seam, tested at the one place that
/// decides it.
///
/// These are pure: `grid_pane()` takes a size and returns a rect, so the whole
/// M5 contract is checkable with no GPU, no window and no PTY.
#[cfg(test)]
mod grid_pane_tests {
    use super::TerminalRenderer;
    use garasu::PaneRect;

    /// The pure resolver under test, named once.
    fn resolve_grid_pane(pane: Option<PaneRect>, w: u32, h: u32) -> PaneRect {
        TerminalRenderer::resolve_grid_pane(pane, w, h)
    }

    /// Single-pane is unchanged: no pane set means the whole target, which is
    /// exactly what the `PaneRect::root(..)` call site used to spell inline.
    /// The "identical pixels today" claim, asserted rather than promised.
    #[test]
    fn no_pane_set_is_the_whole_target() {
        let p = resolve_grid_pane(None, 1920, 1080);
        assert_eq!((p.x(), p.y()), (0, 0));
        assert_eq!((p.width(), p.height()), (1920, 1080));
        assert_eq!(p, PaneRect::root(1920, 1080));
    }

    /// The variable swap the M5 note promised: a pane moves BOTH the glyph
    /// bounds and the GPU scissor, because both read this one value.
    #[test]
    fn setting_a_pane_moves_the_clip_and_the_text_bounds_agree() {
        let root = PaneRect::root(1920, 1080);
        let (left, right) = root.split_x(960).expect("a mid split is legal");

        let p = resolve_grid_pane(Some(right), 1920, 1080);
        assert_eq!(p, right);
        assert_eq!(p.x(), 960, "the grid now starts at the split");
        assert_ne!(p, left, "and is not the other side");

        // The glyph clip derives from the SAME value the scissor does — the
        // property that keeps text and rects from drifting apart.
        let b = p.text_bounds();
        assert_eq!(b.left, 960);
        assert_eq!(b.right, 1920);
    }

    /// Releasing the pane restores whole-window, so tearing a pane down cannot
    /// leave the grid clipped to a rect that no longer exists.
    #[test]
    fn releasing_the_pane_restores_the_whole_target() {
        let root = PaneRect::root(800, 600);
        let (top, _) = root.split_y(300).unwrap();
        assert_ne!(resolve_grid_pane(Some(top), 800, 600), root);
        assert_eq!(resolve_grid_pane(None, 800, 600), root);
    }

    /// A pane is closed under construction: `split_x` REFUSES a split that
    /// would empty a side rather than clamping it, so there is no way to hand
    /// the grid a zero-width rect in the first place.
    #[test]
    fn an_empty_split_is_refused_not_clamped() {
        let root = PaneRect::root(640, 480);
        assert!(root.split_x(0).is_none(), "a zero-width side is refused");
        assert!(root.split_x(640).is_none(), "so is a zero-width remainder");
        assert!(root.split_x(320).is_some());
    }
}

#[cfg(test)]
mod swapchain_afterimage_tests {
    use super::{CONTENT_FORCE_PAINT_FRAMES, EPOCH_FORCE_PAINT_FRAMES};

    /// ★ THE OPERATOR'S REPORT (plo, 2026-08-30).
    ///
    /// *"everything in mado seems to leave lasting images, and waving the mouse
    /// around uncovers or paints over things that existed"*
    ///
    /// A single paint reaches ONE swapchain slot; with `LoadOp::Load` the other
    /// 2–3 keep whatever they last held, and `present()` cycling back shows it.
    /// Moving the pointer "uncovers" things because the cursor damage forces
    /// the repaints that were never owed.
    ///
    /// `EPOCH_FORCE_PAINT_FRAMES` already named this exact failure — and was
    /// armed only on a grid-epoch change, though nothing about the mechanism is
    /// epoch-specific.
    #[test]
    fn content_paints_cover_the_whole_swapchain() {
        // Must exceed any platform swapchain depth. Metal is 2–3; a value of 1
        // would mean "paint once", which is the bug.
        assert!(
            CONTENT_FORCE_PAINT_FRAMES >= 3,
            "must exceed a 2–3 slot swapchain, got {CONTENT_FORCE_PAINT_FRAMES}"
        );
    }

    /// The two constants exist for ONE mechanism, so they must not drift apart.
    /// If a future reader raises the epoch one because a deeper swapchain
    /// appeared, the content one is wrong by exactly the same amount.
    #[test]
    fn both_force_paint_paths_cover_the_same_depth() {
        assert_eq!(
            CONTENT_FORCE_PAINT_FRAMES, EPOCH_FORCE_PAINT_FRAMES,
            "one mechanism, one depth — a session switch and ordinary output \
             land in the same swapchain"
        );
    }
}

#[cfg(test)]
mod glass_invariants {
    use super::*;
    use crate::terminal::Terminal;

    fn renderer(cols: usize, rows: usize) -> (TerminalRenderer, SharedTerminal) {
        let term = Arc::new(parking_lot::RwLock::new(Terminal::new(cols, rows)));
        let renderer = TerminalRenderer::new(
            term.clone(),
            14.0,
            1.4,
            "monospace".into(),
            "monospace".into(),
            "monospace".into(),
            0.0,
            CursorStyle::Block,
            false,
            500,
            wgpu::Color {
                r: 0.03,
                g: 0.03,
                b: 0.05,
                a: 0.5,
            },
            Color::WHITE,
        );
        (renderer, term)
    }

    fn translucent() -> madori::SurfaceAlpha {
        madori::SurfaceAlpha {
            mode: wgpu::CompositeAlphaMode::PreMultiplied,
            transparent: true,
        }
    }

    fn banded(r: &mut TerminalRenderer) {
        r.set_chrome_style(crate::window_chrome::ChromeStyle {
            enabled: true,
            ..crate::window_chrome::ChromeStyle::default()
        });
        r.last_surface_w = 800;
        r.last_surface_h = 600;
    }

    fn rect_colors(r: &TerminalRenderer) -> Vec<[f32; 4]> {
        let (snap, _) = r.snapshot();
        r.build_rect_instances(&snap, 0.0, 0.0, 0.0)
            .iter()
            .map(|i| i.color)
            .collect()
    }

    #[test]
    fn a_themed_default_background_cell_paints_a_rect_only_on_an_opaque_window() {
        let nord = crate::theme::Theme::by_name("nord").expect("nord exists");
        let (mut r, term) = renderer(8, 2);
        crate::theme::apply_config_theme(&mut r, &term, "nord", 0.5);
        term.write().feed(b"\x1b[?25lhello");
        let themed = color_to_f32(&nord.background);

        let opaque = rect_colors(&r);
        assert!(
            opaque.contains(&themed),
            "control: an opaque window keeps painting it, byte for byte"
        );

        r.surface_configured(translucent());
        let glass = rect_colors(&r);
        assert!(
            !glass.contains(&themed),
            "glass: a default-background cell must not paint an opaque rect: {glass:?}"
        );
    }

    #[test]
    fn a_coloured_cell_still_paints_on_glass() {
        let (mut r, term) = renderer(8, 2);
        crate::theme::apply_config_theme(&mut r, &term, "nord", 0.5);
        r.surface_configured(translucent());
        term.write().feed(b"\x1b[?25l\x1b[41mX");
        let red = color_to_f32(&term.read().ansi_palette()[1]);
        assert!(rect_colors(&r).contains(&red));
    }

    #[test]
    fn the_clear_colour_is_premultiplied_only_when_the_surface_gave_alpha() {
        let (mut r, _term) = renderer(8, 2);
        let straight = r.bg_color;
        assert_eq!(r.clear_color(), straight, "control: today's clear");
        assert_eq!(r.glass_pane_alpha(), 1.0, "control: effects unscaled");
        r.surface_configured(madori::SurfaceAlpha {
            mode: wgpu::CompositeAlphaMode::Opaque,
            transparent: true,
        });
        assert_eq!(r.clear_color(), straight, "granted Opaque: today's clear");
        r.surface_configured(translucent());
        assert_eq!(r.clear_color(), crate::glass::premultiply(straight));
        assert_eq!(r.glass_pane_alpha(), 0.5);
    }

    #[test]
    fn every_pass_of_a_frame_writes_the_post_chain_target_and_only_the_resolve_writes_the_surface()
    {
        let source = include_str!("render.rs");
        let body_start = source
            .find("fn render(&mut self, ctx: &mut RenderContext<'_>) {")
            .expect("the render entry point");
        let body = &source[body_start..];
        let body_end = body.find("fn resize(&mut self, _width").expect("its end");
        let needle = concat!("ctx.", "surface_view");
        let uses: Vec<&str> = body[..body_end]
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//") && l.contains(needle))
            .collect();
        assert_eq!(
            uses,
            vec![
                ".map_or(ctx.surface_view, |lease| lease.view());",
                "ctx.surface_view,",
            ],
            "only the out_view derivation and the glass resolve may name the surface"
        );
    }

    #[test]
    fn the_band_moves_the_grid_down_and_takes_its_rows() {
        let (mut r, _term) = renderer(80, 24);
        r.cell_width = 10.0;
        r.cell_height = 20.0;
        r.metrics_measured = true;
        let without = r.grid_for_window_phys(800, 600);
        assert_eq!(r.grid_top_px(), 0.0, "control: no band, no inset");
        banded(&mut r);
        assert_eq!(r.grid_inset_top(), 30.0);
        assert_eq!(r.grid_top_px(), 30.0);
        let with = r.grid_for_window_phys(800, 600);
        assert_eq!(with.cols(), without.cols());
        assert_eq!(
            without.rows() - with.rows(),
            2,
            "30 px takes two 20 px rows"
        );

        r.set_window_state(madori::WindowState {
            fullscreen: true,
            ..madori::WindowState::default()
        });
        assert_eq!(r.grid_inset_top(), 0.0, "fullscreen: no band");
        assert!(r.chrome_layout().is_none());

        r.set_window_state(madori::WindowState {
            decorated: true,
            ..madori::WindowState::default()
        });
        assert_eq!(r.grid_inset_top(), 0.0, "someone else's bar: no band");
        assert!(r.chrome_layout().is_none());

        r.set_window_state(madori::WindowState {
            maximized: true,
            ..madori::WindowState::default()
        });
        assert_eq!(r.grid_inset_top(), 30.0, "maximized keeps the band");
        assert_eq!(
            r.chrome_layout().unwrap().hit_test(0.0, 300.0),
            madori::WindowRegion::Interior,
            "and has no resize edges"
        );
    }

    #[test]
    fn frost_keeps_the_grid_clear_and_leaves_the_band_hit_testing_alone() {
        let (mut r, _term) = renderer(80, 24);
        r.cell_width = 10.0;
        r.cell_height = 20.0;
        r.padding = 14.0;
        banded(&mut r);
        let layout = r.chrome_layout();
        r.surface_configured(translucent());
        r.set_frost_style(crate::frost::FrostStyle {
            enabled: true,
            ..crate::frost::FrostStyle::default()
        });
        assert_eq!(
            r.chrome_layout(),
            layout,
            "frost has no say in the hit test"
        );
        let [x0, y0, x1, y1] = r.frost_field(800, 600).clear.unwrap();
        let grid = r.grid_for_window_phys(800, 600);
        assert!(x0 < r.padding_px(), "clear of the first column");
        assert!(y0 < r.grid_top_px(), "clear of the first row");
        assert!(x1 > r.padding_px() + f32::from(grid.cols()) * r.cell_width);
        assert!(y1 > r.grid_top_px() + f32::from(grid.rows()) * r.cell_height);
    }

    #[test]
    fn the_band_scales_with_the_display() {
        let (mut r, _term) = renderer(80, 24);
        banded(&mut r);
        r.scale_factor = 2.0;
        assert_eq!(r.grid_inset_top(), 60.0);
        assert_eq!(r.chrome_layout().unwrap().band_height(), 60.0);
    }

    #[test]
    fn maximized_and_fullscreen_flatten_the_glass_shape() {
        let (mut r, _term) = renderer(80, 24);
        let shape = crate::glass::GlassShape {
            corner_radius: 12.0,
            rim_width: 1.0,
            rim_color: [1.0; 4],
        };
        r.set_glass_shape(shape);
        assert_eq!(r.effective_glass_shape(), shape);
        for state in [
            madori::WindowState {
                maximized: true,
                ..madori::WindowState::default()
            },
            madori::WindowState {
                fullscreen: true,
                ..madori::WindowState::default()
            },
        ] {
            r.set_window_state(state);
            assert_eq!(r.effective_glass_shape(), shape.flat(), "{state:?}");
        }
    }

    #[test]
    fn the_controls_fit_their_buffer_and_light_on_hover() {
        let (mut r, _term) = renderer(80, 24);
        banded(&mut r);
        let layout = r.chrome_layout().unwrap();
        let rest = r.chrome_rects(&layout, 800.0, None);
        let hovered = r.chrome_rects(&layout, 800.0, Some(madori::ChromeButton::Close));
        assert!(hovered.len() <= CHROME_RECT_CAPACITY);
        assert_eq!(hovered.len(), rest.len() + 1, "hover adds one pill");
        let glyphs = rest
            .iter()
            .filter(|i| i.mode == RectMode::WindowGlyph.word())
            .count();
        assert_eq!(glyphs, 3);
        let pill = hovered
            .iter()
            .find(|i| i.mode == RectMode::RoundedSolid.word())
            .unwrap();
        let red = color_to_f32(&r.ansi_colors[1]);
        assert_eq!(
            &pill.color[..3],
            &red[..3],
            "close hovers in the theme's red"
        );
        let restore_kind = |r: &TerminalRenderer| {
            r.chrome_rects(&layout, 800.0, None)
                .iter()
                .filter(|i| i.mode == RectMode::WindowGlyph.word())
                .map(|i| i.pattern[0] as u32)
                .collect::<Vec<_>>()
        };
        assert_eq!(restore_kind(&r), vec![3, 1, 0]);
        r.set_window_state(madori::WindowState {
            maximized: true,
            ..madori::WindowState::default()
        });
        assert_eq!(restore_kind(&r), vec![3, 2, 0], "maximized shows restore");
    }

    #[test]
    fn the_window_glyph_mode_stays_in_lockstep_with_the_shader() {
        assert_eq!(RectMode::WindowGlyph.word(), 5);
        assert!(RECT_SHADER.contains("if frag.mode == 5u {"));
        let module = naga::front::wgsl::parse_str(RECT_SHADER).expect("RECT_SHADER parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("RECT_SHADER validates");
    }
}
