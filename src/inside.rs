use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Context as _;
use madori::event::{AppEvent, KeyCode, KeyEvent, Modifiers};
use madori::host::pane::{Pane, PaneOptions, Repaint, Shape};
use madori::{AppBuilder, Arrivals, Extent, Frame, Host, HostEvent, RenderCallback};

use crate::config::{MadoConfig, TearRuntime};

pub const WINDOW: &str = "mado";
pub const INSIDE_WINDOW: &str = "mado-inside";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Runtime {
    Embedded,
    Daemon,
    Resident,
}

impl From<Runtime> for TearRuntime {
    fn from(runtime: Runtime) -> Self {
        match runtime {
            Runtime::Embedded => Self::Embedded,
            Runtime::Daemon => Self::Daemon,
            Runtime::Resident => Self::Resident,
        }
    }
}

#[derive(Debug, Clone, PartialEq, clap::Args)]
pub struct InsideArgs {
    /// Where the inner mado keeps its sessions. `embedded` ends them with it and never touches the
    /// daemon's; `resident` shows the same sessions as the outer window.
    #[arg(
        long,
        value_enum,
        env = "MADO_INSIDE_RUNTIME",
        default_value = "embedded"
    )]
    pub runtime: Runtime,

    /// Pixels drawn for each logical pixel. 2 is sharp on a Retina display, 1 sends a quarter.
    #[arg(long, env = "MADO_INSIDE_DENSITY", default_value_t = 2.0)]
    pub density: f32,

    /// Most frames each second. A frame also waits until the outer terminal took the last one.
    #[arg(long, env = "MADO_INSIDE_FPS", default_value_t = 30)]
    pub fps: u32,

    /// Most text rows drawn as one image. A change sends only the images it touches. The height that
    /// ends on a whole pixel is taken, from half of this up.
    #[arg(long, env = "MADO_INSIDE_BAND", default_value_t = 8)]
    pub band: u16,

    /// Longest wait, in ms, for the outer terminal to answer for a frame.
    #[arg(long, env = "MADO_INSIDE_PATIENCE_MS", default_value_t = 400)]
    pub patience_ms: u64,

    /// Wait, in ms, before an escape byte with nothing after it is the Esc key. A terminal with the
    /// Kitty keyboard protocol never needs it.
    #[arg(long, env = "MADO_INSIDE_ESCAPE_MS", default_value_t = 25)]
    pub escape_ms: u64,

    /// Ctrl with this key starts a chord the outer window would keep: then `s` is Ctrl-S, `T` is
    /// Cmd-T, and `q` leaves.
    #[arg(long, env = "MADO_INSIDE_LEADER", default_value_t = ']')]
    pub leader: char,

    /// Where the inner mado writes its log. The pane shows frames, so nothing else may write there.
    #[arg(long, env = "MADO_INSIDE_LOG")]
    pub log: Option<PathBuf>,

    /// Draw with no terminal, write the last frame to this PNG, and leave.
    #[arg(long)]
    pub still: Option<PathBuf>,

    /// With --still: the size in cells.
    #[arg(long, default_value_t = 120, requires = "still")]
    pub cols: u16,

    /// With --still: the size in cells.
    #[arg(long, default_value_t = 32, requires = "still")]
    pub rows: u16,

    /// With --still: what is typed. `{enter}`, `{esc}` and `{ctrl+s}` are keys. Repeat it for more
    /// steps: each one waits --after-ms first, and so does the picture.
    #[arg(long = "type", value_name = "TEXT", requires = "still")]
    pub typed: Vec<String>,

    /// With --still: the wait, in ms, before each step and before the picture.
    #[arg(long, default_value_t = 2000, requires = "still")]
    pub after_ms: u64,
}

static INSIDE: OnceLock<InsideArgs> = OnceLock::new();

pub fn enter(args: InsideArgs) -> anyhow::Result<()> {
    if args.still.is_none() {
        use std::io::IsTerminal as _;
        anyhow::ensure!(
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            "mado inside draws in a terminal pane; use --still FILE for a picture without one"
        );
        send_log_to(&args.log.clone().unwrap_or_else(default_log))?;
    }
    INSIDE
        .set(args)
        .map_err(|_| anyhow::anyhow!("mado inside is entered once"))
}

fn default_log() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("mado")
        .join("inside.log")
}

fn send_log_to(path: &std::path::Path) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let file = std::fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
    rustix::stdio::dup2_stderr(&file).context("send the log to its file")
}

