use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use super::config::{OpenOn, PanelItem, PanelSource, PanelsConfig, Refusal};
use super::feed::{Arrival, Feed, Health, Why};
use super::view::{PanelView, view};
use super::watch;
use crate::picker::pointer::Band;

#[derive(Debug, Clone, PartialEq)]
struct Panel {
    item: PanelItem,
    file: Option<PathBuf>,
    feed: Feed,
}

#[derive(Debug, Default)]
struct Board {
    enabled: bool,
    hidden: bool,
    panels: Vec<Panel>,
    refused: Vec<Refusal>,
    hovered: Option<(String, usize)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawn {
    pub generation: u64,
    pub views: Vec<PanelView>,
    pub next: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub band: Band,
    pub panel: String,
    pub line: usize,
    pub link: String,
    pub open: OpenOn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutRefusal {
    PanelsOff,
    NoSuchPanel,
    PanelOff,
    FileBacked,
    Unreadable(String),
}

impl PutRefusal {
    #[must_use]
    pub const fn slug(&self) -> &'static str {
        match self {
            Self::PanelsOff => "panels-off",
            Self::NoSuchPanel => "no-such-panel",
            Self::PanelOff => "panel-off",
            Self::FileBacked => "panel-reads-a-file",
            Self::Unreadable(_) => "unreadable-document",
        }
    }
}

impl fmt::Display for PutRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PanelsOff => f.write_str("panels.enabled is false"),
            Self::NoSuchPanel => f.write_str("no declared panel has this name"),
            Self::PanelOff => f.write_str("this panel is declared with enabled: false"),
            Self::FileBacked => f.write_str("this panel's source is a file; write that file"),
            Self::Unreadable(why) => {
                write!(f, "the document is {why}; the panel shows it as stale")
            }
        }
    }
}

pub struct PanelStore {
    board: Mutex<Board>,
    zones: Mutex<Vec<Zone>>,
    generation: AtomicU64,
    showing: AtomicBool,
    watcher: Mutex<Option<Sender<watch::Msg>>>,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl Default for PanelStore {
    fn default() -> Self {
        Self::with_clock(crate::suggest::now_unix_ms)
    }
}

impl Drop for PanelStore {
    fn drop(&mut self) {
        if let Some(tx) = self.watcher.get_mut().ok().and_then(Option::take) {
            let _ = tx.send(watch::Msg::Stop);
        }
    }
}

#[must_use]
pub fn live() -> &'static Arc<PanelStore> {
    static LIVE: OnceLock<Arc<PanelStore>> = OnceLock::new();
    LIVE.get_or_init(Arc::default)
}

impl PanelStore {
    #[must_use]
    pub fn with_clock(clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            board: Mutex::default(),
            zones: Mutex::default(),
            generation: AtomicU64::new(0),
            showing: AtomicBool::new(false),
            watcher: Mutex::new(None),
            clock: Box::new(clock),
        }
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn changed(&self, board: &Board) {
        let showing = board.enabled && !board.hidden && board.panels.iter().any(|p| p.item.enabled);
        self.showing.store(showing, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        crate::ring::WINDOW.ring();
    }

    #[must_use]
    pub fn now(&self) -> u64 {
        (self.clock)()
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn is_showing(&self) -> bool {
        self.showing.load(Ordering::Acquire)
    }

    pub fn configure(self: &Arc<Self>, config: &PanelsConfig) {
        let files = {
            let mut board = self.board();
            let mut old = std::mem::take(&mut board.panels);
            let had_panels = !old.is_empty();
            let panels: Vec<Panel> = config
                .items
                .iter()
                .map(|item| {
                    let kept = old
                        .iter()
                        .position(|p| p.item.name == item.name && p.item.source == item.source)
                        .map(|i| old.swap_remove(i).feed);
                    Panel {
                        item: item.clone(),
                        file: item.file(),
                        feed: kept.unwrap_or_default(),
                    }
                })
                .collect();
            board.enabled = config.enabled;
            board.panels = panels;
            board.refused.clone_from(&config.refused);
            if had_panels || !board.panels.is_empty() {
                self.changed(&board);
            }
            let mut files: Vec<PathBuf> = board
                .panels
                .iter()
                .filter(|p| board.enabled && p.item.enabled)
                .filter_map(|p| p.file.clone())
                .collect();
            files.sort();
            files.dedup();
            files
        };
        self.follow(files);
    }

    fn follow(self: &Arc<Self>, files: Vec<PathBuf>) {
        let Ok(mut watcher) = self.watcher.lock() else {
            return;
        };
        if watcher.is_none() {
            if files.is_empty() {
                return;
            }
            *watcher = watch::spawn(Arc::downgrade(self));
        }
        if let Some(tx) = watcher.as_ref() {
            let _ = tx.send(watch::Msg::Files(files));
        }
    }

    pub fn receive(&self, file: &Path, arrival: &Arrival) {
        let now = self.now();
        let mut board = self.board();
        let mut moved = false;
        for panel in &mut board.panels {
            if panel.file.as_deref() == Some(file) {
                moved |= panel.feed.accept(arrival.clone(), now);
            }
        }
        if moved {
            self.changed(&board);
        }
    }

    fn pushable<'b>(board: &'b mut Board, name: &str) -> Result<&'b mut Panel, PutRefusal> {
        if !board.enabled {
            return Err(PutRefusal::PanelsOff);
        }
        let panel = board
            .panels
            .iter_mut()
            .find(|p| p.item.name == name)
            .ok_or(PutRefusal::NoSuchPanel)?;
        match panel.item {
            PanelItem { enabled: false, .. } => Err(PutRefusal::PanelOff),
            PanelItem {
                source: PanelSource::File { .. },
                ..
            } => Err(PutRefusal::FileBacked),
            _ => Ok(panel),
        }
    }

