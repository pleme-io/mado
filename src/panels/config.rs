use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

pub const COLS: std::ops::RangeInclusive<u16> = 8..=240;
pub const MAX_ROWS: std::ops::RangeInclusive<u16> = 1..=60;
pub const FONT_SCALE: std::ops::RangeInclusive<f32> = 0.5..=2.0;
pub const MARGIN: std::ops::RangeInclusive<f32> = 0.0..=400.0;
pub const OPACITY: std::ops::RangeInclusive<f32> = 0.0..=1.0;
pub const SHARE: std::ops::RangeInclusive<f32> = 0.0..=1.0;

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PanelsConfig {
    #[schemars(
        description = "Draw the declared panels. With no items this draws nothing and costs nothing."
    )]
    pub enabled: bool,
    #[schemars(
        description = "The panels, in stacking order. A bad item is refused alone; its siblings stand."
    )]
    pub items: Vec<PanelItem>,
    #[serde(skip)]
    pub refused: Vec<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub item: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PanelItem {
    #[schemars(description = "Unique name: a-z, 0-9 and '-'.")]
    pub name: String,
    pub enabled: bool,
    pub source: PanelSource,
    pub corner: Corner,
    #[schemars(
        description = "Where the panel starts instead of a corner, as shares of the free room: {x: 0.5, y: 0.0} is the middle of the top edge. Only with text: behind."
    )]
    pub at: Option<Spot>,
    pub text: TextFlow,
    pub drag: Drag,
    #[schemars(
        description = "Keep the place a person dragged the panel to for the next window, until its corner or at is declared anew."
    )]
    pub remember: bool,
    #[schemars(description = "Width in cells of the panel font (8 to 240).")]
    pub cols: u16,
    #[schemars(description = "Lines drawn (1 to 60). The rest become one '+N' line.")]
    pub max_rows: u16,
    #[schemars(description = "Panel font size as a factor of the terminal font (0.5 to 2.0).")]
    pub font_scale: f32,
    #[schemars(description = "Logical pixels between the panel and the window edge (0 to 400).")]
    pub margin: f32,
    #[schemars(description = "Opacity of the card behind the text (0.0 to 1.0).")]
    pub opacity: f32,
    pub show: Show,
    pub dodge: Dodge,
    pub open: OpenOn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PanelSource {
    #[schemars(description = "Read the document from a file and follow its changes.")]
    File { path: String },
    #[schemars(description = "Only a vigy or an MCP tool writes the document.")]
    Push {},
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(test, derive(pleme_allvariants_derive::AllVariants))]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    #[must_use]
    pub const fn mirrored(self) -> Self {
        match self {
            Self::TopLeft => Self::TopRight,
            Self::TopRight => Self::TopLeft,
            Self::BottomLeft => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
        }
    }

    #[must_use]
    pub const fn clockwise(self) -> Self {
        match self {
            Self::TopLeft => Self::TopRight,
            Self::TopRight => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
            Self::BottomLeft => Self::TopLeft,
        }
    }

    #[must_use]
    pub const fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }

    #[must_use]
    pub const fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    #[schemars(description = "0.0 is the left edge, 1.0 the right one.")]
    pub x: f32,
    #[schemars(description = "0.0 is the top edge, 1.0 the bottom one.")]
    pub y: f32,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TextFlow {
    #[default]
    #[schemars(description = "The panel floats over the terminal text.")]
    Behind,
    #[schemars(
        description = "The terminal gives the panel room at its edge, so no text is ever behind it. The room is that of max_rows, so new words never resize the terminal."
    )]
    Around,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Drag {
    #[default]
    #[schemars(
        description = "Drag the panel by any part of it. A click without a move still goes where it went."
    )]
    Card,
    #[schemars(description = "Drag the panel by its first row.")]
    Title,
    #[schemars(description = "The pointer never moves the panel.")]
    None,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Show {
    #[default]
    #[schemars(description = "Hidden when the document has no lines and no title.")]
    Content,
    #[schemars(description = "Always drawn, with 'no data yet' before the first document.")]
    Always,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(test, derive(pleme_allvariants_derive::AllVariants))]
#[serde(rename_all = "snake_case")]
pub enum Dodge {
    #[default]
    #[schemars(description = "Move to the other side while the terminal caret is under the panel.")]
    Slide,
    #[schemars(description = "Turn faint while the terminal caret is under the panel.")]
    Fade,
    #[schemars(description = "Stay.")]
    None,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum OpenOn {
    #[default]
    #[schemars(description = "A plain click on a linked line opens the link.")]
    Click,
    #[schemars(description = "A click with links.modifier held opens the link.")]
    ModifierClick,
    #[schemars(description = "Links never open; every click passes through.")]
    None,
}

impl Default for PanelItem {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            source: PanelSource::Push {},
            corner: Corner::TopLeft,
            at: None,
            text: TextFlow::Behind,
            drag: Drag::Card,
            remember: true,
            cols: 48,
            max_rows: 8,
            font_scale: 0.85,
            margin: 10.0,
            opacity: 0.94,
            show: Show::Content,
            dodge: Dodge::Slide,
            open: OpenOn::Click,
        }
    }
}