#[must_use]
pub fn active() -> bool {
    INSIDE.get().is_some()
}

#[must_use]
pub fn window_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    if active() {
        return INSIDE_WINDOW;
    }
    NAME.get_or_init(|| named(std::env::var("MADO_WINDOW").ok()))
}

fn named(asked: Option<String>) -> String {
    asked
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| WINDOW.into())
}

#[must_use]
pub fn config(config: MadoConfig) -> MadoConfig {
    match INSIDE.get() {
        Some(args) => scoped(config, args),
        None => config,
    }
}

fn scoped(mut config: MadoConfig, args: &InsideArgs) -> MadoConfig {
    config.tear.runtime = args.runtime.into();
    config.tear.resident_adopt = false;
    config.notifications.enabled = false;
    config.notifications.focus.enabled = false;
    config.janitors.enabled = false;
    config.quick_terminal.enabled = false;
    config.window.chrome.enabled = false;
    config.performance.pacing = crate::config::PacingMode::Demand;
    config.performance.target_fps = Some(args.fps.max(1));
    config
}

#[must_use]
pub fn draws_in(pane: tear_types::PaneId) -> bool {
    active() && is_pane(std::env::var("TEAR_PANE_ID").ok().as_deref(), pane)
}

fn is_pane(own: Option<&str>, pane: tear_types::PaneId) -> bool {
    own.and_then(|own| own.parse::<tear_types::PaneId>().ok())
        .is_some_and(|own| own == pane)
}

#[must_use]
pub fn pane(config: &MadoConfig) -> Option<PaneOptions> {
    INSIDE
        .get()
        .map(|args| options(args, config, panel_ratio(config)))
}

pub fn run<R: RenderCallback>(
    window: AppBuilder<R>,
    pane: Option<PaneOptions>,
) -> madori::error::Result<()> {
    let _gives_back = crate::vigy_host::GivesBack;
    let (Some(args), Some(options)) = (INSIDE.get(), pane) else {
        return window.run();
    };
    let Some(path) = &args.still else {
        return window.run_in(&mut Pane::new(options));
    };
    let steps = args
        .typed
        .iter()
        .map(|step| strokes(step))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| madori::error::MadoriError::Host(format!("--type: {e}")))?;
    let shape = Shape::new(args.cols, args.rows, &options);
    window.run_in(&mut Still {
        path: path.clone(),
        extent: shape.extent(options.density),
        steps,
        after: Duration::from_millis(args.after_ms),
        arrivals: None,
    })
}

fn panel_ratio(config: &MadoConfig) -> f32 {
    if !config.display.seam_auto_tune {
        return 1.0;
    }
    config.display.downscale_ratio.map_or_else(
        || crate::panel_fit::PanelRatio::from_probe(kanchi::probe::display_scaling_ratio()).ratio(),
        |ratio| crate::panel_fit::PanelRatio::from_config(ratio).ratio(),
    )
}

fn options(args: &InsideArgs, config: &MadoConfig, panel_ratio: f32) -> PaneOptions {
    let cell = config.estimated_cell();
    let density = args.density.clamp(0.5, 4.0);
    let height = crate::render::snap_cell_height_px(cell.height.get() * density, panel_ratio);
    PaneOptions {
        cell: (cell.width.get(), height / density),
        density,
        rows_per_band: args.band.max(1),
        patience: Duration::from_millis(args.patience_ms.max(1)),
        escape: Duration::from_millis(args.escape_ms.max(1)),
        leader: Some(args.leader),
        repaint: Repaint::for_program(std::env::var("TERM_PROGRAM").ok().as_deref()),
        ..PaneOptions::default()
    }
}

struct Still {
    path: PathBuf,
    extent: Extent,
    steps: Vec<Vec<KeyEvent>>,
    after: Duration,
    arrivals: Option<Arrivals>,
}

fn stroke(key: KeyCode, modifiers: Modifiers) -> KeyEvent {
    let plain = !(modifiers.ctrl || modifiers.alt || modifiers.meta);
    let text = match key {
        KeyCode::Space => Some(' '),
        KeyCode::Char(c) => Some(c),
        _ => None,
    };
    KeyEvent {
        key,
        pressed: true,
        modifiers,
        text: text.filter(|_| plain).map(String::from),
    }
}