    pub fn put(&self, name: &str, json: &str) -> Result<(), PutRefusal> {
        let now = self.now();
        let mut board = self.board();
        let panel = Self::pushable(&mut board, name)?;
        let moved = panel.feed.accept(
            Arrival::Bytes {
                bytes: json.as_bytes().to_vec(),
                written_ms: now,
            },
            now,
        );
        let refused = match panel.feed.health(now) {
            Health::Stale {
                why: Why::Unreadable(why),
                ..
            } => Some(PutRefusal::Unreadable(why.to_string())),
            _ => None,
        };
        if moved {
            self.changed(&board);
        }
        refused.map_or(Ok(()), Err)
    }

    pub fn clear(&self, name: &str) -> Result<(), PutRefusal> {
        let mut board = self.board();
        let panel = Self::pushable(&mut board, name)?;
        if panel.feed != Feed::default() {
            panel.feed = Feed::default();
            self.changed(&board);
        }
        Ok(())
    }

    pub fn toggle(&self) -> bool {
        let mut board = self.board();
        board.hidden = !board.hidden;
        self.changed(&board);
        !board.hidden
    }

    #[must_use]
    pub fn drawn(&self) -> Drawn {
        let generation = self.generation();
        let now = self.now();
        let board = self.board();
        let mut out = Drawn {
            generation,
            ..Drawn::default()
        };
        if !board.enabled || board.hidden {
            return out;
        }
        for panel in board.panels.iter().filter(|p| p.item.enabled) {
            let hovered = board
                .hovered
                .as_ref()
                .filter(|(name, _)| *name == panel.item.name)
                .map(|(_, line)| *line);
            let (seen, next) = view(&panel.item, &panel.feed, now, hovered);
            out.views.extend(seen);
            out.next = out.next.into_iter().chain(next).min();
        }
        out
    }

    pub fn set_zones(&self, zones: Vec<Zone>) {
        if let Ok(mut slot) = self.zones.lock() {
            *slot = zones;
        }
    }

    #[must_use]
    pub fn zone_at(&self, x: f32, y: f32) -> Option<Zone> {
        if !self.is_showing() {
            return None;
        }
        let zones = self.zones.lock().ok()?;
        zones.iter().find(|z| z.band.contains(x, y)).cloned()
    }

    pub fn hover(&self, zone: Option<&Zone>) {
        if zone.is_none() && !self.is_showing() {
            return;
        }
        let mut board = self.board();
        let hovered = zone.map(|z| (z.panel.clone(), z.line));
        if board.hovered != hovered {
            board.hovered = hovered;
            self.changed(&board);
        }
    }