impl PanelItem {
    #[must_use]
    pub fn file(&self) -> Option<PathBuf> {
        match &self.source {
            PanelSource::File { path } => expand(path, dirs::home_dir().as_deref()),
            PanelSource::Push {} => None,
        }
    }

    fn fault(&self) -> Option<String> {
        let named = !self.name.is_empty()
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !named {
            return Some("name must be one or more of a-z, 0-9 and '-'".into());
        }
        if !COLS.contains(&self.cols) {
            return Some(outside("cols", &COLS));
        }
        if !MAX_ROWS.contains(&self.max_rows) {
            return Some(outside("max_rows", &MAX_ROWS));
        }
        for (knob, value, range) in [
            ("font_scale", self.font_scale, FONT_SCALE),
            ("margin", self.margin, MARGIN),
            ("opacity", self.opacity, OPACITY),
        ] {
            if !range.contains(&value) {
                return Some(outside(knob, &range));
            }
        }
        if let Some(spot) = self.at {
            for (knob, value) in [("at.x", spot.x), ("at.y", spot.y)] {
                if !SHARE.contains(&value) {
                    return Some(outside(knob, &SHARE));
                }
            }
            if self.text == TextFlow::Around {
                return Some("at needs text: behind; text: around keeps to a corner".into());
            }
        }
        if matches!(self.source, PanelSource::File { .. }) && self.file().is_none() {
            return Some("source.path must be absolute or start with ~/".into());
        }
        None
    }
}

fn outside<T: std::fmt::Display>(knob: &str, range: &std::ops::RangeInclusive<T>) -> String {
    format!("{knob} must be {} to {}", range.start(), range.end())
}

fn expand(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    match raw.strip_prefix("~/") {
        Some(rest) => home.map(|h| h.join(rest)),
        None => Some(PathBuf::from(raw)).filter(|p| p.is_absolute()),
    }
}

impl Default for PanelsConfig {
    fn default() -> Self {
        Self::prescribed()
    }
}

impl PanelsConfig {
    #[must_use]
    pub const fn bare() -> Self {
        Self {
            enabled: false,
            items: Vec::new(),
            refused: Vec::new(),
        }
    }

    #[must_use]
    pub const fn prescribed() -> Self {
        Self {
            enabled: true,
            items: Vec::new(),
            refused: Vec::new(),
        }
    }