fn chord(name: &str) -> anyhow::Result<KeyEvent> {
    let (held, key) = name.rsplit_once('+').unwrap_or(("", name));
    let mut modifiers = Modifiers::default();
    for part in held.split('+').filter(|part| !part.is_empty()) {
        match part {
            "ctrl" => modifiers.ctrl = true,
            "alt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "cmd" => modifiers.meta = true,
            other => anyhow::bail!("{{{name}}}: no modifier is named {other}"),
        }
    }
    let mut chars = key.chars();
    let key = match (key, chars.next(), chars.next()) {
        ("enter", ..) => KeyCode::Enter,
        ("esc", ..) => KeyCode::Escape,
        ("tab", ..) => KeyCode::Tab,
        ("space", ..) => KeyCode::Space,
        ("backspace", ..) => KeyCode::Backspace,
        ("up", ..) => KeyCode::Up,
        ("down", ..) => KeyCode::Down,
        ("left", ..) => KeyCode::Left,
        ("right", ..) => KeyCode::Right,
        (_, Some(one), None) => KeyCode::Char(one),
        _ => anyhow::bail!("{{{name}}}: no key is named {key}"),
    };
    Ok(stroke(key, modifiers))
}

fn strokes(text: &str) -> anyhow::Result<Vec<KeyEvent>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((name, after)) = rest.strip_prefix('{').and_then(|r| r.split_once('}')) {
            out.push(chord(name)?);
            rest = after;
            continue;
        }
        let key = if c == ' ' {
            KeyCode::Space
        } else {
            KeyCode::Char(c)
        };
        out.push(stroke(key, Modifiers::default()));
        rest = &rest[c.len_utf8()..];
    }
    Ok(out)
}

impl Host for Still {
    fn open(&mut self, arrivals: Arrivals) -> std::io::Result<Extent> {
        self.arrivals = Some(arrivals);
        Ok(self.extent)
    }

