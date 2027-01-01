//! [`InputEngine`] — the ONE place every input/UX capability is
//! implemented (docs/REMEDIATION-PLAN.md §M1).
//!
//! Handler bodies are step-lifted from the pre-M1 `main.rs`
//! local-PTY loop (the more complete copy), parameterized over the
//! per-mode divergences:
//!
//! * PTY writes → [`PtySink`] (local `input_tx` vs tear `send_keys`)
//! * grid pushes → [`ResizeSink`] (local `resize_tx` vs tear
//!   `pane_resize_absolute`)
//! * DECCKM query → `cursor_keys_mode` closure (the mirror Terminal,
//!   or tear's `pane_cursor_keys_mode` under `input.cursor_keys_source:
//!   daemon-rpc`)
//!
//! Everything else — selection, copy/paste (PasteGuard), search +
//! dir-picker overlay routing, full mouse forwarding, kitty CSI-u,
//! focus events, IME, font zoom, the PTY-grid⇄display reconciler —
//! is shared state inside the engine. Capabilities the two pre-M1
//! copies had each implemented partially now hold in BOTH modes:
//! the embedded default gains dir-picker / prompt-jump / scroll
//! actions / select-all; the local fallback gains the key-repeat
//! storm gate and the curated default keybind baseline.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hasami::ClipboardProvider;
use madori::event::{KeyEvent, Modifiers, MouseButton, ScrollDelta};
use tear_types::SessionId;

use crate::dir_picker::DirPickerState;
use crate::font_size::{BoundedFontSize, FontSizeSteps};
use crate::keybind::{Action, KeybindManager};
use crate::picker::state::PickerSource;
use crate::render::{SharedTerminal, TerminalRenderer};
use crate::search::SearchState;
use crate::selection::{CellPos, Selection};
use crate::session_picker::{SessionPickerBridge, SessionPickerState};
use crate::terminal::{Cell, MouseMode, SelectionAnchor};
use crate::ux::modes::{
    self, DragMode, Overlay, OverlayEffect, OverlayEvent, OverlayKey, OverlayRouting, OverlayStep,
    Pointer, PointerEffect, PointerEvent, PressPlan, PressRoute, SearchNav,
};
use crate::ux::mouse_report::{MouseMods, MouseReport, MouseReportButton, MouseReportKind};
use crate::ux::{
    EventOutcome, FontZoomTarget, PtySink, ResizeSink, ScrollAction, ScrollContext, ScrollGesture,
    ScrollSystem, UxBehavior,
};

const BOARD_TICK: Duration = Duration::from_secs(3);
const REDELIVER_AFTER: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq)]
enum PickerMark {
    Session(crate::session_picker::RowKind),
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct NamedSession {
    session: SessionId,
    name: String,
    shown: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rename {
    session: SessionId,
    before: String,
    after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    Name(Rename),
    Dismissed(crate::suggest::SuggestionId),
    Gone(String),
}

#[derive(Debug, Clone, Default)]
struct Changes {
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl Changes {
    fn push(&mut self, change: Change) {
        self.undo.push(change);
        self.redo.clear();
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PanelPress {
    zone: Option<crate::panels::Zone>,
    grip: Option<crate::panels::Grip>,
    at: (f64, f64),
    mods: Modifiers,
    carried: bool,
}

const PANEL_SLOP_PX: f64 = 6.0;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Creating {
    query: String,
    row: Option<crate::session_picker::RowKind>,
}

const ROW_LOST_GRACE: Duration = Duration::from_millis(300);

const OPEN_REFRESH_DELAY: Duration = Duration::from_millis(150);

/// Translate a windowing-layer [`ScrollDelta`] (madori, typed by source)
/// into the scroll system's [`ScrollGesture`]. The ONE boundary where
/// mado's scroll path touches the windowing type; everything downstream is
/// the windowing-agnostic [`ScrollSystem`]. Vertical-only — mado has no
/// horizontal scrollback (ghostty's X axis is dropped at this seam, as it
/// was when the engine read a single `dy`).
impl From<ScrollDelta> for ScrollGesture {
    fn from(delta: ScrollDelta) -> Self {
        match delta {
            ScrollDelta::Lines { y, .. } => ScrollGesture::Wheel { ticks: y },
            ScrollDelta::Pixels { y, .. } => ScrollGesture::Precise { pixels: y },
        }
    }
}

/// The shared overlay/selection state the renderer highlights from
/// and the engine mutates. One value, three Arcs — constructed
/// together so a call site cannot wire half of them.
pub struct SharedUxState {
    pub selection: Arc<Mutex<Selection>>,
    pub search: Arc<Mutex<SearchState>>,
    pub dir_picker: Arc<Mutex<DirPickerState>>,
    pub session_picker: Arc<Mutex<SessionPickerState>>,
}

impl SharedUxState {
    /// Fresh state — the embedded-tear path's shape (no pre-existing
    /// Arcs to share).
    #[must_use]
    pub fn fresh() -> Self {
        Self {
            selection: Arc::new(Mutex::new(Selection::new())),
            search: Arc::new(Mutex::new(SearchState::new())),
            dir_picker: Arc::new(Mutex::new(DirPickerState::new())),
            session_picker: Arc::new(Mutex::new(SessionPickerState::new())),
        }
    }
}

/// Constructor parameters for [`InputEngine::attach_to_renderer`].
pub struct InputEngineParams {
    /// The mirror VT terminal (local: the PTY-fed Terminal; tear:
    /// the engate-fed mirror).
    pub terminal: SharedTerminal,
    /// Where encoded bytes go (keystrokes, mouse reports, paste).
    pub pty: Box<dyn PtySink>,
    /// Where grid pushes go (PTY winsize / pane_resize_absolute).
    pub resize: Box<dyn ResizeSink>,
    /// Selection + search + dir-picker Arcs (renderer-shared).
    pub shared: SharedUxState,
    /// System clipboard (or `hasami::MockClipboard` in tests).
    pub clipboard: Arc<dyn ClipboardProvider>,
    /// Chord → Action map (`keybind::manager_from_config`).
    pub keybinds: KeybindManager,
    /// The typed config subset the handlers read.
    pub behavior: UxBehavior,
    /// Clickable-link config (hover cursor + click-to-open gates). The
    /// highlight half lives on the renderer; this is the interaction half.
    pub links: crate::config::MadoLinksConfig,
    /// DECCKM (cursor-keys application mode) query — the one
    /// read-side divergence between the modes.
    pub cursor_keys_mode: Box<dyn Fn() -> bool + Send + Sync>,
    /// Font size `Action::FontReset` returns to.
    pub default_font_size: f32,
    /// Logical window padding (scaled by the renderer's factor for
    /// pixel→cell math).
    pub padding: f32,
    /// The Ctrl-S session picker bridge — praça index + live registry +
    /// switch channel. `None` ⇒ session-switching disabled: Ctrl-S
    /// opens an inert picker with a "switching disabled" hint, mirroring
    /// the `switch_session` MCP tool. `Some` only on the embedded
    /// switchable path (the same gating as auto-attach).
    pub session_picker_bridge: Option<Box<dyn SessionPickerBridge>>,
    /// `suggestions.attention_on_critical` — a NEW Critical suggestion
    /// requests platform attention (dock bounce) even with the board closed.
    pub suggest_attention: bool,
}

/// Result of dispatching a keybind [`Action`].
pub enum ActionOutcome {
    /// A handler ran and the keystroke is consumed.
    Consumed(EventOutcome),
    /// The action either executed without consuming (pre-M1 `main.rs`
    /// arms with no `return` — prompt jump, select-all, clear-screen,
    /// …) or has no handler (Search* on a closed overlay — the fleet
    /// atlas binds search_close to bare Escape, and consuming it here
    /// would eat Esc for vim/helix/fzf; review finding 2026-06-11).
    /// The key continues down the pipeline (selection-clear → kitty →
    /// PTY translation).
    FallThrough,
}

/// The unified input/UX engine. Owns every piece of interaction
/// state the pre-M1 loops kept as closure-captured locals.
pub struct InputEngine {
    terminal: SharedTerminal,
    pty: Box<dyn PtySink>,
    metrics: &'static crate::perf::RenderMetrics,
    resize: Box<dyn ResizeSink>,
    selection: Arc<Mutex<Selection>>,
    search: Arc<Mutex<SearchState>>,
    dir_picker: Arc<Mutex<DirPickerState>>,
    /// Renderer-shared Ctrl-S session picker state (praça browse +
    /// switch). Written ONLY by `apply_overlay_step`, read by the
    /// renderer's Pass-6 overlay — same mirror discipline as
    /// `dir_picker`.
    session_picker: Arc<Mutex<SessionPickerState>>,
    /// The praça bridge backing the session picker: list + switch.
    /// `None` ⇒ session-switching disabled (the picker is inert). The
    /// engine never reaches praca / `InProcess` / the switch channel
    /// directly — only through this seam.
    session_picker_bridge: Option<Box<dyn SessionPickerBridge>>,
    clipboard: Arc<dyn ClipboardProvider>,
    pasteboard: crate::file_drop::PasteboardReader,
    attach_pill: Arc<Mutex<crate::attach_pill::AttachPill>>,
    keybinds: KeybindManager,
    pub(crate) behavior: UxBehavior,
    /// Clickable-link interaction gates (hover pointer cursor +
    /// plain-click-to-open). The highlight half is the renderer's.
    links: crate::config::MadoLinksConfig,
    hover_link: Arc<Mutex<Option<crate::links::HoverLink>>>,
    chrome_hover: Arc<Mutex<Option<madori::ChromeButton>>>,
    chrome_press: Option<madori::ChromeButton>,
    last_band_press: Option<Instant>,
    link_press: Option<crate::links::LinkTarget>,
    panels: Arc<crate::panels::PanelStore>,
    panel_press: Option<PanelPress>,
    link_opener: Box<dyn Fn(&crate::links::OpenPlan) -> std::io::Result<()> + Send + Sync>,
    pointer_shape: crate::pointer_shape::PointerShape,
    cursor_keys_mode: Box<dyn Fn() -> bool + Send + Sync>,
    default_font_size: f32,
    padding: f32,
    /// Per-action debouncer for OS key-repeat storms. Default 80ms
    /// window — OS key-repeat is ~30-50ms, this drops storm-ticks
    /// while allowing 12 intentional presses per second. Per the
    /// 2026-05-21 runaway-font incident (Cmd-= held → font grew
    /// 14 → 32pt in 1.5s); the gate caps that to ~19 transitions
    /// and `BoundedFontSize` caps the final value at FONT_MAX = 64.
    key_repeat_gate: awase::KeyRepeatGate<Action>,
    /// `mouse_hide_while_typing` latch: false = pointer hidden.
    mouse_visible: bool,
    // Double/triple click tracking.
    last_click_time: Instant,
    click_count: u8,
    last_click_pos: CellPos,
    /// The pointer modal machine (`ux::modes::Pointer`) — drag
    /// lifecycle + shift-capture bypass in ONE typed state. Replaced
    /// the three pre-FSM sibling cells `left_button_down: bool` +
    /// `shift_drag_bypass: bool` + `drag: SelectionDrag` (FSM lift
    /// 2026-06-12): the button-held fact is now DERIVED from the
    /// state (`Pointer::left_button_down`), so button/drag desync is
    /// unrepresentable, and a forwarded press structurally cannot
    /// carry the bypass.
    pointer: Pointer,
    /// The overlay modal machine — which overlay owns the keyboard.
    /// Authoritative for ROUTING and for every engine-side mode
    /// decision (`reconcile_search` gates on it, M3 review
    /// 2026-06-12).
    overlay: Overlay,
    /// The floating-browser z-stack — N surfaces with the single-focus
    /// invariant by construction (a browser is NOT a modal picker, so it needs
    /// a real z-order, not a sibling bool). Empty by default: every input
    /// handler short-circuits straight through when no surface is open, so the
    /// terminal path is untouched until a browser exists.
    float: mado::float::FloatFocus,
    /// Pure snapping geometry (the built-in zone table).
    snap: mado::float::SnapSystem,
    /// Per-surface browser state (FSM + engine + url + fetch epoch), keyed by
    /// browser id. See [`crate::browser_engine::BrowserSurface`].
    browsers:
        std::collections::HashMap<mado::float::BrowserId, crate::browser_engine::BrowserSurface>,
    /// The next browser id to mint.
    next_browser_id: mado::float::BrowserId,
    /// Completed off-thread page fetches (the sender is cloned into each worker).
    fetch_tx: std::sync::mpsc::Sender<crate::browser_fetch::FetchDone>,
    fetch_rx: std::sync::mpsc::Receiver<crate::browser_fetch::FetchDone>,
    /// The surface currently being title-bar-dragged + the grab offset from its
    /// rect origin. `None` ⇒ no drag in flight (the common case).
    active_drag: Option<(mado::float::BrowserId, (f32, f32))>,
    /// The last terminal-surface rect (px), refreshed each frame — the viewport
    /// the snap system + drag-clamp resolve against.
    last_viewport: egaku::Rect,
    /// The renderer's SINGLE source of truth for which overlay to draw
    /// — a faithful 1:1 mirror of [`Self::overlay`], written on the SAME
    /// line the FSM state changes ([`Self::apply_overlay_step`]) and
    /// read by the renderer's Pass 6. This replaces the per-overlay
    /// `.open`/`.active` render bools as the *render gate*: the renderer
    /// matches on this one enum and draws exactly the overlay the FSM
    /// says owns the keyboard, so "two overlays visible at once" is
    /// unrepresentable at the render layer — not a priority heuristic
    /// (docs/DESIGN.md §VIII row 1). The picker `.open`
    /// bools remain for each picker's own data lifecycle, but no longer
    /// decide what paints.
    overlay_focus: Arc<Mutex<Overlay>>,
    picker_mode: Arc<Mutex<Option<crate::picker::keys::Mode>>>,
    vim: crate::picker::keys::VimState,
    picker_search: Arc<Mutex<crate::picker::search::View>>,
    picker_carets: Arc<Mutex<crate::picker::line::Carets>>,
    filter_cursor: usize,
    rename_cursor: usize,
    rename_target: Option<NamedSession>,
    changes: Changes,
    creating: Option<Creating>,
    delete_asked: Option<(crate::session_picker::RowKind, usize)>,
    row_lost_at: Option<Instant>,
    line_history: crate::picker::line::History,
    search_origin: usize,
    search_wrapped: bool,
    marks: std::collections::HashMap<char, PickerMark>,
    overlay_hits: Arc<Mutex<crate::picker::pointer::OverlayHits>>,
    picker_wheel: crate::picker::pointer::WheelSteps,
    /// Floating browser panels published to the renderer each frame (the
    /// `overlay_focus` mirror pattern — engine writes, renderer reads + draws).
    float_panels: Arc<Mutex<Vec<crate::render::FloatPanel>>>,
    /// Last modifier state seen on any key/button event — wheel
    /// events don't carry modifiers on the current madori pin.
    last_mods: Modifiers,
    /// Last pointer position in physical pixels — the wheel arm has
    /// no coordinates of its own (madori Scroll carries only deltas),
    /// so wheel reports use the tracked position (closes the
    /// documented fake-`1;1` wheel-coordinate gap).
    last_mouse_pos: (f64, f64),
    grid: madori::resize::GridReconciler,
    delivered: Option<madori::grid::Grid>,
    redeliver_at: Option<Instant>,
    relayout: crate::relayout::RelayoutLatch,
    regrid: bool,
    /// Last-seen [`Terminal::grid_generation`] — the search
    /// re-anchoring seam. A resize (rewrap or truncate) renumbers
    /// absolute grid rows, so the active search's match list goes
    /// stale; the per-tick reconciler re-runs the query when the
    /// generation moves (M2 review finding 2026-06-12).
    search_grid_gen: Option<u64>,
    /// The scroll system (`ux::scroll`) — the ONE typed place that decides
    /// what every scroll gesture does. Owns the momentum kinetics + the
    /// precise pixel accumulator + the typed policy; `on_mouse_scroll` feeds
    /// it gestures and `on_redraw_tick` ticks its momentum. A typed sub-state
    /// advanced by pure functions (the mado FSM idiom), never free bool-flag
    /// modes.
    scroll: ScrollSystem,
    /// Wall-clock of the previous `on_redraw_tick`, for the kinetics
    /// `dt`. `None` until the first tick → first dt is treated as 0
    /// (a no-op kinetics frame), which keeps the L1/L2 determinism
    /// ladders byte-stable.
    last_scroll_tick: Option<Instant>,
    /// Subscription to the suggestion store's change broadcast (stage 3 of the
    /// live-stream substrate). Obtained from the session-picker bridge at
    /// construction. While the Ctrl-S board is open and resting, the tick
    /// re-lists the moment this fires — an event-driven subscription, never a
    /// fixed timer — so newly-watched task suggestions appear on the open board
    /// without reopening. `None` when the stream is off (or no bridge).
    suggest_rx: Option<tokio::sync::watch::Receiver<u64>>,
    /// Wall-clock of the last WHOLE-board refresh (registry reconcile +
    /// re-list) while the picker sat open — drives the coarse liveness tick
    /// that keeps the session half of the board and the age/aging labels
    /// current even when the suggestion store is silent.
    last_board_tick: Option<Instant>,
    /// When an AUTONOMOUS re-list last changed the top row while the operator
    /// was resting — the positional-stability stamp. An Enter landing within
    /// the grace window of such a shift is swallowed (the row may have moved
    /// under the cursor between the painted frame and the key event).
    board_shift_at: Option<Instant>,
    /// `suggestions.attention_on_critical` (from params).
    suggest_attention: bool,
    /// Critical suggestion ids already announced (once-latch per issue).
    seen_criticals: std::collections::HashSet<crate::suggest::SuggestionId>,
    /// Whether the initial critical set has been seeded — the first
    /// observation only populates the latch (a warm restart must not bounce
    /// the dock for old news).
    criticals_seeded: bool,
    recovery: Arc<Mutex<crate::recovery::RecoveryMenuState>>,
    recovery_fault: Option<crate::recovery::PaneFault>,
    recovery_dismissed: Option<crate::recovery::PaneFault>,
    recovery_request: Option<(crate::recovery::RecoveryAction, crate::recovery::PaneFault)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardPlacement {
    Top,
    FollowRow,
    HoldIndex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BoardShift {
    vanished: bool,
    top_changed: bool,
}

impl InputEngine {
    /// The ONLY constructor path. Wires the renderer's selection AND
    /// search AND dir-picker hooks internally so a consumer cannot
    /// forget half — the historical embedded-path bug (selection
    /// mutated but never handed to the renderer → silent invisible
    /// highlight) is unwritable by construction.
    #[must_use]
    pub fn attach_to_renderer(renderer: &mut TerminalRenderer, params: InputEngineParams) -> Self {
        renderer.set_selection(Arc::clone(&params.shared.selection));
        renderer.set_search(Arc::clone(&params.shared.search));
        renderer.set_dir_picker(Arc::clone(&params.shared.dir_picker));
        renderer.set_session_picker(Arc::clone(&params.shared.session_picker));
        // The single render source of truth for overlay ownership — the
        // engine writes it on every FSM transition, the renderer matches
        // on it in Pass 6 (one overlay drawn, never two).
        let overlay_focus = Arc::new(Mutex::new(Overlay::None));
        renderer.set_overlay_focus(Arc::clone(&overlay_focus));
        let picker_mode = Arc::new(Mutex::new(None));
        renderer.set_picker_mode(Arc::clone(&picker_mode));
        let picker_search = Arc::new(Mutex::new(crate::picker::search::View::default()));
        renderer.set_picker_search(Arc::clone(&picker_search));
        let picker_carets = Arc::new(Mutex::new(crate::picker::line::Carets::default()));
        renderer.set_picker_carets(Arc::clone(&picker_carets));
        let overlay_hits = Arc::new(Mutex::new(crate::picker::pointer::OverlayHits::default()));
        renderer.set_overlay_hits(Arc::clone(&overlay_hits));
        let recovery = Arc::new(Mutex::new(crate::recovery::RecoveryMenuState::new()));
        renderer.set_recovery(Arc::clone(&recovery));
        let float_panels = Arc::new(Mutex::new(Vec::new()));
        renderer.set_float_panels(Arc::clone(&float_panels));
        let hover_link = Arc::new(Mutex::new(None));
        renderer.set_hover_link(Arc::clone(&hover_link));
        let chrome_hover = Arc::new(Mutex::new(None));
        renderer.set_chrome_hover(Arc::clone(&chrome_hover));
        let attach_pill = Arc::new(Mutex::new(crate::attach_pill::AttachPill::new(
            params.behavior.attachment_pill,
        )));
        renderer.set_attach_pill(Arc::clone(&attach_pill));
        // Build the scroll system from the typed scroll policy BEFORE the
        // behavior value moves into the struct.
        let scroll = ScrollSystem::new(params.behavior.scroll_config());
        // Subscribe to the suggestion store's change broadcast BEFORE the bridge
        // moves into the struct — the engine re-lists the open board on the fact
        // of a change (stage 3), not a timer.
        let suggest_rx = params
            .session_picker_bridge
            .as_ref()
            .and_then(|bridge| bridge.suggestion_subscribe());
        if let Some(rx) = suggest_rx.as_ref() {
            crate::ring::on_change(rx.clone());
        }
        // The async page-fetch channel: workers send completed fetches back here,
        // the engine drains them each render tick (never blocks the GUI).
        let (fetch_tx, fetch_rx) = std::sync::mpsc::channel();
        Self {
            terminal: params.terminal,
            pty: params.pty,
            metrics: renderer.render_metrics(),
            resize: params.resize,
            selection: params.shared.selection,
            search: params.shared.search,
            dir_picker: params.shared.dir_picker,
            session_picker: params.shared.session_picker,
            session_picker_bridge: params.session_picker_bridge,
            clipboard: params.clipboard,
            pasteboard: crate::file_drop::system_pasteboard(),
            attach_pill,
            keybinds: params.keybinds,
            behavior: params.behavior,
            links: params.links,
            hover_link,
            chrome_hover,
            chrome_press: None,
            last_band_press: None,
            link_press: None,
            panels: Arc::default(),
            panel_press: None,
            link_opener: Box::new(crate::links::OpenPlan::spawn),
            pointer_shape: crate::pointer_shape::PointerShape::Default,
            cursor_keys_mode: params.cursor_keys_mode,
            default_font_size: params.default_font_size,
            padding: params.padding,
            key_repeat_gate: awase::KeyRepeatGate::<Action>::new(),
            mouse_visible: true,
            last_click_time: Instant::now(),
            click_count: 0,
            last_click_pos: CellPos { row: 0, col: 0 },
            pointer: Pointer::Up,
            overlay: Overlay::None,
            float: mado::float::FloatFocus::new(),
            snap: mado::float::SnapSystem::new(mado::float::SnapConfig::default()),
            browsers: std::collections::HashMap::new(),
            next_browser_id: mado::float::BrowserId(0),
            fetch_tx,
            fetch_rx,
            active_drag: None,
            last_viewport: egaku::Rect::new(0.0, 0.0, 0.0, 0.0),
            overlay_focus,
            picker_mode,
            vim: crate::picker::keys::VimState::opened(),
            picker_search,
            picker_carets,
            filter_cursor: 0,
            rename_cursor: 0,
            rename_target: None,
            changes: Changes::default(),
            creating: None,
            delete_asked: None,
            row_lost_at: None,
            line_history: crate::picker::line::History::default(),
            search_origin: 0,
            search_wrapped: false,
            marks: std::collections::HashMap::new(),
            overlay_hits,
            picker_wheel: crate::picker::pointer::WheelSteps::default(),
            float_panels,
            last_mods: Modifiers::default(),
            last_mouse_pos: (0.0, 0.0),
            grid: madori::resize::GridReconciler::default(),
            delivered: None,
            redeliver_at: None,
            relayout: crate::relayout::RelayoutLatch::new(
                crate::relayout::Settle::from_ms(150, 1000),
                crate::relayout::DISPLAY.epoch(),
            ),
            regrid: false,
            search_grid_gen: None,
            scroll,
            last_scroll_tick: None,
            suggest_rx,
            last_board_tick: None,
            board_shift_at: None,
            suggest_attention: params.suggest_attention,
            seen_criticals: std::collections::HashSet::new(),
            criticals_seeded: false,
            recovery,
            recovery_fault: None,
            recovery_dismissed: None,
            recovery_request: None,
        }
    }

    /// Snapshot the visible grid rows + column count under a short
    /// read lock — the shape every lifted handler used: collect, drop
    /// the guard, operate on the copy.
    /// Rows the search scans: visible screen + up to this many of the
    /// most recent scrollback rows. Bounds the per-keystroke scan on
    /// unbounded-scrollback configs (~5k rows × 200 cols ≈ 1M cells,
    /// well under a frame at memchr speeds).
    const SEARCH_SCROLLBACK_CAP: usize = 5000;

    // Scroll feel/tuning constants (wheel-impulse gain, auto-scroll velocity
    // + overshoot cap) moved into the scroll system (`ux::scroll`) and the
    // typed config knobs — the engine no longer owns scroll policy.

    /// Search row source: (rows, cols, absolute index of rows[0]).
    fn search_rows(&self) -> (Vec<Vec<Cell>>, usize, usize) {
        let term = self.terminal.read();
        let (rows, first_abs) = term.search_rows(Self::SEARCH_SCROLLBACK_CAP);
        (rows, term.cols(), first_abs)
    }

    /// Bring the active search match into view: matches carry
    /// ABSOLUTE rows, so when the active one is outside the current
    /// viewport, retarget the scroll offset to put it a few rows
    /// below the top edge (search-reading posture). No-op when the
    /// match is already visible.
    fn scroll_to_active_match(&mut self) {
        let target_abs = {
            let st = self.search.lock().unwrap();
            match st.current_match() {
                Some(m) => m.row,
                None => return,
            }
        };
        let mut term = self.terminal.write();
        let sb_len = term.scrollback_total();
        let visible = term.rows();
        let offset = term.scroll_offset();
        // Viewport spans absolute rows [sb_len - offset, +visible).
        let top_abs = sb_len.saturating_sub(offset);
        if target_abs >= top_abs && target_abs < top_abs + visible {
            return; // already on screen
        }
        // Put the match 2 rows below the viewport top (clamped).
        let desired_top = target_abs.saturating_sub(2);
        let new_offset = sb_len.saturating_sub(desired_top).min(sb_len);
        let cur = term.scroll_offset();
        if new_offset > cur {
            term.scroll_up(new_offset - cur);
        } else {
            term.scroll_down(cur - new_offset);
        }
    }

    fn rows_snapshot(&self) -> (Vec<Vec<Cell>>, usize) {
        let term = self.terminal.read();
        let rows: Vec<_> = term.visible_rows().map(|r| r.to_vec()).collect();
        let cols = term.cols();
        (rows, cols)
    }

    /// Resolve the link at a viewport cell: an OSC 8 hyperlink
    /// (`cell.link_id` → the link table) takes precedence, falling back to
    /// an auto-detected bare URL in that row. `None` when the cell is not a
    /// link. Shared by the hover (pointer-cursor) and click (open) paths so
    /// they agree on what a link is.
    fn link_at(&self, row: usize, col: usize) -> Option<crate::links::Link> {
        if !self.links.enabled {
            return None;
        }
        let term = self.terminal.read();
        let cols = term.cols();
        let rows: Vec<&[Cell]> = term.visible_rows().collect();
        let wrapped = term.visible_rows_wrapped();
        let line = crate::links::LogicalLine::around(&rows, &wrapped, cols, row)?;
        let at = crate::links::CellPoint { row, col };
        if let Some(link) = line.hyperlink_at(at, |id| term.links().lookup(id)) {
            return Some(link);
        }
        let cwd = term
            .cwd()
            .map(|c| std::path::PathBuf::from(crate::links::decode_cwd(c)));
        drop(term);
        let home = dirs::home_dir();
        let exists = |p: &std::path::Path| p.exists();
        let ctx = crate::links::PathContext {
            cwd: cwd.as_deref(),
            home: home.as_deref(),
            exists: &exists,
        };
        line.detected_at(at, &ctx, self.links.detect_paths)
    }

    fn try_open_link_at(&self, row: usize, col: usize) {
        if let Some(link) = self.link_at(row, col) {
            self.open_link_target(&link.target);
        }
    }

    fn open_link_target(&self, target: &crate::links::LinkTarget) {
        let env_editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "nvim".to_string());
        let plan = crate::links::open_plan(
            target,
            &self.links.editor,
            &|p: &std::path::Path| p.is_dir(),
            &env_editor,
        );
        if let Err(e) = (self.link_opener)(&plan) {
            tracing::warn!(error = %e, program = %plan.program, "failed to open link");
        }
    }

    pub fn show_panels(
        &mut self,
        renderer: &mut TerminalRenderer,
        panels: &Arc<crate::panels::PanelStore>,
    ) {
        self.panels = Arc::clone(panels);
        renderer.set_panels(Arc::clone(panels));
    }

    fn panel_zone_at(&self, x: f64, y: f64, mods: Modifiers) -> Option<crate::panels::Zone> {
        use crate::panels::config::OpenOn;
        #[allow(clippy::cast_possible_truncation)]
        let zone = self.panels.zone_at(x as f32, y as f32)?;
        let armed = match zone.open {
            OpenOn::Click => true,
            OpenOn::ModifierClick => self.links.modifier.held(mods),
            OpenOn::None => false,
        };
        armed.then_some(zone)
    }

    fn on_panel_button(
        &mut self,
        pressed: bool,
        x: f64,
        y: f64,
        mods: Modifiers,
        metrics: &dyn FontZoomTarget,
    ) -> Option<EventOutcome> {
        #[allow(clippy::cast_possible_truncation)]
        let (px, py) = (x as f32, y as f32);
        if pressed {
            let press = PanelPress {
                zone: self.panel_zone_at(x, y, mods),
                grip: self.panels.grip_at(px, py),
                at: (x, y),
                mods,
                carried: false,
            };
            let held = press.zone.is_some() || press.grip.is_some();
            self.panel_press = held.then_some(press);
            return held.then(EventOutcome::consumed);
        }
        let press = self.panel_press.take()?;
        if let Some(grip) = press.grip.as_ref().filter(|_| press.carried) {
            self.panels.let_go(grip);
            let mut outcome = EventOutcome::consumed();
            outcome.set_pointer_shape = self.shape(crate::pointer_shape::PointerShape::Grab);
            return Some(outcome);
        }
        let Some(zone) = press.zone else {
            let (x, y) = press.at;
            for pressed in [true, false] {
                self.on_button_under_panels(MouseButton::Left, pressed, x, y, press.mods, metrics);
            }
            return Some(EventOutcome::consumed());
        };
        let under = self.panels.zone_at(px, py);
        if under.is_some_and(|z| z.panel == zone.panel && z.link == zone.link) {
            self.open_link_target(&crate::links::classify_uri(&zone.link));
        }
        Some(EventOutcome::consumed())
    }

    fn on_panel_motion(&mut self, x: f64, y: f64) -> Option<EventOutcome> {
        let press = self.panel_press.as_mut()?;
        let far = (x - press.at.0).hypot(y - press.at.1) > PANEL_SLOP_PX;
        press.carried |= far && press.grip.is_some();
        let mut outcome = EventOutcome::consumed();
        if let Some(grip) = press.grip.clone().filter(|_| press.carried) {
            self.panels.hover(None);
            #[allow(clippy::cast_possible_truncation)]
            self.panels.carry(&grip, x as f32, y as f32);
            outcome.set_pointer_shape = self.shape(crate::pointer_shape::PointerShape::Grabbing);
        }
        Some(outcome)
    }

    fn refresh_hover(
        &mut self,
        row: usize,
        col: usize,
    ) -> Option<crate::pointer_shape::PointerShape> {
        let (x, y) = self.last_mouse_pos;
        let zone = self.panel_zone_at(x, y, self.last_mods);
        self.panels.hover(zone.as_ref());
        let armed = zone.is_none() && self.links.armed(self.last_mods);
        let link = if armed { self.link_at(row, col) } else { None };
        let hover = link
            .as_ref()
            .filter(|_| self.links.hover_underline)
            .map(|l| {
                let term = self.terminal.read();
                crate::links::HoverLink {
                    segments: l.segments(term.cols()),
                    seqno: term.seqno(),
                    scroll_offset: term.scroll_offset(),
                }
            });
        {
            let mut slot = self.hover_link.lock().unwrap();
            if *slot != hover {
                *slot = hover;
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let on_grip = || self.panels.grip_at(x as f32, y as f32).is_some();
        let shape = if (link.is_some() || zone.is_some()) && self.links.pointer_cursor {
            crate::pointer_shape::PointerShape::Pointer
        } else if on_grip() {
            crate::pointer_shape::PointerShape::Grab
        } else {
            self.terminal.read().pointer_shape()
        };
        self.shape(shape)
    }

    fn shape(
        &mut self,
        shape: crate::pointer_shape::PointerShape,
    ) -> Option<crate::pointer_shape::PointerShape> {
        (shape != self.pointer_shape).then(|| {
            self.pointer_shape = shape;
            shape
        })
    }

    pub fn on_modifiers(&mut self, mods: Modifiers, metrics: &dyn FontZoomTarget) -> EventOutcome {
        self.last_mods = mods;
        let (x, y) = self.last_mouse_pos;
        let (col, row, _, _) = self.mouse_cell(x, y, metrics);
        let mut outcome = EventOutcome::ignored();
        outcome.set_pointer_shape = self.refresh_hover(row, col);
        outcome
    }

    // ── Key handling ─────────────────────────────────────────────

    /// One pressed key. The full pre-M1 pipeline, in lifted order:
    /// search-overlay routing → dir-picker routing → keybind action
    /// dispatch (storm-gated for font actions) → selection clear →
    /// kitty CSI-u → key→PTY-byte translation → bare-Cmd consume /
    /// unmapped ignore.
    pub fn on_key(&mut self, event: &KeyEvent, zoom: &mut dyn FontZoomTarget) -> EventOutcome {
        let hide_cursor = self.behavior.mouse_hide_while_typing && {
            let was_visible = self.mouse_visible;
            self.mouse_visible = false;
            was_visible
        };
        let vis = hide_cursor.then_some(false);

        if let Some(call) = blue_command_for(event) {
            crate::world::spawn_command(call);
            return EventOutcome::consumed().with_cursor_visibility(vis);
        }
        let action = self.keybinds.lookup_madori(event);
        let mods = event.modifiers;
        self.last_mods = mods;
        let key = &event.key;
        let text = &event.text;

        if let Some(out) = self.vim_key(event) {
            return out.with_cursor_visibility(vis);
        }
        if self.toggles_open_picker(action) {
            self.picker_key(modes::OverlayKeyClass::Escape, None);
            return EventOutcome::consumed().with_cursor_visibility(vis);
        }
        // ── Overlay input routing (typed FSM — ux/modes.rs) ───────
        // While an overlay owns the keyboard every keystroke belongs
        // to it: search-nav chords act on the search bar, raw nav
        // keys drive the dir picker, plain text edits the query,
        // everything else is consumed so it can't leak to the PTY.
        // With no overlay open the machine's `Overlay::None` arm is
        // a structural fall-through — no Search-nav consuming arm
        // exists there, so the Esc-eating LAW (review finding
        // 2026-06-11) holds by construction, not by guard.
        {
            let lowered = OverlayKey::lower(action, *key, text.as_deref(), mods);
            if matches!(
                self.dispatch_overlay(OverlayEvent::Key(lowered)),
                OverlayRouting::Consumed
            ) {
                return EventOutcome::consumed().with_cursor_visibility(vis);
            }
        }

        // ── Keybind action dispatch ───────────────────────────────
        if let Some(action) = action {
            // Font scaling: rate-limit + bound by type. The gate
            // drops OS key-repeat storms; the BoundedFontSize newtype
            // saturates at FONT_MAX so even a passed storm can't
            // explode the font onscreen.
            let scale_action = matches!(
                action,
                Action::FontIncrease | Action::FontDecrease | Action::FontReset
            );
            if scale_action && !self.key_repeat_gate.try_pass(action) {
                // Storm tick — drop silently. Consume so the
                // keystroke doesn't fall through to the PTY as
                // literal text.
                return EventOutcome::consumed().with_cursor_visibility(vis);
            }
            if let ActionOutcome::Consumed(out) = self.apply_action(action, zoom) {
                return out.with_cursor_visibility(vis);
            }
        }

        // Selection-clear moved into write_key_input: clearing on ANY
        // key event killed the selection on the bare Cmd/Shift press
        // winit synthesizes for every modifier — Cmd+C of a mouse
        // selection was structurally dead (hunt finding 2026-06-11).
        // Only keys that actually SEND BYTES clear (and snap) now.

        // Kitty keyboard protocol: if active, encode keys using the
        // protocol. The mirror Terminal tracks the mode stack from
        // the byte stream, so the gating is identical in both modes.
        {
            let kitty_flags = self.terminal.read().kitty_keyboard_flags();
            if kitty_flags > 0 {
                if let Some(encoded) =
                    crate::keybind::kitty_encode_key(key, text, &mods, kitty_flags)
                {
                    self.write_key_input(&encoded);
                    return EventOutcome::consumed().with_cursor_visibility(vis);
                }
            }
        }

        // Translate the key + text + modifiers to PTY bytes through
        // the shared helper in keybind.rs — single source of truth
        // for both render modes; the `embedded_tear_flow_ctrl_r_
        // reaches_pty` regression test pins the 2026-05-26 Ctrl-R
        // bug shut, and `ctrl_r_reaches_pty_through_engine_*` pins
        // the same flow through this engine.
        //
        // DECCKM (cursor-keys application mode) is queried through
        // the injected closure — the local path reads the mirror
        // Terminal, and so does the tear path unless its
        // `input.cursor_keys_source` resolves to `daemon-rpc`, when it
        // asks `pane_cursor_keys_mode` (errors during shutdown race
        // degrade to normal mode — the editor still receives valid
        // cursor keys).
        let app_mode = (self.cursor_keys_mode)();
        if let Some(bytes) = crate::keybind::madori_key_to_pty_bytes(key, text, mods, app_mode) {
            self.write_key_input(&bytes);
            return EventOutcome::consumed().with_cursor_visibility(vis);
        }
        // Helper returned None — bare Cmd shortcut (consume so the
        // bare letter doesn't leak to the PTY) or a truly unmapped
        // key (ignored so the OS can handle media keys / F13+ / etc.).
        let out = if mods.meta {
            EventOutcome::consumed()
        } else {
            EventOutcome::ignored()
        };
        out.with_cursor_visibility(vis)
    }

    /// Dispatch a resolved keybind [`Action`]. Shared by the physical
    /// keypress path ([`Self::on_key`]) and the kanshou-injected path
    /// (`simulate_chord` → `InjectedActions` drain) so an injected
    /// action exercises EXACTLY the dispatch a real chord hits — no
    /// parallel implementation to drift. The key-repeat gate is
    /// deliberately NOT in here — storms are an input-path concern;
    /// injected actions are deliberate.
    pub fn apply_world_effects(&mut self, zoom: &mut dyn FontZoomTarget) {
        for effect in crate::world::take_effects() {
            match effect {
                crate::world::Effect::SendText(text) => self.pty.write(text.as_bytes()),
                crate::world::Effect::RunAction(name) => {
                    if let Some(action) = crate::keybind::parse_action(&name) {
                        let _ = self.apply_action(action, zoom);
                    }
                }
                crate::world::Effect::Board { key, title } => {
                    crate::world::board_row(key, title);
                }
            }
        }
    }

    pub fn apply_action(&mut self, action: Action, zoom: &mut dyn FontZoomTarget) -> ActionOutcome {
        match action {
            Action::Copy => {
                self.copy_selection();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::Paste => {
                self.paste();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::SearchOpen => {
                self.dispatch_overlay(OverlayEvent::OpenSearch);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::DirPickerOpen => {
                self.dispatch_overlay(OverlayEvent::OpenDirPicker);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::SessionPickerOpen => {
                self.dispatch_overlay(OverlayEvent::OpenSessionPicker);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::SaveSessionAsPreset => {
                // Save the highlighted live session-picker row as a preset —
                // the keybind companion to the `save_session_as_preset` MCP
                // verb. Only ACTS (+ consumes the chord) when the picker is
                // open with a live `Switch` row highlighted; otherwise it
                // FALLS THROUGH, so the chord is never swallowed in the
                // normal flow (minimal-impact default).
                // Resolve the highlighted live session (immutable borrow,
                // released before the mutable recompute below).
                let session = {
                    use crate::session_picker::RowKind;
                    let sp = self.session_picker.lock().unwrap();
                    sp.selected_row().and_then(|r| match r.kind {
                        RowKind::Switch(id) => Some(id),
                        // Latent presets, suggestions, and create rows are not
                        // live sessions — nothing to save as a preset.
                        RowKind::Instantiate(_) | RowKind::Suggestion(_) | RowKind::Create(_) => {
                            None
                        }
                    })
                };
                let saved = match (self.session_picker_bridge.as_ref(), session) {
                    (Some(bridge), Some(session)) => {
                        let now = crate::auto_attach::now_unix_seconds();
                        bridge.save_as_preset(session, now)
                    }
                    _ => false,
                };
                if saved {
                    // Re-rank so the freshly-saved preset is reflected.
                    self.session_picker_recompute();
                    ActionOutcome::Consumed(EventOutcome::consumed())
                } else {
                    ActionOutcome::FallThrough
                }
            }
            Action::LayoutPickerOpen => {
                // RESERVED no-op. Ctrl-L claims the chord for the future
                // layout picker (the Ctrl-S-for-layouts analog); for now
                // it simply SWALLOWS the key so it does NOT fall through
                // to the PTY as 0x0c — which the shell would render as a
                // clear-screen. No overlay, no byte, nothing visible.
                // When the layout picker lands, swap this for a
                // `self.dispatch_overlay(OverlayEvent::OpenLayoutPicker)`.
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            // Close/Next/Prev are handled ONLY while the search
            // overlay is open: the fleet atlas binds search_close to
            // bare Escape, and consuming it on a closed overlay would
            // eat Esc before PTY forwarding and kill vim/helix/fzf
            // (review finding 2026-06-11). The LAW is structural in
            // the overlay machine — `Overlay::None` has NO nav arm,
            // so the chord falls through and the key reaches the PTY.
            Action::SearchClose | Action::SearchNext | Action::SearchPrev => {
                let nav = match action {
                    Action::SearchClose => SearchNav::Close,
                    Action::SearchNext => SearchNav::Next,
                    _ => SearchNav::Prev,
                };
                match self.dispatch_overlay(OverlayEvent::Key(OverlayKey::nav_only(nav))) {
                    OverlayRouting::Consumed => ActionOutcome::Consumed(EventOutcome::consumed()),
                    OverlayRouting::FallThrough => ActionOutcome::FallThrough,
                }
            }
            // Bare PageUp/PageDown are bound to these actions in the
            // default map. On the ALTERNATE screen a full-screen TUI
            // (less, vim) owns the viewport — scrollback navigation is
            // meaningless and the app needs ESC[5~/[6~, so fall
            // through to PTY key translation (review finding
            // 2026-06-11: the lift made the engine consume them in
            // both modes where pre-M1 neither shipped path did).
            Action::ScrollPageUp => {
                let mut term = self.terminal.write();
                if term.is_alternate_screen() {
                    return ActionOutcome::FallThrough;
                }
                let page = term.rows();
                term.scroll_up(page);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ScrollPageDown => {
                let mut term = self.terminal.write();
                if term.is_alternate_screen() {
                    return ActionOutcome::FallThrough;
                }
                let page = term.rows();
                term.scroll_down(page);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            // Font scaling — BoundedFontSize saturates at FONT_MIN /
            // FONT_MAX (the raw `+ 1.0` this replaced was the
            // 2026-05-21 runaway-font class). The pane-grid push is
            // left to the per-redraw reconciler: cell metrics
            // re-measure on the NEXT rendered frame, so any grid
            // computed here would use stale metrics.
            Action::FontIncrease => {
                let new_size = BoundedFontSize::new(zoom.font_size()).inc_step().get();
                zoom.set_font_size(new_size);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::FontDecrease => {
                let new_size = BoundedFontSize::new(zoom.font_size()).dec_step().get();
                zoom.set_font_size(new_size);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::FontReset => {
                let reset_size = BoundedFontSize::new(self.default_font_size).get();
                zoom.set_font_size(reset_size);
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ScrollToTop => {
                self.terminal.write().scroll_to_top();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ScrollToBottom => {
                self.terminal.write().scroll_to_bottom();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ResetTerminal => {
                self.terminal.write().reset();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ToggleFullscreen => ActionOutcome::Consumed(EventOutcome {
                consumed: true,
                toggle_fullscreen: true,
                ..Default::default()
            }),
            Action::ScrollUp | Action::ScrollDown => {
                // These are handled by scroll wheel events.
                ActionOutcome::FallThrough
            }
            // The arms below executed WITHOUT consuming in the pre-M1
            // local loop (no `return` in the lifted match) — the key
            // continues to selection-clear → kitty → PTY translation.
            // Preserved verbatim; consume-semantics review is an M2
            // cleanup candidate.
            Action::PasteFromSelection => {
                // Same PasteGuard + bracketed framing as paste() —
                // the pre-M1 local arm wrote raw clipboard bytes,
                // which re-opened the ESC[201~ injection the guard
                // exists for the moment a custom bind made this
                // reachable in tear mode (review finding 2026-06-11).
                let pasted = self.clipboard.paste_text().ok();
                if let Some(text) = pasted {
                    self.write_paste(&text);
                }
                ActionOutcome::FallThrough
            }
            Action::JumpToPrompt | Action::JumpToPromptPrev => {
                // Consumed: pre-M1 the fall-through was harmless
                // (meta-only chords translate to None), but under the
                // kitty protocol the chord encoded as a meta-arrow,
                // leaked to the app, AND write_key_input's snap undid
                // the jump (hunt finding 2026-06-11).
                // Scroll to the previous OSC 133 A mark (ghostty's
                // canonical Cmd-Up binding).
                let mut term = self.terminal.write();
                if let Some(target) = term.scroll_offset_to_prev_prompt() {
                    let delta = target.saturating_sub(term.scroll_offset());
                    if delta > 0 {
                        term.scroll_up(delta);
                    } else {
                        let back = term.scroll_offset().saturating_sub(target);
                        term.scroll_down(back);
                    }
                    tracing::trace!(target, "jumped to prev prompt");
                } else {
                    tracing::debug!("no prompt marks above viewport");
                }
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::JumpToPromptNext => {
                // Scroll to the next OSC 133 A mark forward from the
                // current view top (ghostty's Cmd-Down).
                let mut term = self.terminal.write();
                if let Some(target) = term.scroll_offset_to_next_prompt() {
                    let cur = term.scroll_offset();
                    if target < cur {
                        term.scroll_down(cur - target);
                    } else if target > cur {
                        term.scroll_up(target - cur);
                    }
                    tracing::trace!(target, "jumped to next prompt");
                } else {
                    tracing::debug!("no prompt marks below viewport");
                }
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::ClearScreen => {
                // Operator input — snaps to the live tail so the
                // redraw is visible even when scrolled into history.
                self.write_key_input(b"\x0c"); // Ctrl+L
                ActionOutcome::FallThrough
            }
            Action::SelectAll => {
                // Consumed: the chord IS the action. The pre-M1
                // FallThrough + clear-on-keypress combination made a
                // bound select_all a guaranteed silent no-op (hunt
                // finding 2026-06-11).
                let span = {
                    let term = self.terminal.read();
                    let last_row = term.rows().saturating_sub(1);
                    let last_col = term.cols().saturating_sub(1);
                    term.selection_anchor_at(0, 0)
                        .zip(term.selection_anchor_at(last_row, last_col))
                };
                if let Some((a, b)) = span {
                    self.selection.lock().unwrap().set_span(a, b);
                }
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::CopyLastCommandOutput => {
                // Consumed unconditionally, including when there is
                // nothing to copy — same reasoning as `SelectAll`: the
                // chord IS the action. Falling through would be
                // indistinguishable for the default Cmd+Shift+C
                // (`madori_key_to_pty_bytes` returns `None` for a
                // meta-only chord, so no byte reaches the shell either
                // way), and a custom Ctrl-binding that sometimes typed
                // a control byte and sometimes did not would be worse
                // than one that never does.
                self.copy_last_command_output();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::CopyUrlToClipboard => {
                let (row_cells, cols, cursor_row) = {
                    let term = self.terminal.read();
                    let cols = term.cols();
                    let cursor_row = term.cursor().row;
                    let row_cells: Vec<_> = (0..cols)
                        .map(|c| term.cell(cursor_row, c).clone())
                        .collect();
                    (row_cells, cols, cursor_row)
                };
                let urls = crate::url::detect_urls_in_row(&row_cells, cols, cursor_row);
                if let Some(url) = urls.first() {
                    self.write_clipboard(&url.url, "url");
                }
                ActionOutcome::FallThrough
            }
            Action::ToggleMouseReporting => {
                tracing::info!("mouse reporting toggled");
                ActionOutcome::FallThrough
            }
            Action::TogglePanels => {
                self.panels.toggle();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::TurnPanels => {
                self.panels.turn();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::PanelsHome => {
                self.panels.send_home();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
            Action::TogglePanelsAround => {
                self.panels.toggle_around();
                ActionOutcome::Consumed(EventOutcome::consumed())
            }
        }
    }

    // ── Overlay machine seam ─────────────────────────────────────

    /// Dispatch one event to the overlay machine, latch the new
    /// state, execute the typed effects, and hand back the routing.
    /// EVERY overlay interaction (keystroke routing in `on_key`,
    /// chord/injected actions in `apply_action`) funnels through
    /// here — there is no second path that mutates overlay state.
    fn dispatch_overlay(&mut self, event: OverlayEvent) -> OverlayRouting {
        let before = self.overlay;
        let step = self.overlay.on_event(event);
        let routing = step.routing;
        self.apply_overlay_step(step);
        if self.overlay != before {
            let renaming = |o: Overlay| matches!(o, Overlay::SessionRename);
            if !renaming(self.overlay) && !renaming(before) {
                self.vim = self.vim.reopened();
                self.vim.keymap = self.behavior.picker_keymap;
                if self.behavior.picker_flow.open_mode == crate::config::PickerOpenMode::Normal {
                    self.vim.mode = crate::picker::keys::Mode::Normal;
                }
                self.creating = None;
                self.delete_asked = None;
                self.row_lost_at = None;
                self.search_wrapped = false;
                self.filter_cursor = 0;
                self.rename_cursor = 0;
                self.rename_target = None;
                self.line_history = crate::picker::line::History::default();
            }
            self.publish_picker_mode();
        }
        routing
    }

    fn picker_surface(&self) -> Option<crate::picker::keys::Surface> {
        use crate::picker::keys::Surface;
        match self.overlay {
            Overlay::SessionPicker => Some(Surface::Session),
            Overlay::DirPicker => Some(Surface::Dir),
            Overlay::Recovery => Some(Surface::Recovery),
            Overlay::SessionRename if self.edits_names() => Some(Surface::Session),
            Overlay::None | Overlay::Search | Overlay::SessionRename => None,
        }
    }

    fn publish_picker_mode(&self) {
        use crate::picker::keys::{Mode, Surface};
        let vim = self.behavior.picker_keys == crate::config::PickerKeys::Vim;
        let mode = if vim && self.overlay == Overlay::SessionRename {
            Some(Mode::Rename)
        } else {
            vim.then(|| self.picker_surface()).flatten().map(|surface| {
                match (surface, self.vim.mode) {
                    (Surface::Recovery, Mode::Insert) => Mode::Normal,
                    (_, mode) => mode,
                }
            })
        };
        let view = mode
            .map(|_| self.vim.search.view(self.search_wrapped))
            .unwrap_or_default();
        *self.picker_mode.lock().unwrap() = mode;
        *self.picker_search.lock().unwrap() = view;
        *self.picker_carets.lock().unwrap() = crate::picker::line::Carets {
            filter: vim.then_some(self.filter_cursor),
            rename: vim.then_some(self.rename_cursor),
            name: (mode == Some(Mode::Normal) && self.edits_names()).then_some(self.rename_cursor),
        };
    }

    fn picker_haystacks(&self) -> Vec<String> {
        let labels = self.behavior.picker_labels;
        match self.overlay {
            Overlay::SessionPicker => crate::picker::card::session_haystacks(
                labels,
                &self.session_picker.lock().unwrap().results,
            ),
            Overlay::DirPicker => {
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                crate::picker::card::dir_haystacks(
                    labels,
                    &self.dir_picker.lock().unwrap().results,
                    home.as_deref(),
                )
            }
            Overlay::Recovery => self
                .recovery
                .lock()
                .unwrap()
                .results
                .iter()
                .map(ToString::to_string)
                .collect(),
            _ => Vec::new(),
        }
    }

    fn selected_name(&self) -> Option<String> {
        match self.overlay {
            Overlay::SessionPicker => self
                .session_picker
                .lock()
                .unwrap()
                .selected_row()
                .map(|r| crate::picker::card::session_name(&r.label)),
            Overlay::DirPicker => {
                let dp = self.dir_picker.lock().unwrap();
                dp.results.get(dp.selected).map(|(p, _)| {
                    p.file_name().map_or_else(
                        || p.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    )
                })
            }
            Overlay::Recovery => {
                let menu = self.recovery.lock().unwrap();
                menu.results.get(menu.selected).map(ToString::to_string)
            }
            _ => None,
        }
        .filter(|n| !n.is_empty())
    }

    fn incsearch(&mut self) {
        let origin = self.search_origin;
        let found = self.vim.search.pattern().and_then(|p| {
            crate::picker::search::find(
                &self.picker_haystacks(),
                p,
                origin,
                self.vim.search.dir(),
                true,
            )
        });
        self.picker_select(found.map_or(origin, |f| f.row));
    }

    fn search_step(&mut self, dir: crate::picker::search::Direction, n: usize) {
        let Some(pattern) = self.vim.search.last.as_ref().map(|(_, p)| p.clone()) else {
            return;
        };
        let rows = self.picker_haystacks();
        let mut at = self.picker_selected().map_or(0, |(s, _)| s);
        for _ in 0..n {
            match crate::picker::search::find(&rows, &pattern, at, dir, false) {
                Some(found) => {
                    at = found.row;
                    self.search_wrapped |= found.wrapped;
                }
                None => break,
            }
        }
        self.picker_select(at);
    }

    fn toggles_open_picker(&self, action: Option<Action>) -> bool {
        matches!(
            (self.overlay, action),
            (Overlay::SessionPicker, Some(Action::SessionPickerOpen))
                | (Overlay::DirPicker, Some(Action::DirPickerOpen))
        )
    }

    fn picker_key(&mut self, class: modes::OverlayKeyClass, text: Option<String>) {
        self.dispatch_overlay(OverlayEvent::Key(OverlayKey {
            nav: None,
            key: class,
            text,
            plain: true,
        }));
    }

    fn vim_key(&mut self, event: &KeyEvent) -> Option<EventOutcome> {
        use crate::picker::keys;
        if self.behavior.picker_keys != crate::config::PickerKeys::Vim {
            return None;
        }
        let token = keys::token(event.key, event.text.as_deref(), event.modifiers)?;
        if self.overlay == Overlay::SessionRename && !self.edits_names() {
            let keys::Verb::Edit(edit) = keys::rename_verb(&token, self.vim.keymap)? else {
                return None;
            };
            self.rename_edit(|line, register| line.apply(edit, 1, false, register));
            return Some(EventOutcome::consumed());
        }
        let surface = self.picker_surface()?;
        for token in self.vim.expand(&token, surface) {
            let Some(surface) = self.picker_surface() else {
                break;
            };
            self.vim_token(&token, surface);
        }
        self.publish_picker_mode();
        Some(EventOutcome::consumed())
    }

    fn vim_token(&mut self, token: &str, surface: crate::picker::keys::Surface) {
        use crate::picker::keys;
        let verbs = self.vim.feed(token, surface);
        if !verbs.is_empty() && self.edits_names() {
            self.session_picker.lock().unwrap().notice = None;
        }
        for (verb, n) in verbs {
            let begins_rename = self.edits_names()
                && self.vim.mode != keys::Mode::Insert
                && matches!(&verb, keys::Verb::Edit(e) if e.enters_insert());
            self.run_verb(verb, n);
            if begins_rename && self.overlay != Overlay::SessionRename {
                self.vim.abort_insert();
                break;
            }
            if self.picker_surface().is_none() {
                break;
            }
        }
    }

    fn picker_query(&self) -> String {
        match self.overlay {
            Overlay::SessionPicker => self.session_picker.lock().unwrap().query.clone(),
            Overlay::DirPicker => self.dir_picker.lock().unwrap().query.clone(),
            _ => String::new(),
        }
    }

    fn filter_line(&self) -> crate::picker::line::Line {
        let query = self.picker_query();
        if self.behavior.picker_keys == crate::config::PickerKeys::Vim {
            crate::picker::line::Line::new(&query, self.filter_cursor)
        } else {
            crate::picker::line::Line::at_end(&query)
        }
    }

    fn set_filter(&mut self, line: crate::picker::line::Line) {
        self.filter_cursor = line.cursor;
        if line.text == self.picker_query() {
            return;
        }
        match self.overlay {
            Overlay::SessionPicker => {
                {
                    let mut sp = self.session_picker.lock().unwrap();
                    sp.query = line.text;
                    sp.notice = None;
                }
                crate::suggest::request_board_refresh();
                self.session_picker_recompute();
            }
            Overlay::DirPicker => {
                self.dir_picker.lock().unwrap().query = line.text;
                self.dir_picker_recompute();
            }
            _ => {}
        }
    }

    fn filter_type(&mut self, text: &str) {
        let before = self.filter_line();
        self.line_history.begin_insert(&before);
        let mut line = before;
        line.type_text(text);
        self.set_filter(line);
    }

    fn filter_edit(&mut self, edit: crate::picker::line::Edit, n: usize) {
        use crate::picker::keys::{Mode, Surface};
        use crate::picker::line::{Edit, Motion};
        if !matches!(self.overlay, Overlay::SessionPicker | Overlay::DirPicker) {
            return;
        }
        let in_insert = self.line_history.is_open() || self.vim.mode == Mode::Insert;
        let before = self.filter_line();
        let restored = match edit {
            Edit::Undo => Some(self.line_history.undo(&before)),
            Edit::Redo => Some(self.line_history.redo(&before)),
            _ => None,
        };
        if let Some(found) = restored {
            if let Some(mut line) = found {
                line.normalize();
                self.set_filter(line);
            }
            return;
        }
        match edit {
            Edit::Kill(Motion::End) if in_insert && before.cursor >= before.len() => {
                for _ in 0..n {
                    self.picker_key(modes::OverlayKeyClass::Up, None);
                }
                return;
            }
            Edit::Forward
                if in_insert
                    && before.is_empty()
                    && self.picker_surface() == Some(Surface::Session) =>
            {
                self.picker_key(modes::OverlayKeyClass::CtrlD, None);
                return;
            }
            _ => {}
        }
        let mut register = std::mem::take(&mut self.vim.register);
        let mut line = before.clone();
        let normal = !in_insert && !edit.enters_insert();
        line.apply(edit, n, normal, &mut register);
        self.vim.register = register;
        if edit.enters_insert() || (in_insert && line.text != before.text) {
            self.line_history.begin_insert(&before);
        } else if edit.is_change() && line.text != before.text {
            self.line_history.record(&before);
        }
        self.set_filter(line);
    }

    fn filter_leave_insert(&mut self) {
        let mut line = self.filter_line();
        self.line_history.end_insert(&line);
        line.cursor = line.cursor.saturating_sub(1);
        line.normalize();
        self.filter_cursor = line.cursor;
    }

    fn edits_names(&self) -> bool {
        self.behavior.picker_keys == crate::config::PickerKeys::Vim
            && matches!(
                self.overlay,
                Overlay::SessionPicker | Overlay::SessionRename
            )
            && self
                .vim
                .keymap
                .edits_names(crate::picker::keys::Surface::Session)
    }

    fn selected_session(&self) -> Option<NamedSession> {
        let sp = self.session_picker.lock().unwrap();
        sp.selected_row().and_then(|r| match &r.kind {
            crate::session_picker::RowKind::Switch(id) => Some(NamedSession {
                session: *id,
                name: crate::picker::card::session_name(&r.label),
                shown: crate::picker::card::display_name(&r.label).to_owned(),
            }),
            _ => None,
        })
    }

    fn picker_notice(&self, text: &str) {
        self.session_picker.lock().unwrap().notice = Some(text.to_owned());
    }

    fn name_edit(&mut self, edit: crate::picker::line::Edit, n: usize) {
        use crate::picker::line::{Edit, Line};
        if self.overlay == Overlay::SessionRename {
            self.rename_edit(|line, register| line.apply(edit, n, false, register));
            return;
        }
        if matches!(edit, Edit::Undo | Edit::Redo) {
            self.change_history(edit == Edit::Redo, n);
            return;
        }
        let Some(target) = self.selected_session() else {
            if !matches!(edit, Edit::Move(_)) {
                self.picker_notice("only a live session has a name to edit");
            }
            return;
        };
        if edit.is_change() && self.row_just_lost() {
            if edit.enters_insert() {
                self.vim.abort_insert();
            }
            return;
        }
        let mut line = Line::new(&target.name, self.rename_cursor);
        line.normalize();
        let mut register = std::mem::take(&mut self.vim.register);
        line.apply(edit, n, !edit.enters_insert(), &mut register);
        self.vim.register = register;
        self.rename_cursor = line.cursor;
        if matches!(edit, Edit::Copy(_)) {
            let _ = self.clipboard.copy_text(&self.vim.register);
        }
        if edit.enters_insert() {
            self.rename_target = Some(target);
            self.picker_key(modes::OverlayKeyClass::CtrlE, None);
            self.rename_cursor = line.cursor;
            let mut sp = self.session_picker.lock().unwrap();
            sp.rename_buffer = Some(line.text);
            sp.notice = None;
        } else if line.text != target.name {
            self.rename_recorded(target, line.text.trim());
        }
    }

    fn rename_now(&mut self, session: SessionId, name: &str) -> bool {
        let now = crate::auto_attach::now_unix_seconds();
        let renamed = self
            .session_picker_bridge
            .as_ref()
            .is_some_and(|b| b.rename_session(session, name, now));
        self.board_shift_at = None;
        let at = self.session_picker.lock().unwrap().selected;
        self.session_picker_reload(BoardPlacement::FollowRow);
        let kind = crate::session_picker::RowKind::Switch(session);
        let hidden = self.mark_index(&PickerMark::Session(kind)).is_none();
        if hidden {
            let mut sp = self.session_picker.lock().unwrap();
            sp.selected = at.min(sp.results.len().saturating_sub(1));
        }
        if !renamed {
            self.picker_notice("could not rename that session");
        } else if hidden {
            self.picker_notice("renamed; the filter hides it now");
        }
        renamed
    }

    fn row_just_lost(&mut self) -> bool {
        let lost = self
            .row_lost_at
            .take()
            .is_some_and(|t| t.elapsed() < ROW_LOST_GRACE);
        if lost {
            self.picker_notice("the row under the cursor just went away; nothing changed");
        }
        lost
    }

    fn rename_recorded(&mut self, target: NamedSession, after: &str) {
        if after != target.name && self.rename_now(target.session, after) {
            self.changes.push(Change::Name(Rename {
                session: target.session,
                before: target.shown,
                after: after.to_owned(),
            }));
        }
    }

    fn change_history(&mut self, redo: bool, n: usize) {
        for _ in 0..n {
            let popped = if redo {
                self.changes.redo.pop()
            } else {
                self.changes.undo.pop()
            };
            let Some(change) = popped else {
                self.picker_notice(if redo {
                    "already at the newest change"
                } else {
                    "already at the oldest change"
                });
                return;
            };
            let kind = match &change {
                Change::Name(rename) => {
                    let name = if redo { &rename.after } else { &rename.before };
                    if !self.rename_now(rename.session, name) {
                        return;
                    }
                    crate::session_picker::RowKind::Switch(rename.session)
                }
                Change::Dismissed(id) => {
                    let store = crate::suggest::store();
                    let done = if redo {
                        store.dismiss(*id)
                    } else {
                        store.snooze(*id, 0)
                    };
                    if !done {
                        self.picker_notice("that suggestion has already gone");
                        return;
                    }
                    self.session_picker_reload(BoardPlacement::FollowRow);
                    crate::session_picker::RowKind::Suggestion(*id)
                }
                Change::Gone(label) => {
                    let mut why = String::from("a deleted session does not come back: ");
                    why.push_str(label);
                    self.picker_notice(&why);
                    return;
                }
            };
            if let Some(index) = self.mark_index(&PickerMark::Session(kind)) {
                self.picker_select(index);
            }
            if redo {
                self.changes.undo.push(change);
            } else {
                self.changes.redo.push(change);
            }
        }
    }

    fn rename_edit(&mut self, f: impl FnOnce(&mut crate::picker::line::Line, &mut String)) {
        let vim = self.behavior.picker_keys == crate::config::PickerKeys::Vim;
        let mut register = std::mem::take(&mut self.vim.register);
        {
            let mut sp = self.session_picker.lock().unwrap();
            if let Some(buf) = sp.rename_buffer.as_mut() {
                let mut line = if vim {
                    crate::picker::line::Line::new(buf, self.rename_cursor)
                } else {
                    crate::picker::line::Line::at_end(buf)
                };
                f(&mut line, &mut register);
                self.rename_cursor = line.cursor;
                *buf = line.text;
            }
            sp.notice = sp.rename_buffer.as_deref().map(Self::rename_echo);
        }
        self.vim.register = register;
        self.publish_picker_mode();
    }

    fn run_verb(&mut self, verb: crate::picker::keys::Verb, n: usize) {
        use crate::picker::keys::Verb;
        use modes::OverlayKeyClass as C;
        let repeat = |engine: &mut Self, class: C, times: usize| {
            for _ in 0..times {
                engine.picker_key(class, None);
            }
        };
        self.search_wrapped = false;
        let asked = self.delete_asked.take();
        match verb {
            Verb::SearchOpen(_) => {
                self.search_origin = self.picker_selected().map_or(0, |(s, _)| s);
            }
            Verb::SearchEdit | Verb::SearchConfirm => self.incsearch(),
            Verb::SearchCancel => self.picker_select(self.search_origin),
            Verb::NextMatch => self.search_step(self.vim.search.dir(), n),
            Verb::PrevMatch => self.search_step(self.vim.search.dir().reversed(), n),
            Verb::SearchName(dir) => {
                if let Some(name) = self.selected_name() {
                    self.vim.search.set(dir, &name);
                    self.search_step(dir, n);
                }
            }
            Verb::Down => self.picker_walk(true, n),
            Verb::Up => self.picker_walk(false, n),
            Verb::Row(row) => self.picker_walk_to(row.saturating_sub(1)),
            Verb::First => self.picker_key(C::Home, None),
            Verb::Last => self.picker_key(C::End, None),
            Verb::PageDown => repeat(self, C::PageDown, n),
            Verb::PageUp => repeat(self, C::PageUp, n),
            Verb::HalfDown | Verb::HalfUp => {
                let page = self.overlay_hits.lock().unwrap().rows.len();
                let half = (page / 2).max(1) * n;
                self.picker_walk(verb == Verb::HalfDown, half);
            }
            Verb::Accept => self.picker_key(C::Enter, None),
            Verb::Close => {
                if self.overlay == Overlay::SessionRename {
                    self.picker_key(C::Escape, None);
                }
                self.picker_key(C::Escape, None);
            }
            Verb::Delete => self.delete_rows(asked, n),
            Verb::New => self.create_begin(),
            Verb::Discard => {
                self.picker_key(C::Escape, None);
                self.rename_cursor = self.rename_cursor.saturating_sub(1);
            }
            Verb::Rename => self.picker_key(C::CtrlE, None),
            Verb::Reattach => self.picker_key(C::CtrlR, None),
            Verb::Edit(edit)
                if self.edits_names() && self.vim.mode != crate::picker::keys::Mode::Insert =>
            {
                self.name_edit(edit, n);
            }
            Verb::Edit(edit) => self.filter_edit(edit, n),
            Verb::Filter => self.filter_cursor = self.picker_query().chars().count(),
            Verb::Push(text) => self.picker_key(C::Other, Some(text)),
            Verb::Yank if self.edits_names() && self.selected_session().is_some() => {
                if let Some(target) = self.selected_session() {
                    let _ = self.clipboard.copy_text(&target.name);
                    self.vim.register = target.name;
                }
            }
            Verb::Yank => {
                let label = self
                    .session_picker
                    .lock()
                    .unwrap()
                    .selected_row()
                    .map(|r| r.label.clone());
                if let Some(label) = label {
                    let _ = self.clipboard.copy_text(&label);
                }
            }
            Verb::Mark(c) => {
                if let Some(mark) = self.selected_mark() {
                    self.marks.insert(c, mark);
                }
            }
            Verb::Jump(c) => {
                if let Some(index) = self.marks.get(&c).and_then(|m| self.mark_index(m)) {
                    self.picker_select(index);
                }
            }
            Verb::Normal if self.overlay == Overlay::SessionRename => {
                self.picker_key(C::Enter, None);
            }
            Verb::Normal if self.creating.is_some() => self.create_cancel(),
            Verb::Normal => self.filter_leave_insert(),
        }
    }

    fn picker_walk(&mut self, down: bool, n: usize) {
        use crate::config::PickerWrap;
        let wraps = match self.behavior.picker_flow.wrap {
            PickerWrap::Always => true,
            PickerWrap::Never => false,
            PickerWrap::Insert => self.vim.mode == crate::picker::keys::Mode::Insert,
        };
        let Some((at, len)) = self.picker_selected().filter(|(_, len)| *len > 0) else {
            return;
        };
        let target = match (wraps, down) {
            (true, true) => (at + n) % len,
            (true, false) => (at + len - n % len) % len,
            (false, true) => (at + n).min(len - 1),
            (false, false) => at.saturating_sub(n),
        };
        self.picker_select(target);
    }

    fn picker_walk_to(&mut self, row: usize) {
        if let Some((_, len)) = self.picker_selected().filter(|(_, len)| *len > 0) {
            self.picker_select(row.min(len - 1));
        }
    }

    fn delete_rows(&mut self, asked: Option<(crate::session_picker::RowKind, usize)>, n: usize) {
        if self.row_just_lost() {
            return;
        }
        let (kind, label, left) = {
            let sp = self.session_picker.lock().unwrap();
            let Some(row) = sp.selected_row() else {
                return;
            };
            (
                row.kind.clone(),
                row.label.clone(),
                sp.results.len() - sp.selected,
            )
        };
        let n = n.min(left);
        let ask = (kind, n);
        if self.behavior.picker_flow.confirm_delete && asked.as_ref() != Some(&ask) {
            let mut text = String::from("again to delete ");
            text.push_str(&label);
            if n > 1 {
                text.push_str(" and the rows below it, ");
                text.push_str(&n.to_string());
                text.push_str(" in all");
            }
            self.delete_asked = Some(ask);
            self.picker_notice(&text);
            return;
        }
        for _ in 0..n {
            self.picker_key(modes::OverlayKeyClass::CtrlD, None);
        }
    }

    fn create_begin(&mut self) {
        let (query, row) = {
            let sp = self.session_picker.lock().unwrap();
            if sp.disabled {
                drop(sp);
                self.vim.abort_insert();
                return;
            }
            (sp.query.clone(), sp.selected_row().map(|r| r.kind.clone()))
        };
        self.creating = Some(Creating { query, row });
        self.filter_cursor = 0;
        self.line_history = crate::picker::line::History::default();
        self.session_picker.lock().unwrap().query.clear();
        self.session_picker_recompute();
    }

    fn create_cancel(&mut self) {
        let Some(before) = self.creating.take() else {
            return;
        };
        self.filter_cursor = before.query.chars().count();
        self.line_history = crate::picker::line::History::default();
        self.session_picker.lock().unwrap().query = before.query;
        self.session_picker_recompute();
        if let Some(index) = before
            .row
            .and_then(|kind| self.mark_index(&PickerMark::Session(kind)))
        {
            self.picker_select(index);
        }
    }

    fn create_rows(query: &str) -> Vec<crate::session_picker::SessionPickerRow> {
        let name = query.trim();
        if name.is_empty() {
            return Vec::new();
        }
        vec![crate::session_picker::SessionPickerRow {
            label: format!("{}{name}", crate::picker::card::CREATE.word),
            kind: crate::session_picker::RowKind::Create(
                crate::session_picker::CreateSpec::Named {
                    name: name.to_owned(),
                },
            ),
            urgency: None,
        }]
    }

    fn selected_mark(&self) -> Option<PickerMark> {
        match self.overlay {
            Overlay::SessionPicker => self
                .session_picker
                .lock()
                .unwrap()
                .selected_row()
                .map(|r| PickerMark::Session(r.kind.clone())),
            _ => None,
        }
    }

    fn mark_index(&self, mark: &PickerMark) -> Option<usize> {
        match (self.overlay, mark) {
            (Overlay::SessionPicker, PickerMark::Session(kind)) => self
                .session_picker
                .lock()
                .unwrap()
                .results
                .iter()
                .position(|r| r.kind == *kind),
            _ => None,
        }
    }

    /// Execute one overlay-machine step. The machine is pure; this
    /// is the I/O edge: the renderer-shared mirror cells
    /// (`SearchState` / `DirPickerState` — read by the render passes,
    /// written ONLY here), the scroll-to-match seam, and the `cd`
    /// injection through the operator-input path.
    fn apply_overlay_step(&mut self, step: OverlayStep) {
        self.overlay = step.state;
        // Keep the renderer's single source of truth in lock-step with the
        // FSM — written on the SAME line the state changes, so the render
        // gate can never disagree with which overlay owns the keyboard.
        *self.overlay_focus.lock().unwrap() = step.state;
        for effect in step.effects {
            match effect {
                OverlayEffect::SearchOpen => self.search.lock().unwrap().open(),
                OverlayEffect::SearchClose => self.search.lock().unwrap().close(),
                OverlayEffect::SearchNext => {
                    self.search.lock().unwrap().next();
                    self.scroll_to_active_match();
                }
                OverlayEffect::SearchPrev => {
                    self.search.lock().unwrap().prev();
                    self.scroll_to_active_match();
                }
                OverlayEffect::SearchAppend(text) => {
                    let (rows, cols, first_abs) = self.search_rows();
                    self.search
                        .lock()
                        .unwrap()
                        .append_query(&text, &rows, cols, first_abs);
                    self.scroll_to_active_match();
                }
                OverlayEffect::SearchBackspace => {
                    let (rows, cols, first_abs) = self.search_rows();
                    self.search
                        .lock()
                        .unwrap()
                        .backspace_query(&rows, cols, first_abs);
                    self.scroll_to_active_match();
                }
                OverlayEffect::DirPickerOpen => self.dir_picker_open(),
                OverlayEffect::DirPickerClose => self.dir_picker.lock().unwrap().close(),
                OverlayEffect::DirPickerAccept => {
                    let path = self
                        .dir_picker
                        .lock()
                        .unwrap()
                        .selected_row()
                        .map(|(p, _)| p.clone());
                    if let Some(p) = path {
                        // `cd '<path>'\n` composed from typed pieces
                        // (shell_quote_path owns the quoting rule).
                        let mut cmd = String::from("cd ");
                        cmd.push_str(&crate::dir_picker::shell_quote_path(&p.to_string_lossy()));
                        cmd.push('\n');
                        self.write_key_input(cmd.as_bytes());
                    }
                    self.dir_picker.lock().unwrap().close();
                }
                OverlayEffect::DirPickerMoveUp => self.dir_picker.lock().unwrap().move_up(),
                OverlayEffect::DirPickerMoveDown => self.dir_picker.lock().unwrap().move_down(),
                OverlayEffect::DirPickerBackspace => self.dir_picker_backspace(),
                OverlayEffect::DirPickerPush(text) => self.dir_picker_push(&text),
                OverlayEffect::SessionPickerOpen => self.session_picker_open(),
                OverlayEffect::SessionPickerClose => {
                    self.session_picker.lock().unwrap().close();
                }
                OverlayEffect::SessionPickerAccept => self.session_picker_accept(),
                OverlayEffect::SessionPickerMoveUp => self.session_picker.lock().unwrap().move_up(),
                OverlayEffect::SessionPickerMoveDown => {
                    self.session_picker.lock().unwrap().move_down();
                }
                OverlayEffect::SessionPickerJump(jump) => self.session_picker_jump(jump),
                OverlayEffect::SessionPickerBackspace => self.session_picker_backspace(),
                OverlayEffect::SessionPickerPush(text) => self.session_picker_push(&text),
                OverlayEffect::SessionPickerRenameBegin => self.session_picker_rename_begin(),
                OverlayEffect::SessionPickerRenamePush(text) => {
                    self.session_picker_rename_push(&text);
                }
                OverlayEffect::SessionPickerRenameBackspace => {
                    self.session_picker_rename_backspace();
                }
                OverlayEffect::SessionPickerRenameCommit => self.session_picker_rename_commit(),
                OverlayEffect::SessionPickerRenameCancel => self.session_picker_rename_cancel(),
                OverlayEffect::SessionPickerDelete => self.session_picker_delete(),
                OverlayEffect::SessionPickerReattach => self.session_picker_reattach(),
                OverlayEffect::RecoveryOpen => self.recovery_open(),
                OverlayEffect::RecoveryClose => self.recovery.lock().unwrap().close(),
                OverlayEffect::RecoveryMoveUp => self.recovery.lock().unwrap().move_up(),
                OverlayEffect::RecoveryMoveDown => self.recovery.lock().unwrap().move_down(),
                OverlayEffect::RecoveryAccept => self.recovery_accept(),
                OverlayEffect::RecoveryDismiss => self.recovery_dismiss(),
            }
        }
    }

    pub(crate) fn record_fault(&mut self, fault: crate::recovery::PaneFault) -> bool {
        if !fault.blocking() {
            if let Ok(mut pill) = self.attach_pill.lock() {
                pill.notify(fault.to_string());
            }
            crate::ring::WINDOW.ring();
            return true;
        }
        let showing = self.overlay == Overlay::Recovery
            && self
                .recovery_fault
                .as_ref()
                .is_some_and(|shown| shown.same_as(&fault));
        let dismissed = self
            .recovery_dismissed
            .as_ref()
            .is_some_and(|gone| gone.same_as(&fault));
        if showing || dismissed {
            return false;
        }
        self.recovery_fault = Some(fault);
        self.dispatch_overlay(OverlayEvent::OpenRecovery);
        crate::ring::WINDOW.ring();
        true
    }

    pub(crate) fn resolve_fault(&mut self, pane: tear_types::PaneId) {
        if self
            .recovery_dismissed
            .as_ref()
            .is_some_and(|gone| gone.site().pane == pane)
        {
            self.recovery_dismissed = None;
        }
        if !self
            .recovery_fault
            .as_ref()
            .is_some_and(|fault| fault.site().pane == pane)
        {
            return;
        }
        self.recovery_fault = None;
        if self.overlay == Overlay::Recovery {
            self.dispatch_overlay(OverlayEvent::Key(OverlayKey {
                nav: None,
                key: modes::OverlayKeyClass::Escape,
                text: None,
                plain: true,
            }));
            self.recovery_dismissed = None;
        }
    }

    pub(crate) fn holds_back_reattach(&self, pane: tear_types::PaneId) -> bool {
        use crate::recovery::PaneFaultKind;
        [
            self.recovery_fault.as_ref(),
            self.recovery_dismissed.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|fault| {
            fault.site().pane == pane
                && matches!(
                    fault.kind(),
                    PaneFaultKind::SnapshotTooLarge | PaneFaultKind::AttachFailed
                )
        })
    }

    pub(crate) fn take_recovery_request(
        &mut self,
    ) -> Option<(crate::recovery::RecoveryAction, crate::recovery::PaneFault)> {
        self.recovery_request.take()
    }

    #[cfg(test)]
    pub(crate) fn headless(terminal: SharedTerminal) -> (TerminalRenderer, Self) {
        let mut renderer = TerminalRenderer::new(
            Arc::clone(&terminal),
            14.0,
            1.4,
            "monospace".into(),
            "monospace".into(),
            "monospace".into(),
            0.0,
            crate::config::CursorStyle::Block,
            false,
            500,
            wgpu::Color::BLACK,
            crate::terminal::Color::WHITE,
        );
        let config = crate::config::MadoConfig::default();
        let cursor_terminal = Arc::clone(&terminal);
        let mut engine = Self::attach_to_renderer(
            &mut renderer,
            InputEngineParams {
                terminal,
                pty: Box::new(|_: &[u8]| {}),
                resize: Box::new(|_: u16, _: u16| {}),
                shared: SharedUxState::fresh(),
                clipboard: Arc::new(hasami::MockClipboard::new()),
                keybinds: KeybindManager::with_mado_defaults(),
                behavior: UxBehavior::from(&config),
                links: config.links.clone(),
                cursor_keys_mode: Box::new(move || cursor_terminal.read().cursor_keys_mode()),
                default_font_size: 14.0,
                padding: 0.0,
                session_picker_bridge: None,
                suggest_attention: false,
            },
        );
        engine.set_pasteboard(crate::file_drop::no_pasteboard());
        (renderer, engine)
    }

    #[cfg(test)]
    pub(crate) fn recovery_fault(&self) -> Option<&crate::recovery::PaneFault> {
        self.recovery_fault.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn overlay(&self) -> Overlay {
        self.overlay
    }

    #[cfg(test)]
    pub(crate) fn recovery_menu(&self) -> Arc<Mutex<crate::recovery::RecoveryMenuState>> {
        Arc::clone(&self.recovery)
    }

    #[cfg(test)]
    pub(crate) fn overlay_key(&mut self, class: modes::OverlayKeyClass) {
        self.dispatch_overlay(OverlayEvent::Key(OverlayKey {
            nav: None,
            key: class,
            text: None,
            plain: true,
        }));
    }

    fn recovery_open(&mut self) {
        let Some(fault) = self.recovery_fault.as_ref() else {
            self.recovery.lock().unwrap().open(Vec::new(), true);
            return;
        };
        let actions = crate::recovery::actions_for(fault);
        let notice = fault.to_string();
        let mut menu = self.recovery.lock().unwrap();
        menu.open(actions, false);
        menu.notice = Some(notice);
    }

    fn recovery_dismiss(&mut self) {
        self.recovery.lock().unwrap().close();
        self.recovery_dismissed = self.recovery_fault.take();
    }

    fn recovery_accept(&mut self) {
        use crate::recovery::RecoveryAction;
        let chosen = self.recovery.lock().unwrap().selected_row().copied();
        self.recovery.lock().unwrap().close();
        let (Some(action), Some(fault)) = (chosen, self.recovery_fault.clone()) else {
            return;
        };
        match action {
            RecoveryAction::Dismiss => {
                self.recovery_dismissed = self.recovery_fault.take();
            }
            RecoveryAction::OpenSessionPicker => {
                self.dispatch_overlay(OverlayEvent::OpenSessionPicker);
            }
            RecoveryAction::Retry
            | RecoveryAction::SwitchToPrevious
            | RecoveryAction::KillSession => {
                self.recovery_request = Some((action, fault));
                crate::ring::WINDOW.ring();
            }
        }
    }

    fn picker_owns_pointer(&self) -> bool {
        matches!(
            self.overlay,
            Overlay::SessionPicker
                | Overlay::SessionRename
                | Overlay::DirPicker
                | Overlay::Recovery
        )
    }

    fn picker_select(&mut self, index: usize) {
        match self.overlay {
            Overlay::SessionPicker => {
                let mut sp = self.session_picker.lock().unwrap();
                if index < sp.results.len() {
                    sp.selected = index;
                }
            }
            Overlay::DirPicker => {
                let mut dp = self.dir_picker.lock().unwrap();
                if index < dp.results.len() {
                    dp.selected = index;
                }
            }
            Overlay::Recovery => {
                let mut menu = self.recovery.lock().unwrap();
                if index < menu.results.len() {
                    menu.selected = index;
                }
            }
            _ => {}
        }
    }

    fn picker_selected(&self) -> Option<(usize, usize)> {
        match self.overlay {
            Overlay::SessionPicker => {
                let sp = self.session_picker.lock().unwrap();
                Some((sp.selected, sp.results.len()))
            }
            Overlay::DirPicker => {
                let dp = self.dir_picker.lock().unwrap();
                Some((dp.selected, dp.results.len()))
            }
            Overlay::Recovery => {
                let menu = self.recovery.lock().unwrap();
                Some((menu.selected, menu.results.len()))
            }
            _ => None,
        }
    }

    fn picker_hover(&mut self, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let row = self.overlay_hits.lock().unwrap().row_at(x as f32, y as f32);
        if let Some(index) = row {
            self.picker_select(index);
        }
    }

    fn picker_step(&mut self, steps: i32) {
        let Some((selected, len)) = self.picker_selected() else {
            return;
        };
        if steps == 0 || len == 0 {
            return;
        }
        let target = (selected as i64 - i64::from(steps)).clamp(0, len as i64 - 1);
        self.picker_select(target as usize);
    }

    fn picker_click(&mut self, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let (row, inside) = {
            let hits = self.overlay_hits.lock().unwrap();
            (
                hits.row_at(x as f32, y as f32),
                hits.contains(x as f32, y as f32),
            )
        };
        let key = |class| OverlayKey {
            nav: None,
            key: class,
            text: None,
            plain: true,
        };
        match (self.overlay, row) {
            (Overlay::SessionPicker | Overlay::DirPicker | Overlay::Recovery, Some(index)) => {
                self.picker_select(index);
                self.dispatch_overlay(OverlayEvent::Key(key(modes::OverlayKeyClass::Enter)));
            }
            (_, None) if !inside => {
                self.dispatch_overlay(OverlayEvent::Key(key(modes::OverlayKeyClass::Escape)));
            }
            _ => {}
        }
    }

    /// Open the Ctrl-T dir picker: seed the list from the wadachi reader
    /// (top frecency dirs, empty query). Mirrors the session-picker open
    /// path so both pickers drive the shared [`crate::picker::state::FuzzyPicker`]
    /// identically — only the source differs.
    fn dir_picker_open(&mut self) {
        let rows = crate::dir_picker::DirPickerSource.list("", 0);
        self.dir_picker.lock().unwrap().open(rows, false);
    }

    /// Re-rank the dir list after a query edit through the wadachi reader.
    fn dir_picker_recompute(&mut self) {
        let query = self.dir_picker.lock().unwrap().query.clone();
        let rows = crate::dir_picker::DirPickerSource.list(&query, 0);
        self.dir_picker.lock().unwrap().set_results(rows);
    }

    fn dir_picker_push(&mut self, text: &str) {
        self.filter_type(text);
    }

    fn dir_picker_backspace(&mut self) {
        self.filter_edit(crate::picker::line::Edit::Rub, 1);
    }

    /// Open the Ctrl-S session picker: seed the list from the praça
    /// bridge (frecency-ranked, empty query). With no bridge
    /// (session-switching disabled) open it in the typed `disabled`
    /// state so the renderer shows a "switching disabled" hint and Enter
    /// is inert — mirroring the `switch_session` MCP tool's
    /// `switching-disabled` answer.
    fn session_picker_open(&mut self) {
        match self.session_picker_bridge.as_ref() {
            Some(bridge) => {
                let now = crate::auto_attach::now_unix_seconds();
                // Freshness nudge: ask every suggestion watcher whose data is
                // older than its pacing gap to re-poll RIGHT NOW — the board
                // the operator opens onto is being re-verified at this moment,
                // not whenever the next interval lands. Paced per-watcher, so
                // rapid Ctrl-S taps can never hammer an API.
                crate::suggest::request_board_refresh();
                let rows = bridge.list("", now);
                let footer = bridge.health_footer();
                {
                    let mut sp = self.session_picker.lock().unwrap();
                    sp.open(rows, false);
                    sp.footer = footer;
                    if self.behavior.picker_keys == crate::config::PickerKeys::Vim {
                        sp.notice = self.behavior.picker_flow.refused.first().cloned();
                    }
                }
                let opened = Instant::now();
                self.last_board_tick = opened
                    .checked_sub(BOARD_TICK)
                    .map(|t| t + OPEN_REFRESH_DELAY);
                self.board_shift_at = None;
            }
            None => {
                self.session_picker.lock().unwrap().open(Vec::new(), true);
            }
        }
    }

    /// Re-rank the session list after a query edit through the praça
    /// bridge. No-op (beyond keeping the typed empty list) when
    /// switching is disabled. Operator-initiated — clears the
    /// positional-stability stamp (they are looking at what they typed).
    fn session_picker_recompute(&mut self) {
        self.board_shift_at = None;
        self.session_picker_relist();
    }

    /// Re-list through the bridge without touching the stability stamp —
    /// the shared body of the operator-initiated recompute and the
    /// autonomous refresh.
    fn session_picker_jump(&mut self, jump: crate::picker::jump::PickerJump) {
        if !self.behavior.session_picker_jump_keys {
            return;
        }
        let page = self.overlay_hits.lock().unwrap().rows.len();
        let mut sp = self.session_picker.lock().unwrap();
        sp.selected = jump.target(sp.selected, sp.results.len(), page);
    }

    fn session_picker_relist(&mut self) {
        self.session_picker_reload(BoardPlacement::Top);
    }

    fn session_picker_reload(&self, placement: BoardPlacement) -> BoardShift {
        let Some(bridge) = self.session_picker_bridge.as_ref() else {
            return BoardShift::default();
        };
        let query = self.session_picker.lock().unwrap().query.clone();
        let now = crate::auto_attach::now_unix_seconds();
        let rows = if self.creating.is_some() {
            Self::create_rows(&query)
        } else {
            bridge.list(&query, now)
        };
        let footer = bridge.health_footer();
        let mut sp = self.session_picker.lock().unwrap();
        let prev_top = sp.results.first().map(|r| r.kind.clone());
        let vanished = match placement {
            BoardPlacement::Top => {
                sp.set_results(rows);
                false
            }
            BoardPlacement::FollowRow => sp.set_results_preserving(rows, |r| r.kind.clone()),
            BoardPlacement::HoldIndex => {
                sp.set_results_holding_position(rows);
                false
            }
        };
        sp.footer = footer;
        let top_changed = prev_top != sp.results.first().map(|r| r.kind.clone());
        BoardShift {
            vanished,
            top_changed,
        }
    }

    /// AUTONOMOUS whole-board refresh while the picker sits open + resting:
    /// reconcile the session registry (out-of-band spawns/deaths appear and
    /// vanish live, not just suggestions), re-list, and stamp the
    /// positional-stability window if the TOP row's identity changed —
    /// an Enter within the grace of such a shift is swallowed rather than
    /// firing at a row the operator never saw.
    fn session_picker_autorefresh(&mut self) {
        let Some(bridge) = self.session_picker_bridge.as_ref() else {
            return;
        };
        bridge.refresh(crate::auto_attach::now_unix_seconds());
        // Keep the cursor on its row by identity so the board can KEEP FLOWING
        // while the operator navigates the filtered set (drive across problems
        // live) — never yanking the highlight to the top on every re-list.
        let shift = self.session_picker_reload(BoardPlacement::FollowRow);
        // Stamp the positional-stability window when the operator's highlighted
        // row vanished (cursor clamped to a row they did not choose) or the top
        // row's identity changed — so a same-instant Enter is swallowed.
        if shift.vanished {
            self.row_lost_at = Some(Instant::now());
        }
        if shift.vanished || shift.top_changed {
            self.board_shift_at = Some(Instant::now());
        }
    }

    /// How deep the dock-attention path reads the ranked store to decide
    /// whether to alert. Only the top rows can ever produce a bounce, so this
    /// is the whole question this path asks.
    const CRITICAL_ALERT_SCAN: usize = 64;

    /// When the seen-latch is pruned.
    const CRITICAL_LATCH_CAP: usize = 4096;

    /// How deep the latch-hygiene prune reads.
    ///
    /// This used to be `usize::MAX` — the only unbounded ranked read left in
    /// the tree (every other call site is bounded: the picker over-fetches
    /// `suggest_max * 4` behind a generation memo, `board_json` clamps to 200).
    /// It cannot simply reuse [`CRITICAL_ALERT_SCAN`]: the prune drops every
    /// latched id it does NOT see, so a live Critical outside the read window
    /// would be forgotten and re-alert the next time it is observed — a
    /// spurious dock bounce for an incident the operator already saw.
    ///
    /// 512 is safe because urgency is the HIGH bits of the rank key
    /// (`izumi::store::effective_rank_key` shifts it left 20), so every
    /// Critical sorts above every non-Critical: reading 512 covers the top 64
    /// alert window eight times over, and 2.5× the prescribed store ceiling
    /// (`suggestions.max_entries = 200`, enforced by the store's own `gc`) —
    /// i.e. in the shipped configuration it reads the entire store, just
    /// without asking for an unbounded clone to get there.
    const CRITICAL_LATCH_SCAN: usize = 512;

    /// Ambient attention: on a store change, bounce the dock ONCE per newly-
    /// arrived Critical suggestion (an incident reaches the operator with the
    /// board closed). The first observation only seeds the latch — a warm
    /// restart's re-surfaced rows are old news, never a bounce. Accepted /
    /// snoozed / dismissed rows never alert (the offerability gate already
    /// filtered them out of the ranked read).
    fn notice_new_criticals(&mut self) {
        if !self.suggest_attention {
            return;
        }
        let store = crate::suggest::store();
        let now_ms = crate::auto_attach::now_unix_seconds().saturating_mul(1000);
        let criticals: Vec<crate::suggest::SuggestionId> = store
            .ranked_stored(Self::CRITICAL_ALERT_SCAN, now_ms)
            .into_iter()
            .filter(|st| {
                st.item.urgency == crate::suggest::Urgency::Critical
                    && matches!(st.state, crate::suggest::SuggestionState::Offered)
            })
            .map(|st| st.item.id)
            .collect();
        if !self.criticals_seeded {
            self.criticals_seeded = true;
            self.seen_criticals.extend(criticals);
            return;
        }
        let mut fresh = false;
        for id in criticals {
            if self.seen_criticals.insert(id) {
                fresh = true;
            }
        }
        if fresh {
            crate::platform::request_dock_attention();
        }
        // Latch hygiene: ids decay out of the store but accumulate here; keep
        // the set bounded without ever re-alerting a live id.
        if self.seen_criticals.len() > Self::CRITICAL_LATCH_CAP {
            let live: std::collections::HashSet<_> = store
                .ranked_stored(Self::CRITICAL_LATCH_SCAN, now_ms)
                .into_iter()
                .map(|st| st.item.id)
                .collect();
            self.seen_criticals.retain(|id| live.contains(id));
        }
    }

    /// Append typed text to the session-picker needle + re-rank.
    fn session_picker_push(&mut self, text: &str) {
        self.filter_type(text);
    }

    fn session_picker_backspace(&mut self) {
        self.filter_edit(crate::picker::line::Edit::Rub, 1);
    }

    /// The one-line rename echo shown on the picker notice line. Built by
    /// plain String composition (typed-emission house rule: no `format!()`).
    fn rename_echo(buf: &str) -> String {
        let mut s = String::from(crate::picker::card::RENAME_ECHO);
        s.push_str(buf);
        s
    }

    /// Ctrl-E: begin the inline rename. Seeds an empty buffer (an empty
    /// commit clears the custom name → reverts to the emoji identity) and
    /// echoes it on the notice line; the picker board stays visible. The
    /// rename target is resolved from the highlighted row at COMMIT (nav is
    /// inert in `Overlay::SessionRename`, so it stays put), keeping the
    /// generic `FuzzyPicker` free of any session id.
    fn session_picker_rename_begin(&mut self) {
        let seed = {
            let mut sp = self.session_picker.lock().unwrap();
            let seed = sp
                .selected_row()
                .filter(|_| self.behavior.picker_rename_prefill)
                .filter(|r| matches!(r.kind, crate::session_picker::RowKind::Switch(_)))
                .map(|r| crate::picker::card::session_name(&r.label))
                .unwrap_or_default();
            sp.notice = Some(Self::rename_echo(&seed));
            sp.rename_buffer = Some(seed.clone());
            seed
        };
        self.rename_cursor = seed.chars().count();
        self.publish_picker_mode();
    }

    fn session_picker_rename_push(&mut self, text: &str) {
        self.rename_edit(|line, _| line.type_text(text));
    }

    fn session_picker_rename_backspace(&mut self) {
        self.rename_edit(|line, register| {
            line.apply(crate::picker::line::Edit::Rub, 1, false, register);
        });
    }

    /// Enter: commit the rename buffer to the highlighted live session. The
    /// new name flows to the tear owner + the praça custom_name via the
    /// bridge; then drop the buffer + re-list so `display_name()` reflects it.
    /// Only `RowKind::Switch` rows (live sessions) are renamable — presets /
    /// suggestions are inert here.
    fn session_picker_rename_commit(&mut self) {
        use crate::session_picker::RowKind;
        if let Some(target) = self.rename_target.take() {
            let name = {
                let mut sp = self.session_picker.lock().unwrap();
                sp.notice = None;
                sp.rename_buffer.take()
            };
            self.rename_cursor = self.rename_cursor.saturating_sub(1);
            if let Some(name) = name {
                self.rename_recorded(target, name.trim());
            }
            return;
        }
        let (target, name) = {
            let mut sp = self.session_picker.lock().unwrap();
            let name = sp.rename_buffer.take();
            let target = sp.selected_row().and_then(|r| match &r.kind {
                RowKind::Switch(id) => Some(*id),
                _ => None,
            });
            sp.notice = None;
            (target, name)
        };
        if let (Some(session), Some(name), Some(bridge)) =
            (target, name, self.session_picker_bridge.as_ref())
        {
            let now = crate::auto_attach::now_unix_seconds();
            bridge.rename_session(session, name.trim(), now);
        }
        self.session_picker_recompute();
    }

    fn session_picker_reattach(&mut self) {
        use crate::session_picker::RowKind;
        let Some(bridge) = self.session_picker_bridge.as_ref() else {
            return;
        };
        let now = crate::auto_attach::now_unix_seconds();
        let selected = {
            let mut sp = self.session_picker.lock().unwrap();
            let kind = sp.selected_row().map(|r| r.kind.clone());
            sp.close();
            kind
        };
        match selected {
            Some(RowKind::Switch(session)) => {
                if !bridge.reattach(session, now) {
                    tracing::warn!(session = %session, "session reattach: session not found after resync");
                }
            }
            _ => bridge.refresh(now),
        }
    }

    /// Ctrl-D: delete what the highlighted row stands for, then re-list IN
    /// PLACE — the cursor holds its index, so it lands on the row that slid
    /// into the deleted one's place and a run of Ctrl-Ds walks down the list.
    ///
    /// * a live session (`Switch`) → [`SessionPickerBridge::delete_session`]:
    ///   killed, and scrubbed from the owner's registry and both praça stores.
    ///   If it is the session this window is SHOWING, the window moves on the
    ///   way it does when a session ends (next live pane, or it closes) — see
    ///   `gui_tear_attach::displayed_pane_fate`; the picker does not special-
    ///   case it.
    /// * a latent preset (`Instantiate`) → [`SessionPickerBridge::delete_preset`].
    /// * a suggestion or a create row is not a session: nothing to delete, and
    ///   the notice says so rather than doing nothing silently.
    ///
    /// No bridge (switching disabled) → inert, like every other picker verb.
    fn session_picker_delete(&mut self) {
        use crate::session_picker::RowKind;
        let Some(bridge) = self.session_picker_bridge.as_ref() else {
            return;
        };
        let (kind, label) = {
            let sp = self.session_picker.lock().unwrap();
            match sp.selected_row() {
                Some(row) => (row.kind.clone(), row.label.clone()),
                None => return,
            }
        };
        // (deleted?, the notice when it was not)
        let vim = self.edits_names();
        let (deleted, refusal) = match kind {
            RowKind::Suggestion(id) if vim => (
                crate::suggest::store().dismiss(id),
                "that suggestion has already gone",
            ),
            RowKind::Switch(session) => (
                bridge.delete_session(session),
                "could not delete that session — its tear backend did not answer",
            ),
            RowKind::Instantiate(def_id) => (
                bridge.delete_preset(def_id),
                "could not delete that preset — it is already gone",
            ),
            RowKind::Suggestion(_) | RowKind::Create(_) => {
                (false, "nothing to delete — that row is not a session")
            }
        };
        let notice = if deleted {
            let mut s = String::from("\u{2715} deleted ");
            s.push_str(&label);
            s
        } else {
            String::from(refusal)
        };
        if deleted && vim {
            self.changes.push(match kind {
                RowKind::Suggestion(id) => Change::Dismissed(id),
                _ => Change::Gone(label),
            });
        }
        // Re-list whatever the outcome: a refusal can still mean the row went
        // stale (a preset already deleted elsewhere), and the board must show
        // the world as it is now.
        self.session_picker_reload(BoardPlacement::HoldIndex);
        self.session_picker.lock().unwrap().notice = Some(notice);
    }

    /// Escape: discard the rename buffer, target unchanged.
    fn session_picker_rename_cancel(&mut self) {
        self.rename_target = None;
        let mut sp = self.session_picker.lock().unwrap();
        sp.rename_buffer = None;
        sp.notice = None;
    }

    /// Accept the highlighted session-picker row: **switch** to it if it's
    /// an existing live session, or **create + switch** if it's an emoji
    /// preset / a typed name. If nothing is highlighted but the operator
    /// typed a non-empty query, create a session named by that query
    /// (create-on-miss). Then close. Inert + just-closes when switching is
    /// disabled.
    fn session_picker_accept(&mut self) {
        use crate::session_picker::{CreateSpec, RowKind};

        // Positional stability: if an autonomous re-list swapped the TOP row
        // within the grace window and the operator is still resting there,
        // this Enter may be aimed at a row they never saw — swallow it (the
        // board is now stable; the next Enter fires normally).
        let resting = {
            let sp = self.session_picker.lock().unwrap();
            sp.open && sp.selected == 0
        };
        if resting
            && self
                .board_shift_at
                .take()
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300))
        {
            return;
        }

        let (chosen, query) = {
            let sp = self.session_picker.lock().unwrap();
            (sp.selected_row().map(|r| r.kind.clone()), sp.query.clone())
        };
        if let Some(bridge) = self.session_picker_bridge.as_ref() {
            let now = crate::auto_attach::now_unix_seconds();
            let ok = match chosen {
                Some(RowKind::Switch(session)) => bridge.switch_to(session),
                Some(RowKind::Instantiate(def_id)) => bridge.instantiate_and_switch(def_id, now),
                Some(RowKind::Suggestion(id)) => bridge.spawn_suggestion(id, now),
                Some(RowKind::Create(spec)) => bridge.create_and_switch(spec, now),
                // Nothing highlighted but a non-empty needle → create a
                // session named literally by the query (create-on-miss).
                None => {
                    let q = query.trim();
                    if q.is_empty() {
                        true
                    } else {
                        bridge.create_and_switch(CreateSpec::Named { name: q.to_owned() }, now)
                    }
                }
            };
            if !ok {
                // The target vanished between listing and Enter (resolved
                // upstream, session reaped, spawn failed). Tell the operator
                // ON the board and keep it open with a fresh list — a silent
                // close would read as "it worked".
                tracing::warn!(
                    "session picker: accept produced no switch (session reaped or spawn failed)"
                );
                // Reset-to-top re-list here (NOT the identity-preserving
                // autonomous refresh): a failed accept deliberately teleports
                // the cursor to row 0 and stamps the stability window below, so
                // a rapid second Enter can't fire at a row the operator never
                // aimed at. The live flow's cursor-preservation is for the
                // autonomous tick, not this operator-initiated failure path.
                self.session_picker_relist();
                // The re-list teleported the highlight back to row 0. If the
                // operator was mid-list, a rapid second Enter would fire at
                // the top row they never aimed at — stamp the stability
                // window so that Enter is swallowed (autorefresh only stamps
                // when the TOP row's identity changed, not a cursor move).
                if !resting {
                    self.board_shift_at = Some(Instant::now());
                }
                let mut sp = self.session_picker.lock().unwrap();
                if sp.open {
                    sp.notice = Some(String::from(
                        "could not start that — it may have just resolved",
                    ));
                }
                return;
            }
        }
        self.session_picker.lock().unwrap().close();
    }

    /// Paste the system clipboard into the PTY through the M0
    /// PasteGuard (`clipboard_store::sanitize_paste`): strips bytes
    /// that would break out of (or fake) bracketed-paste framing —
    /// without this, a clipboard containing ESC[201~ executes the
    /// rest of the paste as keystrokes (classic paste injection).
    fn paste(&mut self) {
        let offer = (self.pasteboard)();
        if let Some(crate::file_drop::Payload::Files(paths)) = offer {
            let paths = crate::file_drop::settle_files(paths, &std::env::temp_dir());
            self.drop_files(&paths);
            return;
        }
        if let Ok(text) = self.clipboard.paste_text() {
            if !text.is_empty() {
                self.write_paste(&text);
                return;
            }
        }
        let Some(image) = offer.or_else(|| self.provider_image()) else {
            self.show_attached(crate::attach_pill::Attached::Refused);
            return;
        };
        match crate::file_drop::land(image, &std::env::temp_dir()) {
            Ok(paths) => {
                self.drop_files(&paths);
            }
            Err(error) => {
                tracing::warn!(%error, "clipboard image could not be written");
                self.show_attached(crate::attach_pill::Attached::Refused);
            }
        }
    }

    fn show_attached(&self, what: crate::attach_pill::Attached) {
        if let Ok(mut pill) = self.attach_pill.lock() {
            pill.show(what);
        }
    }

    #[cfg(test)]
    fn pill_frame(&self) -> Option<crate::attach_pill::PillFrame> {
        self.attach_pill.lock().unwrap().frame(0.0)
    }

    fn provider_image(&self) -> Option<crate::file_drop::Payload> {
        let img = self.clipboard.paste_image().ok()?;
        match crate::clipboard_store::encode_clipboard_png(
            img.width as u32,
            img.height as u32,
            &img.rgba,
        ) {
            Ok(png) => Some(crate::file_drop::Payload::Image(
                crate::file_drop::ImageKind::Png,
                png,
            )),
            Err(error) => {
                tracing::warn!(%error, "clipboard image could not be encoded");
                None
            }
        }
    }

    #[cfg(test)]
    pub fn set_pasteboard(&mut self, reader: crate::file_drop::PasteboardReader) {
        self.pasteboard = reader;
    }

    /// Deliver OPERATOR INPUT bytes to the PTY: snap the viewport to
    /// the bottom first (you type, you're back at the prompt — the
    /// kitty/ghostty contract), then write. Output never moves the
    /// view (terminal.rs pins it to content); this is the ONE place
    /// the view returns to the live tail. Mouse reports and VT query
    /// answers deliberately do NOT route through here — they are not
    /// the operator asking to look at the prompt.
    fn write_key_input(&mut self, bytes: &[u8]) {
        // Typing replaces the selection (the bytes will change the
        // grid under it) and — on the PRIMARY screen — snaps the view
        // to the live tail. In a full-screen TUI the offset belongs
        // to the saved primary viewport; zeroing it there would
        // discard the operator's reading position for no reason
        // ('q' out of a pager used to land them at the prompt bottom
        // instead of where they were).
        // Typing also cancels any live drag — motion after the clear
        // must not resurrect the dead selection. (Machine contract:
        // `TypedInput` is effect-free; the matrix test pins it.)
        let step = self.pointer.on_event(PointerEvent::TypedInput);
        debug_assert!(
            step.effects.is_empty(),
            "TypedInput is effect-free by contract"
        );
        self.pointer = step.state;
        self.selection.lock().unwrap().clear();
        if !self.terminal.read().is_alternate_screen() {
            // Cancel any in-flight kinetic glide FIRST. `scroll_to_bottom`
            // only zeroes the offset; a coasting wheel/precise glide would
            // re-raise it on the very next `tick`, undoing the snap a frame
            // later — the view drifts back off the prompt the operator is
            // typing at. The snap and the glide encode the SAME intent
            // ("put me at the live tail"), so they are settled together;
            // zeroing the offset while leaving the driver running is the
            // contradiction that produced the drift.
            self.scroll.stop();
            self.terminal.write().scroll_to_bottom();
        }
        self.metrics.input_written();
        self.pty.write(bytes);
    }

    /// The ONE guarded paste write: PasteGuard sanitization +
    /// bracketed framing. Every path that delivers clipboard bytes
    /// to the PTY routes through here.
    fn write_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let bracketed = self.terminal.read().bracketed_paste();
        let safe = crate::clipboard_store::sanitize_paste(text, bracketed);
        if safe.is_empty() {
            return;
        }
        // Paste is operator input — snap to the live tail like a
        // keystroke would.
        self.terminal.write().scroll_to_bottom();
        if bracketed {
            let mut framed = Vec::with_capacity(safe.len() + 12);
            framed.extend_from_slice(b"\x1b[200~");
            framed.extend_from_slice(&safe);
            framed.extend_from_slice(b"\x1b[201~");
            self.pty.write(&framed);
        } else {
            self.pty.write(&safe);
        }
    }

    // ── Mouse handling ───────────────────────────────────────────

    /// Pixel coords → clamped 0-based cell coords, plus the terminal
    /// mouse state — the prologue every mouse arm shared. Mouse
    /// coords are PHYSICAL pixels; padding is a logical config value
    /// — scale before subtracting or clicks land up to half a cell
    /// off on HiDPI.
    fn mouse_cell(
        &self,
        x: f64,
        y: f64,
        metrics: &dyn FontZoomTarget,
    ) -> (usize, usize, MouseMode, bool) {
        let cw = metrics.cell_width();
        let ch = metrics.cell_height();
        let pad_phys = self.padding * metrics.scale_factor();
        let col = ((x as f32 - pad_phys) / cw).max(0.0) as usize;
        let row = ((y as f32 - pad_phys - metrics.grid_inset_top()) / ch).max(0.0) as usize;
        let (mouse_mode, sgr, term_cols, term_rows) = {
            let term = self.terminal.read();
            (
                term.mouse_mode(),
                term.sgr_mouse(),
                term.cols(),
                term.rows(),
            )
        };
        (
            col.min(term_cols.saturating_sub(1)),
            row.min(term_rows.saturating_sub(1)),
            mouse_mode,
            sgr,
        )
    }

    fn reveal_mouse(&mut self) -> Option<bool> {
        let was_hidden = !self.mouse_visible;
        self.mouse_visible = true;
        let show_cursor = self.behavior.mouse_hide_while_typing && was_hidden;
        show_cursor.then_some(true)
    }

    fn set_chrome_hover(&mut self, hover: Option<madori::ChromeButton>) {
        *self.chrome_hover.lock().unwrap() = hover;
    }

    pub fn on_pointer_left(&mut self) -> EventOutcome {
        self.set_chrome_hover(None);
        EventOutcome::ignored()
    }

    fn on_chrome_button(
        &mut self,
        button: MouseButton,
        pressed: bool,
        x: f64,
        y: f64,
        metrics: &dyn FontZoomTarget,
    ) -> Option<EventOutcome> {
        use madori::{WindowOp, WindowRegion};
        let layout = metrics.chrome_layout()?;
        #[allow(clippy::cast_possible_truncation)]
        let region = layout.hit_test(x as f32, y as f32);
        let with_op = |op: WindowOp| EventOutcome {
            window_op: Some(op),
            ..EventOutcome::consumed()
        };
        if !pressed {
            if button == MouseButton::Left
                && let Some(armed) = self.chrome_press.take()
            {
                return Some(if region == WindowRegion::Button(armed) {
                    with_op(crate::window_chrome::button_op(armed))
                } else {
                    EventOutcome::consumed()
                });
            }
            let terminal_owns_the_release = !matches!(self.pointer, Pointer::Up);
            return (region != WindowRegion::Interior && !terminal_owns_the_release)
                .then(EventOutcome::consumed);
        }
        match (region, button) {
            (WindowRegion::Interior, _) => None,
            (WindowRegion::Edge(edge), MouseButton::Left) => Some(with_op(WindowOp::Resize(edge))),
            (WindowRegion::Band, MouseButton::Left) => {
                let now = Instant::now();
                let double = self.last_band_press.is_some_and(|at| {
                    now.duration_since(at).as_millis() < crate::window_chrome::DOUBLE_CLICK_MS
                });
                self.last_band_press = (!double).then_some(now);
                Some(with_op(if double {
                    WindowOp::ToggleMaximize
                } else {
                    WindowOp::Drag
                }))
            }
            (WindowRegion::Band, MouseButton::Right) =>
            {
                #[allow(clippy::cast_possible_truncation)]
                Some(with_op(WindowOp::ShowMenu {
                    x: x as i32,
                    y: y as i32,
                }))
            }
            (WindowRegion::Button(armed), MouseButton::Left) => {
                self.chrome_press = Some(armed);
                Some(EventOutcome::consumed())
            }
            _ => Some(EventOutcome::consumed()),
        }
    }

    fn on_chrome_motion(
        &mut self,
        x: f64,
        y: f64,
        metrics: &dyn FontZoomTarget,
    ) -> Option<EventOutcome> {
        use madori::WindowRegion;
        let layout = metrics.chrome_layout()?;
        if !matches!(self.pointer, Pointer::Up) || self.active_drag.is_some() {
            self.set_chrome_hover(None);
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let region = layout.hit_test(x as f32, y as f32);
        if region == WindowRegion::Interior {
            self.set_chrome_hover(None);
            return None;
        }
        self.set_chrome_hover(match region {
            WindowRegion::Button(button) => Some(button),
            _ => None,
        });
        let vis = self.reveal_mouse();
        let shape = crate::window_chrome::region_pointer_shape(region);
        let mut outcome = EventOutcome::consumed().with_cursor_visibility(vis);
        outcome.set_pointer_shape = (shape != self.pointer_shape).then(|| {
            self.pointer_shape = shape;
            shape
        });
        Some(outcome)
    }

    /// Mouse button press/release: PTY forwarding when the app
    /// tracks the mouse (ALL buttons + modifier bits — M1 closes the
    /// pre-M1 left-only gap), else selection (click / double-click
    /// word / triple-click line, copy-on-select, Cmd+click URL open).
    ///
    /// Left-button routing is decided by the pointer machine
    /// (`ux::modes::Pointer`): `route_left_press` is the ONE place
    /// the forward-vs-terminal-side split lives, and the shift
    /// bypass rides INSIDE the machine state — release/motion arms
    /// consume it as a transition guard, not as a flag read here.
    /// Shift is the operator's escape hatch (xterm/kitty/ghostty
    /// convention): shift+click bypasses tracking and selects text
    /// terminal-side — without it, selection is impossible inside
    /// vim/tmux/htop (hunt finding 2026-06-11).
    pub fn on_mouse_button(
        &mut self,
        button: MouseButton,
        pressed: bool,
        x: f64,
        y: f64,
        modifiers: Modifiers,
        metrics: &dyn FontZoomTarget,
    ) -> EventOutcome {
        self.last_mouse_pos = (x, y);
        self.last_mods = modifiers;
        if let Some(outcome) = self.on_chrome_button(button, pressed, x, y, metrics) {
            return outcome;
        }
        if self.picker_owns_pointer() {
            if button == MouseButton::Left && pressed {
                self.picker_click(x, y);
            }
            return EventOutcome::consumed();
        }

        if button == MouseButton::Left {
            if let Some(outcome) = self.on_panel_button(pressed, x, y, modifiers, metrics) {
                return outcome;
            }
        }
        self.on_button_under_panels(button, pressed, x, y, modifiers, metrics)
    }

    fn on_button_under_panels(
        &mut self,
        button: MouseButton,
        pressed: bool,
        x: f64,
        y: f64,
        modifiers: Modifiers,
        metrics: &dyn FontZoomTarget,
    ) -> EventOutcome {
        // ── Floating browser surfaces claim the Left pointer before the grid.
        // Guarded: hit_test on an empty stack is None, so the terminal path is
        // untouched until a surface exists. ──
        if button == MouseButton::Left {
            #[allow(clippy::cast_possible_truncation)]
            let (fx, fy) = (x as f32, y as f32);
            if pressed {
                if let Some(id) = self.float.hit_test(fx, fy) {
                    self.float.raise(id);
                    if let Some(surf) = self.float.get(id) {
                        // Title-bar band → begin a drag; body → focus/raise only.
                        if fy <= surf.rect.y + Self::FLOAT_TITLE_BAR_PX {
                            self.active_drag = Some((id, (fx - surf.rect.x, fy - surf.rect.y)));
                        }
                    }
                    self.publish_float_panels();
                    return EventOutcome::consumed();
                }
            } else if let Some((id, _)) = self.active_drag.take() {
                // Release over a snap zone commits the snap; else the free
                // position set during the drag stands.
                if let mado::float::SnapAction::Commit(rect) = self.snap.resolve(
                    (fx, fy),
                    self.last_viewport,
                    self.last_viewport,
                    mado::float::DragPhase::Released,
                ) {
                    self.float
                        .set_rect(id, rect, mado::float::RectProvenance::Snapped);
                }
                self.publish_float_panels();
                return EventOutcome::consumed();
            }
        }

        let (col, row, mouse_mode, sgr) = self.mouse_cell(x, y, metrics);
        let tracking_on = mouse_mode != MouseMode::Off;
        let shift_local = modifiers.shift && !self.behavior.mouse_shift_capture;

        if button == MouseButton::Left {
            if pressed && self.links.modifier_held(modifiers) {
                if let Some(link) = self.link_at(row, col) {
                    self.link_press = Some(link.target);
                    return EventOutcome::consumed();
                }
            }
            if !pressed {
                if let Some(pressed_target) = self.link_press.take() {
                    if self
                        .link_at(row, col)
                        .is_some_and(|l| l.target == pressed_target)
                    {
                        self.open_link_target(&pressed_target);
                    }
                    return EventOutcome::consumed();
                }
            }
            let event = if pressed {
                PointerEvent::LeftPress(match modes::route_left_press(tracking_on, shift_local) {
                    modes::PressRouting::Forward => PressRoute::Forward,
                    modes::PressRouting::Select { bypass } => PressRoute::Select {
                        bypass,
                        plan: self.classify_selection_press(row, col, modifiers),
                    },
                })
            } else {
                // Release routing is STATE-DERIVED in the pointer FSM
                // now (copy-on-release regression, 2026-06-12) — the
                // event carries no tracking facts. A forwarded press
                // releases to the app (ForwardedPress state); every
                // drag-ending state commits the selection.
                PointerEvent::LeftRelease
            };
            let step = self.pointer.on_event(event);
            self.pointer = step.state;
            for effect in step.effects {
                self.run_pointer_effect(effect, col, row, modifiers, sgr);
            }
            return EventOutcome::consumed();
        }

        // Middle/right forwarding when tracking is active (same
        // guard the machine's press routing applies to Left). The
        // unified engine forwards all three buttons with real
        // modifier bits (Shift 4 / Meta 8 / Ctrl 16).
        if tracking_on && !shift_local {
            let report = MouseReport {
                kind: if pressed {
                    MouseReportKind::Press
                } else {
                    MouseReportKind::Release
                },
                button: match button {
                    MouseButton::Left => MouseReportButton::Left,
                    MouseButton::Middle => MouseReportButton::Middle,
                    MouseButton::Right => MouseReportButton::Right,
                },
                col: col + 1,
                row: row + 1,
                mods: MouseMods::from(modifiers),
            };
            self.pty.write(&report.encode(sgr));
            return EventOutcome::consumed();
        }

        // Middle-click pastes (kitty wires it to paste-from-selection
        // on every platform; macOS has no primary selection so the
        // clipboard is the source). Same PasteGuard path as the
        // keyboard action.
        if button == MouseButton::Middle && pressed {
            let pasted = self.clipboard.paste_text().ok();
            if let Some(text) = pasted {
                self.write_paste(&text);
            }
        }
        EventOutcome::consumed()
    }

    /// The impure half of a terminal-side left press: multi-click
    /// cadence + content-anchor capture, resolved into a typed
    /// [`PressPlan`] the pointer machine consumes. Runs ONLY when
    /// the press routed terminal-side — a forwarded press must not
    /// advance the click cadence (pre-FSM contract: the forward
    /// block returned before the cadence update).
    fn classify_selection_press(
        &mut self,
        row: usize,
        col: usize,
        modifiers: Modifiers,
    ) -> PressPlan {
        // Shift+click EXTENDS an existing selection to the click
        // point (xterm/kitty/ghostty convention) and keeps dragging
        // from the surviving start anchor. An extension is not a
        // multi-click: the cadence state stays untouched. No
        // existing selection → nothing to extend — fall through to
        // the plain click path below.
        if modifiers.shift {
            let existing = self.selection.lock().unwrap().anchors();
            if let Some((start, _)) = existing {
                if let Some(click) = self.terminal.read().selection_anchor_at(row, col) {
                    return PressPlan::Extend { start, click };
                }
                return PressPlan::Unanchored;
            }
        }

        let now = Instant::now();
        let same_pos = self.last_click_pos.row == row && self.last_click_pos.col == col;
        let quick = now.duration_since(self.last_click_time).as_millis() < 400;
        if same_pos && quick {
            self.click_count = (self.click_count + 1).min(3);
        } else {
            self.click_count = 1;
        }
        self.last_click_time = now;
        self.last_click_pos = CellPos { row, col };

        match self.click_count {
            // Double-click: select word; the snapped word is the drag
            // origin every word-drag union keeps fully selected.
            2 => self
                .word_span_at(row, col)
                .map_or(PressPlan::Unanchored, |span| PressPlan::Word { span }),
            // Triple-click: select entire (physical) line.
            3 => self
                .line_span_at(row)
                .map_or(PressPlan::Unanchored, |span| PressPlan::Line { span }),
            _ => self
                .terminal
                .read()
                .selection_anchor_at(row, col)
                .map_or(PressPlan::Unanchored, |anchor| PressPlan::Char { anchor }),
        }
    }

    /// Execute one typed pointer effect at the event's cell coords.
    /// Pure decisions live in the machine (`ux::modes`); this is the
    /// I/O edge: PTY reports through the [`PtySink`], selection
    /// mutation, the release ritual (finish / copy-on-select / URL
    /// open).
    fn run_pointer_effect(
        &mut self,
        effect: PointerEffect,
        col: usize,
        row: usize,
        modifiers: Modifiers,
        sgr: bool,
    ) {
        match effect {
            PointerEffect::ForwardPress | PointerEffect::ForwardRelease => {
                let report = MouseReport {
                    kind: if matches!(effect, PointerEffect::ForwardPress) {
                        MouseReportKind::Press
                    } else {
                        MouseReportKind::Release
                    },
                    button: MouseReportButton::Left,
                    col: col + 1,
                    row: row + 1,
                    mods: MouseMods::from(modifiers),
                };
                self.pty.write(&report.encode(sgr));
            }
            // The machine emits ForwardMotion only under SGR (the
            // pre-FSM motion path never encoded non-SGR motion).
            PointerEffect::ForwardMotion { button_down } => {
                let report = MouseReport {
                    kind: MouseReportKind::Motion,
                    button: if button_down {
                        MouseReportButton::Left
                    } else {
                        MouseReportButton::None
                    },
                    col: col + 1,
                    row: row + 1,
                    // ★ THE REAL BITS. This was `MouseMods::NONE` with
                    // `modifiers` in scope and used by the Press/Release arms
                    // ten lines up. `mouse_report.rs` states the contract the
                    // lift was meant to close — "modifier bits add to the
                    // button byte" — so Ctrl+drag under SGR-1006 emitted
                    // press with the ctrl bit and then MOTION WITHOUT IT, and
                    // vim/tmux/htop saw the modifier vanish mid-gesture.
                    mods: MouseMods::from(modifiers),
                };
                self.pty.write(&report.encode(true));
            }
            PointerEffect::StartSelection(anchor) => {
                self.selection.lock().unwrap().start(anchor);
            }
            PointerEffect::SetSpan(a, b) => {
                self.selection.lock().unwrap().set_span(a, b);
            }
            PointerEffect::UpdateDrag { mode, origin } => {
                self.update_drag(mode, origin, row, col);
            }
            PointerEffect::CompleteOrphanedDrag => {
                // Copy-on-release RECOVERY (operator report 2026-06-12):
                // a release the adapter dropped (e.g. an early-return-
                // on-title drain) left this drag's highlight live. A new
                // press is landing — commit the orphaned selection to
                // the clipboard FIRST (same muscle-memory copy the
                // release would have done), then let the press's own
                // effects run. No `finish()` (the drag is abandoned by
                // the incoming press), no URL-open (that's release-only
                // single-click semantics).
                self.copy_live_selection_if_enabled();
            }
            PointerEffect::SelectionRelease => {
                // A zero-length single click leaves the selection empty
                // (`finish()` → None); a drag leaves a committed span. The
                // emptiness AFTER finish is how we tell a plain click (which
                // may open a link) from a text-selecting drag (which must
                // NOT open one — that would hijack selection).
                let mut plain_click = false;
                if self.click_count == 1 {
                    self.selection.lock().unwrap().finish();
                    plain_click = self.selection.lock().unwrap().anchors().is_none();
                }
                // Muscle-memory contract: the highlight goes straight
                // to the clipboard on release for EVERY selection
                // shape — drag, double-click word, triple-click line
                // (word/line used to be excluded by the click_count
                // gate).
                self.copy_live_selection_if_enabled();
                // Lift-to-copy: the highlight is now on the clipboard, so drop
                // it — lifting the mouse both COPIES and UNHIGHLIGHTS, and no
                // click is ever needed to copy. Gated on `copy_on_select`
                // (something was auto-copied) AND `deselect_on_copy` (default
                // on), so the copy-keeps-highlight behavior stays available via
                // config, and the bare/copy-off tier keeps the selection live
                // for a manual Cmd+C. `plain_click` was already read above, so
                // clearing here never affects the link-open decision below; an
                // empty (plain-click) selection clears as a harmless no-op.
                if self.behavior.copy_on_select && self.behavior.deselect_on_copy {
                    self.selection.lock().unwrap().clear();
                }
                if self.click_count == 1 {
                    // Open a clickable link on release — single-click only
                    // (word/line selection has click_count != 1, skipped).
                    // A plain (no-drag) click opens when `links.open_on_click`
                    // is set; the legacy Cmd+click (macOS) / Ctrl+click
                    // (Linux) affordance still works whenever links are
                    // enabled. Never on a drag (would hijack text selection).
                    let modified = self.links.modifier_held(modifiers);
                    let want_open =
                        (plain_click && self.links.open_on_click && self.links.enabled) || modified;
                    if want_open {
                        self.try_open_link_at(row, col);
                    }
                }
            }
        }
    }

    // ── Selection helpers (anchor capture + drag FSM) ────────────

    /// Extract the active selection's text through the soft-wrap-
    /// aware content walk. The ONE copy surface — `Action::Copy` and
    /// `copy_on_select` both route here.
    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection.lock().unwrap().anchors()?;
        self.terminal.read().extract_selection_text(a, b)
    }

    /// Put the live selection on the system clipboard — the EXPLICIT
    /// copy, ungated by `copy_on_select` (that knob governs the
    /// mouse-release ritual below, never a deliberate action).
    /// `Action::Copy` and `Action::CopyLastCommandOutput` both call
    /// THIS; there is no second clipboard write for a selection, so
    /// clipboard provider, extraction rules and OSC-52 behaviour
    /// cannot diverge between them.
    ///
    /// Returns whether anything was copied — `false` when there is no
    /// selection, when its anchors no longer resolve (content evicted /
    /// screen switched), which `selected_text` reports as `None` rather
    /// than as stale coordinates, **or when the clipboard write itself
    /// failed**.
    ///
    /// That last case used to be `let _ = …; true`: a provider error was
    /// discarded and reported as a successful copy, silently, so an
    /// operator whose clipboard was unavailable (no pasteboard on a
    /// headless session, a Wayland provider that lost its seat) got the
    /// success path — no log, no visual difference — and pasted stale
    /// content. `side_effects.rs` warns on the identical call, so the
    /// silence here was an oversight rather than house style.
    fn copy_selection(&self) -> bool {
        match self.selected_text() {
            Some(text) => self.write_clipboard(&text, "selection"),
            None => false,
        }
    }

    /// THE clipboard write for the engine — every copy path goes through
    /// it so a provider failure can never again be reported as success.
    /// Returns whether the text actually reached the clipboard.
    fn write_clipboard(&self, text: &str, what: &str) -> bool {
        match self.clipboard.copy_text(text) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, what, "clipboard write failed");
                false
            }
        }
    }

    /// Select the previous command's output and copy it.
    ///
    /// Reads the OSC 133 zone (`C` mark → the `A` that opens the next
    /// prompt) out of the terminal's own mark history, turns it into a
    /// committed [`Selection`] so the operator SEES what landed on the
    /// clipboard, then hands off to [`Self::copy_selection`].
    ///
    /// Every way this can fail to produce a zone is a **no-op**, never
    /// an error and never a partial copy:
    ///
    /// * **no marks yet** (fresh session, or the shell integration was
    ///   never sourced) — `last_command_zone` returns `None`;
    /// * **no output** — `command_output_rows` returns `None` rather
    ///   than a one-row span that would copy the next prompt line;
    /// * **scrolled out of the retained scrollback** — the mark itself
    ///   is gone (`PromptHistory::shift_on_evict` drops marks whose
    ///   row would go negative), so there is no zone to resolve; and
    ///   if a surviving mark's row no longer anchors, the capture
    ///   below returns `None` and the existing selection is left
    ///   untouched;
    /// * **alternate screen** — a full-screen TUI owns the viewport
    ///   and OSC 133 is not recorded there, so the newest zone
    ///   describes rows of the primary grid that are not on screen.
    ///
    /// Returns whether text reached the clipboard.
    fn copy_last_command_output(&mut self) -> bool {
        let Some((a, b)) = self.last_command_output_span() else {
            tracing::debug!("copy_last_command_output: no command-output zone to copy");
            return false;
        };
        self.selection.lock().unwrap().set_span(a, b);
        self.copy_selection()
    }

    /// Anchors for the previous command's output rows.
    ///
    /// **Why this borrows the scroll offset.** Prompt marks address
    /// ABSOLUTE grid rows; `Terminal::selection_anchor_at` addresses
    /// VIEWPORT rows (`abs = scrollback_len - scroll_offset + row`),
    /// and it is the only public way to mint an anchor. When the zone
    /// starts above the current view — the normal case, since a
    /// command worth copying is one whose output scrolled — the
    /// viewport row would be negative and there is no call to make.
    /// So the capture runs with the viewport parked at the top, where
    /// `scroll_offset == scrollback_len` makes viewport rows and
    /// absolute rows the same number, and restores the offset exactly.
    /// The whole round trip happens under ONE write lock, so no
    /// renderer or reconciler can observe the intermediate scroll.
    ///
    /// This is the one seam that would collapse to two lines if
    /// `Terminal` exposed an absolute-row anchor
    /// (`selection_anchor_at_abs(abs_row, col)`, four lines against
    /// the private `Grid::cell_anchor_at` it already calls) — that
    /// belongs in `terminal.rs`, which this change does not own.
    fn last_command_output_span(&self) -> Option<(SelectionAnchor, SelectionAnchor)> {
        let mut term = self.terminal.write();
        // Marks are recorded on the primary grid only; anchors capture
        // against whichever grid is active. Refuse rather than mint an
        // alternate-screen anchor for a primary-screen row.
        if term.is_alternate_screen() {
            return None;
        }
        let live_row = term.scrollback_total() + term.cursor().row;
        // `usize::MAX` = "the most recent zone", with no row filter —
        // the operator asked for the LAST command, not for whatever is
        // above the caret.
        let zone = term.prompt_marks().last_command_zone(usize::MAX)?;
        let rows = crate::selection::command_output_rows(&zone, live_row)?;
        let last_col = term.cols().saturating_sub(1);

        let saved = term.scroll_offset();
        term.scroll_to_top();
        let span = term
            .selection_anchor_at(rows.first, 0)
            .zip(term.selection_anchor_at(rows.last, last_col));
        term.scroll_to_bottom();
        term.scroll_up(saved);
        debug_assert_eq!(
            term.scroll_offset(),
            saved,
            "scroll offset must be restored"
        );
        span
    }

    /// Commit the currently-live selection to the system clipboard
    /// when `copy_on_select` is enabled. The shared muscle-memory copy
    /// the `SelectionRelease` ritual and the `CompleteOrphanedDrag`
    /// recovery both route through, so a release dropped upstream still
    /// lands the highlight on the clipboard at the next press.
    fn copy_live_selection_if_enabled(&self) {
        let release_copy = self
            .behavior
            .copy_on_select
            .then(|| self.selected_text())
            .flatten();
        if let Some(text) = release_copy {
            self.write_clipboard(&text, "copy-on-select");
        }
    }

    /// Capture anchors for both endpoints of a viewport span.
    fn capture_span(
        &self,
        start: CellPos,
        end: CellPos,
    ) -> Option<(SelectionAnchor, SelectionAnchor)> {
        let term = self.terminal.read();
        term.selection_anchor_at(start.row, start.col)
            .zip(term.selection_anchor_at(end.row, end.col))
    }

    /// The anchored span of the word under a viewport cell.
    fn word_span_at(&self, row: usize, col: usize) -> Option<(SelectionAnchor, SelectionAnchor)> {
        let (rows, cols_count) = self.rows_snapshot();
        let (c0, c1) = crate::selection::word_bounds_in_row(
            CellPos { row, col },
            &rows,
            cols_count,
            // The operator knob, not "" — a hard-coded empty set left
            // config.selection.word_chars dead (M3 review 2026-06-12).
            &self.behavior.word_chars,
        );
        self.capture_span(CellPos { row, col: c0 }, CellPos { row, col: c1 })
    }

    /// The anchored span of the full physical row under a viewport row.
    fn line_span_at(&self, row: usize) -> Option<(SelectionAnchor, SelectionAnchor)> {
        let cols_count = self.terminal.read().cols();
        self.capture_span(
            CellPos { row, col: 0 },
            CellPos {
                row,
                col: cols_count.saturating_sub(1),
            },
        )
    }

    /// One motion tick of the live drag. Char drags move the end
    /// anchor; word/line drags snap the pointer to its unit and
    /// re-span to the UNION of the origin unit and the pointer unit
    /// (both ends snapped — the kitty/ghostty extend contract).
    fn update_drag(
        &mut self,
        mode: DragMode,
        origin: (SelectionAnchor, SelectionAnchor),
        row: usize,
        col: usize,
    ) {
        match mode {
            DragMode::Char => {
                if let Some(end) = self.terminal.read().selection_anchor_at(row, col) {
                    self.selection.lock().unwrap().update(end);
                }
            }
            DragMode::Word => {
                if let Some(pointer) = self.word_span_at(row, col) {
                    self.extend_to_union(origin, pointer);
                }
            }
            DragMode::Line => {
                if let Some(pointer) = self.line_span_at(row) {
                    self.extend_to_union(origin, pointer);
                }
            }
        }
    }

    /// Re-span the selection to cover both the origin unit and the
    /// pointer unit. Anchor order is unknowable without resolution,
    /// so all four endpoints resolve against the current grid and
    /// the extremes win; an unresolvable endpoint (content evicted
    /// mid-drag) skips the tick — the reconciler decides whether the
    /// selection as a whole is dead.
    fn extend_to_union(
        &mut self,
        origin: (SelectionAnchor, SelectionAnchor),
        pointer: (SelectionAnchor, SelectionAnchor),
    ) {
        let resolved = {
            let term = self.terminal.read();
            [origin.0, origin.1, pointer.0, pointer.1]
                .into_iter()
                .map(|a| term.resolve_selection_anchor(a).map(|pos| (pos, a)))
                .collect::<Option<Vec<_>>>()
        };
        let Some(cands) = resolved else { return };
        let start = cands
            .iter()
            .min_by_key(|(pos, _)| *pos)
            .expect("4 candidates")
            .1;
        let end = cands
            .iter()
            .max_by_key(|(pos, _)| *pos)
            .expect("4 candidates")
            .1;
        self.selection.lock().unwrap().set_span(start, end);
    }

    /// Pointer motion: PTY motion forwarding under 1002/1003, else
    /// selection drag update. Restores the pointer hidden by
    /// `mouse_hide_while_typing`.
    pub fn on_mouse_moved(&mut self, x: f64, y: f64, metrics: &dyn FontZoomTarget) -> EventOutcome {
        self.last_mouse_pos = (x, y);
        if let Some(outcome) = self.on_chrome_motion(x, y, metrics) {
            return outcome;
        }
        if self.picker_owns_pointer() {
            self.picker_hover(x, y);
            return EventOutcome::consumed();
        }

        if let Some(outcome) = self.on_panel_motion(x, y) {
            return outcome;
        }

        // ── Drag a floating browser surface. Guarded: no active drag ⇒ the
        // terminal motion path runs unchanged. ──
        if let Some((id, offset)) = self.active_drag {
            #[allow(clippy::cast_possible_truncation)]
            let (fx, fy) = (x as f32, y as f32);
            if let Some(surf) = self.float.get(id) {
                use mado::float::RectExt;
                let r = egaku::Rect::new(
                    fx - offset.0,
                    fy - offset.1,
                    surf.rect.width,
                    surf.rect.height,
                )
                .clamp_within(self.last_viewport);
                self.float
                    .set_rect(id, r, mado::float::RectProvenance::FreeDragged);
            }
            self.publish_float_panels();
            return EventOutcome::consumed();
        }

        let vis = self.reveal_mouse();

        let (col, row, mouse_mode, sgr) = self.mouse_cell(x, y, metrics);

        // Motion routing is structural in the pointer machine:
        // forwarding with the spec-correct code — 1002 (ButtonEvent)
        // only while a button is held; 1003 (AnyEvent) always, hover
        // motion carrying the no-button code (35), never a
        // fabricated left-drag (32) — from tracked, un-bypassed
        // states; one drag tick ONLY from `Selecting` (gated by the
        // machine, not by selection liveness — a committed shift-
        // extended span is `Selected` yet still dragging). The
        // button bit derives from the state, so it cannot desync
        // from the drag lifecycle.
        let step = self.pointer.on_event(PointerEvent::Motion {
            mode: mouse_mode,
            sgr,
        });
        self.pointer = step.state;
        for effect in step.effects {
            self.run_pointer_effect(effect, col, row, self.last_mods, sgr);
        }

        // Clickable-link hover: request the hand/`Pointer` cursor over a link
        // cell when `links.pointer_cursor` is set, else the platform default.
        // `None` leaves the cursor unchanged. The typed shape rides on the
        // outcome; OS application awaits a madori cursor-icon channel (see
        // `ux::outcome` + the OSC 22 pointer-shape precedent).
        let pointer_shape = self.refresh_hover(row, col);

        let mut outcome = EventOutcome::consumed().with_cursor_visibility(vis);
        outcome.set_pointer_shape = pointer_shape;
        outcome
    }

    /// Wheel / trackpad scroll. Snapshots the live terminal context, asks the
    /// scroll system ([`ScrollSystem`]) what to do, and executes the typed
    /// [`ScrollAction`]. The decision (wheel-vs-trackpad, momentum, the
    /// precise pixel accumulator, forwarding, alt-scroll) lives entirely in
    /// the system; this is the I/O edge — PTY writes and the viewport scroll.
    pub fn on_mouse_scroll(
        &mut self,
        gesture: ScrollGesture,
        metrics: &dyn FontZoomTarget,
    ) -> EventOutcome {
        if self.picker_owns_pointer() {
            let steps = self
                .picker_wheel
                .feed(gesture, f64::from(metrics.cell_height()));
            self.picker_step(steps);
            return EventOutcome::consumed();
        }
        // Re-feed the policy so `behavior` stays the single source of truth
        // (cheap — `ScrollConfig` is `Copy`); in-flight kinetic/accumulator
        // state is preserved.
        self.scroll.set_config(self.behavior.scroll_config());
        // Snapshot context under a short read lock, then decide + execute
        // lock-free. `shift_bypass` reserves shift as the operator's
        // scrollback escape from a mouse-tracking app (the
        // xterm/kitty/ghostty convention); wheel events carry no modifiers on
        // the current madori pin, so `last_mods` (fed by every key/button
        // event, and Shift itself emits a key event) is the source.
        let (mouse_tracking, alt_screen, sgr) = {
            let term = self.terminal.read();
            (
                term.mouse_mode() != MouseMode::Off,
                term.is_alternate_screen(),
                term.sgr_mouse(),
            )
        };
        let ctx = ScrollContext {
            mouse_tracking,
            shift_bypass: self.last_mods.shift && !self.behavior.mouse_shift_capture,
            alt_screen,
            cell_height: metrics.cell_height(),
        };
        let action = self.scroll.on_gesture(gesture, &ctx);
        self.execute_scroll_action(action, sgr, metrics);
        EventOutcome::consumed()
    }

    /// Execute a [`ScrollAction`] the scroll system produced — the impure
    /// half of the gesture path: viewport scroll under the terminal lock,
    /// wheel-button reports / cursor-key alt-scroll to the PTY.
    fn execute_scroll_action(
        &mut self,
        action: ScrollAction,
        sgr: bool,
        metrics: &dyn FontZoomTarget,
    ) {
        match action {
            ScrollAction::None => {}
            ScrollAction::Viewport { cells } => {
                let n = cells.unsigned_abs() as usize;
                let mut term = self.terminal.write();
                if cells > 0 {
                    term.scroll_up(n);
                } else if cells < 0 {
                    term.scroll_down(n);
                }
            }
            ScrollAction::ForwardWheel { up, count } => {
                // Forward to a mouse-tracking app with TRUE cell coords from
                // the tracked pointer (wheel events carry none of their own).
                let (col, row) = self.wheel_cell(metrics);
                let report = MouseReport {
                    kind: MouseReportKind::Press,
                    button: if up {
                        MouseReportButton::WheelUp
                    } else {
                        MouseReportButton::WheelDown
                    },
                    col: col + 1,
                    row: row + 1,
                    // Same omission on the wheel, and `last_mods` is already
                    // read two branches up — so Ctrl+wheel (zoom, in every
                    // app that binds it) forwarded as a plain wheel.
                    mods: MouseMods::from(self.last_mods),
                };
                let bytes = report.encode(sgr);
                for _ in 0..count {
                    self.pty.write(&bytes);
                }
            }
            ScrollAction::ForwardArrows { up, count } => {
                // Alt-screen alt-scroll (xterm 1007): map to arrow keys so
                // less/man/vim scroll their CONTENT. DECCKM picks the
                // encoding the app negotiated.
                let app_mode = (self.cursor_keys_mode)();
                let seq: &[u8] = match (up, app_mode) {
                    (true, true) => b"\x1bOA",
                    (true, false) => b"\x1b[A",
                    (false, true) => b"\x1bOB",
                    (false, false) => b"\x1b[B",
                };
                let mut out = Vec::with_capacity(seq.len() * count);
                for _ in 0..count {
                    out.extend_from_slice(seq);
                }
                self.pty.write(&out);
            }
        }
    }

    /// Clamped (col, row) for the tracked pointer — the cell a forwarded
    /// wheel report names. Wheel events carry no coordinates, so they use
    /// `last_mouse_pos` (closing the pre-M1 fake-`1;1` gap). Cell metrics are
    /// guarded with `.max(1.0)` so a scroll before the first measured frame
    /// can't divide by zero.
    fn wheel_cell(&self, metrics: &dyn FontZoomTarget) -> (usize, usize) {
        let cw = metrics.cell_width().max(1.0);
        let ch = metrics.cell_height().max(1.0);
        let pad_phys = self.padding * metrics.scale_factor();
        let col = ((self.last_mouse_pos.0 as f32 - pad_phys) / cw).max(0.0) as usize;
        let row = ((self.last_mouse_pos.1 as f32 - pad_phys - metrics.grid_inset_top()) / ch)
            .max(0.0) as usize;
        let (term_cols, term_rows) = {
            let term = self.terminal.read();
            (term.cols(), term.rows())
        };
        (
            col.min(term_cols.saturating_sub(1)),
            row.min(term_rows.saturating_sub(1)),
        )
    }

    // ── IME / focus ──────────────────────────────────────────────

    /// IME commit — forward composed text (CJK, dead-key accents,
    /// emoji picker) to the PTY.
    pub fn on_ime_commit(&mut self, text: &str) -> EventOutcome {
        if !text.is_empty() {
            self.write_key_input(text.as_bytes());
        }
        EventOutcome::consumed()
    }

    pub fn on_paste(&mut self, text: &str) -> EventOutcome {
        let chord = OverlayKey::lower(
            Some(Action::Paste),
            madori::event::KeyCode::Unknown,
            None,
            Modifiers::default(),
        );
        if !matches!(
            self.dispatch_overlay(OverlayEvent::Key(chord)),
            OverlayRouting::Consumed
        ) {
            self.write_paste(text);
        }
        EventOutcome::consumed()
    }

    /// A file was drag-and-dropped onto the window: insert its
    /// backslash-escaped path into the PTY as a bracketed paste — the
    /// ghostty contract, so a dragged screenshot becomes a path a TUI
    /// (Claude Code, `$EDITOR`) or the shell can open. Routed through
    /// the ONE guarded paste write (`write_paste`) so it gets the same
    /// PasteGuard sanitization + bracketed framing as any other paste,
    /// with a trailing space so successive drops stay separated.
    pub fn drop_file(&mut self, path: &std::path::Path) -> EventOutcome {
        self.drop_files(&[path.to_path_buf()])
    }

    pub fn drop_files(&mut self, paths: &[std::path::PathBuf]) -> EventOutcome {
        if paths.is_empty() {
            self.show_attached(crate::attach_pill::Attached::Refused);
            return EventOutcome::consumed();
        }
        self.write_paste(&crate::file_drop::paste_text(paths));
        self.show_attached(crate::attach_pill::Attached::of(paths));
        EventOutcome::consumed()
    }

    pub fn deliver_drops(&mut self, inbox: &crate::file_drop::Inbox) -> EventOutcome {
        let batches = inbox.take();
        if batches.is_empty() {
            return EventOutcome::ignored();
        }
        for delivery in &batches {
            match delivery {
                crate::file_drop::Delivery::Paths(paths) => {
                    self.drop_files(paths);
                }
                crate::file_drop::Delivery::Refused => {
                    self.show_attached(crate::attach_pill::Attached::Refused);
                }
            }
        }
        EventOutcome::consumed()
    }

    /// Focus events (mode 1004) — emit ESC[I / ESC[O when the app
    /// enabled focus reporting (nvim autoread, tmux-style dim).
    pub fn on_focus(&mut self, focused: bool) -> EventOutcome {
        if self.terminal.read().focus_reporting() {
            let report: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.pty.write(report);
        }
        EventOutcome::consumed()
    }

    // ── Grid reconciliation ──────────────────────────────────────

    /// Window resize event (local-PTY adapter only — the tear
    /// adapter deliberately ignores Resized and lets the per-tick
    /// reconciler converge on rendered truth one frame later;
    /// pushing event dims raced the renderer's one-frame lag and
    /// ping-ponged tear between old and new grids, review finding
    /// 2026-06-11). Records the signature so the reconciler doesn't
    /// re-fire the same dims one frame later (a duplicate
    /// Terminal::resize used to reset the app's scroll region;
    /// Terminal::resize is also same-dims-no-op now as the deeper
    /// guard).
    pub fn on_resize(
        &mut self,
        _width: u32,
        _height: u32,
        _renderer: &TerminalRenderer,
    ) -> EventOutcome {
        // No push here: the reconciler (on_redraw_tick) converges on
        // RENDERED truth one frame later. madori dispatches events
        // BEFORE rendering, so the renderer's surface dims lag the
        // Resized event by one frame — latching event dims here made
        // the next tick re-push the STALE pre-resize grid (new → old
        // → new ping-pong, review finding 2026-06-11; same class as
        // the pre-M1 tear-path bug).
        EventOutcome::consumed()
    }

    /// PTY-grid ⇄ display reconciler — the per-tick latch. The
    /// pre-window estimate can't know measured font metrics or the
    /// Flush-titlebar content inset, and macOS sends no initial
    /// Resized — converge the pane grid on display truth whenever
    /// surface dims or cell metrics change (covers startup AND the
    /// one-frame metric lag after font zoom). Latches on the
    /// RENDERED surface signature; resizes BOTH halves: mado's
    /// mirror VT grid (wrap math, CPR/XTWINOPS answers, mouse
    /// clamps) and the pane's PTY through the [`ResizeSink`].
    /// Title-bar band height (px) — a Left press in the top band of a surface
    /// starts a drag; elsewhere in the panel it only focuses/raises.
    const FLOAT_TITLE_BAR_PX: f32 = 28.0;

    /// Realize one queued browser command against the float z-stack + engines
    /// (called from the per-frame bridge drain). `viewport` is the terminal
    /// surface rect in px.
    pub(crate) fn apply_browser_verb(
        &mut self,
        verb: crate::browser_bridge::BrowserVerb,
        viewport: egaku::Rect,
    ) {
        use crate::browser_bridge::BrowserVerb as V;
        use mado::float::{BrowserBackend, RectExt, RectProvenance};
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        match verb {
            V::Open { url } => {
                let id = self.next_browser_id;
                self.next_browser_id = id.next();
                let w = 900.0_f32.min(viewport.width);
                let h = 640.0_f32.min(viewport.height);
                let rect = egaku::Rect::new(
                    (viewport.width - w) * 0.5,
                    (viewport.height - h) * 0.5,
                    w,
                    h,
                )
                .round_to_int_px()
                .clamp_within(viewport);
                let mut backend = crate::browser_engine::RealBrowserBackend::nami_native(
                    rect.width as u32,
                    rect.height as u32,
                );
                // Non-blocking: show a loading card immediately; the real page
                // fetch runs off-thread and replaces it a tick later (via
                // drain_browser_fetches). A malformed URL renders the error card
                // and never spawns a worker.
                let epoch = 1;
                match url::Url::parse(&url) {
                    Ok(parsed) => {
                        backend.set_loading();
                        crate::browser_fetch::spawn_fetch(self.fetch_tx.clone(), id, parsed, epoch);
                    }
                    Err(e) => backend.render_error(&e.to_string()),
                }
                self.float.open(id, rect, RectProvenance::Configured);
                self.browsers.insert(
                    id,
                    crate::browser_engine::BrowserSurface {
                        backend,
                        url,
                        fetch_epoch: epoch,
                    },
                );
            }
            V::Navigate { id, url } => {
                if let Some(s) = self.browsers.get_mut(&id) {
                    // Bump the epoch so an in-flight fetch for the previous URL
                    // is dropped when it lands (stale-guard in drain).
                    s.fetch_epoch += 1;
                    let epoch = s.fetch_epoch;
                    match url::Url::parse(&url) {
                        Ok(parsed) => {
                            s.backend.set_loading();
                            crate::browser_fetch::spawn_fetch(
                                self.fetch_tx.clone(),
                                id,
                                parsed,
                                epoch,
                            );
                        }
                        Err(e) => s.backend.render_error(&e.to_string()),
                    }
                    s.url = url;
                }
            }
            V::Snap { id, zone } => {
                if let Some(rect) = self.snap.resolve_named(&zone, viewport) {
                    self.float.set_rect(id, rect, RectProvenance::Snapped);
                    if let Some(s) = self.browsers.get_mut(&id) {
                        s.backend.resize(rect.width as u32, rect.height as u32);
                    }
                }
            }
            V::Move { id, x, y } => {
                if let Some(s) = self.float.get(id) {
                    let r = egaku::Rect::new(x as f32, y as f32, s.rect.width, s.rect.height)
                        .clamp_within(viewport);
                    self.float.set_rect(id, r, RectProvenance::FreeDragged);
                }
            }
            V::Resize { id, w, h } => {
                if let Some(s) = self.float.get(id) {
                    let r = egaku::Rect::new(s.rect.x, s.rect.y, w as f32, h as f32)
                        .clamp_within(viewport);
                    self.float.set_rect(id, r, RectProvenance::FreeDragged);
                    if let Some(s) = self.browsers.get_mut(&id) {
                        s.backend.resize(r.width as u32, r.height as u32);
                    }
                }
            }
            V::Focus { id } => {
                self.float.raise(id);
            }
            V::Close { id } => {
                self.float.close(id);
                self.browsers.remove(&id);
            }
            V::Snapshot { id } => {
                // The engine has no GPU here — record the request; the render
                // pass (`draw_float_panels`) drains it, renders + publishes.
                crate::browser_bridge::ensure().push_render_req(id.0);
            }
            V::SetDom { id, sexp } => {
                if let Some(s) = self.browsers.get_mut(&id) {
                    // The sexp was validated at the MCP/vigy border; a parse
                    // failure here would be a border bug — log, keep the page.
                    if let Err(e) = s.backend.set_dom_sexp(&sexp) {
                        tracing::warn!(error = %e, id = id.0, "browser: set_dom re-parse failed post-border");
                    }
                }
            }
        }
    }

    /// Publish the live float z-stack as a snapshot the read-only `browser_list`
    /// verb (MCP + vigy) consumes.
    pub(crate) fn publish_browser_snapshot(&self, bridge: &crate::browser_bridge::BrowserBridge) {
        use mado::float::BrowserBackend;
        let rows = self
            .float
            .draw_order()
            .iter()
            .map(|s| {
                let (url, load, dom_sexp) = self.browsers.get(&s.id).map_or_else(
                    || (String::new(), String::from("idle"), String::new()),
                    |bs| {
                        (
                            bs.url.clone(),
                            bs.backend.load_state().as_str().to_owned(),
                            bs.backend.dom_sexp(),
                        )
                    },
                );
                crate::browser_bridge::BrowserSurfaceInfo {
                    id: s.id.0,
                    url,
                    x: f64::from(s.rect.x),
                    y: f64::from(s.rect.y),
                    w: f64::from(s.rect.width),
                    h: f64::from(s.rect.height),
                    z: s.z,
                    focused: s.focused,
                    mode: s.mode.as_str().to_owned(),
                    load_state: load,
                    dom_sexp,
                }
            })
            .collect();
        bridge.publish(rows);
    }

    /// Drain + realize queued browser commands, then publish the snapshot.
    /// Called once per frame from [`Self::on_redraw_tick`]; a no-op (a single
    /// atomic + an empty drain) when no browser activity is pending.
    fn drain_browser_commands(&mut self, renderer: &TerminalRenderer) {
        let bridge = crate::browser_bridge::ensure();
        let verbs = bridge.commands.drain();
        if verbs.is_empty() {
            return;
        }
        let viewport = match renderer.last_surface_size() {
            Some((w, h)) => egaku::Rect::new(0.0, 0.0, w as f32, h as f32),
            None => return,
        };
        for verb in verbs {
            self.apply_browser_verb(verb, viewport);
        }
        self.publish_browser_snapshot(bridge);
    }

    /// Drain completed off-thread page fetches, rendering each landed page into
    /// its surface. A fetch whose epoch no longer matches the surface's current
    /// epoch (a newer navigate superseded it) is dropped — an out-of-order slow
    /// fetch never clobbers a fresher page. Cheap when idle (an empty `try_recv`
    /// loop). Re-publishes the snapshot so the MCP/vigy load-state flips to
    /// `loaded`/`failed` the tick the page lands.
    fn drain_browser_fetches(&mut self) {
        let mut landed = false;
        while let Ok(done) = self.fetch_rx.try_recv() {
            landed |= crate::browser_fetch::apply_fetch_done(&mut self.browsers, done);
        }
        if landed {
            self.publish_browser_snapshot(crate::browser_bridge::ensure());
        }
    }

    /// Publish the float z-stack (draw order) to the renderer's panel mirror so
    /// the GPU composite pass draws each surface. Cheap (a lock + a small Vec);
    /// an empty stack writes an empty Vec ⇒ the renderer's pass is a no-op.
    fn publish_float_panels(&self) {
        let panels: Vec<crate::render::FloatPanel> = self
            .float
            .draw_order()
            .iter()
            .map(|s| {
                let (content, content_seqno) = self.browsers.get(&s.id).map_or_else(
                    || (None, 0),
                    |bs| {
                        (
                            Some(bs.backend.current_display_list()),
                            bs.backend.content_seqno(),
                        )
                    },
                );
                crate::render::FloatPanel {
                    id: s.id.0,
                    x: s.rect.x,
                    y: s.rect.y,
                    w: s.rect.width,
                    h: s.rect.height,
                    opacity: 0.98,
                    content,
                    content_seqno,
                }
            })
            .collect();
        *self.float_panels.lock().unwrap() = panels;
    }

    #[must_use]
    pub fn frame_demand(&self) -> madori::FrameDemand {
        let grid = [
            self.grid.deadline(),
            self.redeliver_at,
            self.relayout.deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
        .map_or(madori::FrameDemand::Idle, madori::FrameDemand::At);
        let grid = if self.regrid {
            madori::FrameDemand::Now
        } else {
            grid
        };
        if self.scroll.is_active() {
            return madori::FrameDemand::Continuous;
        }
        if self.session_picker_bridge.is_some() && self.session_picker.lock().unwrap().open {
            return self
                .last_board_tick
                .map_or(madori::FrameDemand::Now, |at| {
                    madori::FrameDemand::At(at + BOARD_TICK)
                })
                .with(grid);
        }
        grid
    }

    pub fn on_redraw_tick(&mut self, renderer: &TerminalRenderer) {
        // Realize any queued floating-browser commands (open/navigate/snap/
        // focus/close from the MCP + vigy surfaces), then publish the panel
        // mirror the GPU composite reads. No-op when idle.
        self.drain_browser_commands(renderer);
        // Land any completed off-thread page fetches (open/navigate results).
        self.drain_browser_fetches();
        self.publish_float_panels();
        // ★ RE-READ THE PADDING EVERY TICK. `self.padding` was assigned once
        // at construction while the renderer's is hot-reloadable, so after a
        // `window.padding` reload the engine divided pointer coordinates by a
        // grid origin the renderer had stopped using and every click landed on
        // the wrong cell. A mirror that is only sampled at boot is a snapshot;
        // this is the tick every other mirror in this function refreshes on.
        self.padding = renderer.padding();
        let now = Instant::now();
        self.follow_display(renderer, crate::relayout::DISPLAY.epoch(), now);
        self.settle_display(renderer, now);
        // AFTER any grid push: re-anchor the active search if the
        // grid geometry moved this tick (the push above bumps the
        // generation synchronously, so the matches converge within
        // the same tick).
        self.reconcile_search();
        self.reconcile_selection();
        // The living Ctrl-S board (stage 3). Two intertwined signals per tick:
        //
        // 1. EVENT-DRIVEN — the store broadcast (`watch::Receiver::has_changed`,
        //    one cheap atomic read per frame when idle). Consumed picker open
        //    or closed: closed it feeds the ambient Critical attention latch;
        //    open + resting it re-lists the board immediately.
        // 2. COARSE WHOLE-BOARD TICK (~3s, open + resting only) — reconciles
        //    the session registry (out-of-band spawns/deaths appear live, not
        //    just suggestions) and advances the age/aging labels even when the
        //    store is silent. Wall-clock drift is part of the living board.
        //
        // The resting gate means a refresh never yanks the cursor out from
        // under someone mid-navigation (changes are consumed on the next rest);
        // the positional-stability stamp inside autorefresh guards the
        // Enter-vs-shift race at the top row.
        if self.session_picker_bridge.is_some() {
            let changed = self
                .suggest_rx
                .as_mut()
                .is_some_and(|rx| rx.has_changed().unwrap_or(false));
            if changed {
                if let Some(rx) = self.suggest_rx.as_mut() {
                    rx.mark_unchanged();
                }
                self.notice_new_criticals();
            }
            // Keep the board FLOWING whenever it is open — even while the
            // operator navigates or searches. `session_picker_autorefresh`
            // preserves the highlighted row by identity, so the live re-list
            // no longer yanks the cursor (the old `resting`/selected==0 gate
            // is gone); it just keeps the set the operator is driving across
            // fresh. The positional-stability stamp still guards the Enter race.
            let open = self.session_picker.lock().unwrap().open;
            if open {
                let coarse_due = self
                    .last_board_tick
                    .is_none_or(|t| t.elapsed() >= BOARD_TICK);
                if changed || coarse_due {
                    self.last_board_tick = Some(Instant::now());
                    self.session_picker_autorefresh();
                }
            }
        }
        // Momentum + selection auto-scroll: advance the kinetic
        // sub-state and apply the resulting viewport delta. Runs AFTER
        // selection reconcile so a dangled drag is already cleared. The
        // wall-clock → dt step lives here so the driver itself is pure
        // in `dt` (deterministic + unit-testable).
        let selecting = matches!(self.pointer, Pointer::Selecting { .. });
        if !self.scroll.is_active() && !selecting {
            // Fast path: a still kinetics with no live drag means no
            // momentum and no auto-scroll. Skip the wall-clock read and
            // reset the marker so the FIRST frame after the next impulse
            // sees a fresh (≈0) dt — keeping that first kinetics frame a
            // no-op (the L1/L2 determinism contract).
            self.last_scroll_tick = None;
            return;
        }
        let now = Instant::now();
        let dt = self
            .last_scroll_tick
            .map_or(0.0, |prev| now.duration_since(prev).as_secs_f32());
        self.last_scroll_tick = Some(now);
        self.tick_scroll_kinetics(dt, renderer);
    }

    /// Per-frame momentum + selection auto-scroll driver. Computes the
    /// real frame `dt`, lets an active selection drag past a viewport
    /// edge drive a sustained velocity, advances the kinetics, applies
    /// the whole-line delta through `scroll_up`/`scroll_down` with wall
    /// clamping, and re-extends the highlight to the revealed edge.
    ///
    /// `dt == 0.0` (the very first tick) is a strict no-op inside
    /// `ScrollKinetics::tick`, keeping the L1/L2 determinism ladders
    /// byte-stable when the engine is driven headless.
    fn tick_scroll_kinetics(&mut self, dt: f32, metrics: &dyn FontZoomTarget) {
        // Keep the policy in sync with `behavior` (the source of truth) so an
        // auto-scroll speed/overshoot edit — or a momentum-tuning change —
        // takes effect; `ScrollConfig` is `Copy`, so this is trivial.
        self.scroll.set_config(self.behavior.scroll_config());

        // ── Selection auto-scroll: a live drag past a viewport edge drives a
        // sustained velocity through the scroll system. The system owns the
        // speed/overshoot policy (config knobs); the engine owns the
        // pointer-state gate + the raw overshoot measurement.
        let selecting = matches!(self.pointer, Pointer::Selecting { .. });
        if self.behavior.selection_autoscroll && selecting {
            // RAW pointer row (NOT the clamped cell — we need to SEE the
            // past-edge overshoot). Pixel → row via the same physical-padding
            // math the renderer draws with; cell height guarded for the
            // pre-first-frame case.
            let ch = metrics.cell_height().max(1.0);
            let pad_phys = self.padding * metrics.scale_factor();
            let raw_row = (self.last_mouse_pos.1 as f32 - pad_phys - metrics.grid_inset_top()) / ch;
            let rows = self.terminal.read().rows() as f32;
            self.scroll.update_autoscroll(raw_row, rows);
        } else {
            // No live drag (or auto-scroll disabled) → a sustained drive must
            // not outlive its drag.
            self.scroll.end_autoscroll();
        }

        // ── Advance momentum and apply the whole-cell delta.
        let delta = self.scroll.tick(dt);
        if delta != 0 {
            let mut term = self.terminal.write();
            // Wall clamp: at the scrollback top (offset == total) or the live
            // bottom (offset == 0) halt the drive so momentum doesn't grind
            // against the bound for the rest of its decay.
            let offset = term.scroll_offset();
            let total = term.scrollback_total();
            if delta > 0 {
                if offset >= total {
                    self.scroll.stop();
                } else {
                    term.scroll_up(delta.unsigned_abs() as usize);
                    if term.scroll_offset() >= term.scrollback_total() {
                        self.scroll.stop();
                    }
                }
            } else if offset == 0 {
                self.scroll.stop();
            } else {
                term.scroll_down(delta.unsigned_abs() as usize);
                if term.scroll_offset() == 0 {
                    self.scroll.stop();
                }
            }
            drop(term);

            // ── Re-extend the selection to the revealed edge so the
            // highlight grows with the scroll. Resolve the clamped edge
            // cell (top row for an up-scroll, bottom row for a down-
            // scroll) and route it through the SAME drag-update path a
            // motion event would.
            if self.behavior.selection_autoscroll {
                if let Pointer::Selecting { mode, origin, .. } = self.pointer {
                    let (rows, cols) = {
                        let term = self.terminal.read();
                        (term.rows(), term.cols())
                    };
                    if rows > 0 && cols > 0 {
                        // Pointer is past an edge → clamp the column to
                        // the raw pointer column, the row to the edge.
                        let cw = metrics.cell_width();
                        let pad_phys = self.padding * metrics.scale_factor();
                        let raw_col = ((self.last_mouse_pos.0 as f32 - pad_phys) / cw).max(0.0);
                        let col = (raw_col as usize).min(cols - 1);
                        let edge_row = if delta > 0 { 0 } else { rows - 1 };
                        self.update_drag(mode, origin, edge_row, col);
                    }
                }
            }
        }
    }

    /// Test-only deterministic frame driver: ticks the scroll kinetics
    /// with an EXPLICIT `dt` (bypassing the wall clock) so momentum +
    /// auto-scroll behavior is asserted frame-exactly. Production drives
    /// `tick_scroll_kinetics` from the real per-frame `dt` in
    /// `on_redraw_tick`.
    #[cfg(test)]
    fn tick_scroll_dt(&mut self, dt: f32, metrics: &dyn FontZoomTarget) {
        self.tick_scroll_kinetics(dt, metrics);
    }

    /// Test-only read of the kinetic velocity (lines/sec). `+` up into
    /// history, `-` down toward the tail.
    #[cfg(test)]
    fn scroll_velocity(&self) -> f32 {
        self.scroll.velocity()
    }

    /// Selection ⇄ content reconciler: anchors whose content is gone
    /// (logical line evicted from scrollback, RIS grid rebuild,
    /// other screen buffer active) resolve to `None` on every read
    /// path already; this seam collapses the STATE too, so
    /// `is_active()` never advertises a selection that can neither
    /// render nor extract. Resolve-at-use, clear-on-dangle — an
    /// anchored-to-nothing selection is unrepresentable in effect
    /// (tier: parse-time-rejected at resolution + reconciled state;
    /// the dangling window between eviction and the next tick is
    /// unreadable, not absent).
    fn reconcile_selection(&mut self) {
        let Some((a, b)) = self.selection.lock().unwrap().anchors() else {
            return;
        };
        if self.terminal.read().resolve_selection_span(a, b).is_none() {
            self.selection.lock().unwrap().clear();
            // Machine contract: `SelectionDangled` is effect-free;
            // the matrix test pins it.
            let step = self.pointer.on_event(PointerEvent::SelectionDangled);
            debug_assert!(
                step.effects.is_empty(),
                "SelectionDangled is effect-free by contract"
            );
            self.pointer = step.state;
        }
    }

    /// Search ⇄ grid-geometry reconciler: matches carry ABSOLUTE
    /// grid rows, and a resize (rewrap renumbers rows wholesale;
    /// truncate shifts them too) leaves them pointing at different
    /// content. Re-run the live query against fresh rows whenever
    /// [`Terminal::grid_generation`] moves while the overlay is
    /// open. Query edits already recompute on their own; this seam
    /// covers geometry changes BETWEEN edits.
    fn reconcile_search(&mut self) {
        let generation = self.terminal.read().grid_generation();
        if self.search_grid_gen == Some(generation) {
            return;
        }
        self.search_grid_gen = Some(generation);
        // Mode gate reads the MACHINE, not the write-only render
        // mirror `SearchState.active` (M3 review 2026-06-12): an
        // engine decision consuming the mirror made the only-
        // mitigated mirror axis load-bearing, widening any future
        // mirror desync from render glitch to search-reconciler
        // misbehavior. The query emptiness check is data, not mode —
        // the cell stays the right source for it.
        if self.overlay != Overlay::Search {
            return;
        }
        let needs_rerun = !self.search.lock().unwrap().query.is_empty();
        if !needs_rerun {
            return;
        }
        let (rows, cols, first_abs) = self.search_rows();
        let mut st = self.search.lock().unwrap();
        let query = st.query.clone();
        st.set_query(&query, &rows, cols, first_abs);
    }

    pub(crate) fn follow_display(&mut self, renderer: &TerminalRenderer, epoch: u64, now: Instant) {
        let Some(settle) = renderer.follow_display() else {
            self.relayout.rebase(epoch);
            self.regrid = false;
            return;
        };
        self.relayout.set_settle(settle);
        self.relayout.observe(epoch, now);
        if self.relayout.due(now) {
            renderer.request_relayout();
            self.regrid = true;
        }
    }

    pub(crate) fn settle_display(&mut self, renderer: &TerminalRenderer, now: Instant) {
        if let Some((w, h)) = renderer.last_surface_size() {
            #[allow(clippy::cast_precision_loss)]
            {
                self.last_viewport = egaku::Rect::new(0.0, 0.0, w as f32, h as f32);
            }
            self.grid.set_policy(renderer.resize_commit());
            if self.regrid && !renderer.relayout_pending() && renderer.measured_grid().is_some() {
                self.regrid = false;
                self.grid = madori::resize::GridReconciler::new(renderer.resize_commit());
                self.delivered = None;
                self.redeliver_at = None;
            }
            self.reconcile_grid(renderer.grid_for_window_phys(w, h), now);
        }
        self.redeliver(now);
    }

    pub(crate) fn reconcile_grid(&mut self, target: madori::grid::Grid, now: Instant) {
        if let Some(grid) = self
            .grid
            .observe(target, now)
            .or_else(|| self.grid.due(now))
        {
            self.push_grid_at(grid, now);
        }
    }

    pub(crate) fn push_grid(&mut self, grid: madori::grid::Grid) {
        self.push_grid_at(grid, Instant::now());
    }

    fn push_grid_at(&mut self, grid: madori::grid::Grid, now: Instant) {
        self.terminal
            .write()
            .resize(usize::from(grid.cols()), usize::from(grid.rows()));
        match self.resize.resize(grid.cols(), grid.rows()) {
            crate::ux::Delivery::Delivered => {
                self.delivered = Some(grid);
                self.redeliver_at = None;
            }
            crate::ux::Delivery::Lost => {
                self.redeliver_at = Some(now + REDELIVER_AFTER);
            }
        }
    }

    fn redeliver(&mut self, now: Instant) {
        let Some(committed) = self.grid.committed() else {
            return;
        };
        if self.delivered == Some(committed) || self.grid.deadline().is_some() {
            return;
        }
        if self.redeliver_at.is_none_or(|at| now >= at) {
            self.push_grid_at(committed, now);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Capability-parity headless harness (REMEDIATION-PLAN §M1
    //! acceptance): ONE harness drives the InputEngine with a
    //! recording [`PtySink`] + a seeded mirror Terminal and asserts
    //! copy / paste (bracketed + PasteGuard) / search
    //! open-query-next-close / mouse SGR all buttons + wheel +
    //! drag/hover motion codes / kitty-encoded key / plain key —
    //! with NO reference to render mode. The renderer is a real
    //! `TerminalRenderer` with no GPU device (same harness shape as
    //! `render::tests::gpu_free_renderer`); the clipboard is
    //! `hasami::MockClipboard` so tests never touch the system
    //! clipboard.

    use std::sync::Mutex as StdMutex;

    use hasami::MockClipboard;
    use madori::event::KeyCode;
    use parking_lot::RwLock;
    use tear_types::{
        ControlError, ControlResult, Direction, InputPolicy, MultiplexerControl, PaneId, SessionId,
        SessionSource, TearPane, TearSession, TearWindow, WindowId,
    };

    use super::*;
    use crate::config::CursorStyle;
    use crate::terminal::{Color as TermColor, Terminal};

    /// Minimal `MultiplexerControl` mock (ported from the pre-M1
    /// `gui_tear_attach` seam tests): records every `send_keys`
    /// call; every other operation is rejected. Backs the
    /// "PtySink over a mock MultiplexerControl" sink configuration —
    /// proving engine outputs reach a tear-shaped control plane
    /// byte-identically to the closure sink.
    struct RecordingControl {
        sent: StdMutex<Vec<(PaneId, Vec<u8>)>>,
    }

    impl RecordingControl {
        fn new() -> Self {
            Self {
                sent: StdMutex::new(Vec::new()),
            }
        }
    }

    impl MultiplexerControl for RecordingControl {
        fn list_sessions(&self) -> ControlResult<Vec<TearSession>> {
            Ok(Vec::new())
        }
        fn get_session(&self, id: SessionId) -> ControlResult<TearSession> {
            Err(ControlError::NoSuchSession(id))
        }
        fn get_window(&self, id: WindowId) -> ControlResult<(SessionId, TearWindow)> {
            Err(ControlError::NoSuchWindow(id))
        }
        fn get_pane(&self, id: PaneId) -> ControlResult<TearPane> {
            Err(ControlError::NoSuchPane(id))
        }
        fn new_session_with_source_and_size(
            &self,
            _name: &str,
            _shell: &str,
            _args: &[String],
            _source: SessionSource,
            _size_cells: (u16, u16),
        ) -> ControlResult<SessionId> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn rename_session(&self, _id: SessionId, _new_name: &str) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn kill_session(&self, _id: SessionId) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn new_window(
            &self,
            _session: SessionId,
            _name: &str,
            _shell: &str,
            _args: &[String],
        ) -> ControlResult<WindowId> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn kill_window(&self, _id: WindowId) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn select_window(&self, _id: WindowId) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn split_pane(
            &self,
            _origin: PaneId,
            _direction: Direction,
            _shell: &str,
            _args: &[String],
        ) -> ControlResult<PaneId> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn kill_pane(&self, _id: PaneId) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn select_pane(&self, _id: PaneId) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn resize_pane(
            &self,
            _id: PaneId,
            _direction: Direction,
            _delta_cells: i16,
        ) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn apply_layout(
            &self,
            _window: tear_types::WindowId,
            _kind: tear_types::LayoutKind,
        ) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
        fn send_keys(&self, id: PaneId, bytes: &[u8]) -> ControlResult<()> {
            self.sent
                .lock()
                .expect("recording mutex poisoned")
                .push((id, bytes.to_vec()));
            Ok(())
        }
        fn pane_subscriber_count(&self, _id: PaneId) -> ControlResult<u32> {
            Ok(0)
        }
        fn set_input_policy(&self, _id: PaneId, _policy: InputPolicy) -> ControlResult<()> {
            Err(ControlError::Rejected("mock".into()))
        }
    }

    /// Which sink shape backs the engine — the two production
    /// configurations: a plain closure (local-PTY shape) and a
    /// mock-MultiplexerControl wrapper (tear shape).
    #[derive(Debug, Clone, Copy)]
    enum SinkKind {
        Closure,
        Control,
    }

    struct Harness {
        renderer: TerminalRenderer,
        engine: InputEngine,
        terminal: SharedTerminal,
        /// Bytes the PtySink received (both sink kinds record here;
        /// the Control kind ALSO records into `control.sent`).
        sent: Arc<StdMutex<Vec<Vec<u8>>>>,
        resized: Arc<StdMutex<Vec<(u16, u16)>>>,
        clipboard: Arc<MockClipboard>,
        control: Arc<RecordingControl>,
        pane: PaneId,
    }

    impl Harness {
        fn new(kind: SinkKind) -> Self {
            Self::new_with_bridge(kind, None)
        }

        /// Build a harness with an optional session-picker bridge —
        /// the seam the Ctrl-S picker tests inject a recording bridge
        /// into.
        fn new_with_bridge(
            kind: SinkKind,
            bridge: Option<Box<dyn crate::session_picker::SessionPickerBridge>>,
        ) -> Self {
            Self::new_full(kind, bridge, 10_000)
        }

        /// Build a harness whose mirror Terminal keeps only
        /// `max_scrollback` history rows — the seam for tests that
        /// need rows (and the prompt marks addressing them) to
        /// actually roll off, which is unreachable at the 10,000-row
        /// default without feeding ten thousand lines.
        fn new_with_scrollback(kind: SinkKind, max_scrollback: usize) -> Self {
            Self::new_full(kind, None, max_scrollback)
        }

        fn new_full(
            kind: SinkKind,
            bridge: Option<Box<dyn crate::session_picker::SessionPickerBridge>>,
            max_scrollback: usize,
        ) -> Self {
            Self::new_full_with_clipboard(kind, bridge, max_scrollback, None)
        }

        /// Build a harness whose ENGINE writes to `clip_override` instead
        /// of the recording `MockClipboard` — the seam for proving that a
        /// clipboard-provider failure is reported as a failure. The
        /// `MockClipboard` is still returned in `self.clipboard` so an
        /// override test can also assert nothing reached the real one.
        fn new_full_with_clipboard(
            kind: SinkKind,
            bridge: Option<Box<dyn crate::session_picker::SessionPickerBridge>>,
            max_scrollback: usize,
            clip_override: Option<Arc<dyn ClipboardProvider>>,
        ) -> Self {
            let terminal: SharedTerminal = Arc::new(RwLock::new(Terminal::with_scrollback(
                80,
                24,
                max_scrollback,
            )));
            let mut renderer = TerminalRenderer::new(
                Arc::clone(&terminal),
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
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
                TermColor::WHITE,
            );
            let sent: Arc<StdMutex<Vec<Vec<u8>>>> = Arc::new(StdMutex::new(Vec::new()));
            let resized: Arc<StdMutex<Vec<(u16, u16)>>> = Arc::new(StdMutex::new(Vec::new()));
            let clipboard = Arc::new(MockClipboard::new());
            let control = Arc::new(RecordingControl::new());
            let pane = PaneId::from_seed("input-engine-test");
            let pty: Box<dyn PtySink> = match kind {
                SinkKind::Closure => {
                    let sent = Arc::clone(&sent);
                    Box::new(move |bytes: &[u8]| {
                        sent.lock().unwrap().push(bytes.to_vec());
                    })
                }
                SinkKind::Control => {
                    let sent = Arc::clone(&sent);
                    let control = Arc::clone(&control);
                    Box::new(move |bytes: &[u8]| {
                        let _ = control.send_keys(pane, bytes);
                        sent.lock().unwrap().push(bytes.to_vec());
                    })
                }
            };
            let resize: Box<dyn ResizeSink> = {
                let resized = Arc::clone(&resized);
                Box::new(move |c: u16, r: u16| resized.lock().unwrap().push((c, r)))
            };
            let cursor_keys_mode: Box<dyn Fn() -> bool + Send + Sync> = {
                let term = Arc::clone(&terminal);
                Box::new(move || term.read().cursor_keys_mode())
            };
            let mut engine = InputEngine::attach_to_renderer(
                &mut renderer,
                InputEngineParams {
                    terminal: Arc::clone(&terminal),
                    pty,
                    resize,
                    shared: SharedUxState::fresh(),
                    clipboard: clip_override
                        .clone()
                        .unwrap_or_else(|| clipboard.clone() as Arc<dyn ClipboardProvider>),
                    keybinds: KeybindManager::with_mado_defaults(),
                    behavior: UxBehavior {
                        copy_on_select: true,
                        // Deselect-on-copy OFF in the harness so the existing
                        // selection tests exercise the copy-keeps-highlight
                        // path; the default-behavior test flips it on via
                        // `harness.behavior`. (Production prescribes it ON —
                        // asserted by the config prescribed-default test.)
                        deselect_on_copy: false,
                        confirm_close: false,
                        mouse_hide_while_typing: false,
                        mouse_scroll_multiplier: 1,
                        mouse_shift_capture: false,
                        word_chars: String::new(),
                        // Momentum + auto-scroll default OFF in the
                        // harness so the existing wheel/selection tests
                        // exercise the direct path; momentum tests flip
                        // these on explicitly via `harness.behavior`.
                        scroll_momentum: false,
                        scroll_friction: 3.0,
                        scroll_max_velocity: 120.0,
                        selection_autoscroll: false,
                        // Precise path at a literal 1:1 gain so harness math is
                        // "cell_height px ⇒ 1 cell"; autoscroll tuning present
                        // but gated off by selection_autoscroll: false. Tests
                        // that exercise these flip them via `harness.behavior`.
                        precise_scroll_mode: crate::config::PreciseScrollMode::Pixels,
                        precise_scroll_multiplier: 1.0,
                        selection_autoscroll_speed: 18.0,
                        selection_autoscroll_max_overshoot: 6.0,
                        attachment_pill: true,
                        session_picker_jump_keys: true,
                        picker_keys: crate::config::PickerKeys::Plain,
                        picker_labels: crate::config::PickerLabels::Words,
                        picker_keymap: crate::picker::keys::Keymap::default(),
                        picker_rename_prefill: false,
                        picker_flow: crate::ux::behavior::PickerFlow::default(),
                    },
                    // Links on in the harness so the click/hover paths are exercised.
                    links: crate::config::MadoLinksConfig::prescribed(),
                    cursor_keys_mode,
                    default_font_size: 14.0,
                    padding: 0.0,
                    session_picker_bridge: bridge,
                    // Attention OFF in the harness: tests must never bounce
                    // the real dock (platform call) from the tick path.
                    suggest_attention: false,
                },
            );
            engine.set_pasteboard(crate::file_drop::no_pasteboard());
            Self {
                renderer,
                engine,
                terminal,
                sent,
                resized,
                clipboard,
                control,
                pane,
            }
        }

        fn clear_sent(&self) {
            self.sent.lock().unwrap().clear();
        }

        fn feed(&self, bytes: &[u8]) {
            self.terminal.write().feed(bytes);
        }

        fn key(&mut self, key: KeyCode, text: Option<&str>, modifiers: Modifiers) -> EventOutcome {
            let event = KeyEvent {
                key,
                text: text.map(str::to_owned),
                modifiers,
                pressed: true,
            };
            self.engine.on_key(&event, &mut self.renderer)
        }

        /// Center-of-cell physical pixel coords for a 0-based cell.
        fn cell_px(&self, col: usize, row: usize) -> (f64, f64) {
            let cw = self.renderer.cell_width() as f64;
            let ch = self.renderer.cell_height() as f64;
            ((col as f64 + 0.5) * cw, (row as f64 + 0.5) * ch)
        }

        fn button(
            &mut self,
            button: MouseButton,
            pressed: bool,
            col: usize,
            row: usize,
            modifiers: Modifiers,
        ) {
            let (x, y) = self.cell_px(col, row);
            self.engine
                .on_mouse_button(button, pressed, x, y, modifiers, &self.renderer);
        }

        fn moved(&mut self, col: usize, row: usize) {
            let (x, y) = self.cell_px(col, row);
            self.engine.on_mouse_moved(x, y, &self.renderer);
        }

        /// Move the pointer to RAW physical pixels (may be off-grid /
        /// negative) — drives the selection-autoscroll edge detection,
        /// which reads `last_mouse_pos` directly, not the clamped cell.
        fn moved_px(&mut self, x: f64, y: f64) {
            self.engine.on_mouse_moved(x, y, &self.renderer);
        }

        /// One discrete wheel notch (`ticks > 0` = up into history).
        fn scroll(&mut self, ticks: f64) {
            self.engine
                .on_mouse_scroll(ScrollGesture::Wheel { ticks }, &self.renderer);
        }

        /// One precise (trackpad) gesture of `pixels` physical px
        /// (`> 0` = up into history).
        #[allow(dead_code)]
        fn scroll_precise(&mut self, pixels: f64) {
            self.engine
                .on_mouse_scroll(ScrollGesture::Precise { pixels }, &self.renderer);
        }

        /// One per-frame redraw tick — advances the scroll kinetics.
        /// (Momentum tests drive `tick_dt` for determinism; kept for
        /// wall-clock-shaped tests.)
        #[allow(dead_code)]
        fn tick(&mut self) {
            self.engine.on_redraw_tick(&self.renderer);
        }

        /// Deterministic frame tick with an EXPLICIT `dt` (seconds) —
        /// advances the scroll kinetics frame-exactly, bypassing the
        /// wall clock so momentum/auto-scroll assertions are stable.
        fn tick_dt(&mut self, dt: f32) {
            self.engine.tick_scroll_dt(dt, &self.renderer);
        }

        fn scroll_offset(&self) -> usize {
            self.terminal.read().scroll_offset()
        }

        fn velocity(&self) -> f32 {
            self.engine.scroll_velocity()
        }

        /// Pixel y for the top of viewport row `row` (no clamp).
        fn row_top_px(&self, row: f64) -> f64 {
            row * self.renderer.cell_height() as f64
        }

        fn sent_bytes(&self) -> Vec<Vec<u8>> {
            self.sent.lock().unwrap().clone()
        }

        fn drain_sent(&self) -> Vec<Vec<u8>> {
            std::mem::take(&mut *self.sent.lock().unwrap())
        }
    }

    fn chrome_harness() -> Harness {
        let mut h = Harness::new(SinkKind::Closure);
        h.renderer
            .set_chrome_style(crate::window_chrome::ChromeStyle {
                enabled: true,
                ..crate::window_chrome::ChromeStyle::default()
            });
        h.renderer.set_surface_size_for_test(800, 600);
        h
    }

    fn chrome_press(h: &mut Harness, x: f64, y: f64) -> EventOutcome {
        h.engine
            .on_mouse_button(MouseButton::Left, true, x, y, no_mods(), &h.renderer)
    }

    fn chrome_release(h: &mut Harness, x: f64, y: f64) -> EventOutcome {
        h.engine
            .on_mouse_button(MouseButton::Left, false, x, y, no_mods(), &h.renderer)
    }

    #[test]
    fn a_band_press_moves_the_window_and_never_reaches_the_terminal() {
        let mut h = chrome_harness();
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.clear_sent();
        let out = chrome_press(&mut h, 100.0, 15.0);
        assert_eq!(out.window_op, Some(madori::WindowOp::Drag));
        assert!(out.consumed);
        assert!(
            h.sent_bytes().is_empty(),
            "no mouse report for a band press"
        );
        assert!(
            matches!(h.engine.pointer, Pointer::Up),
            "no selection begins"
        );
        let out = chrome_release(&mut h, 100.0, 15.0);
        assert_eq!(out.window_op, None);
        assert!(
            h.sent_bytes().is_empty(),
            "a stray release stays out as well"
        );
    }

    #[test]
    fn a_double_click_on_the_band_toggles_maximize_and_a_slow_one_moves_again() {
        let mut h = chrome_harness();
        assert_eq!(
            chrome_press(&mut h, 100.0, 15.0).window_op,
            Some(madori::WindowOp::Drag)
        );
        assert_eq!(
            chrome_press(&mut h, 100.0, 15.0).window_op,
            Some(madori::WindowOp::ToggleMaximize)
        );
        assert_eq!(
            chrome_press(&mut h, 100.0, 15.0).window_op,
            Some(madori::WindowOp::Drag),
            "a third click starts over"
        );
        h.engine.last_band_press = Some(Instant::now() - std::time::Duration::from_millis(500));
        assert_eq!(
            chrome_press(&mut h, 100.0, 15.0).window_op,
            Some(madori::WindowOp::Drag),
            "past the double-click window it is a new move"
        );
    }

    #[test]
    fn every_edge_and_corner_starts_a_resize_and_selects_nothing() {
        use madori::ResizeEdge;
        let cases = [
            ((400.0, 2.0), ResizeEdge::North),
            ((400.0, 598.0), ResizeEdge::South),
            ((2.0, 300.0), ResizeEdge::West),
            ((798.0, 300.0), ResizeEdge::East),
            ((2.0, 2.0), ResizeEdge::NorthWest),
            ((798.0, 2.0), ResizeEdge::NorthEast),
            ((2.0, 598.0), ResizeEdge::SouthWest),
            ((798.0, 598.0), ResizeEdge::SouthEast),
        ];
        for ((x, y), edge) in cases {
            let mut h = chrome_harness();
            h.feed(b"text");
            let out = chrome_press(&mut h, x, y);
            assert_eq!(
                out.window_op,
                Some(madori::WindowOp::Resize(edge)),
                "{x},{y}"
            );
            assert!(matches!(h.engine.pointer, Pointer::Up), "{x},{y}");
        }
    }

    #[test]
    fn a_control_acts_on_release_over_itself_and_a_slid_off_press_does_nothing() {
        use madori::{ChromeButton, WindowOp};
        let mut probe = chrome_harness();
        let layout = probe.renderer.chrome_layout().unwrap();
        for (button, op) in [
            (ChromeButton::Close, WindowOp::Close),
            (ChromeButton::Maximize, WindowOp::ToggleMaximize),
            (ChromeButton::Minimize, WindowOp::Minimize),
        ] {
            let r = layout.button_rect(button);
            let (x, y) = (f64::from(r.x + r.width / 2.0), f64::from(r.height / 2.0));
            let press = chrome_press(&mut probe, x, y);
            assert_eq!(press.window_op, None, "{button:?} waits for the release");
            assert!(press.consumed);
            assert_eq!(chrome_release(&mut probe, x, y).window_op, Some(op));

            chrome_press(&mut probe, x, y);
            let off = chrome_release(&mut probe, x, 300.0);
            assert_eq!(off.window_op, None, "{button:?} slid off");
            assert!(off.consumed, "and the release does not reach the terminal");
        }
    }

    #[test]
    fn a_right_click_on_the_band_opens_the_window_menu() {
        let mut h = chrome_harness();
        let out = h.engine.on_mouse_button(
            MouseButton::Right,
            true,
            100.0,
            15.0,
            no_mods(),
            &h.renderer,
        );
        assert_eq!(
            out.window_op,
            Some(madori::WindowOp::ShowMenu { x: 100, y: 15 })
        );
    }

    #[test]
    fn a_click_in_the_terminal_area_still_reaches_the_terminal_on_the_row_under_it() {
        let mut h = chrome_harness();
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.clear_sent();
        let ch = f64::from(h.renderer.cell_height());
        let band = f64::from(h.renderer.grid_inset_top());
        assert!(band > 0.0);
        let y = band + ch * 2.5;
        let out = chrome_press(&mut h, 100.0, y);
        assert_eq!(out.window_op, None);
        let sent = h.sent_bytes();
        assert_eq!(sent.len(), 1, "the press reaches the application: {sent:?}");
        let report = String::from_utf8_lossy(&sent[0]).into_owned();
        assert!(
            report.ends_with(";3M"),
            "row 3 (1-based) under the band, not row 3 + the band's rows: {report:?}"
        );
    }

    #[test]
    fn a_selection_that_ends_over_the_band_still_ends() {
        let mut h = chrome_harness();
        h.feed(b"some text to select");
        let ch = f64::from(h.renderer.cell_height());
        let band = f64::from(h.renderer.grid_inset_top());
        chrome_press(&mut h, 40.0, band + ch * 0.5);
        assert!(!matches!(h.engine.pointer, Pointer::Up), "selecting");
        let moved = h.engine.on_mouse_moved(100.0, 15.0, &h.renderer);
        assert_eq!(
            moved.set_pointer_shape, None,
            "a drag does not hover the band"
        );
        assert_eq!(*h.engine.chrome_hover.lock().unwrap(), None);
        chrome_release(&mut h, 100.0, 15.0);
        assert!(
            matches!(h.engine.pointer, Pointer::Up),
            "the release reached it"
        );
    }

    #[test]
    fn hovering_tracks_the_control_shows_a_resize_pointer_and_ends_when_the_pointer_leaves() {
        use crate::pointer_shape::PointerShape;
        use madori::ChromeButton;
        let mut h = chrome_harness();
        let layout = h.renderer.chrome_layout().unwrap();
        let r = layout.button_rect(ChromeButton::Close);
        let (x, y) = (f64::from(r.x + r.width / 2.0), f64::from(r.height / 2.0));
        h.engine.on_mouse_moved(x, y, &h.renderer);
        assert_eq!(
            *h.engine.chrome_hover.lock().unwrap(),
            Some(ChromeButton::Close)
        );
        h.engine.on_pointer_left();
        assert_eq!(*h.engine.chrome_hover.lock().unwrap(), None);

        let edge = h.engine.on_mouse_moved(400.0, 598.0, &h.renderer);
        assert_eq!(edge.set_pointer_shape, Some(PointerShape::NsResize));
        let corner = h.engine.on_mouse_moved(798.0, 598.0, &h.renderer);
        assert_eq!(corner.set_pointer_shape, Some(PointerShape::NwseResize));
        let band = h.engine.on_mouse_moved(100.0, 15.0, &h.renderer);
        assert_eq!(band.set_pointer_shape, Some(PointerShape::Default));
        h.engine.on_mouse_moved(400.0, 598.0, &h.renderer);
        let inside = h.engine.on_mouse_moved(400.0, 300.0, &h.renderer);
        assert_eq!(
            inside.set_pointer_shape,
            Some(PointerShape::Default),
            "the terminal's own pointer comes back"
        );
    }

    #[test]
    fn a_modal_board_does_not_take_the_window_controls_away() {
        let mut h = chrome_harness();
        h.engine.overlay = Overlay::DirPicker;
        assert!(h.engine.picker_owns_pointer());
        assert_eq!(
            chrome_press(&mut h, 100.0, 15.0).window_op,
            Some(madori::WindowOp::Drag)
        );
    }

    #[test]
    fn with_chrome_off_the_same_coordinates_reach_the_terminal() {
        let mut h = Harness::new(SinkKind::Closure);
        h.renderer.set_surface_size_for_test(800, 600);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.clear_sent();
        let out = chrome_press(&mut h, 100.0, 15.0);
        assert_eq!(out.window_op, None);
        assert_eq!(h.sent_bytes().len(), 1, "control: no band, no interception");
        let edge = chrome_press(&mut h, 2.0, 2.0);
        assert_eq!(edge.window_op, None, "control: no edges either");
    }

    #[test]
    fn with_a_compositors_own_bar_the_band_intercepts_nothing() {
        let mut h = chrome_harness();
        h.renderer.set_window_state(madori::WindowState {
            decorated: true,
            ..madori::WindowState::default()
        });
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.clear_sent();
        let out = chrome_press(&mut h, 100.0, 15.0);
        assert_eq!(out.window_op, None);
        assert_eq!(h.sent_bytes().len(), 1);
    }

    fn no_mods() -> Modifiers {
        Modifiers {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        }
    }

    use crate::pointer_shape::PointerShape;

    fn recording_opener(h: &mut Harness) -> Arc<StdMutex<Vec<crate::links::OpenPlan>>> {
        let opened = Arc::new(StdMutex::new(Vec::new()));
        let sink = Arc::clone(&opened);
        h.engine.link_opener = Box::new(move |plan: &crate::links::OpenPlan| {
            sink.lock().unwrap().push(plan.clone());
            Ok(())
        });
        opened
    }

    fn url_plan(u: &str) -> crate::links::OpenPlan {
        crate::links::open_plan(
            &crate::links::LinkTarget::Url(u.to_string()),
            &crate::config::LinkEditor::default(),
            &|_: &std::path::Path| false,
            "nvim",
        )
    }

    struct PanelRig {
        h: Harness,
        opened: Arc<StdMutex<Vec<crate::links::OpenPlan>>>,
        panels: Arc<crate::panels::PanelStore>,
        card: egaku::Rect,
        linked: (f64, f64),
        beside: Vec<(f64, f64)>,
    }

    fn panel_rig(open: crate::panels::config::OpenOn) -> PanelRig {
        panel_rig_of(crate::panels::config::PanelItem {
            open,
            ..Default::default()
        })
    }

    fn panel_rig_of(item: crate::panels::config::PanelItem) -> PanelRig {
        use crate::panels::config::{PanelItem, PanelsConfig};
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        let panels: Arc<crate::panels::PanelStore> = Arc::default();
        panels.configure(&PanelsConfig {
            items: vec![PanelItem {
                name: "board".into(),
                ..item
            }],
            ..PanelsConfig::prescribed()
        });
        panels
            .put(
                "board",
                r#"{"title":"builds","footer":"2 open","lines":[
                {"text":"api: red","link":"https://example.com/1"},{"text":"web: green"}]}"#,
            )
            .unwrap();
        h.engine.show_panels(&mut h.renderer, &panels);
        let scene = h.renderer.compose_panels(None, 1200, 800).unwrap();
        let at = |text: &str| {
            let ink = scene.inks.iter().find(|i| i.text == text).unwrap();
            (f64::from(ink.x) + 3.0, f64::from(ink.y) + 5.0)
        };
        let card = scene.fills[0].rect;
        let beside = vec![
            at("builds"),
            at("web: green"),
            at("2 open"),
            (f64::from(card.x) + 1.0, f64::from(card.y) + 1.0),
            (f64::from(card.x + card.width) + 4.0, at("api: red").1),
        ];
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.clear_sent();
        PanelRig {
            linked: at("api: red"),
            h,
            opened,
            panels,
            card,
            beside,
        }
    }

    impl PanelRig {
        fn click(&mut self, (x, y): (f64, f64), button: MouseButton, mods: Modifiers) {
            for pressed in [true, false] {
                self.h
                    .engine
                    .on_mouse_button(button, pressed, x, y, mods, &self.h.renderer);
            }
        }

        fn left(&mut self, (x, y): (f64, f64), pressed: bool) {
            self.h.engine.on_mouse_button(
                MouseButton::Left,
                pressed,
                x,
                y,
                no_mods(),
                &self.h.renderer,
            );
        }

        fn composed(&mut self) -> egaku::Rect {
            let scene = self.h.renderer.compose_panels(None, 1200, 800).unwrap();
            scene.fills[0].rect
        }

        fn sent_and_opened(&mut self) -> (Vec<Vec<u8>>, usize) {
            let sent = self.h.sent.lock().unwrap().clone();
            self.h.clear_sent();
            (sent, self.opened.lock().unwrap().drain(..).count())
        }
    }

    #[test]
    fn a_click_outside_a_linked_line_reaches_the_terminal_as_if_no_panel_was_there() {
        use crate::panels::config::OpenOn;
        let mut with = panel_rig(OpenOn::Click);
        let mut without = panel_rig(OpenOn::Click);
        without.panels.toggle();
        for at in with.beside.clone() {
            for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
                with.click(at, button, no_mods());
                without.click(at, button, no_mods());
                let (sent, opened) = with.sent_and_opened();
                assert_eq!(sent.len(), 2, "{at:?} {button:?}: press and release");
                assert_eq!((sent, opened), without.sent_and_opened(), "{at:?}");
            }
        }
        let linked = with.linked;
        with.click(linked, MouseButton::Right, no_mods());
        assert_eq!(with.sent_and_opened().0.len(), 2, "only the left button");
    }

    #[test]
    fn a_click_on_a_linked_line_opens_it_and_the_terminal_never_hears_of_it() {
        let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
        let linked = rig.linked;
        rig.click(linked, MouseButton::Left, no_mods());
        assert_eq!(
            *rig.opened.lock().unwrap(),
            vec![url_plan("https://example.com/1")]
        );
        assert_eq!(rig.sent_and_opened(), (vec![], 1));
        assert!(rig.h.engine.selection.lock().unwrap().anchors().is_none());

        rig.panels.toggle();
        rig.click(linked, MouseButton::Left, no_mods());
        let (sent, opened) = rig.sent_and_opened();
        assert_eq!((sent.len(), opened), (2, 0), "a hidden panel has no link");
    }

    #[test]
    fn a_press_on_a_linked_line_released_elsewhere_opens_nothing() {
        let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
        let (on, off) = (rig.linked, rig.beside[1]);
        let mut to = |(x, y): (f64, f64), pressed| {
            rig.h.engine.on_mouse_button(
                MouseButton::Left,
                pressed,
                x,
                y,
                no_mods(),
                &rig.h.renderer,
            );
        };
        to(on, true);
        to(off, false);
        assert_eq!(rig.sent_and_opened(), (vec![], 0));
    }

    #[test]
    fn modifier_click_and_none_leave_a_plain_click_to_the_terminal() {
        use crate::panels::config::OpenOn;
        for (open, plain, with_cmd) in [
            (OpenOn::Click, 1, 1),
            (OpenOn::ModifierClick, 0, 1),
            (OpenOn::None, 0, 0),
        ] {
            let mut rig = panel_rig(open);
            let linked = rig.linked;
            for (mods, opens) in [(no_mods(), plain), (cmd(), with_cmd)] {
                rig.click(linked, MouseButton::Left, mods);
                let (sent, opened) = rig.sent_and_opened();
                assert_eq!(opened, opens, "{open:?}");
                assert_eq!(sent.is_empty(), opens == 1, "{open:?}: {sent:?}");
            }
        }
    }

    #[test]
    fn hovering_a_linked_line_shows_the_hand_and_lights_it() {
        let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
        let lit = |rig: &PanelRig| rig.panels.drawn().views[0].hovered;
        let (on, off, out) = (rig.linked, rig.beside[1], rig.beside[4]);
        rig.h.moved_px(on.0, on.1);
        assert_eq!(rig.h.engine.pointer_shape, PointerShape::Pointer);
        assert_eq!(lit(&rig), Some(0));
        rig.h.moved_px(off.0, off.1);
        assert_eq!(rig.h.engine.pointer_shape, PointerShape::Grab);
        assert_eq!(lit(&rig), None);
        rig.h.moved_px(out.0, out.1);
        assert_eq!(rig.h.engine.pointer_shape, PointerShape::Default);
    }

    #[test]
    fn a_dragged_panel_follows_the_pointer_and_neither_the_terminal_nor_its_link_hears_of_it() {
        for from_link in [false, true] {
            let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
            let home = rig.card;
            let (x, y) = if from_link { rig.linked } else { rig.beside[1] };
            rig.left((x, y), true);
            rig.h.moved_px(x + 2.0, y + 2.0);
            assert_eq!(rig.composed(), home, "a shaking hand moves nothing");
            for step in [40.0, 250.0] {
                rig.h.moved_px(x + step, y + step);
                assert_eq!(rig.h.engine.pointer_shape, PointerShape::Grabbing);
                let now = rig.composed();
                assert!((now.x - home.x - step as f32).abs() <= 1.0, "{now:?}");
                assert!((now.y - home.y - step as f32).abs() <= 1.0, "{now:?}");
            }
            let held = rig.composed();
            rig.left((x + 250.0, y + 250.0), false);
            assert_eq!(rig.composed(), held, "it stays where it is dropped");
            assert_eq!(rig.h.engine.pointer_shape, PointerShape::Grab);
            assert_eq!(rig.sent_and_opened(), (vec![], 0), "link: {from_link}");
            assert!(rig.h.engine.selection.lock().unwrap().anchors().is_none());

            rig.left((x, y), true);
            rig.left((x, y), false);
            assert_eq!(rig.sent_and_opened().0.len(), 2, "its old place is free");
        }
    }

    #[test]
    fn a_panel_that_may_not_be_dragged_leaves_every_press_to_the_terminal() {
        use crate::panels::config::{Drag, PanelItem};
        for (drag, on_title, on_line) in [(Drag::None, 1, 1), (Drag::Title, 0, 1)] {
            let mut rig = panel_rig_of(PanelItem {
                drag,
                ..PanelItem::default()
            });
            for (at, sent) in [(rig.beside[0], on_title), (rig.beside[1], on_line)] {
                rig.left(at, true);
                assert_eq!(rig.sent_and_opened().0.len(), sent, "{drag:?} {at:?}");
                rig.left(at, false);
                rig.sent_and_opened();
            }
        }
    }

    #[test]
    fn text_around_a_panel_gives_the_shell_fewer_rows_and_a_click_still_finds_its_cell() {
        let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
        rig.h.renderer.set_surface_size_for_test(1200, 800);
        let size = |rig: &PanelRig| rig.h.renderer.cells_for_window_phys(1200, 800);
        let (cols, rows) = size(&rig);
        let before = rig.h.renderer.grid_inset_top();
        rig.h.engine.apply_action(
            crate::keybind::Action::TogglePanelsAround,
            &mut rig.h.renderer,
        );
        let (cols_around, rows_around) = size(&rig);
        assert_eq!(cols, cols_around);
        assert!(rows_around < rows, "{rows_around} of {rows}");
        let inset = rig.h.renderer.grid_inset_top();
        let card = rig.composed();
        assert!(
            card.y + card.height <= inset,
            "no text behind: {card:?} {inset}"
        );
        let first_row = f64::from(inset) + 2.0;
        let (_, row, _, _) = rig.h.engine.mouse_cell(600.0, first_row, &rig.h.renderer);
        assert_eq!(row, 0);
        rig.h.engine.apply_action(
            crate::keybind::Action::TogglePanelsAround,
            &mut rig.h.renderer,
        );
        assert_eq!(size(&rig), (cols, rows));
        assert_eq!(rig.h.renderer.grid_inset_top(), before);
    }

    #[test]
    fn the_toggle_action_hides_and_shows_the_panels() {
        let mut rig = panel_rig(crate::panels::config::OpenOn::Click);
        for shown in [false, true] {
            rig.h
                .engine
                .apply_action(crate::keybind::Action::TogglePanels, &mut rig.h.renderer);
            assert_eq!(rig.panels.is_showing(), shown);
        }
    }

    #[test]
    fn cmd_click_on_a_url_opens_it_and_reports_nothing_in_mouse_mode() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.feed(b"see https://example.com/x now");
        h.clear_sent();
        h.button(MouseButton::Left, true, 8, 0, cmd());
        h.button(MouseButton::Left, false, 8, 0, cmd());
        assert!(h.sent_bytes().is_empty(), "{:?}", h.sent_bytes());
        assert_eq!(
            *opened.lock().unwrap(),
            vec![url_plan("https://example.com/x")]
        );
    }

    #[test]
    fn plain_click_on_a_url_in_mouse_mode_still_reaches_the_app() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.feed(b"see https://example.com/x now");
        h.clear_sent();
        h.button(MouseButton::Left, true, 8, 0, no_mods());
        h.button(MouseButton::Left, false, 8, 0, no_mods());
        assert_eq!(h.sent_bytes().len(), 2);
        assert!(opened.lock().unwrap().is_empty());
    }

    #[test]
    fn plain_click_on_a_url_selects_nothing_and_opens_nothing() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"see https://example.com/x now");
        h.button(MouseButton::Left, true, 8, 0, no_mods());
        h.button(MouseButton::Left, false, 8, 0, no_mods());
        assert!(opened.lock().unwrap().is_empty());
        assert!(h.sent_bytes().is_empty());
    }

    #[test]
    fn plain_click_opens_when_open_on_click_is_configured() {
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.links.open_on_click = true;
        let opened = recording_opener(&mut h);
        h.feed(b"see https://example.com/x now");
        h.button(MouseButton::Left, true, 8, 0, no_mods());
        h.button(MouseButton::Left, false, 8, 0, no_mods());
        assert_eq!(
            *opened.lock().unwrap(),
            vec![url_plan("https://example.com/x")]
        );
    }

    #[test]
    fn cmd_press_on_a_link_released_elsewhere_opens_nothing() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"see https://example.com/x now");
        h.button(MouseButton::Left, true, 8, 0, cmd());
        h.button(MouseButton::Left, false, 1, 0, cmd());
        assert!(opened.lock().unwrap().is_empty());
        assert!(h.engine.selection.lock().unwrap().anchors().is_none());
    }

    #[test]
    fn cmd_click_off_a_link_keeps_the_mouse_report() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.feed(b"see https://example.com/x now");
        h.clear_sent();
        h.button(MouseButton::Left, true, 1, 0, cmd());
        h.button(MouseButton::Left, false, 1, 0, cmd());
        assert_eq!(h.sent_bytes().len(), 2);
        assert!(opened.lock().unwrap().is_empty());
    }

    #[test]
    fn cmd_hover_underlines_and_shows_the_hand_until_cmd_lifts() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"see https://example.com/x now");
        h.moved(8, 0);
        assert!(h.engine.hover_link.lock().unwrap().is_none());
        assert_ne!(h.engine.pointer_shape, PointerShape::Pointer);

        let out = h.engine.on_modifiers(cmd(), &h.renderer);
        assert_eq!(out.set_pointer_shape, Some(PointerShape::Pointer));
        let hover = h.engine.hover_link.lock().unwrap().clone().unwrap();
        assert_eq!(
            hover.segments,
            vec![crate::links::Segment {
                row: 0,
                col_start: 4,
                col_end: 24
            }]
        );

        h.moved(1, 0);
        assert!(h.engine.hover_link.lock().unwrap().is_none());
        assert_eq!(h.engine.pointer_shape, PointerShape::Default);
        h.moved(8, 0);
        assert!(h.engine.hover_link.lock().unwrap().is_some());

        let out = h.engine.on_modifiers(no_mods(), &h.renderer);
        assert_eq!(out.set_pointer_shape, Some(PointerShape::Default));
        assert!(h.engine.hover_link.lock().unwrap().is_none());
        let again = h.engine.on_modifiers(no_mods(), &h.renderer);
        assert_eq!(again.set_pointer_shape, None);
    }

    #[test]
    fn off_a_link_the_pointer_follows_the_applications_osc22_shape() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b]22;crosshair\x1b\\plain text");
        let out = h.engine.on_modifiers(cmd(), &h.renderer);
        assert_eq!(out.set_pointer_shape, Some(PointerShape::Crosshair));
    }

    #[test]
    fn cmd_click_on_a_cwd_relative_path_with_a_line_opens_the_editor_there() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        let mut osc7 = b"\x1b]7;file://host".to_vec();
        osc7.extend_from_slice(root.to_string_lossy().as_bytes());
        osc7.push(0x07);
        h.feed(&osc7);
        h.feed(b"--> src/main.rs:12:5");
        h.button(MouseButton::Left, true, 8, 0, cmd());
        h.button(MouseButton::Left, false, 8, 0, cmd());
        let mut want = String::from("cursor://file");
        want.push_str(&root.join("src/main.rs").to_string_lossy());
        want.push_str(":12:5");
        let got = opened.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].args, vec![want]);
    }

    #[test]
    fn a_relative_path_that_does_not_exist_is_not_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        let mut osc7 = b"\x1b]7;file://host".to_vec();
        osc7.extend_from_slice(root.to_string_lossy().as_bytes());
        osc7.push(0x07);
        h.feed(&osc7);
        h.feed(b"--> src/main.rs:12:5");
        h.button(MouseButton::Left, true, 8, 0, cmd());
        h.button(MouseButton::Left, false, 8, 0, cmd());
        assert!(opened.lock().unwrap().is_empty());
    }

    #[test]
    fn an_osc8_hyperlink_opens_its_uri_not_its_text() {
        let mut h = Harness::new(SinkKind::Closure);
        let opened = recording_opener(&mut h);
        h.feed(b"\x1b]8;;https://example.com/target\x1b\\click me\x1b]8;;\x1b\\");
        h.button(MouseButton::Left, true, 2, 0, cmd());
        h.button(MouseButton::Left, false, 2, 0, cmd());
        assert_eq!(
            *opened.lock().unwrap(),
            vec![url_plan("https://example.com/target")]
        );
    }

    #[test]
    fn links_disabled_turns_cmd_click_back_into_a_plain_press() {
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.links = crate::config::MadoLinksConfig::bare();
        let opened = recording_opener(&mut h);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.feed(b"see https://example.com/x now");
        h.clear_sent();
        h.button(MouseButton::Left, true, 8, 0, cmd());
        h.button(MouseButton::Left, false, 8, 0, cmd());
        assert_eq!(h.sent_bytes().len(), 2);
        assert!(opened.lock().unwrap().is_empty());
    }

    // ── Capability parity: keys ──────────────────────────────────

    #[test]
    fn plain_key_reaches_pty() {
        let mut h = Harness::new(SinkKind::Closure);
        let out = h.key(KeyCode::Char('a'), Some("a"), no_mods());
        assert!(out.consumed);
        assert_eq!(h.sent_bytes(), vec![b"a".to_vec()]);
    }

    /// **Invariant: the operator's own keystroke snaps the view to
    /// the live tail** (2026-06-11) — the input-layer half of the
    /// scrollback-anchor contract. Output pins the view to content
    /// (terminal.rs tests); typing is the ONE thing that brings the
    /// viewport back to the prompt.
    #[test]
    fn typing_while_scrolled_snaps_view_to_bottom() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..30 {
            h.feed(b"line\r\n");
        }
        h.terminal.write().scroll_up(5);
        assert_eq!(h.terminal.read().scroll_offset(), 5);
        h.key(KeyCode::Char('a'), Some("a"), no_mods());
        assert_eq!(
            h.terminal.read().scroll_offset(),
            0,
            "a keystroke that sends bytes must snap to the live tail"
        );
        assert_eq!(h.sent_bytes(), vec![b"a".to_vec()]);
    }

    /// **Scrollback search** (2026-06-11): a query that scrolled out
    /// of the viewport must still match, and Next must bring the
    /// match into view. Pre-fix the scan covered only the visible
    /// rows — "Cmd+F for a string from two seconds ago: zero
    /// matches, silently."
    #[test]
    fn search_finds_matches_in_scrollback_and_next_scrolls_to_them() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"needle-here\r\n");
        for _ in 0..40 {
            h.feed(b"filler\r\n");
        }
        // The needle is now deep in scrollback (24-row screen).
        assert_eq!(h.terminal.read().scroll_offset(), 0);
        h.engine.apply_action(Action::SearchOpen, &mut h.renderer);
        for ch in ["n", "e", "e", "d", "l", "e"] {
            h.key(
                KeyCode::Char(ch.chars().next().unwrap()),
                Some(ch),
                no_mods(),
            );
        }
        let (count, target_abs) = {
            let st = h.engine.search.lock().unwrap();
            (
                st.matches.len(),
                st.current_match().map(|m| m.row).unwrap_or(usize::MAX),
            )
        };
        assert!(count >= 1, "scrollback content must match");
        // Query-edit already jumped the view to the active match.
        let term = h.terminal.read();
        let top_abs = term.scrollback_total() - term.scroll_offset();
        assert!(
            target_abs >= top_abs && target_abs < top_abs + term.rows(),
            "active match (abs row {target_abs}) must be inside the \
             viewport [{top_abs}, +{})",
            term.rows()
        );
    }

    /// Absolute match rows survive viewport scrolling — the matches
    /// list doesn't go stale when the operator wheels around with
    /// the overlay open.
    #[test]
    fn search_matches_keep_absolute_rows_across_scrolling() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"needle\r\n");
        for _ in 0..40 {
            h.feed(b"filler\r\n");
        }
        h.engine.apply_action(Action::SearchOpen, &mut h.renderer);
        for ch in ["n", "e", "e", "d", "l", "e"] {
            h.key(
                KeyCode::Char(ch.chars().next().unwrap()),
                Some(ch),
                no_mods(),
            );
        }
        let before: Vec<usize> = h
            .engine
            .search
            .lock()
            .unwrap()
            .matches
            .iter()
            .map(|m| m.row)
            .collect();
        h.terminal.write().scroll_down(3);
        let after: Vec<usize> = h
            .engine
            .search
            .lock()
            .unwrap()
            .matches
            .iter()
            .map(|m| m.row)
            .collect();
        assert_eq!(
            before, after,
            "absolute rows must not shift with the viewport"
        );
    }

    /// Search matches re-anchor across a grid resize (M2 review
    /// wave): the per-tick reconciler re-runs the live query when
    /// [`Terminal::grid_generation`] moves, so absolute match rows
    /// track the rewrapped layout instead of pointing at whatever
    /// content the renumbered rows now hold.
    #[test]
    fn search_matches_reanchor_after_grid_resize() {
        let mut h = Harness::new(SinkKind::Closure);
        // A 100-char wrapped line ABOVE the needle shifts the
        // needle's absolute row when the column count changes.
        let long: String = (0..100u32)
            .map(|i| char::from_digit(i % 10, 10).unwrap())
            .collect();
        h.feed(long.as_bytes());
        h.feed(b"\r\nneedle\r\n");
        h.engine.apply_action(Action::SearchOpen, &mut h.renderer);
        for ch in ["n", "e", "e", "d", "l", "e"] {
            h.key(
                KeyCode::Char(ch.chars().next().unwrap()),
                Some(ch),
                no_mods(),
            );
        }
        let rows = |h: &Harness| -> Vec<usize> {
            h.engine
                .search
                .lock()
                .unwrap()
                .matches
                .iter()
                .map(|m| m.row)
                .collect()
        };
        assert_eq!(rows(&h), vec![2], "needle on absolute row 2 at 80 cols");

        // Narrow: the wrapped line grows to 3 rows; the reconciler
        // tick re-runs the query against the fresh layout.
        h.terminal.write().resize(40, 24);
        h.engine.on_redraw_tick(&h.renderer);
        assert_eq!(
            rows(&h),
            vec![3],
            "matches re-anchored to the rewrapped layout"
        );

        // Widen back: another tick converges again.
        h.terminal.write().resize(80, 24);
        h.engine.on_redraw_tick(&h.renderer);
        assert_eq!(rows(&h), vec![2], "round trip restores match rows");
    }

    /// **Bare modifier presses must NOT clear the selection** —
    /// winit synthesizes a key event for every Cmd/Shift press, and
    /// clearing there made Cmd+C of a mouse selection structurally
    /// dead (hunt finding 2026-06-11): the Cmd press wiped the
    /// selection before the C arrived.
    #[test]
    fn bare_modifier_press_preserves_selection_so_cmd_c_works() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        // Mouse-select "hello" via drag.
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        let (x1, y1) = h.cell_px(4, 0);
        h.engine.on_mouse_moved(x1, y1, &h.renderer);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert!(h.engine.selection.lock().unwrap().is_active());

        // The bare Cmd press (synthesized key event, no text).
        let mut cmd_only = no_mods();
        cmd_only.meta = true;
        h.key(KeyCode::Unknown, None, cmd_only);
        assert!(
            h.engine.selection.lock().unwrap().is_active(),
            "bare modifier press must not clear the selection"
        );

        // Copy still extracts it (via the action seam — the chord's
        // dispatch path).
        let out = h.engine.apply_action(Action::Copy, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(h.clipboard.paste_text().unwrap(), "hello");
    }

    /// A clipboard provider that always fails — the seam for proving a
    /// write error is not laundered into a success.
    struct FailingClipboard;

    impl ClipboardProvider for FailingClipboard {
        fn copy_text(&self, _text: &str) -> Result<(), hasami::HasamiError> {
            Err(hasami::HasamiError::Empty)
        }
        fn paste_text(&self) -> Result<String, hasami::HasamiError> {
            Err(hasami::HasamiError::Empty)
        }
        fn clear(&self) -> Result<(), hasami::HasamiError> {
            Err(hasami::HasamiError::Empty)
        }
    }

    /// **A failed clipboard write must be reported as a failure.**
    ///
    /// The defect (lateral sweep, 2026-08-06): `copy_selection` was
    /// `let _ = self.clipboard.copy_text(&text); true` — the provider's
    /// `Result` was discarded and the function returned `true`
    /// regardless, under a doc-comment promising it "returns whether
    /// anything was copied". A failure was therefore byte-identical to a
    /// success at every call site, with no log either, so an operator on
    /// a session with no working pasteboard saw a normal copy and then
    /// pasted stale content.
    ///
    /// This is the shape the whole sweep was hunting: the failure mode
    /// is indistinguishable from the success mode.
    #[test]
    fn a_failed_clipboard_write_is_reported_as_failure_not_success() {
        let mut h = Harness::new_full_with_clipboard(
            SinkKind::Closure,
            None,
            10_000,
            Some(Arc::new(FailingClipboard)),
        );
        h.feed(b"hello world");

        // Mouse-select "hello" — a real, resolvable selection, so the
        // `None` arm cannot be what makes this false.
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        let (x1, y1) = h.cell_px(4, 0);
        h.engine.on_mouse_moved(x1, y1, &h.renderer);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert!(
            h.engine.selection.lock().unwrap().is_active(),
            "the selection must exist — otherwise this test would pass for the wrong reason"
        );

        assert!(
            !h.engine.copy_selection(),
            "a copy whose clipboard write failed must report false, not true"
        );
    }

    /// The positive control for the test above: the SAME selection
    /// through a working provider reports success and lands the text.
    /// Without this pair, `Consumed(false)` could be produced by a
    /// selection that never formed rather than by the write failing.
    #[test]
    fn a_successful_clipboard_write_still_reports_success() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");

        h.button(MouseButton::Left, true, 0, 0, no_mods());
        let (x1, y1) = h.cell_px(4, 0);
        h.engine.on_mouse_moved(x1, y1, &h.renderer);
        h.button(MouseButton::Left, false, 4, 0, no_mods());

        assert!(
            h.engine.copy_selection(),
            "a copy through a working clipboard must report true"
        );
        assert_eq!(h.clipboard.paste_text().unwrap(), "hello");
    }

    /// Typing real input still clears the selection (it's about to
    /// change the grid under it).
    #[test]
    fn typing_clears_selection() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.button(MouseButton::Left, false, 0, 0, no_mods());
        h.key(KeyCode::Char('x'), Some("x"), no_mods());
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "byte-sending keystrokes clear the selection"
        );
    }

    /// **Shift bypasses mouse tracking** (xterm/kitty/ghostty
    /// contract): shift+click selects terminal-side and forwards
    /// NOTHING; shift+wheel scrolls mado's scrollback.
    #[test]
    fn shift_click_and_wheel_bypass_mouse_tracking() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..30 {
            h.feed(b"line\r\n");
        }
        h.feed(b"\x1b[?1000h\x1b[?1006h"); // app enables tracking
        let mut shift = no_mods();
        shift.shift = true;

        // shift+click: no report forwarded, selection starts.
        h.button(MouseButton::Left, true, 2, 2, shift);
        assert!(
            h.sent_bytes().is_empty(),
            "shift+click must not forward a mouse report"
        );
        h.button(MouseButton::Left, false, 2, 2, shift);

        // shift held (cached from the button event) + wheel: scrolls
        // scrollback instead of forwarding.
        h.clear_sent();
        let mut shift_key = no_mods();
        shift_key.shift = true;
        h.key(KeyCode::Unknown, None, shift_key); // bare Shift press updates the cache
        h.scroll(1.0);
        assert!(
            h.sent_bytes().is_empty(),
            "shift+wheel must not forward a mouse report"
        );
        assert!(
            h.terminal.read().scroll_offset() > 0,
            "shift+wheel scrolls mado's scrollback"
        );
    }

    /// With `mouse_shift_capture` on, shift-modified clicks forward
    /// to the app WITH the shift bit (4) — the operator opted the
    /// bypass off.
    #[test]
    fn shift_capture_true_forwards_shift_clicks() {
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.behavior.mouse_shift_capture = true;
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        let mut shift = no_mods();
        shift.shift = true;
        h.button(MouseButton::Left, true, 0, 0, shift);
        assert_eq!(
            h.sent_bytes(),
            vec![b"\x1b[<4;1;1M".to_vec()],
            "captured shift click forwards with bit 4"
        );
    }

    /// Middle-click pastes via the guarded path (PasteGuard +
    /// bracketed framing).
    #[test]
    fn middle_click_pastes_guarded() {
        let mut h = Harness::new(SinkKind::Closure);
        h.clipboard.copy_text("from-selection").unwrap();
        h.button(MouseButton::Middle, true, 1, 1, no_mods());
        let sent = h.sent_bytes().concat();
        assert_eq!(sent, b"from-selection");
    }

    /// Keystrokes inside an alt-screen TUI must NOT zero the saved
    /// primary-screen scroll position — 'q' out of a pager returns
    /// the operator to where they were reading.
    #[test]
    fn alt_screen_keystroke_preserves_primary_scroll_offset() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..30 {
            h.feed(b"line\r\n");
        }
        h.terminal.write().scroll_up(5);
        h.feed(b"\x1b[?1049h"); // pager opens
        h.key(KeyCode::Char('q'), Some("q"), no_mods());
        h.feed(b"\x1b[?1049l"); // pager exits
        assert_eq!(
            h.terminal.read().scroll_offset(),
            5,
            "typing in the alt screen must not discard the primary reading position"
        );
    }

    /// Mouse reports are NOT operator look-at-the-prompt intent —
    /// wheel forwarding in mouse-tracking mode must not move a
    /// scrolled primary viewport. (Guards the write_key_input /
    /// pty.write split.)
    #[test]
    fn mouse_report_does_not_snap_view_to_bottom() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..30 {
            h.feed(b"line\r\n");
        }
        h.terminal.write().scroll_up(7);
        // Enable mouse tracking so the wheel forwards reports.
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        h.scroll(1.0);
        assert_eq!(
            h.terminal.read().scroll_offset(),
            7,
            "forwarded mouse reports must not move the operator's view"
        );
    }

    /// **Alternate-scroll** (xterm 1007 semantics, default-on like
    /// kitty/ghostty): wheel in a full-screen TUI without mouse
    /// tracking maps to arrow keys — DECCKM picks CSI vs SS3 — so
    /// less/man scroll content instead of a no-op.
    #[test]
    fn wheel_in_alt_screen_sends_arrow_keys() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b[?1049h"); // alt screen, no mouse tracking
        h.scroll(1.0);
        let sent = h.sent_bytes().concat();
        assert!(
            !sent.is_empty() && sent.chunks(3).all(|c| c == b"\x1b[A"),
            "wheel-up in alt screen must emit CSI A repeats: {sent:?}"
        );
        // Application cursor-keys mode flips the encoding to SS3.
        h.feed(b"\x1b[?1h");
        h.clear_sent();
        h.scroll(-1.0);
        let sent = h.sent_bytes().concat();
        assert!(
            !sent.is_empty() && sent.chunks(3).all(|c| c == b"\x1bOB"),
            "wheel-down under DECCKM must emit SS3 B repeats: {sent:?}"
        );
    }

    #[test]
    fn kitty_encoded_key_reaches_pty_when_mode_active() {
        let mut h = Harness::new(SinkKind::Closure);
        // Push kitty flags=1 (disambiguate) — the mirror Terminal
        // tracks the stack from the byte stream.
        h.feed(b"\x1b[>1u");
        let out = h.key(KeyCode::Escape, None, no_mods());
        assert!(out.consumed);
        let expected = crate::keybind::kitty_encode_key(&KeyCode::Escape, &None, &no_mods(), 1)
            .expect("escape must kitty-encode under flags=1");
        assert_eq!(h.sent_bytes(), vec![expected]);
    }

    // ── Capability parity: copy / paste ──────────────────────────

    #[test]
    fn double_click_word_copy_on_select_then_copy_action() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        // Double-click on "hello": press/release/press/release at the
        // same cell within the 400ms multi-click window.
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello",
            "copy_on_select must copy the word selection on release"
        );
        // Explicit Copy action over the same live selection.
        let out = h.engine.apply_action(Action::Copy, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(h.clipboard.paste_text().unwrap(), "hello");
        // No mouse tracking armed — selection traffic never reaches
        // the PTY.
        assert!(h.sent_bytes().is_empty());
    }

    // ── Copy the previous command's output (OSC 133 zone) ────────
    //
    // The bytes below are what a shell-integration-sourced shell
    // actually writes, in order: `A` when the prompt is about to be
    // drawn, `B` once it is drawn, `C` after Enter (first row of
    // output), `D;<code>` when the command finishes — and the NEXT
    // `A` is what closes the zone, so the tests emit it explicitly
    // rather than letting it hide inside a helper.

    /// One command cycle up to (not including) the next prompt's `A`.
    /// On an 80x24 grid fed from a fresh Terminal this lands `A`/`B`
    /// on grid row 0, `C` on row 1, and output on rows 1..=n.
    fn command_cycle(command: &str, output: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x1b]133;A\x1b\\");
        bytes.extend_from_slice(b"$ ");
        bytes.extend_from_slice(command.as_bytes());
        bytes.extend_from_slice(b"\x1b]133;B\x1b\\");
        // The shell echoes the Enter that starts the command.
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"\x1b]133;C\x1b\\");
        for line in output {
            bytes.extend_from_slice(line.as_bytes());
            bytes.extend_from_slice(b"\r\n");
        }
        bytes.extend_from_slice(b"\x1b]133;D;0\x1b\\");
        bytes
    }

    /// The `A` of the prompt drawn AFTER a command — the mark that
    /// closes the zone.
    const NEXT_PROMPT: &[u8] = b"\x1b]133;A\x1b\\";

    #[test]
    fn copy_last_command_output_selects_and_copies_the_zone() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(&command_cycle("echo two lines", &["alpha", "beta"]));
        h.feed(NEXT_PROMPT);

        let out = h
            .engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "alpha\nbeta",
            "the zone is the OUTPUT rows only — never the command line \
             above it, never the next prompt below it",
        );
        assert!(
            h.engine.selection.lock().unwrap().is_active(),
            "the operator must SEE what landed on the clipboard",
        );
        // Selecting is not typing: nothing reaches the shell.
        assert!(h.sent_bytes().is_empty());
    }

    /// The zone copy and `Action::Copy` are the SAME copy: the action
    /// leaves a selection that the ordinary copy path extracts to the
    /// identical text, and the explicit copy is not gated on
    /// `copy_on_select` (which governs the mouse-release ritual only).
    #[test]
    fn copy_last_command_output_goes_through_the_shared_copy_path() {
        let mut h = Harness::new(SinkKind::Closure);
        // copy_on_select OFF — an explicit action must still copy.
        h.engine.behavior.copy_on_select = false;
        h.feed(&command_cycle("ls", &["alpha", "beta"]));
        h.feed(NEXT_PROMPT);

        h.engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        let via_zone = h.clipboard.paste_text().unwrap();
        assert_eq!(via_zone, "alpha\nbeta");

        // Re-copy the selection the zone action left behind through
        // Cmd+C's path — same bytes, so there is one extraction rule
        // and one clipboard write, not two.
        h.clipboard.copy_text("SENTINEL").unwrap();
        let out = h.engine.apply_action(Action::Copy, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            via_zone,
            "Action::Copy over the zone's selection must reproduce it exactly",
        );
    }

    /// The whole point of the feature: the output scrolled. The zone's
    /// first row is then ABOVE the viewport top, where the viewport-
    /// relative anchor API has no row to name — the capture parks the
    /// viewport at the top of scrollback to address it.
    #[test]
    fn copy_last_command_output_reaches_a_zone_above_the_viewport() {
        let mut h = Harness::new(SinkKind::Closure);
        let lines: Vec<String> = (1..=40).map(|n| ["out", &n.to_string()].concat()).collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        h.feed(&command_cycle("seq 40", &refs));
        h.feed(NEXT_PROMPT);

        // Premise check: the zone really did scroll off the top.
        {
            let term = h.terminal.read();
            let view_top = term.scrollback_total() - term.scroll_offset();
            let zone = term
                .prompt_marks()
                .last_command_zone(usize::MAX)
                .expect("the cycle recorded a zone");
            assert!(
                zone.start < view_top,
                "test premise: zone start {} must be above the viewport top {view_top}",
                zone.start,
            );
        }

        h.engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        let copied = h.clipboard.paste_text().unwrap();
        assert_eq!(
            copied.lines().count(),
            40,
            "every output row is copied, not just the visible ones: {copied:?}",
        );
        assert!(copied.starts_with("out1\n"), "copied: {copied:?}");
        assert!(copied.ends_with("\nout40"), "copied: {copied:?}");
    }

    /// The capture borrows the scroll offset to address absolute rows
    /// and must hand it back untouched — an operator reading history
    /// does not get yanked to the bottom for pressing copy.
    #[test]
    fn copy_last_command_output_restores_the_scroll_offset() {
        let mut h = Harness::new(SinkKind::Closure);
        let lines: Vec<String> = (1..=40).map(|n| ["out", &n.to_string()].concat()).collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        h.feed(&command_cycle("seq 40", &refs));
        h.feed(NEXT_PROMPT);
        h.terminal.write().scroll_up(7);
        assert_eq!(h.terminal.read().scroll_offset(), 7);

        h.engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        assert_eq!(
            h.terminal.read().scroll_offset(),
            7,
            "the viewport must be exactly where the operator left it",
        );
        assert_eq!(h.clipboard.paste_text().unwrap().lines().count(), 40);
    }

    /// A command that printed nothing (`cd /tmp`) has a zero-height
    /// zone. Copying "the row at zone.start" would put the NEXT
    /// PROMPT on the clipboard and pass it off as output — so the
    /// action does nothing at all.
    #[test]
    fn copy_last_command_output_ignores_a_command_with_no_output() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(&command_cycle("cd /tmp", &[]));
        h.feed(NEXT_PROMPT);
        h.clipboard.copy_text("SENTINEL").unwrap();

        let out = h
            .engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "SENTINEL",
            "an empty zone must not copy the next prompt line",
        );
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "an empty zone must not highlight anything",
        );
    }

    /// Fresh session (or a shell that never sourced the integration):
    /// there is no zone. A no-op — not an error, and specifically not
    /// destructive of whatever the operator already had selected.
    #[test]
    fn copy_last_command_output_is_a_noop_with_no_previous_command() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        // A live mouse selection the action must leave alone.
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        h.clipboard.copy_text("SENTINEL").unwrap();

        let out = h
            .engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "SENTINEL",
            "no marks ⇒ nothing copied",
        );
        // The pre-existing selection survived, byte for byte.
        h.engine.apply_action(Action::Copy, &mut h.renderer);
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello",
            "a no-op must not clear the operator's own selection",
        );
    }

    /// Once the output has rolled out of the retained scrollback the
    /// marks addressing it are dropped (`PromptHistory::
    /// shift_on_evict`). The action must then copy NOTHING — a stale
    /// row range would silently hand over whatever text now occupies
    /// those rows.
    #[test]
    fn copy_last_command_output_is_a_noop_once_the_zone_scrolls_out() {
        // 4 retained history rows: the zone rolls off after ~40 lines
        // instead of the 10,000 the default would need.
        let mut h = Harness::new_with_scrollback(SinkKind::Closure, 4);
        h.feed(&command_cycle("echo two lines", &["alpha", "beta"]));
        h.feed(NEXT_PROMPT);
        // Sanity: the zone existed before the eviction.
        assert!(
            h.terminal
                .read()
                .prompt_marks()
                .last_command_zone(usize::MAX)
                .is_some(),
            "test premise: a zone exists before the grid rolls over",
        );
        // Push the whole cycle out through the front of scrollback.
        for _ in 0..60 {
            h.feed(b"\r\n");
        }
        assert!(
            h.terminal
                .read()
                .prompt_marks()
                .last_command_zone(usize::MAX)
                .is_none(),
            "test premise: eviction dropped the marks",
        );
        h.clipboard.copy_text("SENTINEL").unwrap();

        let out = h
            .engine
            .apply_action(Action::CopyLastCommandOutput, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "SENTINEL",
            "an evicted zone must copy nothing, never stale rows",
        );
        assert!(!h.engine.selection.lock().unwrap().is_active());
    }

    /// **Copy-on-release totality** (operator report 2026-06-12): a
    /// plain drag-select followed by a release ALWAYS lands the
    /// highlight on the clipboard — the release routing is now
    /// state-derived, so there is no event-time path that forwards a
    /// drag's release to the app instead of copying. The pre-fix
    /// `release_routing(tracking_on, shift_local)` branch could route a
    /// drag's release to the app when tracking flipped on mid-drag.
    #[test]
    fn drag_release_always_copies_the_selection() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        // Mouse tracking arms MID-DRAG (a TUI enabling SGR mouse while
        // the operator is dragging) — the pre-fix event-time release
        // routing would have forwarded this release. State-derived
        // routing copies regardless.
        h.feed(b"\x1b[?1006h\x1b[?1000h");
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello",
            "a drag's release must commit the selection even if tracking armed mid-drag"
        );
    }

    /// **Lift-to-copy default** (operator directive 2026-07-06): with
    /// `deselect_on_copy` on (the production default), a drag-select's
    /// release BOTH copies the highlight AND clears it — so lifting the
    /// mouse copies and unhighlights, and no click is ever needed to copy.
    #[test]
    fn deselect_on_copy_lift_copies_and_unhighlights() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        h.engine.behavior.deselect_on_copy = true; // the production default
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello",
            "the lift must copy the highlight"
        );
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "the lift must clear the highlight when deselect_on_copy is on"
        );
    }

    /// **Config opt-out** (expand-not-replace, 2026-07-06): with
    /// `deselect_on_copy` OFF the release still auto-copies but KEEPS the
    /// highlight live — the pre-2026-07-06 copy-without-deselect behavior,
    /// preserved as a config, not coded away.
    #[test]
    fn deselect_off_keeps_the_highlight_after_the_release_copy() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        h.engine.behavior.deselect_on_copy = false;
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert_eq!(h.clipboard.paste_text().unwrap(), "hello");
        assert!(
            h.engine.selection.lock().unwrap().is_active(),
            "deselect_on_copy=false must keep the highlight live after the copy"
        );
    }

    /// **Orphaned-drag recovery** (operator report 2026-06-12, the
    /// copy-on-release regression's safety net): if a release is
    /// DROPPED upstream (the early-return-on-title drain bug ate it),
    /// the highlight stays live; the operator's NEXT press commits the
    /// stranded selection before starting the new gesture. This is the
    /// `Selecting × LeftPress → CompleteOrphanedDrag` arm, exercised
    /// through the real engine: a press with no intervening release.
    #[test]
    fn next_press_recovers_an_orphaned_drag_highlight() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        // Drag-select "hello" — but NEVER send the release (simulating
        // a release the adapter dropped on the title-OSC tick).
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        // Nothing copied yet — the release that would have copied was
        // lost.
        assert!(
            h.clipboard.paste_text().unwrap_or_default().is_empty(),
            "no copy should have happened without a release"
        );
        // The operator clicks elsewhere — the orphaned highlight lands
        // on the clipboard at this press.
        h.button(MouseButton::Left, true, 8, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello",
            "a dropped release's highlight must reach the clipboard at the next press"
        );
    }

    /// Config round-trip for `selection.word_chars` (M3 review
    /// 2026-06-12): a custom boundary set must change double-click
    /// bounds through the PRODUCTION call path (engine `word_span_at` →
    /// `selection::word_bounds_in_row`). The rule-level matrix in
    /// selection.rs already proves the snap rule honors the set; this
    /// pins the wiring that used to hard-code `""`.
    #[test]
    fn double_click_word_snap_honors_configured_word_chars() {
        // Default rule (empty set): ':' is a boundary, the click
        // grabs only "path".
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"path:to:file next");
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        assert_eq!(h.clipboard.paste_text().unwrap(), "path");

        // Configured boundary set " " (space only): ':' becomes
        // word-interior, the same double-click grabs the whole
        // colon-joined token — proof the knob reaches the snap rule.
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.behavior.word_chars = " ".into();
        h.feed(b"path:to:file next");
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "path:to:file",
            "configured boundary set must keep ':' word-interior on double-click"
        );
    }

    // ── Extend gestures (competitive queue 2026-06-12) ───────────

    /// Shift+left-click extends the existing selection to the click
    /// point (xterm/kitty/ghostty convention); release lands the
    /// extended text on the clipboard via `copy_on_select`.
    #[test]
    fn shift_click_extends_existing_selection() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world wide");
        // Drag-select "hello".
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert_eq!(h.clipboard.paste_text().unwrap(), "hello");

        // Shift+click at col 10 extends to "hello world".
        let mut shift = no_mods();
        shift.shift = true;
        h.button(MouseButton::Left, true, 10, 0, shift);
        h.button(MouseButton::Left, false, 10, 0, shift);
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello world",
            "shift+click must extend the selection to the click point"
        );
        // Continuing to drag after the shift-click keeps extending.
        h.button(MouseButton::Left, true, 10, 0, shift);
        h.moved(15, 0);
        h.button(MouseButton::Left, false, 15, 0, shift);
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "hello world wide",
            "shift-drag after the extend click keeps extending"
        );
    }

    /// Shift+click with NO existing selection creates none — it
    /// falls through to the plain click path, and a motionless click
    /// is not a selection.
    #[test]
    fn shift_click_without_selection_creates_none() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        let mut shift = no_mods();
        shift.shift = true;
        h.button(MouseButton::Left, true, 3, 0, shift);
        h.button(MouseButton::Left, false, 3, 0, shift);
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "shift+click with nothing to extend must not create a selection"
        );
    }

    /// Double-click-drag extends by WORDS: both ends snap to word
    /// boundaries and the origin word stays fully selected.
    #[test]
    fn double_click_drag_extends_by_words() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"alpha bravo charlie");
        // Double-click lands on "alpha"; button stays down.
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        h.button(MouseButton::Left, true, 2, 0, no_mods());
        // Drag into the middle of "charlie" (col 14) — both ends
        // word-snap: alpha's start, charlie's end.
        h.moved(14, 0);
        h.button(MouseButton::Left, false, 14, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "alpha bravo charlie",
            "word drag must snap BOTH ends to word boundaries"
        );
        // Reverse word-drag: double-click "charlie", drag back into
        // "alpha" — origin word stays fully selected.
        h.feed(b"\x1b[H"); // cursor home, content unchanged
        h.button(MouseButton::Left, true, 14, 0, no_mods());
        h.button(MouseButton::Left, false, 14, 0, no_mods());
        h.button(MouseButton::Left, true, 14, 0, no_mods());
        h.moved(2, 0);
        h.button(MouseButton::Left, false, 2, 0, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "alpha bravo charlie",
            "reverse word drag must keep the origin word fully selected"
        );
    }

    /// Triple-click-drag extends by LINES: every motion re-spans to
    /// full rows covering origin line through pointer line.
    #[test]
    fn triple_click_drag_extends_by_lines() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"one\r\ntwo\r\nthree");
        // Triple-click row 0; button stays down after press #3.
        h.button(MouseButton::Left, true, 1, 0, no_mods());
        h.button(MouseButton::Left, false, 1, 0, no_mods());
        h.button(MouseButton::Left, true, 1, 0, no_mods());
        h.button(MouseButton::Left, false, 1, 0, no_mods());
        h.button(MouseButton::Left, true, 1, 0, no_mods());
        // Drag down to row 2.
        h.moved(1, 2);
        h.button(MouseButton::Left, false, 1, 2, no_mods());
        assert_eq!(
            h.clipboard.paste_text().unwrap(),
            "one\ntwo\nthree",
            "line drag must span full rows from origin line to pointer line"
        );
    }

    /// The per-tick reconciler collapses a dangling selection
    /// (anchors that no longer resolve — RIS rebuild here, scrollback
    /// eviction in the terminal-level tests) to `None`: `is_active()`
    /// never advertises a highlight that cannot render or extract.
    #[test]
    fn reconciler_clears_dangling_selection() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world");
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(4, 0);
        h.button(MouseButton::Left, false, 4, 0, no_mods());
        assert!(h.engine.selection.lock().unwrap().is_active());
        h.feed(b"\x1bc"); // RIS — grids rebuilt, anchors dangle
        h.engine.on_redraw_tick(&h.renderer);
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "dangling selection must collapse to None on the next tick"
        );
    }

    /// Scrollback eviction through the engine: select, stream past
    /// the cap, tick — the selection state collapses instead of
    /// holding garbage.
    #[test]
    fn eviction_clears_selection_through_engine_tick() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"doomed");
        h.button(MouseButton::Left, true, 0, 0, no_mods());
        h.moved(5, 0);
        h.button(MouseButton::Left, false, 5, 0, no_mods());
        assert!(h.engine.selection.lock().unwrap().is_active());
        // Default cap is 10_000 — stream past it so "doomed" evicts.
        for _ in 0..10_060 {
            h.feed(b"\r\nf");
        }
        h.engine.on_redraw_tick(&h.renderer);
        assert!(
            !h.engine.selection.lock().unwrap().is_active(),
            "evicted selection must collapse to None, not stale coordinates"
        );
    }

    #[test]
    fn paste_is_bracketed_and_pasteguard_sanitized() {
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            // Bracketed paste armed by the application.
            h.feed(b"\x1b[?2004h");
            // Clipboard payload embeds the bracketed-paste terminator
            // — the classic paste-injection vector.
            h.clipboard.copy_text("echo hi\x1b[201~rm -rf /").unwrap();
            let out = h.engine.apply_action(Action::Paste, &mut h.renderer);
            assert!(matches!(out, ActionOutcome::Consumed(_)));
            assert_eq!(
                h.sent_bytes(),
                vec![b"\x1b[200~echo hirm -rf /\x1b[201~".to_vec()],
                "paste must be framed AND PasteGuard-sanitized in every sink config"
            );
        }
    }

    #[test]
    fn a_paste_from_the_host_is_its_own_text_and_never_the_clipboard() {
        let mut h = Harness::new(SinkKind::Control);
        h.feed(b"\x1b[?2004h");
        h.clipboard.copy_text("from the clipboard").unwrap();
        h.engine.on_paste("from the\x1b[201~ pane");
        assert_eq!(
            h.sent_bytes(),
            vec![b"\x1b[200~from the pane\x1b[201~".to_vec()]
        );
    }

    #[test]
    fn paste_image_writes_and_pastes_a_temp_png_path() {
        use hasami::ClipboardImage;
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h"); // arm bracketed paste
            // A 1×1 opaque-red image on the clipboard, no text — the
            // copied-screenshot shape.
            h.clipboard.set_image(ClipboardImage {
                width: 1,
                height: 1,
                rgba: vec![255, 0, 0, 255],
            });
            let out = h.engine.apply_action(Action::Paste, &mut h.renderer);
            assert!(matches!(out, ActionOutcome::Consumed(_)));
            let sent = h.sent_bytes();
            assert_eq!(sent.len(), 1, "the pasted path is one framed write");
            let framed = String::from_utf8(sent[0].clone()).expect("path is utf8");
            let path = framed
                .strip_prefix("\x1b[200~")
                .and_then(|p| p.strip_suffix("\x1b[201~"))
                .expect("bracketed framing")
                .to_string();
            assert!(path.ends_with(".png "), "a drop-shaped path: {path:?}");
            let path = path.trim_end().replace('\\', "");
            assert!(
                path.contains("mado-drop-"),
                "pasted a mado drop path, got {path:?}"
            );
            // The path points at a REAL decodable PNG of the right size —
            // exactly what a file-loading TUI reads back.
            let bytes = std::fs::read(&path).expect("temp png exists on disk");
            let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .expect("pasted file is a valid png");
            assert_eq!((img.width(), img.height()), (1, 1));
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn paste_falls_back_to_text_when_no_image() {
        // No image on the clipboard ⇒ the existing text paste path is
        // unchanged (the image probe returns Empty and we fall through).
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b[?2004h");
        h.clipboard.copy_text("plain text").unwrap();
        h.engine.apply_action(Action::Paste, &mut h.renderer);
        assert_eq!(
            h.sent_bytes(),
            vec![b"\x1b[200~plain text\x1b[201~".to_vec()],
            "no image ⇒ ordinary bracketed text paste"
        );
    }

    #[test]
    fn paste_and_drop_reach_the_pty_as_one_atomic_framed_write() {
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            h.clipboard.set_image(hasami::ClipboardImage {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 255, 255],
            });
            h.engine.apply_action(Action::Paste, &mut h.renderer);
            h.engine
                .drop_file(std::path::Path::new("/tmp/shot it's.png"));
            let sent = h.sent_bytes();
            assert_eq!(sent.len(), 2, "one write per paste, one per drop: {sent:?}");
            for w in &sent {
                assert!(w.starts_with(b"\x1b[200~") && w.ends_with(b"\x1b[201~"));
            }
            let image = String::from_utf8(sent[0].clone()).unwrap();
            assert!(image.contains("mado-drop-") && image.contains(".png"));
            assert_eq!(
                sent[1],
                b"\x1b[200~/tmp/shot\\ it\\'s.png \x1b[201~".to_vec()
            );
            let _ = std::fs::remove_file(
                image
                    .trim_start_matches("\x1b[200~")
                    .trim_end_matches("\x1b[201~")
                    .trim_end()
                    .replace('\\', ""),
            );
        }
    }

    fn png_payload() -> crate::file_drop::Payload {
        let png = crate::clipboard_store::encode_clipboard_png(2, 1, &[9; 8]).unwrap();
        crate::file_drop::Payload::Image(crate::file_drop::ImageKind::Png, png)
    }

    fn framed_body(sent: &[u8]) -> String {
        String::from_utf8(sent.to_vec())
            .unwrap()
            .strip_prefix("\x1b[200~")
            .and_then(|b| b.strip_suffix("\x1b[201~"))
            .expect("bracketed framing")
            .to_owned()
    }

    #[test]
    fn cmd_v_with_text_and_an_image_on_the_clipboard_pastes_the_text() {
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            h.clipboard.copy_text("the words").unwrap();
            h.clipboard.set_image(hasami::ClipboardImage {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255],
            });
            let payload = png_payload();
            h.engine
                .set_pasteboard(Arc::new(move || Some(payload.clone())));
            h.key(KeyCode::Char('v'), Some("v"), cmd());
            assert_eq!(
                h.sent_bytes(),
                vec![b"\x1b[200~the words\x1b[201~".to_vec()],
                "{kind:?}: text wins over any image"
            );
        }
    }

    #[test]
    fn cmd_v_with_only_a_pasteboard_image_pastes_one_escaped_drop_path() {
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            let payload = png_payload();
            h.engine
                .set_pasteboard(Arc::new(move || Some(payload.clone())));
            h.key(KeyCode::Char('v'), Some("v"), cmd());
            let sent = h.sent_bytes();
            assert_eq!(sent.len(), 1, "{kind:?}: one framed write");
            let body = framed_body(&sent[0]);
            let words = split_unescaped(&body);
            assert_eq!(words.len(), 1, "{body:?}");
            let path = std::path::PathBuf::from(&words[0]);
            assert_eq!(
                body,
                crate::file_drop::paste_text(std::slice::from_ref(&path))
            );
            assert!(
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("mado-drop-"),
                "{path:?}"
            );
            let img = image::open(&path).expect("a loadable png");
            assert_eq!((img.width(), img.height()), (2, 1));
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn cmd_v_after_a_finder_copy_pastes_every_path_not_the_filename_text() {
        let paths = vec![
            std::path::PathBuf::from("/Users/op/Screen Shot 1.png"),
            std::path::PathBuf::from("/Users/op/notes.txt"),
        ];
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            h.clipboard.copy_text("Screen Shot 1.png").unwrap();
            let files = crate::file_drop::Payload::Files(paths.clone());
            h.engine
                .set_pasteboard(Arc::new(move || Some(files.clone())));
            h.key(KeyCode::Char('v'), Some("v"), cmd());
            let sent = h.sent_bytes();
            assert_eq!(sent.len(), 1, "{kind:?}");
            assert_eq!(framed_body(&sent[0]), crate::file_drop::paste_text(&paths));
        }
    }

    #[test]
    fn cmd_v_of_a_screenshot_thumbnail_pastes_a_copy_a_shell_can_read() {
        let root = std::env::temp_dir().join(format!(
            "mado-engine-ephemeral-{}-{}",
            std::process::id(),
            crate::file_drop::DROP_TEMP.name("")
        ));
        let shot_dir = root.join("TemporaryItems").join("NSIRD_screencaptureui_t");
        std::fs::create_dir_all(&shot_dir).unwrap();
        let shot = shot_dir.join("Screenshot 2.png");
        std::fs::write(&shot, b"png").unwrap();
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            let files = crate::file_drop::Payload::Files(vec![shot.clone()]);
            h.engine
                .set_pasteboard(Arc::new(move || Some(files.clone())));
            h.key(KeyCode::Char('v'), Some("v"), cmd());
            let sent = h.sent_bytes();
            assert_eq!(sent.len(), 1, "{kind:?}");
            let body = framed_body(&sent[0]);
            let words = split_unescaped(&body);
            assert_eq!(words.len(), 1, "{body:?}");
            let pasted = std::path::PathBuf::from(&words[0]);
            assert!(!crate::file_drop::is_ephemeral(&pasted), "{pasted:?}");
            assert_eq!(pasted.file_name().unwrap(), "Screenshot 2.png");
            assert_eq!(std::fs::read(&pasted).unwrap(), b"png");
            let _ = std::fs::remove_dir_all(pasted.parent().unwrap());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cmd_v_with_nothing_pasteable_writes_nothing_and_says_so() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b[?2004h");
        h.key(KeyCode::Char('v'), Some("v"), cmd());
        assert!(h.sent_bytes().is_empty());
        let pill = h.engine.pill_frame().expect("the refusal is shown");
        assert_eq!(pill.text, "refused: no file or image");
        assert!(pill.refused);
    }

    #[test]
    fn a_text_paste_shows_no_attachment_pill() {
        let mut h = Harness::new(SinkKind::Closure);
        h.clipboard.copy_text("words").unwrap();
        h.key(KeyCode::Char('v'), Some("v"), cmd());
        assert_eq!(h.engine.pill_frame(), None);
    }

    #[test]
    fn a_pasted_image_names_its_file_and_size_in_the_pill() {
        let mut h = Harness::new(SinkKind::Closure);
        let payload = png_payload();
        h.engine
            .set_pasteboard(Arc::new(move || Some(payload.clone())));
        h.key(KeyCode::Char('v'), Some("v"), cmd());
        let body = String::from_utf8(h.sent_bytes()[0].clone()).unwrap();
        let path = std::path::PathBuf::from(split_unescaped(&body).remove(0));
        let size = std::fs::metadata(&path).unwrap().len();
        let pill = h.engine.pill_frame().expect("an attachment pill");
        assert!(
            pill.text.starts_with("attached mado-drop-"),
            "{}",
            pill.text
        );
        assert!(
            pill.text.ends_with(&format!(".png · {size} B")),
            "{}",
            pill.text
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn drops_and_refusals_from_the_inbox_each_restate_the_pill() {
        let inbox = crate::file_drop::Inbox::new();
        let mut h = Harness::new(SinkKind::Closure);
        inbox.push(vec![
            std::path::PathBuf::from("/tmp/one.png"),
            std::path::PathBuf::from("/tmp/two.png"),
        ]);
        h.engine.deliver_drops(&inbox);
        assert_eq!(h.engine.pill_frame().unwrap().text, "attached 2 files");
        inbox.refuse();
        h.engine.deliver_drops(&inbox);
        assert_eq!(
            h.engine.pill_frame().unwrap().text,
            "refused: no file or image"
        );
        assert_eq!(h.sent_bytes().len(), 1, "a refusal writes nothing");
    }

    // ── Capability parity: search overlay ────────────────────────

    #[test]
    fn search_open_query_next_close_through_engine() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"hello world hello");
        let out = h.engine.apply_action(Action::SearchOpen, &mut h.renderer);
        assert!(matches!(out, ActionOutcome::Consumed(_)));
        // Typed query characters route to the overlay, never the PTY.
        h.key(KeyCode::Char('h'), Some("h"), no_mods());
        h.key(KeyCode::Char('e'), Some("e"), no_mods());
        {
            let st = h.engine.search.lock().unwrap();
            assert!(st.active);
            assert_eq!(st.query, "he");
            assert!(st.match_count() >= 2, "two 'he' occurrences seeded");
        }
        let before = h.engine.search.lock().unwrap().current;
        assert!(matches!(
            h.engine.apply_action(Action::SearchNext, &mut h.renderer),
            ActionOutcome::Consumed(_)
        ));
        let after = h.engine.search.lock().unwrap().current;
        assert_ne!(before, after, "SearchNext must advance the match cursor");
        assert!(matches!(
            h.engine.apply_action(Action::SearchClose, &mut h.renderer),
            ActionOutcome::Consumed(_)
        ));
        assert!(!h.engine.search.lock().unwrap().active);
        assert!(
            h.sent_bytes().is_empty(),
            "overlay input must never leak to the PTY"
        );
    }

    /// The overlay machine is authoritative for routing; the
    /// renderer-shared `SearchState.active` / `DirPickerState.open`
    /// cells are write-only mirrors maintained by
    /// `apply_overlay_step`. This pins the mirror in sync across
    /// open / switch / close (tier-honest: the mirror pair is
    /// only-mitigated — one writer + this test, not a type).
    #[test]
    fn overlay_machine_state_mirrors_shared_cells() {
        let mut h = Harness::new(SinkKind::Closure);
        let mut failures: Vec<String> = Vec::new();
        let mut check = |h: &Harness, want: Overlay, when: &str| {
            let search_active = h.engine.search.lock().unwrap().active;
            let dp_open = h.engine.dir_picker.lock().unwrap().open;
            let sp_open = h.engine.session_picker.lock().unwrap().open;
            // (search_active, dir_picker_open, session_picker_open).
            let want_cells = match want {
                Overlay::None => (false, false, false),
                Overlay::Search => (true, false, false),
                Overlay::DirPicker => (false, true, false),
                // The rename sub-mode keeps the session-picker board open.
                Overlay::SessionPicker | Overlay::SessionRename => (false, false, true),
                Overlay::Recovery => (false, false, false),
            };
            if h.engine.overlay != want || (search_active, dp_open, sp_open) != want_cells {
                failures.push(format!(
                    "{when}: machine={:?} (want {want:?}), mirror=(search {search_active}, \
                     dir {dp_open}, session {sp_open}) want {want_cells:?}",
                    h.engine.overlay
                ));
            }
        };
        check(&h, Overlay::None, "fresh engine");
        h.engine.apply_action(Action::SearchOpen, &mut h.renderer);
        check(&h, Overlay::Search, "after SearchOpen");
        // Injected switch: the single-enum machine closes the search
        // bar when the picker opens over it (decision 2026-06-12).
        h.engine
            .apply_action(Action::DirPickerOpen, &mut h.renderer);
        check(&h, Overlay::DirPicker, "after DirPickerOpen over Search");
        // Session picker switches over the dir picker (same single-enum
        // switch semantics — dir picker closes, session picker opens).
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        check(
            &h,
            Overlay::SessionPicker,
            "after SessionPickerOpen over DirPicker",
        );
        // Raw Esc closes the picker (raw-key class, not the atlas).
        h.key(KeyCode::Escape, None, no_mods());
        check(&h, Overlay::None, "after Esc closed the picker");
        assert!(
            failures.is_empty(),
            "{} mirror desyncs:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    // ── Ctrl-S session picker (praça browse + switch) ────────────

    use crate::session_picker::{CreateSpec, RowKind, SessionPickerBridge, SessionPickerRow};

    /// A recording session-picker bridge: returns a fixed frecency-
    /// ranked roster (filtered by a simple substring on `label` so the
    /// engine's filter wiring is exercised) and records every
    /// `switch_to` so a test can assert the SAME-channel post happened.
    struct RecordingBridge {
        roster: Vec<SessionPickerRow>,
        switched: Arc<StdMutex<Vec<SessionId>>>,
    }

    impl RecordingBridge {
        fn new(roster: Vec<(SessionId, &str)>) -> (Self, Arc<StdMutex<Vec<SessionId>>>) {
            let switched = Arc::new(StdMutex::new(Vec::new()));
            let roster = roster
                .into_iter()
                .map(|(id, label)| SessionPickerRow {
                    label: label.to_owned(),
                    kind: RowKind::Switch(id),
                    urgency: None,
                })
                .collect();
            (
                Self {
                    roster,
                    switched: Arc::clone(&switched),
                },
                switched,
            )
        }
    }

    impl SessionPickerBridge for RecordingBridge {
        fn list(&self, query: &str, _now: u64) -> Vec<SessionPickerRow> {
            // Empty query → full frecency-ordered roster (the bridge
            // owns the ranking; mirror praca's empty-query semantics).
            // Non-empty → substring filter on the label (the engine just
            // forwards the typed query; the real bridge fuzzy-matches).
            if query.trim().is_empty() {
                self.roster.clone()
            } else {
                self.roster
                    .iter()
                    .filter(|r| r.label.contains(query))
                    .cloned()
                    .collect()
            }
        }

        fn switch_to(&self, session: SessionId) -> bool {
            self.switched.lock().unwrap().push(session);
            true
        }

        fn create_and_switch(&self, _spec: CreateSpec, _now: u64) -> bool {
            // Create is not exercised by the switch-path tests; record
            // nothing and report no-op.
            false
        }
    }

    struct CountingBridge {
        refreshed: Arc<StdMutex<usize>>,
    }

    impl SessionPickerBridge for CountingBridge {
        fn list(&self, _query: &str, _now: u64) -> Vec<SessionPickerRow> {
            Vec::new()
        }

        fn switch_to(&self, _session: SessionId) -> bool {
            false
        }

        fn create_and_switch(&self, _spec: CreateSpec, _now: u64) -> bool {
            false
        }

        fn refresh(&self, _now: u64) {
            *self.refreshed.lock().unwrap() += 1;
        }
    }

    #[test]
    fn ctrl_s_opens_without_a_registry_round_trip_and_reconciles_right_after() {
        let refreshed = Arc::new(StdMutex::new(0));
        let bridge = CountingBridge {
            refreshed: Arc::clone(&refreshed),
        };
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        let before = Instant::now();
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        assert!(h.engine.session_picker.lock().unwrap().open);
        assert_eq!(
            *refreshed.lock().unwrap(),
            0,
            "the first frame never waits on the session registry"
        );
        match h.engine.frame_demand() {
            madori::FrameDemand::At(at) => assert!(
                at <= Instant::now() + OPEN_REFRESH_DELAY && at >= before + OPEN_REFRESH_DELAY,
                "the reconcile is due {OPEN_REFRESH_DELAY:?} after open"
            ),
            other => panic!("an open board schedules its reconcile, got {other:?}"),
        }
    }

    fn board(n: usize) -> Harness {
        let roster: Vec<(SessionId, String)> = (0..n)
            .map(|i| (sid(&format!("s{i}")), format!("session {i}")))
            .collect();
        let (bridge, _) =
            RecordingBridge::new(roster.iter().map(|(id, l)| (*id, l.as_str())).collect());
        Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)))
    }

    fn vim_board(n: usize) -> Harness {
        let mut h = board(n);
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h
    }

    fn line_keys() -> crate::picker::keys::Keymap {
        crate::picker::keys::Keymap {
            insert: crate::config::PickerInsertKeys::Readline,
            normal: crate::config::PickerNormalKeys::Line,
            ..Default::default()
        }
    }

    fn line_board(n: usize) -> Harness {
        let mut h = board(n);
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine.behavior.picker_keymap = line_keys();
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h
    }

    fn press(h: &mut Harness, keys: &str) {
        for c in keys.chars() {
            h.key(KeyCode::Char(c), Some(&c.to_string()), no_mods());
        }
    }

    fn selected(h: &Harness) -> usize {
        h.engine.session_picker.lock().unwrap().selected
    }

    fn mode(h: &Harness) -> Option<crate::picker::keys::Mode> {
        *h.engine.picker_mode.lock().unwrap()
    }

    #[test]
    fn plain_one_escape_closes_every_picker_and_nothing_reaches_the_shell() {
        for open in [Action::SessionPickerOpen, Action::DirPickerOpen] {
            let mut h = board(3);
            h.engine.apply_action(open, &mut h.renderer);
            assert_ne!(h.engine.overlay, Overlay::None);
            h.clear_sent();
            h.key(KeyCode::Escape, None, no_mods());
            assert_eq!(h.engine.overlay, Overlay::None, "{open:?}: one Esc closes");
            assert!(
                h.sent_bytes().is_empty(),
                "{open:?}: the Esc never reaches the PTY"
            );
            h.key(KeyCode::Char('x'), Some("x"), no_mods());
            assert_eq!(
                h.sent_bytes().concat(),
                b"x".to_vec(),
                "{open:?}: the next key reaches the shell exactly once"
            );
        }
    }

    #[test]
    fn the_picker_chord_toggles_its_picker_closed_in_both_key_models() {
        for keys in [
            crate::config::PickerKeys::Plain,
            crate::config::PickerKeys::Vim,
        ] {
            let mut h = board(3);
            h.engine.behavior.picker_keys = keys;
            h.engine
                .apply_action(Action::SessionPickerOpen, &mut h.renderer);
            h.clear_sent();
            h.key(KeyCode::Char('s'), Some("\u{13}"), ctrl());
            assert_eq!(h.engine.overlay, Overlay::None, "{keys:?}: Ctrl-S closes");
            assert!(h.sent_bytes().is_empty(), "{keys:?}");
        }
    }

    #[test]
    fn a_key_during_the_open_animation_acts_at_once() {
        let mut h = board(5);
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h.key(KeyCode::Down, None, no_mods());
        assert_eq!(selected(&h), 1, "no queue behind the fade");
    }

    #[test]
    fn vim_opens_in_insert_mode_and_typing_filters() {
        let mut h = vim_board(5);
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Insert));
        press(&mut h, "session 3");
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "session 3");
        assert!(h.sent_bytes().is_empty());
    }

    #[test]
    fn vim_esc_goes_to_normal_then_esc_closes() {
        let mut h = vim_board(5);
        h.clear_sent();
        h.key(KeyCode::Escape, None, no_mods());
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "first Esc: normal mode"
        );
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Normal));
        h.key(KeyCode::Escape, None, no_mods());
        assert_eq!(h.engine.overlay, Overlay::None, "second Esc closes");
        assert_eq!(mode(&h), None);
        assert!(h.sent_bytes().is_empty());
    }

    #[test]
    fn vim_q_closes_from_normal_mode() {
        let mut h = vim_board(5);
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "q");
        assert_eq!(h.engine.overlay, Overlay::None);
    }

    #[test]
    fn vim_motions_counts_and_jumps_move_the_selection() {
        let mut h = vim_board(12);
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "j");
        assert_eq!(selected(&h), 1);
        press(&mut h, "3j");
        assert_eq!(selected(&h), 4);
        press(&mut h, "k");
        assert_eq!(selected(&h), 3);
        press(&mut h, "G");
        assert_eq!(selected(&h), 11);
        press(&mut h, "gg");
        assert_eq!(selected(&h), 0);
        assert_eq!(
            h.engine.session_picker.lock().unwrap().query,
            "",
            "motions never type"
        );
    }

    #[test]
    fn vim_gi_returns_to_the_filter_and_the_reopened_picker_starts_in_insert() {
        let mut h = vim_board(3);
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "gi");
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Insert));
        h.key(KeyCode::Escape, None, no_mods());
        h.key(KeyCode::Escape, None, no_mods());
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Insert));
    }

    #[test]
    fn vim_insert_ctrl_w_and_ctrl_u_edit_the_filter() {
        let mut h = vim_board(3);
        press(&mut h, "alpha beta");
        h.key(KeyCode::Char('w'), Some("\u{17}"), ctrl());
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "alpha ");
        h.key(KeyCode::Char('u'), Some("\u{15}"), ctrl());
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "");
    }

    #[test]
    fn vim_yy_yanks_the_selected_session_name_and_marks_jump_back() {
        let mut h = vim_board(6);
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "2jyy");
        assert_eq!(h.clipboard.paste_text().ok().as_deref(), Some("session 2"));
        press(&mut h, "majjj'a");
        assert_eq!(selected(&h), 2, "'a jumps to the session marked with ma");
    }

    #[test]
    fn vim_enter_opens_and_l_moves_the_cursor_unless_the_list_keymap_is_chosen() {
        for (keymap, opens_on_l) in [
            (crate::picker::keys::Keymap::default(), false),
            (
                crate::picker::keys::Keymap {
                    insert: crate::config::PickerInsertKeys::Motion,
                    normal: crate::config::PickerNormalKeys::List,
                    ..Default::default()
                },
                true,
            ),
        ] {
            let (bridge, switched) = RecordingBridge::new(vec![(sid("a"), "a"), (sid("b"), "b")]);
            let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
            h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
            h.engine.behavior.picker_keymap = keymap;
            h.engine
                .apply_action(Action::SessionPickerOpen, &mut h.renderer);
            h.key(KeyCode::Escape, None, no_mods());
            press(&mut h, "jl");
            assert_eq!(
                !switched.lock().unwrap().is_empty(),
                opens_on_l,
                "{keymap:?}"
            );
            if !opens_on_l {
                enter(&mut h);
                assert_eq!(switched.lock().unwrap().as_slice(), &[sid("b")]);
            }
            assert_eq!(h.engine.overlay, Overlay::None, "{keymap:?}");
        }
    }

    fn query(h: &Harness) -> String {
        h.engine.session_picker.lock().unwrap().query.clone()
    }

    fn carets(h: &Harness) -> crate::picker::line::Carets {
        *h.engine.picker_carets.lock().unwrap()
    }

    fn rows(h: &Harness) -> usize {
        h.engine.session_picker.lock().unwrap().results.len()
    }

    fn chord(h: &mut Harness, c: char) {
        let byte = ((c as u8) & 0x1f) as char;
        h.key(KeyCode::Char(c), Some(&byte.to_string()), ctrl());
    }

    fn esc(h: &mut Harness) {
        h.key(KeyCode::Escape, None, no_mods());
    }

    #[test]
    fn vim_normal_mode_shows_the_cursor_and_its_operators_edit_and_refilter_the_line() {
        use crate::picker::keys::Mode;
        let mut h = line_board(12);
        press(&mut h, "session 1x");
        assert_eq!(
            carets(&h).filter,
            Some(10),
            "insert: the bar after the text"
        );
        assert_eq!(rows(&h), 0);
        esc(&mut h);
        assert_eq!(mode(&h), Some(Mode::Normal));
        assert_eq!(
            carets(&h).filter,
            Some(9),
            "Esc steps back onto the last char"
        );
        press(&mut h, "x");
        assert_eq!(query(&h), "session 1");
        assert_eq!(carets(&h).filter, Some(8));
        assert_eq!(rows(&h), 3, "the edit re-filters: session 1, 10, 11");
        press(&mut h, "b");
        assert_eq!(carets(&h).filter, Some(0));
        press(&mut h, "cwsess");
        assert_eq!(mode(&h), Some(Mode::Insert));
        esc(&mut h);
        assert_eq!(query(&h), "sess 1");
        assert_eq!(carets(&h).filter, Some(3));
        assert_eq!(rows(&h), 0);
        press(&mut h, "u");
        assert_eq!(query(&h), "session 1", "u undoes the whole change");
        assert_eq!(rows(&h), 3);
        chord(&mut h, 'r');
        assert_eq!(query(&h), "sess 1", "Ctrl-r redoes it");
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "Ctrl-r is not reattach here"
        );
        press(&mut h, "dd");
        assert_eq!(query(&h), "");
        assert_eq!(rows(&h), 12, "dd clears the line, not a session");
        press(&mut h, "P");
        assert_eq!(query(&h), "sess 1", "P puts the deleted text back");
        press(&mut h, "0ciwa");
        esc(&mut h);
        assert_eq!(query(&h), "a 1");
        press(&mut h, "$.");
        assert_eq!(query(&h), "a a", ". repeats the change with its text");
        press(&mut h, "0rz");
        assert_eq!(query(&h), "z a");
        press(&mut h, "A9");
        esc(&mut h);
        assert_eq!(query(&h), "z a9");
        press(&mut h, "0D");
        assert_eq!(query(&h), "");
        assert!(h.sent_bytes().is_empty());
    }

    #[test]
    fn vim_counts_apply_to_line_operators_and_dot() {
        let mut h = line_board(3);
        press(&mut h, "a b c d e f");
        esc(&mut h);
        press(&mut h, "02dw");
        assert_eq!(query(&h), "c d e f");
        press(&mut h, ".");
        assert_eq!(query(&h), "e f");
        press(&mut h, "3x");
        assert_eq!(query(&h), "");
        press(&mut h, "u");
        assert_eq!(query(&h), "e f");
        press(&mut h, "$2X");
        assert_eq!(query(&h), "f", "2X takes the two before the cursor");
    }

    #[test]
    fn vim_session_actions_live_on_keys_that_do_not_collide_with_the_line() {
        use crate::picker::keys::Mode;
        let row = |label: &str, id: &str| SessionPickerRow {
            label: label.to_owned(),
            kind: RowKind::Switch(sid(id)),
            urgency: None,
        };
        let roster = Arc::new(StdMutex::new(vec![
            row("alpha", "a"),
            row("bravo", "b"),
            row("charlie", "c"),
        ]));
        let deleted = Arc::new(StdMutex::new(Vec::new()));
        let bridge = DeletingBridge {
            roster: Arc::clone(&roster),
            deleted: Arc::clone(&deleted),
        };
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine.behavior.picker_keymap = line_keys();
        h.engine.behavior.picker_rename_prefill = true;
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        esc(&mut h);
        press(&mut h, "jdd");
        assert!(deleted.lock().unwrap().is_empty(), "dd edits the line");
        press(&mut h, "cwx");
        esc(&mut h);
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "cw changes a word"
        );
        press(&mut h, "ddjgd");
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            &[RowKind::Switch(sid("b"))],
            "gd deletes the selected session"
        );
        press(&mut h, "R");
        assert_eq!(h.engine.overlay, Overlay::SessionRename);
        assert_eq!(mode(&h), Some(Mode::Rename));
        assert_eq!(
            h.engine
                .session_picker
                .lock()
                .unwrap()
                .rename_buffer
                .as_deref(),
            Some("charlie"),
            "the prompt starts from the current name"
        );
        assert_eq!(carets(&h).rename, Some(7));
        chord(&mut h, 'a');
        press(&mut h, "x");
        assert_eq!(
            h.engine
                .session_picker
                .lock()
                .unwrap()
                .rename_buffer
                .as_deref(),
            Some("xcharlie"),
            "typing lands at the rename cursor"
        );
        chord(&mut h, 'e');
        chord(&mut h, 'w');
        assert_eq!(
            h.engine
                .session_picker
                .lock()
                .unwrap()
                .rename_buffer
                .as_deref(),
            Some("")
        );
        esc(&mut h);
        assert_eq!(h.engine.overlay, Overlay::SessionPicker);
        assert_eq!(mode(&h), Some(Mode::Normal));
        assert!(h.drain_sent().is_empty());
    }

    #[test]
    fn vim_insert_mode_takes_the_readline_keys_on_the_same_cursor() {
        let row = |label: &str, id: &str| SessionPickerRow {
            label: label.to_owned(),
            kind: RowKind::Switch(sid(id)),
            urgency: None,
        };
        let roster = Arc::new(StdMutex::new(vec![
            row("alpha", "a"),
            row("bravo", "b"),
            row("charlie", "c"),
        ]));
        let deleted = Arc::new(StdMutex::new(Vec::new()));
        let bridge = DeletingBridge {
            roster: Arc::clone(&roster),
            deleted: Arc::clone(&deleted),
        };
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine.behavior.picker_keymap = line_keys();
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        press(&mut h, "alpha beta");
        chord(&mut h, 'a');
        assert_eq!(carets(&h).filter, Some(0));
        press(&mut h, "x");
        assert_eq!(query(&h), "xalpha beta");
        chord(&mut h, 'e');
        chord(&mut h, 'w');
        assert_eq!(query(&h), "xalpha ");
        chord(&mut h, 'y');
        assert_eq!(query(&h), "xalpha beta");
        chord(&mut h, 'b');
        chord(&mut h, 'b');
        chord(&mut h, 't');
        assert_eq!(query(&h), "xalpha btea");
        chord(&mut h, 'k');
        assert_eq!(query(&h), "xalpha bte");
        let at = selected(&h);
        chord(&mut h, 'k');
        assert_ne!(selected(&h), at, "Ctrl-k at the end of the line moves up");
        chord(&mut h, 'j');
        assert_eq!(selected(&h), at, "Ctrl-j moves down");
        chord(&mut h, 'h');
        assert_eq!(query(&h), "xalpha bt");
        chord(&mut h, 'u');
        assert_eq!(query(&h), "");
        assert!(deleted.lock().unwrap().is_empty());
        chord(&mut h, 'd');
        assert_eq!(
            deleted.lock().unwrap().len(),
            1,
            "Ctrl-d on an empty line keeps deleting the session"
        );
        assert!(h.drain_sent().is_empty());
    }

    fn kinds(h: &Harness) -> Vec<RowKind> {
        let sp = h.engine.session_picker.lock().unwrap();
        sp.results.iter().map(|r| r.kind.clone()).collect()
    }

    struct NamingBridge {
        roster: Arc<StdMutex<Vec<SessionPickerRow>>>,
        renamed: Arc<StdMutex<Vec<(SessionId, String)>>>,
        deleted: Arc<StdMutex<Vec<SessionId>>>,
        created: Arc<StdMutex<Vec<CreateSpec>>>,
    }

    impl SessionPickerBridge for NamingBridge {
        fn list(&self, query: &str, _now: u64) -> Vec<SessionPickerRow> {
            let roster = self.roster.lock().unwrap();
            roster
                .iter()
                .filter(|r| r.label.contains(query))
                .cloned()
                .collect()
        }
        fn switch_to(&self, _session: SessionId) -> bool {
            true
        }
        fn create_and_switch(&self, spec: CreateSpec, _now: u64) -> bool {
            self.created.lock().unwrap().push(spec);
            true
        }
        fn rename_session(&self, session: SessionId, name: &str, _now: u64) -> bool {
            let mut roster = self.roster.lock().unwrap();
            let Some(at) = roster
                .iter()
                .position(|r| r.kind == RowKind::Switch(session))
            else {
                return false;
            };
            let mut row = roster.remove(at);
            row.label = format!("\u{25cf} {name}  proj");
            roster.insert(0, row);
            self.renamed
                .lock()
                .unwrap()
                .push((session, name.to_owned()));
            true
        }
        fn delete_session(&self, session: SessionId) -> bool {
            self.roster
                .lock()
                .unwrap()
                .retain(|r| r.kind != RowKind::Switch(session));
            self.deleted.lock().unwrap().push(session);
            true
        }
    }

    struct Naming {
        h: Harness,
        roster: Arc<StdMutex<Vec<SessionPickerRow>>>,
        renamed: Arc<StdMutex<Vec<(SessionId, String)>>>,
        deleted: Arc<StdMutex<Vec<SessionId>>>,
        created: Arc<StdMutex<Vec<CreateSpec>>>,
    }

    impl Naming {
        fn open(insert: crate::config::PickerInsertKeys) -> Self {
            let row = |label: &str, kind| SessionPickerRow {
                label: label.to_owned(),
                kind,
                urgency: None,
            };
            let roster = Arc::new(StdMutex::new(vec![
                row("\u{25cf} \u{1f30a} tide  mado", RowKind::Switch(sid("a"))),
                row("\u{25cf} blue-fix two  blue", RowKind::Switch(sid("b"))),
                row(
                    "\u{ff0b} create zed",
                    RowKind::Create(CreateSpec::Named { name: "zed".into() }),
                ),
            ]));
            let renamed = Arc::new(StdMutex::new(Vec::new()));
            let deleted = Arc::new(StdMutex::new(Vec::new()));
            let created = Arc::new(StdMutex::new(Vec::new()));
            let bridge = NamingBridge {
                created: Arc::clone(&created),
                roster: Arc::clone(&roster),
                renamed: Arc::clone(&renamed),
                deleted: Arc::clone(&deleted),
            };
            let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
            h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
            h.engine.behavior.picker_keymap = crate::picker::keys::Keymap {
                insert,
                ..Default::default()
            };
            h.engine
                .apply_action(Action::SessionPickerOpen, &mut h.renderer);
            esc(&mut h);
            Self {
                h,
                roster,
                renamed,
                deleted,
                created,
            }
        }

        fn vim() -> Self {
            Self::open(crate::config::PickerInsertKeys::Vim)
        }

        fn last(&self) -> Option<(SessionId, String)> {
            self.renamed.lock().unwrap().last().cloned()
        }

        fn named(&self, id: &str, name: &str) -> bool {
            self.last() == Some((sid(id), name.to_owned()))
        }

        fn buffer(&self) -> Option<String> {
            let sp = self.h.engine.session_picker.lock().unwrap();
            sp.rename_buffer.clone()
        }

        fn notice(&self) -> Option<String> {
            self.h.engine.session_picker.lock().unwrap().notice.clone()
        }
    }

    #[test]
    fn vim_cw_edits_the_selected_session_name_and_esc_saves_it() {
        use crate::picker::keys::Mode;
        for insert in [
            crate::config::PickerInsertKeys::Vim,
            crate::config::PickerInsertKeys::Readline,
            crate::config::PickerInsertKeys::Motion,
        ] {
            let mut n = Naming::open(insert);
            assert_eq!(carets(&n.h).name, Some(0), "the block sits on the name");
            press(&mut n.h, "jcwred");
            assert_eq!(mode(&n.h), Some(Mode::Rename));
            assert_eq!(n.buffer().as_deref(), Some("red-fix two"));
            assert_eq!(query(&n.h), "", "the filter is untouched");
            assert!(n.last().is_none(), "nothing is saved before Esc");
            esc(&mut n.h);
            assert!(n.named("b", "red-fix two"), "{insert:?} {:?}", n.last());
            assert_eq!(mode(&n.h), Some(Mode::Normal));
            assert_eq!(n.h.engine.overlay, Overlay::SessionPicker);
            assert_eq!(
                n.h.engine.selected_session().map(|s| s.session),
                Some(sid("b")),
                "the selection follows the renamed row"
            );
            assert!(n.h.drain_sent().is_empty());
        }
    }

    #[test]
    fn vim_every_operator_works_on_the_name() {
        for (keys, want) in [
            ("x", "lue-fix two"),
            ("rB", "Blue-fix two"),
            ("dw", "-fix two"),
            ("dW", "two"),
            ("wD", "blue"),
            ("$x", "blue-fix tw"),
            ("$diw", "blue-fix"),
            ("dt-", "-fix two"),
            ("df-", "fix two"),
            ("$dF-", "blueo"),
            ("2dw", "fix two"),
            ("ylP", "bblue-fix two"),
        ] {
            let mut n = Naming::vim();
            press(&mut n.h, "j");
            press(&mut n.h, keys);
            assert!(n.named("b", want), "{keys}: {:?}", n.last());
        }
        for (keys, want) in [
            ("ciwred", "red-fix two"),
            ("ccnew", "new"),
            ("Snew", "new"),
            ("wCx", "bluex"),
            ("sB", "Blue-fix two"),
            ("ct-red", "red-fix two"),
            ("iX", "Xblue-fix two"),
            ("aX", "bXlue-fix two"),
            ("$IX", "Xblue-fix two"),
            ("AX", "blue-fix twoX"),
        ] {
            for save in [KeyCode::Escape, KeyCode::Enter] {
                let mut n = Naming::vim();
                press(&mut n.h, "j");
                press(&mut n.h, keys);
                n.h.key(save, None, no_mods());
                assert!(n.named("b", want), "{keys}: {:?}", n.last());
                assert_eq!(
                    n.h.engine.overlay,
                    Overlay::SessionPicker,
                    "Enter saves the name, it does not open the session"
                );
            }
        }
        let mut n = Naming::vim();
        press(&mut n.h, "jdfz");
        assert!(n.last().is_none(), "a find with no match edits nothing");
        press(&mut n.h, "i");
        esc(&mut n.h);
        assert!(n.last().is_none(), "an unchanged name is not saved");
    }

    #[test]
    fn vim_u_and_ctrl_r_walk_the_renames_and_dot_repeats_on_the_next_row() {
        let mut n = Naming::vim();
        press(&mut n.h, "cwsea");
        esc(&mut n.h);
        assert!(n.named("a", "sea"));
        press(&mut n.h, "j0.");
        assert!(n.named("b", "sea-fix two"), "{:?}", n.last());
        assert_eq!(n.h.engine.overlay, Overlay::SessionPicker);
        press(&mut n.h, "u");
        assert!(n.named("b", "blue-fix two"));
        press(&mut n.h, "u");
        assert!(
            n.named("a", "\u{1f30a} tide"),
            "undo restores the name as it was shown: {:?}",
            n.last()
        );
        let saved = n.renamed.lock().unwrap().len();
        press(&mut n.h, "u");
        assert_eq!(n.renamed.lock().unwrap().len(), saved);
        assert!(n.notice().is_some_and(|t| t.contains("oldest change")));
        chord(&mut n.h, 'r');
        assert!(n.named("a", "sea"));
        assert_eq!(
            n.h.engine.selected_session().map(|s| s.session),
            Some(sid("a")),
            "redo selects the session it renamed"
        );
    }

    #[test]
    fn vim_dd_deletes_the_session_and_edits_nothing() {
        let mut n = Naming::vim();
        press(&mut n.h, "jdd");
        assert_eq!(n.deleted.lock().unwrap().as_slice(), &[sid("b")]);
        assert!(n.last().is_none());
    }

    #[test]
    fn vim_a_row_without_a_name_refuses_the_edit_and_types_nowhere() {
        use crate::picker::keys::Mode;
        let mut n = Naming::vim();
        press(&mut n.h, "cwsea");
        esc(&mut n.h);
        let saved = n.renamed.lock().unwrap().len();
        press(&mut n.h, "G");
        for keys in ["x", "cw", "i", "."] {
            press(&mut n.h, keys);
            assert_eq!(mode(&n.h), Some(Mode::Normal), "{keys}");
            assert!(n.notice().is_some(), "{keys} says why");
            assert_eq!(query(&n.h), "", "{keys} never reaches the filter");
        }
        assert_eq!(n.renamed.lock().unwrap().len(), saved);
        press(&mut n.h, "k");
        assert!(n.notice().is_none(), "the next key clears the refusal");
    }

    #[test]
    fn vim_a_rename_stays_on_its_session_when_the_board_moves_under_it() {
        let mut n = Naming::vim();
        press(&mut n.h, "jcwred");
        n.roster
            .lock()
            .unwrap()
            .retain(|r| r.kind != RowKind::Switch(sid("b")));
        n.h.engine.session_picker_autorefresh();
        esc(&mut n.h);
        assert!(n.last().is_none(), "no other session takes the name");
        assert!(n.notice().is_some_and(|t| t.contains("could not rename")));
    }

    #[test]
    fn vim_o_makes_a_session_with_the_name_typed_and_esc_puts_the_board_back() {
        use crate::picker::keys::Mode;
        let mut n = Naming::vim();
        press(&mut n.h, "jo");
        assert_eq!(mode(&n.h), Some(Mode::Insert));
        assert!(kinds(&n.h).is_empty(), "the board waits for a name");
        press(&mut n.h, "tide");
        assert_eq!(
            kinds(&n.h),
            [RowKind::Create(CreateSpec::Named {
                name: "tide".into()
            })],
            "an existing session never takes the Enter"
        );
        n.h.engine.session_picker_autorefresh();
        assert_eq!(kinds(&n.h).len(), 1);
        esc(&mut n.h);
        assert_eq!(mode(&n.h), Some(Mode::Normal));
        assert_eq!(kinds(&n.h).len(), 3);
        assert_eq!(selected(&n.h), 1, "the cursor is back on its row");
        press(&mut n.h, "onew");
        enter(&mut n.h);
        assert_eq!(
            n.created.lock().unwrap().as_slice(),
            &[CreateSpec::Named { name: "new".into() }]
        );
        assert_eq!(n.h.engine.overlay, Overlay::None);
        n.h.engine
            .apply_action(Action::SessionPickerOpen, &mut n.h.renderer);
        assert_eq!(kinds(&n.h).len(), 3, "a reopened board lists sessions");
    }

    #[test]
    fn vim_j_and_k_stop_at_the_ends_and_a_count_goes_to_its_row() {
        use crate::config::PickerWrap;
        for (wrap, normal, insert) in [
            (PickerWrap::Insert, 0, 2),
            (PickerWrap::Always, 2, 2),
            (PickerWrap::Never, 0, 0),
        ] {
            let mut h = vim_board(3);
            h.engine.behavior.picker_flow.wrap = wrap;
            chord(&mut h, 'p');
            assert_eq!(selected(&h), insert, "{wrap:?} insert");
            esc(&mut h);
            press(&mut h, "ggk");
            assert_eq!(selected(&h), normal, "{wrap:?} normal");
        }
        let mut h = vim_board(5);
        esc(&mut h);
        for (keys, at) in [("99j", 4), ("2G", 1), ("4gg", 3), ("99k", 0), ("99G", 4)] {
            press(&mut h, keys);
            assert_eq!(selected(&h), at, "{keys}");
        }
    }

    #[test]
    fn vim_a_counted_dd_takes_the_rows_below_and_never_the_ones_above() {
        let mut n = Naming::vim();
        press(&mut n.h, "j9dd");
        assert_eq!(n.deleted.lock().unwrap().as_slice(), &[sid("b")]);
    }

    #[test]
    fn vim_u_after_dd_says_so_and_does_not_undo_an_older_rename() {
        let mut n = Naming::vim();
        press(&mut n.h, "cwsea");
        esc(&mut n.h);
        press(&mut n.h, "jdd");
        let saved = n.renamed.lock().unwrap().len();
        press(&mut n.h, "u");
        assert_eq!(n.renamed.lock().unwrap().len(), saved);
        assert!(n.notice().is_some_and(|t| t.contains("does not come back")));
        press(&mut n.h, "u");
        assert_eq!(n.renamed.lock().unwrap().len(), saved + 1);
    }

    #[test]
    fn vim_dd_dismisses_a_suggestion_and_u_brings_it_back() {
        let made = crate::suggest::inject(
            serde_json::from_value(serde_json::json!({ "title": "picker undo row" })).unwrap(),
        )
        .unwrap();
        let id = crate::suggest::SuggestionId(made["id"].as_str().unwrap().parse().unwrap());
        let mut n = Naming::vim();
        n.roster.lock().unwrap().insert(
            0,
            SessionPickerRow {
                label: "picker undo row".into(),
                kind: RowKind::Suggestion(id),
                urgency: None,
            },
        );
        n.h.engine.session_picker_relist();
        press(&mut n.h, "ggdd");
        assert!(crate::suggest::store().is_dismissed(id));
        press(&mut n.h, "u");
        assert!(!crate::suggest::store().is_dismissed(id));
        chord(&mut n.h, 'r');
        assert!(crate::suggest::store().is_dismissed(id));
        assert!(n.deleted.lock().unwrap().is_empty());
    }

    #[test]
    fn vim_confirm_delete_needs_the_same_dd_twice() {
        let mut n = Naming::vim();
        n.h.engine.behavior.picker_flow.confirm_delete = true;
        press(&mut n.h, "dd");
        assert!(n.notice().is_some_and(|t| t.contains("tide")));
        press(&mut n.h, "jdd");
        assert!(
            n.deleted.lock().unwrap().is_empty(),
            "another row asks anew"
        );
        press(&mut n.h, "dd");
        assert_eq!(n.deleted.lock().unwrap().as_slice(), &[sid("b")]);
    }

    #[test]
    fn vim_a_row_that_dies_under_the_cursor_does_not_pass_the_dd_to_another() {
        let mut n = Naming::vim();
        press(&mut n.h, "jd");
        n.roster
            .lock()
            .unwrap()
            .retain(|r| r.kind != RowKind::Switch(sid("b")));
        n.h.engine.session_picker_autorefresh();
        press(&mut n.h, "d");
        assert!(n.deleted.lock().unwrap().is_empty());
        assert!(n.notice().is_some_and(|t| t.contains("went away")));
    }

    #[test]
    fn vim_a_rename_out_of_the_filter_says_so_and_keeps_the_place() {
        let mut n = Naming::vim();
        press(&mut n.h, "gitide");
        esc(&mut n.h);
        press(&mut n.h, "ccsea");
        esc(&mut n.h);
        assert!(n.named("a", "sea"));
        assert!(n.notice().is_some_and(|t| t.contains("filter hides")));
        press(&mut n.h, "u");
        assert_eq!(kinds(&n.h), [RowKind::Switch(sid("a"))]);
    }

    #[test]
    fn vim_rename_escape_discard_drops_the_edit_and_enter_saves() {
        let mut n = Naming::vim();
        n.h.engine.vim.keymap.rename_escape = crate::config::PickerRenameEscape::Discard;
        press(&mut n.h, "cwsea");
        esc(&mut n.h);
        assert!(n.last().is_none());
        assert_eq!(mode(&n.h), Some(crate::picker::keys::Mode::Normal));
        press(&mut n.h, "0cwsea");
        enter(&mut n.h);
        assert!(n.named("a", "sea"));
    }

    #[test]
    fn vim_the_config_opens_in_normal_and_maps_keys_across_modes() {
        use crate::picker::keys::Mode;
        let picker: crate::config::PickerConfig = serde_yaml_ng::from_str(
            "open_mode: normal\nbindings:\n  normal: { X: dd, dd: <Nop>, Q: 'xgi', S: 'ccsea<CR>', bad: '<C-z>' }\n  insert: { jk: <Esc> }\n",
        )
        .unwrap();
        let config = crate::config::MadoConfig {
            picker,
            ..Default::default()
        };
        let behavior = UxBehavior::from(&config);
        let mut n = Naming::vim();
        esc(&mut n.h);
        assert_eq!(n.h.engine.overlay, Overlay::None);
        n.h.engine.behavior.picker_keymap = behavior.picker_keymap;
        n.h.engine.behavior.picker_flow = behavior.picker_flow;
        n.h.engine
            .apply_action(Action::SessionPickerOpen, &mut n.h.renderer);
        assert_eq!(mode(&n.h), Some(Mode::Normal));
        assert!(
            n.notice().is_some_and(|t| t.contains("\"bad\"")),
            "a refused entry is named on the card"
        );
        press(&mut n.h, "dd");
        assert!(n.deleted.lock().unwrap().is_empty(), "dd is off");
        press(&mut n.h, "Q");
        assert!(n.named("a", "ide"), "x reaches the name, not the filter");
        assert_eq!(mode(&n.h), Some(Mode::Insert));
        press(&mut n.h, "jk");
        assert_eq!(mode(&n.h), Some(Mode::Normal));
        assert_eq!(query(&n.h), "");
        press(&mut n.h, "S");
        assert!(n.named("a", "sea"));
        press(&mut n.h, "X");
        assert_eq!(n.deleted.lock().unwrap().as_slice(), &[sid("a")]);
    }

    #[test]
    fn vim_yank_and_the_insert_register_paste_the_name() {
        let mut n = Naming::vim();
        press(&mut n.h, "yy");
        assert_eq!(n.h.clipboard.paste_text().ok().as_deref(), Some("tide"));
        press(&mut n.h, "jA");
        chord(&mut n.h, 'u');
        chord(&mut n.h, 'r');
        press(&mut n.h, "\"-two x");
        chord(&mut n.h, 'w');
        assert_eq!(
            n.buffer().as_deref(),
            Some("tide-two "),
            "Ctrl-u leaves the yank"
        );
        chord(&mut n.h, 'w');
        assert_eq!(
            n.buffer().as_deref(),
            Some("tide-"),
            "a vim word, not a WORD"
        );
        chord(&mut n.h, 's');
        assert_eq!(n.h.engine.overlay, Overlay::None);
        assert!(n.last().is_none(), "closing the picker drops the edit");
    }

    #[test]
    fn plain_keys_keep_the_cursor_at_the_end_and_publish_no_column() {
        let mut h = board(3);
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        press(&mut h, "ses");
        h.key(KeyCode::Backspace, None, no_mods());
        assert_eq!(query(&h), "se");
        assert_eq!(carets(&h), crate::picker::line::Carets::default());
    }

    const SEARCH_BOARD: [&str; 6] = [
        "tide  mado",
        "frost  nix",
        "flow  tear",
        "Tidal  web",
        "ember  mado",
        "riptide  sea",
    ];

    fn search_board() -> Harness {
        let roster: Vec<(SessionId, &str)> = SEARCH_BOARD.iter().map(|l| (sid(l), *l)).collect();
        let (bridge, _) = RecordingBridge::new(roster);
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h.key(KeyCode::Escape, None, no_mods());
        h
    }

    fn view(h: &Harness) -> crate::picker::search::View {
        h.engine.picker_search.lock().unwrap().clone()
    }

    fn enter(h: &mut Harness) {
        h.key(KeyCode::Enter, None, no_mods());
    }

    #[test]
    fn vim_slash_from_normal_opens_a_prompt_and_never_filters() {
        let mut h = search_board();
        press(&mut h, "/fl");
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Search));
        assert_ne!(mode(&h), Some(crate::picker::keys::Mode::Insert));
        let sp = h.engine.session_picker.lock().unwrap();
        assert_eq!(sp.query, "", "the prompt does not touch the filter");
        assert_eq!(sp.results.len(), SEARCH_BOARD.len(), "every row stays");
        drop(sp);
        assert_eq!(view(&h).prompt.as_deref(), Some("/fl"));
        assert!(h.sent_bytes().is_empty());
    }

    #[test]
    fn vim_incsearch_moves_the_selection_as_the_pattern_grows() {
        let mut h = search_board();
        press(&mut h, "/f");
        assert_eq!(
            selected(&h),
            1,
            "frost is the first f at or after the cursor"
        );
        press(&mut h, "l");
        assert_eq!(selected(&h), 2, "fl moves on to flow");
        press(&mut h, "zz");
        assert_eq!(selected(&h), 0, "no match rests on the origin");
        h.key(KeyCode::Backspace, None, no_mods());
        h.key(KeyCode::Backspace, None, no_mods());
        assert_eq!(selected(&h), 2);
    }

    #[test]
    fn vim_question_mark_searches_backward() {
        let mut h = search_board();
        press(&mut h, "?mado");
        assert_eq!(selected(&h), 0, "at the cursor first");
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "G?mado");
        assert_eq!(selected(&h), 4);
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "k?mado");
        assert_eq!(selected(&h), 4);
    }

    #[test]
    fn vim_enter_keeps_the_match_in_normal_mode_with_highlights() {
        let mut h = search_board();
        press(&mut h, "/flow");
        enter(&mut h);
        assert_eq!(selected(&h), 2);
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Normal));
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "enter does not open"
        );
        let v = view(&h);
        assert_eq!(v.prompt, None);
        assert_eq!(v.pattern.as_deref(), Some("flow"), "hlsearch stays");
        press(&mut h, "j");
        assert_eq!(selected(&h), 3, "normal motions work after the search");
    }

    #[test]
    fn vim_esc_in_the_prompt_restores_the_old_selection() {
        let mut h = search_board();
        press(&mut h, "j/ember");
        assert_eq!(selected(&h), 4);
        h.key(KeyCode::Escape, None, no_mods());
        assert_eq!(selected(&h), 1);
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Normal));
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "esc leaves the prompt only"
        );
        assert_eq!(view(&h).prompt, None);
    }

    #[test]
    fn vim_n_and_shift_n_step_through_matches_and_wrap_with_a_cue() {
        let mut h = search_board();
        press(&mut h, "/mado");
        enter(&mut h);
        assert_eq!(selected(&h), 0);
        press(&mut h, "n");
        assert_eq!(selected(&h), 4);
        assert!(!view(&h).wrapped);
        press(&mut h, "n");
        assert_eq!(selected(&h), 0, "n wraps to the top");
        assert!(view(&h).wrapped, "the wrap shows a cue");
        press(&mut h, "j");
        assert!(!view(&h).wrapped, "the cue clears on the next motion");
        press(&mut h, "k");
        press(&mut h, "N");
        assert_eq!(selected(&h), 4, "N wraps to the bottom");
        assert!(view(&h).wrapped);
        press(&mut h, "N");
        assert_eq!(selected(&h), 0);
        press(&mut h, "?mado");
        enter(&mut h);
        press(&mut h, "n");
        assert_eq!(selected(&h), 4, "n follows a backward search backward");
    }

    #[test]
    fn vim_star_searches_for_the_selected_session_name() {
        let mut h = search_board();
        press(&mut h, "*");
        assert_eq!(selected(&h), 5, "riptide is the next row holding tide");
        assert_eq!(view(&h).pattern.as_deref(), Some("tide"));
        press(&mut h, "n");
        assert_eq!(selected(&h), 0);
        press(&mut h, "#");
        assert_eq!(selected(&h), 5, "# searches backward and wraps");
        assert!(view(&h).wrapped);
    }

    #[test]
    fn vim_search_is_smartcase() {
        let mut h = search_board();
        press(&mut h, "j/tidal");
        assert_eq!(selected(&h), 3, "lowercase ignores case");
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "/Tide");
        assert_eq!(
            selected(&h),
            1,
            "an uppercase letter makes it exact: no row has Tide"
        );
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "/Tid");
        assert_eq!(selected(&h), 3);
    }

    #[test]
    fn vim_search_history_recalls_with_ctrl_p() {
        let mut h = search_board();
        press(&mut h, "/frost");
        enter(&mut h);
        press(&mut h, "gg/");
        h.key(KeyCode::Char('p'), Some("\u{10}"), ctrl());
        assert_eq!(view(&h).prompt.as_deref(), Some("/frost"));
        assert_eq!(selected(&h), 1);
        h.key(KeyCode::Char('n'), Some("\u{e}"), ctrl());
        assert_eq!(view(&h).prompt.as_deref(), Some("/"));
    }

    #[test]
    fn vim_gi_still_filters_after_a_search() {
        let mut h = search_board();
        press(&mut h, "/flow");
        enter(&mut h);
        press(&mut h, "ginix");
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Insert));
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "nix");
    }

    #[test]
    fn vim_search_works_on_the_dir_picker() {
        let mut h = board(1);
        h.engine.behavior.picker_keys = crate::config::PickerKeys::Vim;
        h.engine
            .apply_action(Action::DirPickerOpen, &mut h.renderer);
        assert_eq!(h.engine.overlay, Overlay::DirPicker);
        h.engine.dir_picker.lock().unwrap().results = ["/srv/a", "/srv/mado", "/srv/b"]
            .iter()
            .map(|p| (std::path::PathBuf::from(p), 1.0))
            .collect();
        h.key(KeyCode::Escape, None, no_mods());
        press(&mut h, "/mad");
        assert_eq!(h.engine.dir_picker.lock().unwrap().selected, 1);
        assert_eq!(h.engine.dir_picker.lock().unwrap().query, "");
        enter(&mut h);
        assert_eq!(h.engine.overlay, Overlay::DirPicker);
        assert_eq!(mode(&h), Some(crate::picker::keys::Mode::Normal));
    }

    #[test]
    fn plain_keys_type_a_slash_into_the_filter() {
        let mut h = board(3);
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        press(&mut h, "/");
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "/");
        assert_eq!(view(&h), crate::picker::search::View::default());
    }

    #[test]
    fn plain_keeps_typing_j_as_a_filter_letter() {
        let mut h = board(3);
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        press(&mut h, "j");
        assert_eq!(h.engine.session_picker.lock().unwrap().query, "j");
        assert_eq!(
            *h.engine.picker_mode.lock().unwrap(),
            None,
            "no mode tag in plain"
        );
    }

    /// The `SessionId` a row switches to, for test assertions.
    fn row_switch_id(row: &SessionPickerRow) -> Option<SessionId> {
        match row.kind {
            RowKind::Switch(id) => Some(id),
            RowKind::Instantiate(_) | RowKind::Suggestion(_) | RowKind::Create(_) => None,
        }
    }

    fn sid(s: &str) -> SessionId {
        SessionId::from_seed(s)
    }

    /// Ctrl-S opens the picker, the bridge's frecency-ordered roster is
    /// listed verbatim (first row highlighted), typing filters the list
    /// through the bridge, Enter switches to the highlighted session
    /// (posting it through the bridge → the SAME switch channel), and
    /// the overlay closes.
    #[test]
    fn session_picker_lists_filters_and_enter_switches() {
        let (bridge, switched) = RecordingBridge::new(vec![
            (sid("tide"), "\u{1f30a} tide  mado"),
            (sid("frost"), "\u{2744} frost  nix"),
            (sid("flow"), "\u{1f343} flow  tear"),
        ]);
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));

        // Ctrl-S opens the picker (the default chord → SessionPickerOpen
        // → OverlayEffect::SessionPickerOpen → bridge.list("")).
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert!(sp.open, "Ctrl-S opens the picker");
            assert!(!sp.disabled, "a bridge means switching is enabled");
            // Frecency order is the bridge's roster order, verbatim.
            assert_eq!(sp.results.len(), 3);
            assert_eq!(
                row_switch_id(&sp.results[0]),
                Some(sid("tide")),
                "first roster row first"
            );
            assert_eq!(row_switch_id(&sp.results[2]), Some(sid("flow")));
            assert_eq!(sp.selected, 0, "top row highlighted on open");
        }

        // Type "nix" — the filter narrows to the frost row through the
        // bridge (label substring), and the highlight resets to the top.
        for ch in ['n', 'i', 'x'] {
            h.key(KeyCode::Char(ch), Some(&ch.to_string()), no_mods());
        }
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert_eq!(sp.query, "nix");
            assert_eq!(sp.results.len(), 1, "fuzzy filter narrowed to one");
            assert_eq!(row_switch_id(&sp.results[0]), Some(sid("frost")));
            assert_eq!(sp.selected, 0);
        }

        // Enter switches to the highlighted (only) session — the bridge
        // records the SAME-channel post — and the overlay closes.
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            switched.lock().unwrap().as_slice(),
            &[sid("frost")],
            "Enter posted the highlighted session through the bridge"
        );
        assert!(
            !h.engine.session_picker.lock().unwrap().open,
            "Enter closes the picker"
        );
        assert_eq!(
            h.engine.overlay,
            Overlay::None,
            "the FSM returns to None after accept"
        );
    }

    /// A bridge whose suggestion rows are driven by a shared cell + a real
    /// `watch` broadcast — the seam the live-stream subscription test drives.
    struct StreamBridge {
        rows: Arc<StdMutex<Vec<SessionPickerRow>>>,
        list_count: Arc<std::sync::atomic::AtomicUsize>,
        tx: tokio::sync::watch::Sender<u64>,
    }

    impl StreamBridge {
        fn new() -> (
            Self,
            Arc<StdMutex<Vec<SessionPickerRow>>>,
            Arc<std::sync::atomic::AtomicUsize>,
            tokio::sync::watch::Sender<u64>,
        ) {
            let (tx, _rx) = tokio::sync::watch::channel(0u64);
            let rows = Arc::new(StdMutex::new(Vec::new()));
            let list_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    rows: Arc::clone(&rows),
                    list_count: Arc::clone(&list_count),
                    tx: tx.clone(),
                },
                rows,
                list_count,
                tx,
            )
        }
    }

    impl SessionPickerBridge for StreamBridge {
        fn list(&self, _query: &str, _now: u64) -> Vec<SessionPickerRow> {
            self.list_count
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.rows.lock().unwrap().clone()
        }
        fn switch_to(&self, _session: SessionId) -> bool {
            true
        }
        fn create_and_switch(&self, _spec: CreateSpec, _now: u64) -> bool {
            false
        }
        fn suggestion_subscribe(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
            Some(self.tx.subscribe())
        }
    }

    /// The Ctrl-S board CONSUMES the store's change subscription (stage 3):
    /// while the board is open and resting, a tick re-lists ONLY when the store
    /// broadcasts a change — never on a fixed timer. Proves the store→GUI path
    /// is an event-driven subscription, not a one-shot fetch / poll.
    #[test]
    fn session_picker_relists_on_store_broadcast_not_on_timer() {
        use std::sync::atomic::Ordering::SeqCst;
        let (bridge, rows, list_count, tx) = StreamBridge::new();
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));

        // Open the board — the initial list is a single fetch (count == 1).
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        assert!(h.engine.session_picker.lock().unwrap().is_resting());
        assert_eq!(list_count.load(SeqCst), 1, "open lists once");

        // Ticks with NO broadcast do NOT re-list — no timer, purely event-driven.
        for _ in 0..5 {
            h.engine.on_redraw_tick(&h.renderer);
        }
        assert_eq!(
            list_count.load(SeqCst),
            1,
            "no store change → no re-list (not a timer)"
        );

        // A source watcher writes fresh rows + broadcasts (what an ingest does).
        rows.lock().unwrap().push(SessionPickerRow {
            label: "\u{25cb} new task".into(),
            kind: RowKind::Switch(sid("task")),
            urgency: None,
        });
        tx.send(1).unwrap();

        // The next tick observes the broadcast → re-lists once → the new row
        // appears on the OPEN board without reopening.
        h.engine.on_redraw_tick(&h.renderer);
        assert_eq!(
            list_count.load(SeqCst),
            2,
            "the broadcast drove exactly one re-list"
        );
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert_eq!(
                sp.results.len(),
                1,
                "the newly-streamed row is on the open board"
            );
            assert_eq!(row_switch_id(&sp.results[0]), Some(sid("task")));
        }

        // Further ticks with no new broadcast → no further re-list (the
        // subscription was consumed; it is not a per-frame poll of the bridge).
        for _ in 0..5 {
            h.engine.on_redraw_tick(&h.renderer);
        }
        assert_eq!(
            list_count.load(SeqCst),
            2,
            "the consumed broadcast does not re-fire every frame"
        );
    }

    #[test]
    fn one_board_reload_places_the_cursor_per_placement() {
        let row = |s: &str| SessionPickerRow {
            label: s.into(),
            kind: RowKind::Switch(sid(s)),
            urgency: None,
        };
        let (bridge, rows, _count, _tx) = StreamBridge::new();
        *rows.lock().unwrap() = vec![row("a"), row("b"), row("c")];
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        let mut reload = |placement: BoardPlacement| {
            h.engine
                .apply_action(Action::SessionPickerOpen, &mut h.renderer);
            h.engine.session_picker.lock().unwrap().selected = 2;
            *rows.lock().unwrap() = vec![row("x"), row("a"), row("b"), row("c")];
            let shift = h.engine.session_picker_reload(placement);
            *rows.lock().unwrap() = vec![row("a"), row("b"), row("c")];
            let sp = h.engine.session_picker.lock().unwrap();
            (sp.selected_row().and_then(row_switch_id), shift)
        };
        let shifted = BoardShift {
            vanished: false,
            top_changed: true,
        };
        assert_eq!(reload(BoardPlacement::Top), (Some(sid("x")), shifted));
        assert_eq!(reload(BoardPlacement::FollowRow), (Some(sid("c")), shifted));
        assert_eq!(reload(BoardPlacement::HoldIndex), (Some(sid("b")), shifted));
    }

    #[test]
    fn home_end_and_page_keys_jump_the_board_highlight_and_switch_off_cleanly() {
        let roster: Vec<(SessionId, &str)> = ["a", "b", "c", "d", "e", "f", "g"]
            .iter()
            .map(|s| (sid(s), *s))
            .collect();
        let (bridge, _switched) = RecordingBridge::new(roster.clone());
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        *h.engine.overlay_hits.lock().unwrap() = three_row_hits();
        let press = |h: &mut Harness, key: KeyCode| {
            h.key(key, None, no_mods());
            h.engine.session_picker.lock().unwrap().selected
        };
        assert_eq!(press(&mut h, KeyCode::End), 6);
        assert_eq!(press(&mut h, KeyCode::Home), 0);
        assert_eq!(press(&mut h, KeyCode::PageDown), 3);
        assert_eq!(press(&mut h, KeyCode::PageDown), 6);
        assert_eq!(
            press(&mut h, KeyCode::PageDown),
            0,
            "a page past the end wraps"
        );
        assert_eq!(
            press(&mut h, KeyCode::PageUp),
            6,
            "a page past the top wraps"
        );
        assert!(h.engine.session_picker.lock().unwrap().open);
        assert_eq!(h.engine.overlay, Overlay::SessionPicker);

        let (bridge, _switched) = RecordingBridge::new(roster);
        let mut off = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        off.engine.behavior.session_picker_jump_keys = false;
        off.engine
            .apply_action(Action::SessionPickerOpen, &mut off.renderer);
        *off.engine.overlay_hits.lock().unwrap() = three_row_hits();
        for key in [KeyCode::End, KeyCode::PageDown, KeyCode::PageUp] {
            assert_eq!(
                press(&mut off, key),
                0,
                "{key:?} is inert when switched off"
            );
        }
        assert_eq!(off.engine.overlay, Overlay::SessionPicker);
    }

    /// Arrow / Ctrl-N navigation moves the highlight; Enter switches to
    /// the NEW highlighted session.
    #[test]
    fn session_picker_navigates_then_switches_the_selected() {
        let (bridge, switched) = RecordingBridge::new(vec![
            (sid("a"), "alpha"),
            (sid("b"), "bravo"),
            (sid("c"), "charlie"),
        ]);
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);

        // Down arrow → row 1; Ctrl-N → row 2.
        h.key(KeyCode::Down, None, no_mods());
        h.key(
            KeyCode::Char('n'),
            Some("n"),
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        );
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 2);

        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            switched.lock().unwrap().as_slice(),
            &[sid("c")],
            "Enter switched to the navigated-to session"
        );
    }

    fn three_row_hits() -> crate::picker::pointer::OverlayHits {
        use crate::picker::pointer::{Band, OverlayHits};
        let row = |top: f32, index| {
            (
                Band {
                    left: 100.0,
                    top,
                    right: 400.0,
                    bottom: top + 20.0,
                },
                index,
            )
        };
        OverlayHits {
            card: Some(Band {
                left: 90.0,
                top: 40.0,
                right: 410.0,
                bottom: 140.0,
            }),
            rows: vec![row(60.0, 0), row(80.0, 1), row(100.0, 2)],
        }
    }

    fn picker_with_three() -> (Harness, Arc<StdMutex<Vec<SessionId>>>) {
        let (bridge, switched) = RecordingBridge::new(vec![
            (sid("a"), "alpha"),
            (sid("b"), "bravo"),
            (sid("c"), "charlie"),
        ]);
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        *h.engine.overlay_hits.lock().unwrap() = three_row_hits();
        (h, switched)
    }

    #[test]
    fn hovering_a_picker_row_selects_it_and_clicking_switches_to_it() {
        let (mut h, switched) = picker_with_three();
        h.moved_px(200.0, 85.0);
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 1);
        h.engine.on_mouse_button(
            MouseButton::Left,
            true,
            200.0,
            105.0,
            no_mods(),
            &h.renderer,
        );
        assert_eq!(switched.lock().unwrap().as_slice(), &[sid("c")]);
        assert_eq!(h.engine.overlay, Overlay::None);
    }

    #[test]
    fn the_wheel_steps_the_selection_and_stops_at_the_ends() {
        let (mut h, _) = picker_with_three();
        h.scroll(-1.0);
        h.scroll(-1.0);
        h.scroll(-1.0);
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 2);
        h.scroll(1.0);
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 1);
        h.scroll(5.0);
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 0);
    }

    #[test]
    fn clicking_outside_the_card_dismisses_and_inside_chrome_does_nothing() {
        let (mut h, switched) = picker_with_three();
        h.engine
            .on_mouse_button(MouseButton::Left, true, 200.0, 45.0, no_mods(), &h.renderer);
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "the title line is chrome"
        );
        h.engine
            .on_mouse_button(MouseButton::Left, true, 5.0, 5.0, no_mods(), &h.renderer);
        assert_eq!(h.engine.overlay, Overlay::None);
        assert!(
            switched.lock().unwrap().is_empty(),
            "dismissing switches nothing"
        );
    }

    /// A bridge whose roster really shrinks on delete — records every
    /// `delete_session` / `delete_preset` so the dispatch test can assert the
    /// Ctrl-D keystroke reached the right verb with the right row.
    struct DeletingBridge {
        roster: Arc<StdMutex<Vec<SessionPickerRow>>>,
        deleted: Arc<StdMutex<Vec<RowKind>>>,
    }

    impl DeletingBridge {
        fn remove(&self, kind: &RowKind) -> bool {
            let mut roster = self.roster.lock().unwrap();
            let before = roster.len();
            roster.retain(|r| &r.kind != kind);
            let removed = roster.len() != before;
            if removed {
                self.deleted.lock().unwrap().push(kind.clone());
            }
            removed
        }
    }

    impl SessionPickerBridge for DeletingBridge {
        fn list(&self, _query: &str, _now: u64) -> Vec<SessionPickerRow> {
            self.roster.lock().unwrap().clone()
        }
        fn switch_to(&self, _session: SessionId) -> bool {
            true
        }
        fn create_and_switch(&self, _spec: CreateSpec, _now: u64) -> bool {
            false
        }
        fn delete_session(&self, session: SessionId) -> bool {
            self.remove(&RowKind::Switch(session))
        }
        fn delete_preset(&self, def_id: tear_types::DefinitionId) -> bool {
            self.remove(&RowKind::Instantiate(def_id))
        }
    }

    /// Ctrl-S → navigate → Ctrl-D deletes the HIGHLIGHTED row through the
    /// bridge, keeps the board open, and leaves the cursor on the row that
    /// slid into its place (the next item). A preset row goes to
    /// `delete_preset`; a create row deletes nothing and says so.
    ///
    /// Red-run (recorded in the commit): with the `CtrlD` lowering removed,
    /// Ctrl-D is an inert consume and the first `deleted` assertion fails
    /// with an empty list.
    #[test]
    fn ctrl_d_in_the_session_picker_deletes_the_highlighted_row_and_stays_open() {
        let row = |label: &str, kind: RowKind| SessionPickerRow {
            label: label.to_owned(),
            kind,
            urgency: None,
        };
        let preset = tear_types::DefinitionId::from_seed("preset");
        let roster = Arc::new(StdMutex::new(vec![
            row("alpha", RowKind::Switch(sid("a"))),
            row("bravo", RowKind::Switch(sid("b"))),
            row("charlie", RowKind::Switch(sid("c"))),
            row("\u{25cb} saved", RowKind::Instantiate(preset)),
            row(
                "\u{ff0b} create x",
                RowKind::Create(CreateSpec::Named { name: "x".into() }),
            ),
        ]));
        let deleted = Arc::new(StdMutex::new(Vec::new()));
        let bridge = DeletingBridge {
            roster: Arc::clone(&roster),
            deleted: Arc::clone(&deleted),
        };
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        let ctrl = Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
        };
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h.key(KeyCode::Down, None, no_mods()); // on "bravo"

        h.key(KeyCode::Char('d'), Some("\u{4}"), ctrl);
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            &[RowKind::Switch(sid("b"))],
            "Ctrl-D deleted the highlighted session"
        );
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert!(sp.open, "the board stays open");
            assert_eq!(h.engine.overlay, Overlay::SessionPicker);
            assert_eq!(sp.results.len(), 4, "the row left the board at once");
            assert_eq!(
                sp.selected_row().map(|r| r.label.as_str()),
                Some("charlie"),
                "the cursor is on the next item"
            );
            assert!(
                sp.notice.as_deref().is_some_and(|n| n.contains("bravo")),
                "the notice names what was deleted: {:?}",
                sp.notice
            );
        }
        assert!(
            h.drain_sent().is_empty(),
            "Ctrl-D in the picker must never reach the shell as EOF"
        );

        // The preset row routes to `delete_preset`.
        h.key(KeyCode::Down, None, no_mods()); // on "○ saved"
        h.key(KeyCode::Char('d'), Some("\u{4}"), ctrl);
        assert_eq!(
            deleted.lock().unwrap().last(),
            Some(&RowKind::Instantiate(preset))
        );

        // A create row is not a session: nothing deleted, and the board says so.
        let before = deleted.lock().unwrap().len();
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert!(matches!(
                sp.selected_row().map(|r| &r.kind),
                Some(RowKind::Create(_))
            ));
        }
        h.key(KeyCode::Char('d'), Some("\u{4}"), ctrl);
        assert_eq!(deleted.lock().unwrap().len(), before);
        assert!(
            h.engine
                .session_picker
                .lock()
                .unwrap()
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("not a session"))
        );
    }

    /// A FAILED accept mid-list resets the cursor to row 0 (set_results) —
    /// the positional-stability window must swallow a rapid second Enter so
    /// it can't fire at the top row the operator never aimed at, and the
    /// board stays open with the typed notice.
    #[test]
    fn failed_accept_mid_list_stamps_stability_and_swallows_the_next_enter() {
        /// Every switch fails (session reaped between list and Enter).
        struct FailingBridge {
            attempts: Arc<StdMutex<u32>>,
        }
        impl SessionPickerBridge for FailingBridge {
            fn list(&self, _q: &str, _now: u64) -> Vec<SessionPickerRow> {
                vec![
                    SessionPickerRow {
                        label: "alpha".into(),
                        kind: RowKind::Switch(sid("a")),
                        urgency: None,
                    },
                    SessionPickerRow {
                        label: "bravo".into(),
                        kind: RowKind::Switch(sid("b")),
                        urgency: None,
                    },
                ]
            }
            fn switch_to(&self, _s: SessionId) -> bool {
                *self.attempts.lock().unwrap() += 1;
                false
            }
            fn create_and_switch(&self, _spec: CreateSpec, _now: u64) -> bool {
                false
            }
        }
        let attempts = Arc::new(StdMutex::new(0u32));
        let bridge = FailingBridge {
            attempts: Arc::clone(&attempts),
        };
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        h.key(KeyCode::Down, None, no_mods());
        assert_eq!(h.engine.session_picker.lock().unwrap().selected, 1);

        // Enter on row 1 → switch fails → board stays open with the notice,
        // cursor teleported to row 0 by the autorefresh re-list.
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            *attempts.lock().unwrap(),
            1,
            "the failed switch was attempted"
        );
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert!(sp.open, "failed accept keeps the board open");
            assert!(sp.notice.is_some(), "the operator sees why");
            assert_eq!(sp.selected, 0, "re-list reset the cursor");
        }

        // A rapid second Enter is aimed at a row the operator never chose —
        // the stability window swallows it (no second switch attempt).
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            *attempts.lock().unwrap(),
            1,
            "the teleported-cursor Enter is swallowed by the stability window"
        );
        assert!(
            h.engine.session_picker.lock().unwrap().open,
            "the swallowed Enter leaves the board open"
        );
    }

    /// Esc cancels: no switch is posted + the overlay closes.
    #[test]
    fn session_picker_esc_cancels_without_switching() {
        let (bridge, switched) = RecordingBridge::new(vec![(sid("a"), "alpha")]);
        let mut h = Harness::new_with_bridge(SinkKind::Closure, Some(Box::new(bridge)));
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        assert!(h.engine.session_picker.lock().unwrap().open);

        h.key(KeyCode::Escape, None, no_mods());
        assert!(
            !h.engine.session_picker.lock().unwrap().open,
            "Esc closes the picker"
        );
        assert!(
            switched.lock().unwrap().is_empty(),
            "Esc must not post any switch"
        );
        assert_eq!(h.engine.overlay, Overlay::None);
    }

    /// Session-switching disabled (no bridge): Ctrl-S opens an inert
    /// picker flagged `disabled` (the "switching disabled" hint), and
    /// Enter posts nothing — mirroring the `switch_session` MCP tool's
    /// `switching-disabled` answer.
    #[test]
    fn session_picker_inert_when_switching_disabled() {
        // The default harness has NO bridge.
        let mut h = Harness::new(SinkKind::Closure);
        h.engine
            .apply_action(Action::SessionPickerOpen, &mut h.renderer);
        {
            let sp = h.engine.session_picker.lock().unwrap();
            assert!(sp.open, "Ctrl-S still opens the overlay");
            assert!(sp.disabled, "no bridge ⇒ disabled hint");
            assert!(sp.results.is_empty());
        }
        // Enter is inert (no panic, no switch) and closes the overlay.
        h.key(KeyCode::Enter, None, no_mods());
        assert!(
            !h.engine.session_picker.lock().unwrap().open,
            "Enter closes the inert picker"
        );
        assert_eq!(h.engine.overlay, Overlay::None);
    }

    // ── Capability parity: mouse ─────────────────────────────────

    #[test]
    fn mouse_sgr_all_buttons_with_modifier_bits() {
        let mut h = Harness::new(SinkKind::Closure);
        // Normal tracking (1000) + SGR (1006).
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        // Ctrl-only (bit 16): shift-modified clicks are the operator
        // bypass by default (mouse_shift_capture=false) and never
        // reach the app — shift-bit coverage lives in
        // `shift_capture_true_forwards_shift_clicks`.
        let mods = Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
        };
        // middle+ctrl at 0-based cell (40,12) → button 1 + 16 = 17,
        // coords 41;13. Left → 16, Right → 18.
        let mut failures: Vec<String> = Vec::new();
        for (button, press, release) in [
            (
                MouseButton::Left,
                &b"\x1b[<16;41;13M"[..],
                &b"\x1b[<16;41;13m"[..],
            ),
            (
                MouseButton::Middle,
                &b"\x1b[<17;41;13M"[..],
                &b"\x1b[<17;41;13m"[..],
            ),
            (
                MouseButton::Right,
                &b"\x1b[<18;41;13M"[..],
                &b"\x1b[<18;41;13m"[..],
            ),
        ] {
            h.drain_sent();
            h.button(button, true, 40, 12, mods);
            h.button(button, false, 40, 12, mods);
            let got = h.sent_bytes();
            if got != vec![press.to_vec(), release.to_vec()] {
                failures.push(format!("{button:?}: got {got:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "{} button encodings diverged:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    #[test]
    fn mouse_wheel_uses_true_cell_coords() {
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b[?1000h\x1b[?1006h");
        // Track the pointer to 0-based cell (10,5); Normal mode (1000)
        // forwards no motion, but the engine latches the position.
        h.moved(10, 5);
        h.drain_sent();
        // The spec row: wheel-up at (10,5) → ESC[<64;11;6M — true
        // coords, not the pre-M1 fake 1;1.
        h.scroll(1.0);
        assert_eq!(h.sent_bytes(), vec![b"\x1b[<64;11;6M".to_vec()]);
        h.drain_sent();
        h.scroll(-1.0);
        assert_eq!(h.sent_bytes(), vec![b"\x1b[<65;11;6M".to_vec()]);
    }

    #[test]
    fn mouse_drag_and_hover_motion_codes() {
        let mut h = Harness::new(SinkKind::Closure);
        // AnyEvent tracking (1003) + SGR.
        h.feed(b"\x1b[?1003h\x1b[?1006h");
        // Hover motion (no button): code 3 + 32 = 35.
        h.moved(2, 3);
        assert_eq!(h.drain_sent(), vec![b"\x1b[<35;3;4M".to_vec()]);
        // Press left, drag: code 0 + 32 = 32.
        h.button(MouseButton::Left, true, 2, 3, no_mods());
        assert_eq!(h.drain_sent(), vec![b"\x1b[<0;3;4M".to_vec()]);
        h.moved(3, 3);
        assert_eq!(h.drain_sent(), vec![b"\x1b[<32;4;4M".to_vec()]);
        // Release, hover again: back to 35.
        h.button(MouseButton::Left, false, 3, 3, no_mods());
        assert_eq!(h.drain_sent(), vec![b"\x1b[<0;4;4m".to_vec()]);
        h.moved(4, 3);
        assert_eq!(h.drain_sent(), vec![b"\x1b[<35;5;4M".to_vec()]);
    }

    // ── Ctrl-R flow through the engine, both sink configs ────────
    //
    // Sibling of `keybind::tests::embedded_tear_flow_ctrl_r_reaches_
    // pty` — the identical flow driven THROUGH InputEngine::on_key,
    // asserting 0x12 reaches the recording PtySink under BOTH sink
    // configurations (closure over Vec, and a mock
    // MultiplexerControl-backed sink).

    #[test]
    fn ctrl_r_reaches_pty_through_engine_closure_sink() {
        let mut h = Harness::new(SinkKind::Closure);
        let out = h.key(
            KeyCode::Char('r'),
            None,
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        );
        assert!(out.consumed);
        assert_eq!(h.sent_bytes(), vec![vec![0x12u8]]);
    }

    #[test]
    fn ctrl_r_reaches_pty_through_engine_control_sink() {
        let mut h = Harness::new(SinkKind::Control);
        h.key(
            KeyCode::Char('r'),
            None,
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        );
        let recorded = h.control.sent.lock().unwrap().clone();
        assert_eq!(recorded, vec![(h.pane, vec![0x12u8])]);
    }

    // ── Ctrl-S is exclusive to session management ────────────────
    // The INVERSE of the Ctrl-R reaches-PTY tests. Ctrl-S resolves to
    // Action::SessionPickerOpen, which `on_key` dispatches + CONSUMES
    // (engine.rs ~404) BEFORE the `madori_key_to_pty_bytes`
    // translation (~443) ever runs — so 0x13 (XOFF) NEVER reaches the
    // shell. The chord is owned by session management, not the PTY.
    // This holds even in the default no-bridge harness (the picker
    // opens inert) and even over a full-screen TUI. A regression that
    // turned the SessionPickerOpen arm into a FallThrough would leak
    // XOFF and freeze the terminal; these two tests forbid that.
    #[test]
    fn ctrl_s_is_exclusive_to_sessions_never_reaches_pty_closure_sink() {
        let mut h = Harness::new(SinkKind::Closure);
        let out = h.key(
            KeyCode::Char('s'),
            None,
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        );
        // Routed to session management (the picker opened)…
        assert!(
            h.engine.session_picker.lock().unwrap().open,
            "Ctrl-S opens the session picker",
        );
        // …and CONSUMED, so no XOFF (0x13) ever reaches the shell.
        assert!(out.consumed, "Ctrl-S is consumed, not forwarded");
        assert!(
            h.sent_bytes().is_empty(),
            "Ctrl-S must NOT leak any byte to the PTY (no 0x13/XOFF); got {:?}",
            h.sent_bytes(),
        );
    }

    #[test]
    fn ctrl_s_is_exclusive_to_sessions_never_reaches_pty_control_sink() {
        let mut h = Harness::new(SinkKind::Control);
        let out = h.key(
            KeyCode::Char('s'),
            None,
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        );
        assert!(out.consumed, "Ctrl-S is consumed, not forwarded");
        assert!(
            h.control.sent.lock().unwrap().is_empty(),
            "Ctrl-S must NOT leak any byte to the PTY (no 0x13/XOFF)",
        );
    }

    // ── Font zoom bounded by construction, both sink configs ─────

    #[test]
    fn font_zoom_1000_increments_saturates_at_font_max_in_both_sink_configs() {
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            for _ in 0..1000 {
                h.engine.apply_action(Action::FontIncrease, &mut h.renderer);
            }
            assert_eq!(
                crate::ux::FontZoomTarget::font_size(&h.renderer),
                crate::font_size::FONT_MAX,
                "1000 increments through the engine must saturate at FONT_MAX"
            );
        }
    }

    // ── Grid reconciler ──────────────────────────────────────────

    #[test]
    fn on_resize_defers_to_reconciler_and_push_grid_resizes_both_halves() {
        let mut h = Harness::new(SinkKind::Closure);
        let (w, h_px) = (800u32, 600u32);
        // on_resize must NOT push — events dispatch before render, so
        // any grid computed here is one frame stale (the new→old→new
        // ping-pong class). Convergence belongs to on_redraw_tick.
        let out = h.engine.on_resize(w, h_px, &h.renderer);
        assert!(out.consumed);
        assert!(
            h.resized.lock().unwrap().is_empty(),
            "on_resize must defer the grid push to the reconciler"
        );
        // The reconciler's push primitive resizes BOTH halves: the
        // mirror VT grid and the sink.
        h.engine.push_grid(h.renderer.grid_for_window_phys(w, h_px));
        let (cols, rows) = h.renderer.cells_for_window_phys(w, h_px);
        assert_eq!(h.resized.lock().unwrap().as_slice(), &[(cols, rows)]);
        let term = h.terminal.read();
        assert_eq!((term.cols(), term.rows()), (cols as usize, rows as usize));
    }

    fn drag(h: &mut Harness, policy: madori::resize::Commit, step_ms: u64) -> Vec<(u16, u16)> {
        h.renderer.set_resize_commit(policy);
        let t0 = Instant::now();
        let (w0, h0) = (800u32, 600u32);
        h.engine.grid.set_policy(policy);
        h.engine
            .reconcile_grid(h.renderer.grid_for_window_phys(w0, h0), t0);
        for (i, w) in (w0..w0 + 120).enumerate() {
            let now = t0 + Duration::from_millis(step_ms * (i as u64 + 1));
            h.engine
                .reconcile_grid(h.renderer.grid_for_window_phys(w, h0), now);
        }
        h.resized.lock().unwrap().clone()
    }

    #[test]
    fn a_live_drag_pushes_one_resize_per_cell_change_never_per_pixel() {
        let mut h = Harness::new(SinkKind::Closure);
        let pushed = drag(&mut h, madori::resize::Commit::Live, 1);
        let first = h.renderer.cells_for_window_phys(800, 600);
        let last = h.renderer.cells_for_window_phys(919, 600);
        assert_eq!(pushed.first(), Some(&first));
        assert_eq!(pushed.last(), Some(&last));
        assert_eq!(usize::from(last.0 - first.0) + 1, pushed.len());
        let term = h.terminal.read();
        assert_eq!(
            (term.cols(), term.rows()),
            (usize::from(last.0), usize::from(last.1))
        );
    }

    #[test]
    fn a_coalesced_drag_pushes_the_first_grid_and_then_only_the_settled_one() {
        let mut h = Harness::new(SinkKind::Closure);
        let policy = madori::resize::Commit::Coalesce {
            quiet: Duration::from_millis(40),
            max_wait: Duration::from_secs(10),
        };
        let pushed = drag(&mut h, policy, 1);
        let first = h.renderer.cells_for_window_phys(800, 600);
        let last = h.renderer.cells_for_window_phys(919, 600);
        assert_eq!(
            pushed,
            vec![first],
            "nothing reaches the pane while the drag moves"
        );
        let deadline = h
            .engine
            .grid
            .deadline()
            .expect("a pending grid owes a frame");
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::At(deadline));
        let settle = h.renderer.grid_for_window_phys(919, 600);
        h.engine.reconcile_grid(settle, deadline);
        assert_eq!(h.resized.lock().unwrap().clone(), vec![first, last]);
        assert_eq!(h.engine.grid.deadline(), None);
        let term = h.terminal.read();
        assert_eq!(
            (term.cols(), term.rows()),
            (usize::from(last.0), usize::from(last.1))
        );
    }

    fn refusing_sink(
        h: &mut Harness,
        refuse: &Arc<std::sync::atomic::AtomicUsize>,
    ) -> Arc<StdMutex<Vec<(u16, u16)>>> {
        use std::sync::atomic::Ordering;
        let pushes: Arc<StdMutex<Vec<(u16, u16)>>> = Arc::new(StdMutex::new(Vec::new()));
        let seen = Arc::clone(&pushes);
        let refuse = Arc::clone(refuse);
        h.engine.resize = Box::new(move |c: u16, r: u16| {
            seen.lock().unwrap().push((c, r));
            refuse
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_err()
        });
        pushes
    }

    fn display(h: &mut Harness, w: u32, px: u32, cell: (f32, f32)) {
        h.renderer.set_surface_size_for_test(w, px);
        h.renderer.set_measured_cell_for_test(cell.0, cell.1);
    }

    #[test]
    fn a_resize_the_pane_refused_is_pushed_again_until_it_lands() {
        let mut h = Harness::new(SinkKind::Control);
        let refuse = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pushes = refusing_sink(&mut h, &refuse);
        h.renderer.set_resize_commit(madori::resize::Commit::Live);
        display(&mut h, 800, 600, (10.0, 20.0));
        let t0 = Instant::now();
        h.engine.settle_display(&h.renderer, t0);
        let first = h.renderer.cells_for_window_phys(800, 600);
        assert_eq!(pushes.lock().unwrap().clone(), vec![first]);

        refuse.store(1, std::sync::atomic::Ordering::SeqCst);
        display(&mut h, 1200, 600, (10.0, 20.0));
        let t1 = t0 + Duration::from_millis(16);
        h.engine.settle_display(&h.renderer, t1);
        let wide = h.renderer.cells_for_window_phys(1200, 600);
        assert_ne!(first, wide);
        assert_eq!(pushes.lock().unwrap().clone(), vec![first, wide]);
        assert_eq!(
            h.engine.frame_demand(),
            madori::FrameDemand::At(t1 + REDELIVER_AFTER),
            "a refused push owes a retry frame"
        );
        h.engine
            .settle_display(&h.renderer, t1 + REDELIVER_AFTER - Duration::from_millis(1));
        assert_eq!(
            pushes.lock().unwrap().len(),
            2,
            "no retry before the backoff"
        );
        for ms in 0..2000 {
            h.engine.settle_display(
                &h.renderer,
                t1 + REDELIVER_AFTER + Duration::from_millis(ms),
            );
        }
        assert_eq!(
            pushes.lock().unwrap().clone(),
            vec![first, wide, wide],
            "the refused grid lands exactly once more, then the pane is settled"
        );
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Idle);
        let term = h.terminal.read();
        assert_eq!(
            (term.cols(), term.rows()),
            (usize::from(wide.0), usize::from(wide.1))
        );
    }

    fn burst(h: &mut Harness, t0: Instant, events: u64) -> Instant {
        let mut epoch = crate::relayout::DISPLAY.epoch();
        let mut now = t0;
        for i in 0..events {
            epoch += 1;
            now = t0 + Duration::from_millis(i * 20);
            h.engine.follow_display(&h.renderer, epoch, now);
            h.engine.settle_display(&h.renderer, now);
        }
        let quiet = h
            .renderer
            .follow_display()
            .map_or(Duration::ZERO, |s| s.quiet);
        for ms in 1..=quiet.as_millis() as u64 + 50 {
            let tick = now + Duration::from_millis(ms);
            h.engine.follow_display(&h.renderer, epoch, tick);
            h.engine.settle_display(&h.renderer, tick);
        }
        now + quiet + Duration::from_millis(50)
    }

    #[test]
    fn a_burst_of_display_events_relays_out_the_grid_exactly_once() {
        let mut h = Harness::new(SinkKind::Control);
        let refuse = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pushes = refusing_sink(&mut h, &refuse);
        display(&mut h, 800, 600, (10.0, 20.0));
        let t0 = Instant::now();
        h.engine.settle_display(&h.renderer, t0);
        let before = h.renderer.cells_for_window_phys(800, 600);
        assert_eq!(pushes.lock().unwrap().clone(), vec![before]);

        let settled = burst(&mut h, t0 + Duration::from_millis(16), 12);
        assert_eq!(
            pushes.lock().unwrap().len(),
            1,
            "nothing moves during the burst"
        );
        assert!(
            h.renderer.relayout_pending(),
            "the settle asks the renderer to re-measure"
        );
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Now);

        assert!(h.renderer.apply_relayout());
        display(&mut h, 1600, 1200, (15.0, 30.0));
        for ms in 0..500 {
            h.engine
                .settle_display(&h.renderer, settled + Duration::from_millis(ms));
        }
        let after = h.renderer.cells_for_window_phys(1600, 1200);
        assert_ne!(before, after);
        assert_eq!(
            pushes.lock().unwrap().clone(),
            vec![before, after],
            "a burst of display events reaches the pane as one resize"
        );
        let term = h.terminal.read();
        assert_eq!(
            (term.cols(), term.rows()),
            (usize::from(after.0), usize::from(after.1))
        );
        drop(term);
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Idle);
    }

    #[test]
    fn a_display_burst_with_no_geometry_change_reasserts_the_pane_once() {
        let mut h = Harness::new(SinkKind::Control);
        let refuse = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pushes = refusing_sink(&mut h, &refuse);
        display(&mut h, 800, 600, (10.0, 20.0));
        let t0 = Instant::now();
        h.engine.settle_display(&h.renderer, t0);
        let grid = h.renderer.cells_for_window_phys(800, 600);
        let settled = burst(&mut h, t0 + Duration::from_millis(16), 5);
        assert!(h.renderer.apply_relayout());
        display(&mut h, 800, 600, (10.0, 20.0));
        for ms in 0..500 {
            h.engine
                .settle_display(&h.renderer, settled + Duration::from_millis(ms));
        }
        assert_eq!(pushes.lock().unwrap().clone(), vec![grid, grid]);
        assert!(!h.renderer.apply_relayout(), "one pass per burst");
    }

    #[test]
    fn follow_display_off_ignores_display_events() {
        let mut h = Harness::new(SinkKind::Control);
        let refuse = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pushes = refusing_sink(&mut h, &refuse);
        h.renderer.set_follow_display(None);
        display(&mut h, 800, 600, (10.0, 20.0));
        let t0 = Instant::now();
        h.engine.settle_display(&h.renderer, t0);
        let _ = burst(&mut h, t0 + Duration::from_millis(16), 12);
        assert!(!h.renderer.relayout_pending());
        assert_eq!(pushes.lock().unwrap().len(), 1);
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Idle);
    }

    // ── Ported `apply_tear_action` seam invariants ───────────────
    //
    // Same asserted behavior as the pre-M1 gui_tear_attach tests;
    // the seam is now engine.apply_action.

    /// **Invariant: Search Close/Next/Prev on an INACTIVE overlay are
    /// NOT handled** (review finding 2026-06-11 — the Esc-eating
    /// regression). The fleet atlas binds `search_close` to bare
    /// Escape; if the engine consumed it while the overlay was
    /// closed, Esc would never reach the PTY and vim/helix/fzf would
    /// die. The contract: with `SearchState.active == false`, each of
    /// the three actions must (a) fall through so the caller forwards
    /// the original key bytes, (b) leave the search state inactive,
    /// and (c) write NOTHING to the sink itself. Failures aggregate
    /// matrix-style — one run reports every divergent action.
    #[test]
    fn inactive_search_actions_fall_through_to_pty_forwarding() {
        let mut failures: Vec<String> = Vec::new();
        for action in [Action::SearchClose, Action::SearchNext, Action::SearchPrev] {
            let mut h = Harness::new(SinkKind::Closure);
            assert!(
                !h.engine.search.lock().unwrap().active,
                "precondition: fresh SearchState must be inactive"
            );
            let handled = matches!(
                h.engine.apply_action(action, &mut h.renderer),
                ActionOutcome::Consumed(_)
            );
            if handled {
                failures.push(format!(
                    "{action:?}: handled an INACTIVE search overlay — eats the \
                     key (bare Esc) before PTY forwarding"
                ));
            }
            if h.engine.search.lock().unwrap().active {
                failures.push(format!(
                    "{action:?}: flipped an inactive SearchState to active"
                ));
            }
            if !h.sent_bytes().is_empty() {
                failures.push(format!(
                    "{action:?}: synthesized PTY bytes on the fall-through path"
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} fall-through violations:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    /// Control row for the invariant above: with the overlay OPEN,
    /// the same three actions ARE handled (consume the key) and
    /// `SearchClose` actually closes the overlay — proving the
    /// fall-through test exercises the active/inactive seam, not a
    /// dead handler.
    #[test]
    fn active_search_actions_are_consumed_by_the_overlay() {
        let mut failures: Vec<String> = Vec::new();
        for action in [Action::SearchNext, Action::SearchPrev, Action::SearchClose] {
            let mut h = Harness::new(SinkKind::Closure);
            assert!(
                matches!(
                    h.engine.apply_action(Action::SearchOpen, &mut h.renderer),
                    ActionOutcome::Consumed(_)
                ),
                "SearchOpen must be handled"
            );
            assert!(
                h.engine.search.lock().unwrap().active,
                "SearchOpen must arm the overlay"
            );
            let handled = matches!(
                h.engine.apply_action(action, &mut h.renderer),
                ActionOutcome::Consumed(_)
            );
            if !handled {
                failures.push(format!(
                    "{action:?}: not handled while the overlay is ACTIVE"
                ));
            }
            let active_after = h.engine.search.lock().unwrap().active;
            let want_active_after = !matches!(action, Action::SearchClose);
            if active_after != want_active_after {
                failures.push(format!(
                    "{action:?}: overlay active={active_after} after dispatch, \
                     want {want_active_after}"
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} active-overlay violations:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }

    // ── Momentum scrolling ───────────────────────────────────────

    /// A wheel notch with momentum ON does NOT jump the viewport
    /// instantly — it injects velocity into the kinetic sub-state,
    /// which the per-frame tick then integrates into a decelerating
    /// glide. The behavior-preserving opt-out (momentum OFF) keeps the
    /// direct line-for-line scroll.
    #[test]
    fn wheel_injects_velocity_with_momentum_on() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..200 {
            h.feed(b"line\r\n");
        }
        h.engine.behavior.scroll_momentum = true;
        assert_eq!(h.scroll_offset(), 0, "starts at the live tail");

        // Wheel up: velocity injected, NO immediate offset change.
        h.scroll(1.0);
        assert!(h.velocity() > 0.0, "up-wheel injects positive velocity");
        assert_eq!(
            h.scroll_offset(),
            0,
            "momentum defers the scroll to the per-frame tick"
        );

        // Drive frames at 60Hz — the glide moves the viewport up into
        // history, then decelerates to a clean stop.
        let mut frames = 0;
        while h.engine.scroll_velocity() != 0.0 && frames < 600 {
            h.tick_dt(1.0 / 60.0);
            frames += 1;
        }
        assert!(h.scroll_offset() > 0, "the glide scrolled into history");
        assert_eq!(h.velocity(), 0.0, "the glide decelerated to a stop");

        // Opt-out: momentum OFF scrolls line-for-line, immediately.
        h.engine.behavior.scroll_momentum = false;
        let before = h.scroll_offset();
        h.scroll(1.0);
        assert!(
            h.scroll_offset() > before,
            "momentum off scrolls immediately (behavior-preserving)"
        );
        assert_eq!(
            h.velocity(),
            0.0,
            "no velocity injected when momentum is off"
        );
    }

    #[test]
    fn a_kinetic_glide_asks_for_every_refresh_until_it_rests_then_asks_for_nothing() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..200 {
            h.feed(b"line\r\n");
        }
        h.engine.behavior.scroll_momentum = true;
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Idle);
        h.scroll(1.0);
        let mut frames = 0;
        while h.engine.frame_demand() == madori::FrameDemand::Continuous && frames < 1_200 {
            h.tick_dt(1.0 / 120.0);
            frames += 1;
        }
        assert!(frames > 10, "the glide lasted {frames} frames");
        assert!(frames < 1_200, "and it came to rest");
        assert!(h.scroll_offset() > 0, "the glide moved the viewport");
        assert_eq!(h.engine.frame_demand(), madori::FrameDemand::Idle);
        h.engine.behavior.scroll_momentum = false;
        h.scroll(1.0);
        assert_eq!(
            h.engine.frame_demand(),
            madori::FrameDemand::Idle,
            "a line-for-line wheel needs no glide frames"
        );
    }

    /// `dt == 0.0` ticks move nothing even with velocity pending — the
    /// determinism contract the L1/L2 render ladders rely on.
    #[test]
    fn momentum_tick_at_dt_zero_is_a_noop() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..50 {
            h.feed(b"line\r\n");
        }
        h.engine.behavior.scroll_momentum = true;
        h.scroll(1.0);
        let off = h.scroll_offset();
        let vel = h.velocity();
        h.tick_dt(0.0);
        assert_eq!(h.scroll_offset(), off, "dt=0 moves no lines");
        assert_eq!(h.velocity(), vel, "dt=0 doesn't decay velocity");
    }

    /// Momentum doesn't grind against the scrollback wall: scrolling
    /// up into a small history caps at the top and zeroes velocity.
    #[test]
    fn momentum_clamps_at_scrollback_top() {
        let mut h = Harness::new(SinkKind::Closure);
        // Just a few rows of scrollback.
        for _ in 0..5 {
            h.feed(b"line\r\n");
        }
        h.engine.behavior.scroll_momentum = true;
        // A big up-impulse that would overshoot the small history.
        h.scroll(50.0);
        let total = h.terminal.read().scrollback_total();
        let mut frames = 0;
        while h.engine.scroll_velocity() != 0.0 && frames < 600 {
            h.tick_dt(1.0 / 60.0);
            frames += 1;
        }
        assert_eq!(
            h.scroll_offset(),
            total,
            "momentum stops exactly at the scrollback top"
        );
        assert_eq!(h.velocity(), 0.0, "velocity zeroed at the wall (no grind)");
    }

    // ── Selection auto-scroll ────────────────────────────────────

    /// Dragging a selection above the top edge scrolls the viewport UP
    /// into history and extends the highlight to the revealed lines —
    /// so a drag can select more than one screen.
    #[test]
    fn selection_drag_past_top_edge_autoscrolls_and_extends() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..200 {
            h.feed(b"content line\r\n");
        }
        h.engine.behavior.selection_autoscroll = true;
        // Scroll up a bit so there's room to reveal MORE history above.
        h.terminal.write().scroll_up(20);
        let start_offset = h.scroll_offset();

        // Begin a selection drag mid-screen, then move the pointer ABOVE
        // the top edge (negative y) without releasing.
        h.button(MouseButton::Left, true, 5, 10, no_mods());
        // Raw pointer 3 rows above the top edge.
        h.moved_px(40.0, h.row_top_px(-3.0));
        assert!(
            matches!(h.engine.pointer, Pointer::Selecting { .. }),
            "drag is live (Selecting)"
        );

        // Drive frames: the sustained auto-scroll velocity reveals more
        // history (scroll_offset grows past the start).
        for _ in 0..30 {
            h.tick_dt(1.0 / 60.0);
        }
        assert!(
            h.scroll_offset() > start_offset,
            "dragging past the top edge scrolled UP into history \
             ({} → {})",
            start_offset,
            h.scroll_offset()
        );
        // The highlight extended to the newly revealed top rows.
        assert!(
            h.engine.selection.lock().unwrap().is_active(),
            "the selection extended to the revealed lines"
        );

        // Pointer back inside the viewport → auto-scroll stops.
        h.moved_px(40.0, h.row_top_px(5.0));
        h.tick_dt(1.0 / 60.0);
        let settled = h.scroll_offset();
        h.tick_dt(1.0 / 60.0);
        assert_eq!(
            h.scroll_offset(),
            settled,
            "auto-scroll halts when the pointer re-enters the viewport"
        );
    }

    /// Dragging below the bottom edge scrolls the viewport DOWN toward
    /// the live tail.
    #[test]
    fn selection_drag_past_bottom_edge_autoscrolls_down() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..200 {
            h.feed(b"content line\r\n");
        }
        h.engine.behavior.selection_autoscroll = true;
        // Start well up in history so there's room to scroll DOWN.
        h.terminal.write().scroll_up(50);
        let start_offset = h.scroll_offset();
        assert!(start_offset > 0);

        let rows = h.terminal.read().rows();
        h.button(MouseButton::Left, true, 5, 10, no_mods());
        // Raw pointer 3 rows below the bottom edge.
        h.moved_px(40.0, h.row_top_px(rows as f64 + 3.0));
        for _ in 0..30 {
            h.tick_dt(1.0 / 60.0);
        }
        assert!(
            h.scroll_offset() < start_offset,
            "dragging past the bottom edge scrolled DOWN toward the tail \
             ({} → {})",
            start_offset,
            h.scroll_offset()
        );
    }

    /// With selection_autoscroll OFF, a past-edge drag does NOT scroll.
    #[test]
    fn selection_autoscroll_opt_out() {
        let mut h = Harness::new(SinkKind::Closure);
        for _ in 0..200 {
            h.feed(b"content line\r\n");
        }
        h.engine.behavior.selection_autoscroll = false;
        h.terminal.write().scroll_up(20);
        let start_offset = h.scroll_offset();
        h.button(MouseButton::Left, true, 5, 10, no_mods());
        h.moved_px(40.0, h.row_top_px(-3.0));
        for _ in 0..30 {
            h.tick_dt(1.0 / 60.0);
        }
        assert_eq!(
            h.scroll_offset(),
            start_offset,
            "auto-scroll off: a past-edge drag leaves the viewport frozen"
        );
    }

    fn claude_code_unescape(text: &str) -> String {
        let t = text.trim();
        let t = if (t.starts_with('"') && t.ends_with('"'))
            || (t.starts_with('\'') && t.ends_with('\''))
        {
            &t[1..t.len() - 1]
        } else {
            t
        };
        let mut out = String::new();
        let mut chars = t.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    const DROP_PATHS: &[&str] = &[
        "/tmp/shot.png",
        "/Users/op/Desktop/Screenshot 2026-10-13 at 9.41.00\u{202f}AM.png",
        "/Users/op/it's here.png",
        "/Users/op/say \"hi\".png",
        "/Users/op/ünï cödé 画像.png",
        "/Users/op/a (1) [x] & $y; `z` #!.png",
        "/Users/op/back\\slash.png",
    ];

    #[test]
    fn dropped_file_reaches_a_bracketed_app_as_one_framed_path_it_can_unescape() {
        for path in DROP_PATHS {
            for kind in [SinkKind::Closure, SinkKind::Control] {
                let mut h = Harness::new(kind);
                h.feed(b"\x1b[?2004h");
                h.engine.drop_file(std::path::Path::new(path));
                let sent = h.sent_bytes();
                assert_eq!(sent.len(), 1, "{path}: framed as one bracketed paste");
                let framed = String::from_utf8(sent[0].clone()).expect("utf8 body");
                let body = framed
                    .strip_prefix("\x1b[200~")
                    .and_then(|b| b.strip_suffix("\x1b[201~"))
                    .expect("bracketed framing");
                assert!(body.ends_with(' '), "{path}: trailing separator");
                assert_eq!(
                    claude_code_unescape(&body),
                    *path,
                    "{path}: the receiving app recovers the exact path from {body:?}"
                );
            }
        }
    }

    #[test]
    fn dropped_file_without_bracketed_paste_is_the_same_text_unframed() {
        for path in DROP_PATHS {
            let mut h = Harness::new(SinkKind::Closure);
            h.engine.drop_file(std::path::Path::new(path));
            let sent = h.sent_bytes();
            assert_eq!(
                sent.len(),
                1,
                "{path}: no framing when the app never armed ?2004"
            );
            let body = String::from_utf8(sent[0].clone()).expect("utf8 body");
            assert_eq!(body, crate::clipboard_store::dropped_path_text(path));
            assert_eq!(claude_code_unescape(&body), *path);
        }
    }

    #[test]
    fn one_drop_of_several_files_is_one_paste_on_both_sinks() {
        let paths = [
            std::path::PathBuf::from("/Users/op/Screen Shot 1.png"),
            std::path::PathBuf::from("/Users/op/ünï 画像.png"),
            std::path::PathBuf::from("/Users/op/it's \"q\".png"),
        ];
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            h.engine.drop_files(&paths);
            let sent = h.sent_bytes();
            assert_eq!(
                sent.len(),
                1,
                "{kind:?}: one framed paste for the whole drop"
            );
            let framed = String::from_utf8(sent[0].clone()).unwrap();
            let body = framed
                .strip_prefix("\x1b[200~")
                .and_then(|b| b.strip_suffix("\x1b[201~"))
                .expect("bracketed framing");
            assert_eq!(body, crate::file_drop::paste_text(&paths));
            let words: Vec<String> = split_unescaped(body);
            let expect: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            assert_eq!(words, expect);
        }
    }

    #[test]
    fn one_drop_of_several_files_without_bracketed_paste_is_the_same_text_unframed() {
        let paths = [
            std::path::PathBuf::from("/tmp/a b.png"),
            std::path::PathBuf::from("/tmp/c.png"),
        ];
        let mut h = Harness::new(SinkKind::Control);
        h.engine.drop_files(&paths);
        assert_eq!(h.sent_bytes(), vec![b"/tmp/a\\ b.png /tmp/c.png ".to_vec()]);
    }

    #[test]
    fn delivered_drops_reach_the_pane_one_paste_per_gesture_and_drain_the_inbox() {
        let inbox = crate::file_drop::Inbox::new();
        for kind in [SinkKind::Closure, SinkKind::Control] {
            let mut h = Harness::new(kind);
            h.feed(b"\x1b[?2004h");
            assert!(!h.engine.deliver_drops(&inbox).consumed);
            inbox.push(vec![
                std::path::PathBuf::from("/tmp/one.png"),
                std::path::PathBuf::from("/tmp/two.png"),
            ]);
            inbox.push(vec![std::path::PathBuf::from("/tmp/three.png")]);
            assert!(h.engine.deliver_drops(&inbox).consumed);
            assert_eq!(
                h.sent_bytes(),
                vec![
                    b"\x1b[200~/tmp/one.png /tmp/two.png \x1b[201~".to_vec(),
                    b"\x1b[200~/tmp/three.png \x1b[201~".to_vec(),
                ],
                "{kind:?}"
            );
            assert!(inbox.take().is_empty());
        }
    }

    fn split_unescaped(body: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                ' ' => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    #[test]
    fn dropped_path_escapes_like_ghostty() {
        assert_eq!(
            crate::clipboard_store::dropped_path_text("/Users/op/it's a b.png"),
            "/Users/op/it\\'s\\ a\\ b.png "
        );
        assert_eq!(
            crate::clipboard_store::dropped_path_text("/tmp/ünï.png"),
            "/tmp/ünï.png "
        );
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: true,
            ..no_mods()
        }
    }

    fn cmd() -> Modifiers {
        Modifiers {
            meta: true,
            ..no_mods()
        }
    }

    #[test]
    fn ctrl_v_reaches_the_app_under_every_keyboard_protocol() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"", b"\x16"),
            (b"\x1b[>4;2m", b"\x16"),
            (b"\x1b[>1u", b"\x1b[118;5u"),
            (b"\x1b[>5u", b"\x1b[118;5u"),
            (b"\x1b[?1049h\x1b[>5u", b"\x1b[118;5u"),
            (b"\x1b[>5u\x1b[<u", b"\x16"),
        ];
        for (setup, want) in cases {
            for text in [Some("v"), Some("\u{16}"), None] {
                for kind in [SinkKind::Closure, SinkKind::Control] {
                    let mut h = Harness::new(kind);
                    h.feed(b"\x1b[?2004h");
                    h.feed(setup);
                    h.clear_sent();
                    let out = h.key(KeyCode::Char('v'), text, ctrl());
                    assert!(
                        out.consumed,
                        "ctrl+v after {setup:?} is consumed by the PTY write"
                    );
                    assert_eq!(
                        h.sent_bytes(),
                        vec![want.to_vec()],
                        "ctrl+v after {setup:?} with text {text:?} is the app's paste key, not a mado action"
                    );
                }
            }
        }
    }

    #[test]
    fn cmd_v_is_mados_paste_under_every_keyboard_protocol() {
        for setup in [&b""[..], b"\x1b[>4;2m", b"\x1b[>1u", b"\x1b[>5u"] {
            let mut h = Harness::new(SinkKind::Closure);
            h.feed(b"\x1b[?2004h");
            h.feed(setup);
            h.clipboard.copy_text("hello").unwrap();
            h.clear_sent();
            h.key(KeyCode::Char('v'), Some("v"), cmd());
            assert_eq!(
                h.sent_bytes(),
                vec![b"\x1b[200~hello\x1b[201~".to_vec()],
                "cmd+v after {setup:?} pastes, never leaks a v or a CSI-u"
            );
        }
    }

    #[test]
    fn pasting_a_clipboard_image_leaves_the_image_on_the_clipboard() {
        use hasami::ClipboardImage;
        let mut h = Harness::new(SinkKind::Closure);
        h.feed(b"\x1b[?2004h\x1b[>5u");
        h.clipboard.set_image(ClipboardImage {
            width: 1,
            height: 1,
            rgba: vec![0, 255, 0, 255],
        });
        h.key(KeyCode::Char('v'), Some("v"), cmd());
        h.key(KeyCode::Char('v'), Some("v"), ctrl());
        h.feed(b"\x1b]52;c;?\x1b\\");
        h.feed(b"\x1b]52;c;!!!\x1b\\");
        let effects = h.terminal.write().drain_side_effects();
        assert!(
            effects.clipboard.is_none(),
            "an OSC 52 query or garbage writes nothing"
        );
        let img = h
            .clipboard
            .paste_image()
            .expect("the image is still on the clipboard");
        assert_eq!((img.width, img.height), (1, 1));
        assert!(
            h.clipboard.paste_text().is_err(),
            "no paste path replaced the image with text"
        );
        for sent in h.sent_bytes() {
            if let Ok(p) = String::from_utf8(sent) {
                let p = p
                    .trim_start_matches("\x1b[200~")
                    .trim_end_matches("\x1b[201~")
                    .trim_end()
                    .replace('\\', "");
                if p.ends_with(".png") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }

    fn faulted(kind: &str) -> crate::recovery::PaneFault {
        use crate::recovery::{FaultSite, PaneFault};
        let site = FaultSite {
            pane: PaneId::from_seed("faulted"),
            session: Some(SessionId::from_seed("owner")),
            previous: Some(PaneId::from_seed("before")),
        };
        match kind {
            "elided" => PaneFault::HistoryElided { site, rows: 12 },
            "unreachable" => PaneFault::DaemonUnreachable {
                site,
                detail: "gone".into(),
            },
            _ => PaneFault::SnapshotTooLarge {
                site,
                detail: "response-too-large".into(),
            },
        }
    }

    #[test]
    fn a_recorded_fault_opens_the_recovery_overlay_with_its_actions() {
        use crate::recovery::RecoveryAction;
        let mut h = Harness::new(SinkKind::Closure);
        assert!(h.engine.record_fault(faulted("too-large")));
        assert_eq!(h.engine.overlay, Overlay::Recovery);
        assert_eq!(*h.engine.overlay_focus.lock().unwrap(), Overlay::Recovery);
        {
            let menu = h.engine.recovery.lock().unwrap();
            assert!(menu.open);
            assert_eq!(
                menu.results,
                crate::recovery::actions_for(&faulted("too-large"))
            );
            assert_eq!(menu.results.first(), Some(&RecoveryAction::Retry));
            assert!(
                menu.notice
                    .as_deref()
                    .is_some_and(|n| n.contains("too large")),
                "the overlay names the fault: {:?}",
                menu.notice
            );
        }
        h.clear_sent();
        h.key(KeyCode::Char('x'), Some("x"), no_mods());
        assert!(
            h.sent.lock().unwrap().is_empty(),
            "input never reaches a pane while the overlay is open"
        );
        assert!(
            !h.engine.record_fault(faulted("too-large")),
            "a repeat is not a new fault"
        );
    }

    #[test]
    fn choosing_retry_hands_the_window_loop_a_typed_request() {
        use crate::recovery::RecoveryAction;
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.record_fault(faulted("too-large"));
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(h.engine.overlay, Overlay::None);
        let (action, fault) = h.engine.take_recovery_request().expect("a request");
        assert_eq!(action, RecoveryAction::Retry);
        assert_eq!(fault, faulted("too-large"));
        assert!(h.engine.take_recovery_request().is_none());
        assert!(
            h.engine.record_fault(faulted("too-large")),
            "a retry that fails again shows the overlay again"
        );
    }

    #[test]
    fn arrows_and_a_click_choose_the_other_actions() {
        use crate::recovery::RecoveryAction;
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.record_fault(faulted("too-large"));
        h.key(KeyCode::Down, None, no_mods());
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            h.engine.take_recovery_request().map(|(a, _)| a),
            Some(RecoveryAction::SwitchToPrevious)
        );

        h.engine.record_fault(faulted("too-large"));
        h.engine.picker_select(2);
        h.key(KeyCode::Enter, None, no_mods());
        assert_eq!(
            h.engine.overlay,
            Overlay::SessionPicker,
            "the picker action opens the Ctrl-S board"
        );
        assert!(h.engine.take_recovery_request().is_none());
    }

    #[test]
    fn escape_dismisses_and_the_same_fault_stays_quiet_until_it_resolves() {
        let mut h = Harness::new(SinkKind::Closure);
        h.engine.record_fault(faulted("unreachable"));
        h.key(KeyCode::Escape, None, no_mods());
        assert_eq!(h.engine.overlay, Overlay::None);
        assert!(h.engine.recovery_fault().is_none());
        assert!(
            !h.engine.record_fault(faulted("unreachable")),
            "a dismissed fault does not pop back every backoff tick"
        );
        assert_eq!(h.engine.overlay, Overlay::None);
        assert!(
            h.engine.record_fault(faulted("too-large")),
            "a different fault still shows"
        );
        h.engine.resolve_fault(PaneId::from_seed("faulted"));
        assert_eq!(
            h.engine.overlay,
            Overlay::None,
            "resolving closes the overlay"
        );
        assert!(h.engine.recovery_fault().is_none());
        assert!(
            h.engine.record_fault(faulted("unreachable")),
            "after the pane recovered, the same fault is news again"
        );
    }

    #[test]
    fn a_refused_pane_is_not_retried_behind_the_operators_back() {
        let mut h = Harness::new(SinkKind::Closure);
        let pane = PaneId::from_seed("faulted");
        assert!(!h.engine.holds_back_reattach(pane));
        h.engine.record_fault(faulted("too-large"));
        assert!(h.engine.holds_back_reattach(pane), "showing");
        assert!(!h.engine.holds_back_reattach(PaneId::from_seed("other")));
        h.key(KeyCode::Escape, None, no_mods());
        assert!(h.engine.holds_back_reattach(pane), "dismissed");
        h.engine.resolve_fault(pane);
        assert!(!h.engine.holds_back_reattach(pane), "resolved");
        h.engine.record_fault(faulted("unreachable"));
        assert!(
            !h.engine.holds_back_reattach(pane),
            "a daemon that comes back re-attaches by itself"
        );
    }

    #[test]
    fn a_history_notice_never_steals_the_keyboard() {
        let mut h = Harness::new(SinkKind::Closure);
        assert!(h.engine.record_fault(faulted("elided")));
        assert_eq!(h.engine.overlay, Overlay::None);
        let pill = h.engine.pill_frame().expect("the notice shows in the pill");
        assert!(
            pill.text.contains("12 oldest history rows"),
            "{}",
            pill.text
        );
        h.clear_sent();
        h.key(KeyCode::Char('x'), Some("x"), no_mods());
        assert_eq!(h.sent.lock().unwrap().concat(), b"x");
    }
}

fn blue_command_for(event: &KeyEvent) -> Option<String> {
    let overlay = crate::world::installed();
    if overlay.commands.is_empty() {
        return None;
    }
    let hotkey = crate::keybind::hotkey_of(event)?;
    overlay.command_on(&hotkey).map(str::to_owned)
}