    #[must_use]
    pub fn report(&self) -> serde_json::Value {
        let now = self.now();
        let board = self.board();
        let panels: Vec<serde_json::Value> = board
            .panels
            .iter()
            .map(|p| {
                let (state, why, since) = match p.feed.health(now) {
                    Health::Silent => ("no_data", None, None),
                    Health::Fresh { .. } => ("fresh", None, None),
                    Health::Stale { since, why } => ("stale", Some(why.to_string()), Some(since)),
                };
                let drawn = board.enabled
                    && !board.hidden
                    && p.item.enabled
                    && view(&p.item, &p.feed, now, None).0.is_some();
                serde_json::json!({
                    "name": p.item.name,
                    "enabled": p.item.enabled,
                    "source": p.item.source,
                    "drawn": drawn,
                    "state": state,
                    "why": why,
                    "stale_for_s": since.map(|s| now.saturating_sub(s) / 1000),
                    "said_s_ago": p.feed.said_at().map(|s| now.saturating_sub(s) / 1000),
                    "document": p.feed.document(),
                })
            })
            .collect();
        serde_json::json!({
            "enabled": board.enabled,
            "hidden": board.hidden,
            "count": panels.len(),
            "panels": panels,
            "refused": board.refused,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::Show;
    use super::*;

    const T0: u64 = 1_798_711_200_000;

    fn clocked() -> (Arc<PanelStore>, Arc<AtomicU64>) {
        let time = Arc::new(AtomicU64::new(T0));
        let read = Arc::clone(&time);
        let store = PanelStore::with_clock(move || read.load(Ordering::SeqCst));
        (Arc::new(store), time)
    }

    fn pushed(names: &[&str]) -> PanelsConfig {
        PanelsConfig {
            items: names
                .iter()
                .map(|name| PanelItem {
                    name: (*name).into(),
                    ..PanelItem::default()
                })
                .collect(),
            ..PanelsConfig::prescribed()
        }
    }

    const LINE: &str = r#"{"lines":[{"text":"a"}]}"#;

    #[test]
    fn the_default_config_shows_nothing_and_starts_no_thread() {
        for config in [PanelsConfig::bare(), PanelsConfig::prescribed()] {
            let (store, _) = clocked();
            store.configure(&config);
            assert_eq!(store.generation(), 0, "nothing to redraw");
            assert!(!store.is_showing());
            assert_eq!(store.drawn(), Drawn::default());
            assert!(store.watcher.lock().unwrap().is_none());
        }
    }

    #[test]
    fn a_push_lands_and_every_refusal_is_named() {
        let (store, _) = clocked();
        assert_eq!(store.put("a", LINE), Err(PutRefusal::PanelsOff));
        let mut config = pushed(&["a", "off", "file"]);
        config.items[1].enabled = false;
        config.items[2].source = PanelSource::File {
            path: "/nonexistent/panel.json".into(),
        };
        store.configure(&config);
        assert_eq!(store.put("a", LINE), Ok(()));
        assert_eq!(store.drawn().views.len(), 1);
        assert_eq!(store.put("off", LINE), Err(PutRefusal::PanelOff));
        assert_eq!(store.put("file", LINE), Err(PutRefusal::FileBacked));
        assert_eq!(store.put("b", LINE), Err(PutRefusal::NoSuchPanel));
        assert_eq!(store.clear("b"), Err(PutRefusal::NoSuchPanel));
        assert!(matches!(
            store.put("a", "{"),
            Err(PutRefusal::Unreadable(_))
        ));
        let v = &store.drawn().views[0];
        assert_eq!(v.lines.len(), 1, "the last lines stay");
        assert!(v.stale.is_some());
        assert_eq!(store.clear("a"), Ok(()));
        assert!(store.drawn().views.is_empty());
    }

    #[test]
    fn time_alone_turns_a_panel_stale_and_names_the_next_change() {
        let (store, time) = clocked();
        store.configure(&pushed(&["a"]));
        store
            .put("a", r#"{"stale_after_s":60,"lines":[{"text":"a"}]}"#)
            .unwrap();
        let fresh = store.drawn();
        assert_eq!(fresh.views[0].stale, None);
        assert_eq!(fresh.next, Some(T0 + 60_000));
        time.store(T0 + 60_000, Ordering::SeqCst);
        let stale = store.drawn();
        assert!(stale.views[0].stale.is_some());
        assert_eq!(stale.next, Some(T0 + 120_000));
        assert_eq!(store.report()["panels"][0]["state"], "stale");
    }

    #[test]
    fn toggling_hides_every_panel_and_keeps_what_they_say() {
        let (store, _) = clocked();
        store.configure(&pushed(&["a"]));
        store.put("a", LINE).unwrap();
        assert!(!store.toggle());
        assert!(!store.is_showing());
        assert_eq!(store.drawn().views, []);
        assert_eq!(store.drawn().next, None);
        store.put("a", r#"{"lines":[{"text":"b"}]}"#).unwrap();
        assert!(store.toggle());
        assert_eq!(store.drawn().views[0].lines[0].text, "b");
    }

    #[test]
    fn a_reload_keeps_a_panel_s_words_and_drops_a_removed_one() {
        let (store, _) = clocked();
        store.configure(&pushed(&["a", "b"]));
        store.put("a", LINE).unwrap();
        store.put("b", LINE).unwrap();
        let mut next = pushed(&["b"]);
        next.items[0].max_rows = 3;
        store.configure(&next);
        let drawn = store.drawn();
        assert_eq!(drawn.views.len(), 1);
        assert_eq!(drawn.views[0].item.max_rows, 3);
        store.configure(&PanelsConfig::bare());
        assert!(!store.is_showing());
        assert!(store.drawn().views.is_empty());
    }

    #[test]
    fn a_changed_source_forgets_the_old_one_s_words() {
        let (store, _) = clocked();
        store.configure(&pushed(&["a"]));
        store.put("a", LINE).unwrap();
        let mut next = pushed(&["a"]);
        next.items[0].show = Show::Always;
        next.items[0].source = PanelSource::File {
            path: "/nonexistent/panel.json".into(),
        };
        store.configure(&next);
        assert_eq!(store.report()["panels"][0]["state"], "no_data");
    }

    #[test]
    fn the_report_carries_documents_and_refused_items() {
        let (store, _) = clocked();
        let config: PanelsConfig =
            serde_yaml_ng::from_str("items: [{ name: a }, { name: B }]").unwrap();
        store.configure(&config);
        store.put("a", LINE).unwrap();
        let report = store.report();
        assert_eq!(report["count"], 1);
        assert_eq!(report["panels"][0]["document"]["lines"][0]["text"], "a");
        assert_eq!(report["panels"][0]["state"], "fresh");
        assert_eq!(report["panels"][0]["drawn"], true);
        assert_eq!(report["refused"][0]["item"], "B");
    }
}