    fn show(&mut self, frame: Frame<'_>) -> std::io::Result<()> {
        if let Some(arrivals) = self.arrivals.take() {
            let (steps, after) = (std::mem::take(&mut self.steps), self.after);
            std::thread::Builder::new()
                .name("mado-still".into())
                .spawn(move || {
                    for step in steps {
                        std::thread::sleep(after);
                        for key in step {
                            arrivals.send(HostEvent::App(AppEvent::Key(key)));
                        }
                    }
                    std::thread::sleep(after);
                    arrivals.send(HostEvent::Gone);
                })?;
        }
        let next = self.path.with_extension("part");
        image::save_buffer_with_format(
            &next,
            frame.rgba,
            frame.width,
            frame.height,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(std::io::Error::other)?;
        std::fs::rename(next, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(more: &[&str]) -> InsideArgs {
        #[derive(clap::Parser)]
        struct Line {
            #[command(flatten)]
            args: InsideArgs,
        }
        let line = std::iter::once("inside").chain(more.iter().copied());
        <Line as clap::Parser>::parse_from(line).args
    }

    #[test]
    fn the_inner_mado_leaves_the_machine_to_the_outer_window() {
        let mut outer = MadoConfig::default();
        outer.tear.runtime = TearRuntime::Resident;
        outer.tear.resident_adopt = true;
        outer.notifications.enabled = true;
        outer.notifications.focus.enabled = true;
        outer.janitors.enabled = true;
        outer.quick_terminal.enabled = true;
        let inner = scoped(outer, &args(&[]));
        assert_eq!(inner.tear.runtime, TearRuntime::Embedded);
        assert!(!inner.tear.resident_adopt);
        assert!(!inner.notifications.enabled);
        assert!(!inner.notifications.focus.enabled);
        assert!(!inner.janitors.enabled);
        assert!(!inner.quick_terminal.enabled);
    }

    #[test]
    fn resident_shows_the_daemon_sessions_and_still_adopts_none() {
        let inner = scoped(MadoConfig::default(), &args(&["--runtime", "resident"]));
        assert_eq!(inner.tear.runtime, TearRuntime::Resident);
        assert!(!inner.tear.resident_adopt);
    }

    #[test]
    fn the_frame_rate_is_a_flag() {
        let inner = scoped(MadoConfig::default(), &args(&["--fps", "12"]));
        assert_eq!(
            inner.performance.frame_pacing(),
            madori::FramePacing::Reactive(std::num::NonZeroU32::new(12).unwrap())
        );
    }

    #[test]
    fn tools_talk_to_the_window_unless_another_is_named() {
        assert_eq!(named(None), "mado");
        assert_eq!(named(Some(" ".into())), "mado");
        assert_eq!(named(Some(INSIDE_WINDOW.into())), "mado-inside");
    }

    #[test]
    fn the_pane_it_is_drawn_in_is_known_by_its_id() {
        let own: tear_types::PaneId = "b186b08eff6b0ae8".parse().unwrap();
        let other: tear_types::PaneId = "b186b08eff6b0ae9".parse().unwrap();
        assert!(is_pane(Some("b186b08eff6b0ae8"), own));
        assert!(!is_pane(Some("b186b08eff6b0ae8"), other));
        assert!(!is_pane(None, own));
        assert!(!is_pane(Some("no pane"), own));
    }

    #[test]
    fn a_mado_window_takes_the_pane_as_this_one_sends_it() {
        use madori::host::pane::output::{Screen, enter};
        let mut outer = crate::terminal::Terminal::new(20, 10);
        outer.feed(&enter(1));
        assert!(outer.bracketed_paste() && outer.focus_reporting());
        assert_eq!(outer.kitty_keyboard_flags(), 1);
        assert_eq!(outer.mouse_mode(), crate::terminal::MouseMode::AnyEvent);

        let options = PaneOptions {
            cell: (8.0, 16.0),
            density: 1.0,
            rows_per_band: 4,
            ..PaneOptions::default()
        };
        let shape = Shape::new(20, 10, &options);
        let Extent { width, height, .. } = shape.extent(1.0);
        let mut pixels = vec![7u8; (width * height * 4) as usize];
        let mut screen = Screen::new(options.first_image, 4, Repaint::InPlace);
        let mut sent = |pixels: &[u8], outer: &mut crate::terminal::Terminal| {
            let rgba = Frame {
                width,
                height,
                rgba: pixels,
            };
            let update = screen.update(&rgba, shape).unwrap();
            outer.feed(&update.bytes);
            let said = String::from_utf8(outer.take_response().unwrap()).unwrap();
            assert_eq!(said.matches(";OK").count(), update.images as usize);
            update.images
        };
        assert_eq!(sent(&pixels, &mut outer), 5);
        let placed: Vec<_> = outer
            .image_placements()
            .iter()
            .map(|p| (p.image_id, p.col, p.row))
            .collect();
        assert_eq!(placed.len(), 5);
        assert!(placed.iter().all(|(_, col, _)| *col == 0));
        assert_eq!(
            placed.iter().map(|p| p.2).collect::<Vec<_>>(),
            [0, 2, 4, 6, 8]
        );

        let held = outer.image_bytes();
        for shade in 8..20 {
            pixels[0] = shade;
            assert_eq!(sent(&pixels, &mut outer), 1);
        }
        assert_eq!(outer.image_placements().len(), 5);
        assert_eq!(outer.image_bytes(), held);

        outer.feed(&screen.leave());
        assert!(outer.images().is_empty() && outer.image_placements().is_empty());
        assert!(!outer.bracketed_paste() && !outer.focus_reporting());
        assert_eq!(outer.kitty_keyboard_flags(), 0);
    }

    #[test]
    fn typed_text_becomes_keys() {
        let keys = strokes("a {enter}{ctrl+]}{cmd+t}").unwrap();
        assert_eq!(
            keys.iter().map(|k| k.key).collect::<Vec<_>>(),
            [
                KeyCode::Char('a'),
                KeyCode::Space,
                KeyCode::Enter,
                KeyCode::Char(']'),
                KeyCode::Char('t')
            ]
        );
        assert_eq!(keys[1].text.as_deref(), Some(" "));
        assert!(keys[3].modifiers.ctrl && keys[3].text.is_none());
        assert!(keys[4].modifiers.meta && keys[4].text.is_none());
        assert_eq!(strokes("{").unwrap()[0].key, KeyCode::Char('{'));
        assert!(strokes("{hyper+x}").is_err());
        assert!(strokes("{nokey}").is_err());
    }

    #[test]
    fn the_picture_uses_the_cell_the_outer_window_draws() {
        let mut config = MadoConfig::default();
        config.font_size = 13.0;
        config.line_height = 1.25;
        config.accessibility.font_scale = 1.0;
        let cell = |ratio| options(&args(&[]), &config, ratio).cell;
        assert!((cell(1.0).0 - 7.8).abs() < 1e-3);
        assert!((cell(1.0).1 * 2.0).fract().abs() < 1e-3);
        let scaled = cell(0.84).1 * 2.0;
        assert!(((scaled * 0.84).round() - scaled * 0.84).abs() < 1e-3);
    }
}
