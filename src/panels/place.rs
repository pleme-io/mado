use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egaku::Rect;
use serde::{Deserialize, Serialize};

use super::config::{Corner, PanelItem, Spot, TextFlow};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Corner(Corner),
    At(Spot),
}

impl Place {
    #[must_use]
    pub fn declared(item: &PanelItem) -> Self {
        item.at.map_or(Self::Corner(item.corner), Self::At)
    }

    #[must_use]
    pub fn at_rest(self, text: TextFlow) -> Self {
        match text {
            TextFlow::Behind => self,
            TextFlow::Around => Self::Corner(self.corner()),
        }
    }

    #[must_use]
    pub fn corner(self) -> Corner {
        match self {
            Self::Corner(corner) => corner,
            Self::At(spot) => spot.nearest(),
        }
    }

    #[must_use]
    pub const fn spot(self) -> Option<Spot> {
        match self {
            Self::Corner(_) => None,
            Self::At(spot) => Some(spot),
        }
    }
}

fn share(offset: f32, free: f32) -> f32 {
    if free > 0.0 {
        (offset / free).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl Spot {
    #[must_use]
    pub fn of(area: &Rect, width: f32, height: f32, left: f32, top: f32) -> Self {
        Self {
            x: share(left - area.x, area.width - width),
            y: share(top - area.y, area.height - height),
        }
    }

    #[must_use]
    pub fn rect(self, area: &Rect, width: f32, height: f32) -> Rect {
        let along = |start: f32, free: f32, part: f32| (start + free.max(0.0) * part).round();
        Rect::new(
            along(area.x, area.width - width, self.x),
            along(area.y, area.height - height, self.y),
            width,
            height,
        )
    }

    #[must_use]
    pub fn nearest(self) -> Corner {
        match (self.x < 0.5, self.y < 0.5) {
            (true, true) => Corner::TopLeft,
            (false, true) => Corner::TopRight,
            (true, false) => Corner::BottomLeft,
            (false, false) => Corner::BottomRight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    declared: Place,
    pub place: Place,
}

impl Kept {
    #[must_use]
    pub fn of(item: &PanelItem, place: Place) -> Self {
        Self {
            declared: Place::declared(item),
            place,
        }
    }

    #[must_use]
    pub fn holds_for(&self, item: &PanelItem) -> bool {
        self.declared == Place::declared(item)
    }
}

pub type Places = BTreeMap<String, Kept>;

#[must_use]
pub fn file() -> PathBuf {
    crate::suggest::state_path().with_file_name("panel-places.json")
}

#[must_use]
pub fn read(file: &Path) -> Places {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn write(file: &Path, places: &Places) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = file.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&partial, serde_json::to_vec_pretty(places)?)?;
    std::fs::rename(partial, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 30.0,
        width: 1000.0,
        height: 600.0,
    };

    #[test]
    fn a_spot_puts_a_panel_back_where_it_was_dropped_and_never_outside_the_window() {
        for (left, top) in [(0.0, 30.0), (333.0, 200.0), (800.0, 530.0)] {
            let r = Spot::of(&AREA, 200.0, 100.0, left, top).rect(&AREA, 200.0, 100.0);
            assert_eq!((r.x, r.y), (left, top));
        }
        for (left, top) in [(-500.0, -500.0), (5000.0, 5000.0), (f32::NAN, 90.0)] {
            let r = Spot::of(&AREA, 200.0, 100.0, left, top).rect(&AREA, 200.0, 100.0);
            if left.is_finite() {
                assert!(r.x >= AREA.x && r.x + r.width <= AREA.x + AREA.width);
            }
            assert!(r.y >= AREA.y && r.y + r.height <= AREA.y + AREA.height);
        }
        let smaller = Rect::new(0.0, 0.0, 150.0, 80.0);
        let r = Spot { x: 1.0, y: 1.0 }.rect(&smaller, 200.0, 100.0);
        assert_eq!((r.x, r.y), (0.0, 0.0), "a window smaller than the panel");
    }

    #[test]
    fn a_resized_window_keeps_a_dropped_panel_at_the_same_share_of_it() {
        let spot = Spot::of(&AREA, 200.0, 100.0, 400.0, 280.0);
        let wide = Rect::new(0.0, 30.0, 1800.0, 1100.0);
        let r = spot.rect(&wide, 200.0, 100.0);
        assert_eq!((r.x, r.y), (800.0, 530.0));
    }

    #[test]
    fn places_survive_a_restart_and_a_broken_file_is_no_places() {
        let dir = std::env::temp_dir().join(format!("mado-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("deep").join("places.json");
        assert!(read(&file).is_empty());
        let item = PanelItem::default();
        let places = Places::from([
            (
                "a".into(),
                Kept::of(&item, Place::At(Spot { x: 0.25, y: 1.0 })),
            ),
            (
                "b".into(),
                Kept::of(&item, Place::Corner(Corner::BottomRight)),
            ),
        ]);
        write(&file, &places).unwrap();
        assert_eq!(read(&file), places);
        let left: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1, "no partial file stays");
        std::fs::write(&file, b"{").unwrap();
        assert!(read(&file).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