    fn admit(enabled: bool, items: serde_json::Value) -> Self {
        let mut out = Self {
            enabled,
            ..Self::bare()
        };
        let raw = match items {
            serde_json::Value::Null => Vec::new(),
            serde_json::Value::Array(raw) => raw,
            _ => {
                out.refuse("items", "items must be a list".into());
                Vec::new()
            }
        };
        let mut names = HashSet::new();
        for (index, value) in raw.into_iter().enumerate() {
            let label = value
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| format!("#{index}"), str::to_owned);
            let item = match serde_json::from_value::<PanelItem>(value) {
                Ok(item) => item,
                Err(e) => {
                    out.refuse(&label, e.to_string());
                    continue;
                }
            };
            if let Some(reason) = item.fault() {
                out.refuse(&label, reason);
            } else if names.insert(item.name.clone()) {
                out.items.push(item);
            } else {
                out.refuse(&label, "a panel with this name is already declared".into());
            }
        }
        out
    }

    pub fn keep_refusals(&mut self, earlier: Vec<Refusal>) {
        for refusal in earlier {
            if !self.refused.contains(&refusal) {
                self.refused.push(refusal);
            }
        }
    }

    fn refuse(&mut self, item: &str, reason: String) {
        tracing::warn!(item, %reason, "panel refused; its siblings stand");
        self.refused.push(Refusal {
            item: item.to_owned(),
            reason,
        });
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Written {
    enabled: bool,
    items: serde_json::Value,
}

impl Default for Written {
    fn default() -> Self {
        Self {
            enabled: true,
            items: serde_json::Value::Null,
        }
    }
}

impl<'de> Deserialize<'de> for PanelsConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Written::deserialize(deserializer).map(|w| Self::admit(w.enabled, w.items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(yaml: &str) -> PanelsConfig {
        serde_yaml_ng::from_str(yaml).expect("the group itself parses")
    }

    #[test]
    fn the_documented_item_reads_field_by_field() {
        let cfg = read(
            "enabled: true
items:
  - name: board
    enabled: true
    source: { kind: file, path: '~/state/board.json' }
    corner: bottom_right
    at: { x: 0.5, y: 1.0 }
    text: behind
    drag: title
    remember: false
    cols: 40
    max_rows: 5
    font_scale: 0.9
    margin: 12
    opacity: 0.8
    show: always
    dodge: fade
    open: modifier_click
",
        );
        assert!(cfg.refused.is_empty(), "{:?}", cfg.refused);
        assert_eq!(
            cfg.items,
            vec![PanelItem {
                name: "board".into(),
                enabled: true,
                source: PanelSource::File {
                    path: "~/state/board.json".into()
                },
                corner: Corner::BottomRight,
                at: Some(Spot { x: 0.5, y: 1.0 }),
                text: TextFlow::Behind,
                drag: Drag::Title,
                remember: false,
                cols: 40,
                max_rows: 5,
                font_scale: 0.9,
                margin: 12.0,
                opacity: 0.8,
                show: Show::Always,
                dodge: Dodge::Fade,
                open: OpenOn::ModifierClick,
            }]
        );
    }

    #[test]
    fn a_name_alone_takes_every_default() {
        let cfg = read("items: [{ name: weather }]");
        assert!(cfg.enabled);
        assert_eq!(
            cfg.items,
            vec![PanelItem {
                name: "weather".into(),
                ..PanelItem::default()
            }]
        );
    }

    #[test]
    fn a_bad_item_is_refused_alone() {
        let bad = [
            ("{ cols: 40 }", "name must be"),
            ("{ name: Board }", "name must be"),
            ("{ name: 'a b' }", "name must be"),
            ("{ name: a, cols: 2 }", "cols must be"),
            ("{ name: a, max_rows: 0 }", "max_rows must be"),
            ("{ name: a, font_scale: 9.0 }", "font_scale must be"),
            ("{ name: a, margin: -1.0 }", "margin must be"),
            ("{ name: a, opacity: 1.5 }", "opacity must be"),
            ("{ name: a, corner: middle }", "unknown variant"),
            ("{ name: a, text: beside }", "unknown variant"),
            ("{ name: a, at: { x: 1.5, y: 0.0 } }", "at.x must be"),
            ("{ name: a, at: { x: 0.0 } }", "missing field"),
            (
                "{ name: a, text: around, at: { x: 0.0, y: 0.0 } }",
                "at needs text: behind",
            ),
            ("{ name: a, colour: red }", "unknown field"),
            ("{ name: a, source: { kind: socket } }", "unknown variant"),
            ("{ name: a, source: { kind: file } }", "missing field"),
            (
                "{ name: a, source: { kind: file, path: notes.json } }",
                "source.path must be",
            ),
            ("{ name: first }", "already declared"),
            ("7", "invalid type"),
        ];
        for (item, reason) in bad {
            let yaml = ["items: [{ name: first }, ", item, ", { name: last }]"].concat();
            let cfg = read(&yaml);
            let names: Vec<&str> = cfg.items.iter().map(|i| i.name.as_str()).collect();
            assert_eq!(names, ["first", "last"], "{item}");
            assert_eq!(cfg.refused.len(), 1, "{item}: {:?}", cfg.refused);
            assert!(
                cfg.refused[0].reason.contains(reason),
                "{item}: {}",
                cfg.refused[0].reason
            );
        }
    }

    #[test]
    fn items_that_are_no_list_leave_the_rest_of_the_config_standing() {
        let cfg: crate::config::MadoConfig =
            serde_yaml_ng::from_str("font_size: 17.0\npanels: { items: nope }\n").unwrap();
        assert!((cfg.font_size - 17.0).abs() < f32::EPSILON);
        assert!(cfg.panels.items.is_empty());
        assert_eq!(cfg.panels.refused.len(), 1);
    }

    #[test]
    fn what_mado_writes_it_reads_back() {
        let cfg = read("items: [{ name: a, source: { kind: file, path: /tmp/a.json } }]");
        let text = serde_yaml_ng::to_string(&cfg).unwrap();
        assert_eq!(read(&text), cfg);
    }

    #[test]
    fn a_home_path_expands_and_a_relative_one_does_not_resolve() {
        let home = Path::new("/home/op");
        assert_eq!(
            expand("~/x/p.json", Some(home)),
            Some(PathBuf::from("/home/op/x/p.json"))
        );
        assert_eq!(expand("/x/p.json", None), Some(PathBuf::from("/x/p.json")));
        assert_eq!(expand("~/x/p.json", None), None);
        assert_eq!(expand("x/p.json", Some(home)), None);
    }

    #[test]
    fn mirroring_changes_the_side_and_keeps_the_edge() {
        for corner in Corner::ALL {
            assert_ne!(corner.mirrored().is_left(), corner.is_left());
            assert_eq!(corner.mirrored().is_top(), corner.is_top());
            assert_eq!(corner.mirrored().mirrored(), *corner);
        }
    }
}
