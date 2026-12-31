use std::collections::BTreeSet;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

use super::document::MAX_BYTES;
use super::feed::Arrival;
use super::store::PanelStore;

const QUIET: Duration = Duration::from_millis(40);
const LONGEST: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub enum Msg {
    Moved,
    Files(Vec<PathBuf>),
    Stop,
}

pub fn spawn(store: Weak<PanelStore>) -> Option<Sender<Msg>> {
    let (tx, rx) = channel();
    let events = tx.clone();
    std::thread::Builder::new()
        .name("mado-panels".into())
        .spawn(move || run(&store, &events, &rx))
        .inspect_err(|e| tracing::warn!(error = %e, "no thread to follow panel files"))
        .ok()
        .map(|_| tx)
}

fn run(store: &Weak<PanelStore>, events: &Sender<Msg>, rx: &Receiver<Msg>) {
    let mut eyes = Eyes::open(events.clone());
    let mut files: Vec<PathBuf> = Vec::new();
    while let Ok(first) = rx.recv() {
        let began = Instant::now();
        let mut next = Some(first);
        while let Some(msg) = next {
            match msg {
                Msg::Moved => {}
                Msg::Files(wanted) => files = wanted,
                Msg::Stop => return,
            }
            next = LONGEST
                .checked_sub(began.elapsed())
                .and_then(|left| rx.recv_timeout(left.min(QUIET)).ok());
        }
        let blind = eyes.follow(&files);
        let Some(store) = store.upgrade() else {
            return;
        };
        for file in &files {
            let arrival = match &blind {
                Some(why) => Arrival::Failed(why.clone()),
                None => read(file),
            };
            store.receive(file, &arrival);
        }
    }
}

struct Eyes {
    watcher: Option<RecommendedWatcher>,
    on: BTreeSet<PathBuf>,
}

impl Eyes {
    fn open(events: Sender<Msg>) -> Self {
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if !event.is_ok_and(|e| e.kind.is_access()) {
                let _ = events.send(Msg::Moved);
            }
        });
        Self {
            watcher: watcher
                .inspect_err(|e| tracing::warn!(error = %e, "no file watcher for panels"))
                .ok(),
            on: BTreeSet::new(),
        }
    }

    fn follow(&mut self, files: &[PathBuf]) -> Option<String> {
        const SETTLE: usize = 8;
        let Some(watcher) = self.watcher.as_mut() else {
            return Some("file not watched".into());
        };
        for _ in 0..SETTLE {
            let want: BTreeSet<PathBuf> = files.iter().flat_map(|f| anchors(f)).collect();
            if want == self.on {
                break;
            }
            for gone in self.on.difference(&want) {
                let _ = watcher.unwatch(gone);
            }
            let mut on: BTreeSet<PathBuf> = self.on.intersection(&want).cloned().collect();
            for new in want.difference(&self.on) {
                match watcher.watch(new, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        on.insert(new.clone());
                    }
                    Err(e) if new.exists() => {
                        tracing::warn!(dir = %new.display(), error = %e, "panel file not watched");
                        self.on = on;
                        return Some("file not watched".into());
                    }
                    Err(_) => {}
                }
            }
            self.on = on;
        }
        None
    }
}

fn anchors(file: &Path) -> Vec<PathBuf> {
    let nearest = |path: &Path| {
        path.ancestors()
            .skip(1)
            .find(|dir| dir.is_dir())
            .and_then(|dir| dir.canonicalize().ok())
    };
    let target = std::fs::read_link(file)
        .is_ok()
        .then(|| file.canonicalize().ok())
        .flatten();
    nearest(file)
        .into_iter()
        .chain(target.as_deref().and_then(nearest))
        .collect()
}

fn read(file: &Path) -> Arrival {
    read_capped(file).unwrap_or_else(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Arrival::Missing,
        ErrorKind::PermissionDenied => Arrival::Failed("file not readable".into()),
        kind => Arrival::Failed(kind.to_string()),
    })
}

fn read_capped(file: &Path) -> std::io::Result<Arrival> {
    if !std::fs::metadata(file)?.is_file() {
        return Ok(Arrival::Failed("not a file".into()));
    }
    let handle = std::fs::File::open(file)?;
    let written_ms = handle
        .metadata()?
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let mut bytes = Vec::new();
    handle.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(Arrival::Bytes { bytes, written_ms })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::config::{PanelItem, PanelSource, PanelsConfig};
    use super::*;

    fn following(file: &Path) -> Arc<PanelStore> {
        let store: Arc<PanelStore> = Arc::default();
        store.configure(&PanelsConfig {
            items: vec![PanelItem {
                name: "board".into(),
                source: PanelSource::File {
                    path: file.to_str().unwrap().into(),
                },
                ..PanelItem::default()
            }],
            ..PanelsConfig::prescribed()
        });
        store
    }

    fn wait_for(store: &PanelStore, what: &str, done: impl Fn(&serde_json::Value) -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let report = store.report();
            let panel = &report["panels"][0];
            if done(panel) {
                return;
            }
            assert!(Instant::now() < until, "{what}: {panel}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn says(text: &'static str) -> impl Fn(&serde_json::Value) -> bool {
        move |panel| panel["state"] == "fresh" && panel["document"]["lines"][0]["text"] == text
    }

    fn rename_in(file: &Path, text: &str) {
        let tmp = file.with_extension("tmp");
        let json = serde_json::json!({ "lines": [{ "text": text }] }).to_string();
        std::fs::write(&tmp, json).unwrap();
        std::fs::rename(&tmp, file).unwrap();
    }

    #[test]
    fn an_atomic_rename_reaches_the_panel_and_so_does_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("panel.json");
        rename_in(&file, "first");
        let store = following(&file);
        wait_for(&store, "the file as found", says("first"));
        rename_in(&file, "second");
        wait_for(&store, "an atomic rename", says("second"));
        rename_in(&file, "third");
        wait_for(&store, "a second rename", says("third"));
    }

    #[test]
    fn a_directory_that_appears_later_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/panel.json");
        let store = following(&file);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(store.report()["panels"][0]["state"], "no_data");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        rename_in(&file, "late");
        wait_for(&store, "a late directory", says("late"));
        rename_in(&file, "later");
        wait_for(&store, "a rename in it", says("later"));
    }

    #[test]
    fn a_deleted_file_turns_the_panel_stale_and_a_new_one_revives_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("panel.json");
        rename_in(&file, "here");
        let store = following(&file);
        wait_for(&store, "the file as found", says("here"));
        std::fs::remove_file(&file).unwrap();
        wait_for(&store, "a deletion", |p| {
            p["state"] == "stale" && p["why"] == "file missing"
        });
        rename_in(&file, "back");
        wait_for(&store, "a return", says("back"));
    }

    #[test]
    fn a_reader_takes_only_a_regular_file_and_never_more_than_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Arrival::Failed("not a file".into()));
        assert_eq!(read(&dir.path().join("none")), Arrival::Missing);
        let big = dir.path().join("big");
        std::fs::write(&big, vec![b' '; MAX_BYTES * 3]).unwrap();
        let Arrival::Bytes { bytes, .. } = read(&big) else {
            panic!("a big file still arrives");
        };
        assert_eq!(bytes.len(), MAX_BYTES + 1);
    }

    #[test]
    fn the_thread_does_not_keep_the_store_alive() {
        let dir = tempfile::tempdir().unwrap();
        let store = following(&dir.path().join("panel.json"));
        let weak = Arc::downgrade(&store);
        drop(store);
        let until = Instant::now() + Duration::from_secs(20);
        while weak.strong_count() > 0 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
