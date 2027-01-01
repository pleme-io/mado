use super::config::{PanelItem, Show};
use super::document::{Line, Tone};
use super::feed::{Age, Feed, Health};
use super::place::Place;

pub const NO_DATA: &str = "no data yet";
const DETAIL_GAP: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub struct PanelView {
    pub item: PanelItem,
    pub place: Place,
    pub title: String,
    pub tone: Tone,
    pub stale: Option<String>,
    pub lines: Vec<Line>,
    pub footer: String,
    pub hovered: Option<usize>,
}

#[must_use]
pub fn view(
    item: &PanelItem,
    feed: &Feed,
    now: u64,
    hovered: Option<usize>,
) -> (Option<PanelView>, Option<u64>) {
    let health = feed.health(now);
    let blank = feed.document().is_none_or(super::Document::is_blank);
    let (stale, next) = match &health {
        Health::Stale { since, why } => {
            let age = Age(now.saturating_sub(*since));
            let mark = format!("stale {age} \u{b7} {why}");
            (Some(mark), Some(now + age.changes_in()))
        }
        Health::Fresh { until } => (None, *until),
        Health::Silent => (None, None),
    };
    if blank && stale.is_none() && item.show == Show::Content {
        return (None, next);
    }
    let document = feed.document().cloned().unwrap_or_default();
    let mut lines = document.lines;
    if health == Health::Silent {
        lines.push(Line {
            tone: Tone::Dim,
            text: NO_DATA.into(),
            ..Line::default()
        });
    }
    let title = if document.title.is_empty() && (blank || stale.is_some()) {
        item.name.clone()
    } else {
        document.title
    };
    let drawn = PanelView {
        item: item.clone(),
        place: Place::declared(item),
        title,
        tone: document.tone,
        stale,
        hovered: hovered.filter(|i| lines.get(*i).is_some_and(|l| l.link.is_some())),
        lines,
        footer: document.footer,
    };
    (Some(drawn), next)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Header,
    Line(usize),
    More,
    Footer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub part: Part,
    pub glyph: String,
    pub text: String,
    pub right: String,
}

impl Row {
    fn of(part: Part, text: String) -> Self {
        Self {
            part,
            glyph: String::new(),
            text,
            right: String::new(),
        }
    }
}

#[must_use]
pub fn most_rows(item: &PanelItem) -> usize {
    usize::from(item.max_rows) + 3
}

impl PanelView {
    fn has_header(&self) -> bool {
        !self.title.is_empty() || self.stale.is_some()
    }

    #[must_use]
    pub fn wanted_rows(&self) -> usize {
        let shown = self.lines.len().min(usize::from(self.item.max_rows));
        usize::from(self.has_header())
            + shown
            + usize::from(shown < self.lines.len())
            + usize::from(!self.footer.is_empty())
    }

    #[must_use]
    pub fn glyph_cols(&self) -> usize {
        self.lines
            .iter()
            .map(|l| crate::picker::card::width(&l.glyph))
            .max()
            .filter(|w| *w > 0)
            .map_or(0, |w| w + 1)
    }

    #[must_use]
    pub fn rows(&self, cols: usize, budget: usize) -> Vec<Row> {
        let mut out = Vec::new();
        let mut left = budget;
        if self.has_header() && left > 0 {
            let mark = self.stale.clone().unwrap_or_default();
            out.push(fitted(
                Row {
                    right: mark,
                    ..Row::of(Part::Header, self.title.clone())
                },
                cols,
                cols,
            ));
            left -= 1;
        }
        let total = self.lines.len();
        let capped = total.min(usize::from(self.item.max_rows));
        let needs = |shown: usize| shown + usize::from(shown < total);
        let footer = !self.footer.is_empty() && needs(capped) < left;
        let mut shown = capped;
        while shown > 0 && needs(shown) > left {
            shown -= 1;
        }
        let text_cols = cols.saturating_sub(self.glyph_cols());
        for (i, line) in self.lines.iter().enumerate().take(shown) {
            out.push(fitted(
                Row {
                    part: Part::Line(i),
                    glyph: line.glyph.clone(),
                    text: line.text.clone(),
                    right: line.detail.clone(),
                },
                text_cols,
                text_cols / 2,
            ));
        }
        if shown < total && left > shown {
            out.push(Row::of(Part::More, format!("+{}", total - shown)));
        }
        if footer {
            out.push(fitted(
                Row::of(Part::Footer, self.footer.clone()),
                cols,
                cols,
            ));
        }
        out
    }
}

fn fitted(mut row: Row, cols: usize, right_share: usize) -> Row {
    use crate::picker::card::width;
    use crate::render::truncate_overlay_text;
    let spare = cols.saturating_sub(width(&row.text) + DETAIL_GAP);
    row.right = truncate_overlay_text(&row.right, &[], right_share.max(spare)).0;
    let taken = match width(&row.right) {
        0 => 0,
        w => w + DETAIL_GAP,
    };
    row.text = truncate_overlay_text(&row.text, &[], cols.saturating_sub(taken)).0;
    row
}

#[cfg(test)]
mod tests {
    use super::super::feed::Arrival;
    use super::*;
    use crate::picker::card::width;

    const T0: u64 = 1_798_711_200_000;

    fn item(show: Show) -> PanelItem {
        PanelItem {
            name: "board".into(),
            show,
            ..PanelItem::default()
        }
    }

    fn fed(json: &str) -> Feed {
        let mut feed = Feed::default();
        feed.accept(
            Arrival::Bytes {
                bytes: json.as_bytes().to_vec(),
                written_ms: T0,
            },
            T0,
        );
        feed
    }

    fn seen(show: Show, feed: &Feed, now: u64) -> Option<PanelView> {
        view(&item(show), feed, now, None).0
    }

    #[test]
    fn silence_draws_nothing_unless_always() {
        let silent = Feed::default();
        assert_eq!(
            view(&item(Show::Content), &silent, T0, None),
            (None, None),
            "and asks for no frame"
        );
        let v = seen(Show::Always, &silent, T0).unwrap();
        assert_eq!(v.title, "board");
        assert_eq!(v.lines[0].text, NO_DATA);
        assert_eq!(v.stale, None);
    }

    #[test]
    fn an_empty_document_hides_until_its_writer_dies() {
        let feed = fed(r#"{"stale_after_s":60,"footer":"quiet"}"#);
        assert_eq!(seen(Show::Content, &feed, T0), None);
        let (_, next) = view(&item(Show::Content), &feed, T0, None);
        assert_eq!(next, Some(T0 + 60_000), "a hidden panel still keeps watch");
        let v = seen(Show::Content, &feed, T0 + 60_000).expect("silence is not all quiet");
        assert_eq!(v.title, "board");
        assert_eq!(v.stale.as_deref(), Some("stale <1m \u{b7} no update"));
    }

    #[test]
    fn a_stale_panel_says_how_long_and_when_that_changes() {
        let feed = fed(r#"{"title":"t","stale_after_s":60,"lines":[{"text":"a"}]}"#);
        let (v, next) = view(&item(Show::Content), &feed, T0 + 60_000 + 150_000, None);
        let v = v.unwrap();
        assert_eq!(v.stale.as_deref(), Some("stale 2m \u{b7} no update"));
        assert_eq!(v.lines.len(), 1);
        assert_eq!(next, Some(T0 + 60_000 + 180_000));
    }

    #[test]
    fn past_max_rows_one_line_counts_the_rest() {
        let lines: Vec<String> = (0..12).map(|i| format!(r#"{{"text":"l{i}"}}"#)).collect();
        let json = format!(
            r#"{{"title":"t","footer":"f","lines":[{}]}}"#,
            lines.join(",")
        );
        let v = seen(Show::Content, &fed(&json), T0).unwrap();
        assert_eq!(v.wanted_rows(), 1 + 8 + 1 + 1);
        let rows = v.rows(40, v.wanted_rows());
        assert_eq!(rows.len(), 11);
        assert_eq!(rows[9].part, Part::More);
        assert_eq!(rows[9].text, "+4");
        assert_eq!(rows[10].part, Part::Footer);
    }

    #[test]
    fn a_short_window_drops_the_footer_then_lines_and_never_overflows() {
        let json = r#"{"title":"t","footer":"f","lines":[{"text":"a"},{"text":"b"},{"text":"c"}]}"#;
        let v = seen(Show::Content, &fed(json), T0).unwrap();
        for budget in 0..=v.wanted_rows() {
            let rows = v.rows(20, budget);
            assert!(rows.len() <= budget, "{budget}: {rows:?}");
            let lines = rows
                .iter()
                .filter(|r| matches!(r.part, Part::Line(_)))
                .count();
            let more = rows.iter().find(|r| r.part == Part::More);
            if budget >= 2 {
                assert_eq!(more.is_none(), lines == 3, "{budget}: {rows:?}");
            }
        }
        assert_eq!(v.rows(20, 4).last().unwrap().part, Part::Line(2));
        assert_eq!(v.rows(20, 3)[2].text, "+2");
    }

    #[test]
    fn a_detail_takes_the_room_a_short_text_leaves() {
        let json = r#"{"lines":[{"text":"ab","detail":"twelve chars"}]}"#;
        let v = seen(Show::Content, &fed(json), T0).unwrap();
        assert_eq!(v.rows(16, 1)[0].right, "twelve chars");
        assert_eq!(v.rows(12, 1)[0].right, "twelve \u{2026}");
    }

    #[test]
    fn no_row_is_wider_than_the_panel() {
        let json = r#"{"title":"a long title for a narrow panel","lines":[
            {"glyph":"🔥","text":"a long line of text that cannot fit","detail":"a long detail too"},
            {"glyph":"●","text":"漢字漢字漢字漢字漢字漢字漢字","detail":"1h"}]}"#;
        let fresh = seen(Show::Content, &fed(json), T0 + 1).unwrap();
        let stale = PanelView {
            stale: Some("stale 12m \u{b7} file missing".into()),
            ..fresh.clone()
        };
        for (v, cols) in (8..60).flat_map(|cols| [(&fresh, cols), (&stale, cols)]) {
            for row in v.rows(cols, 9) {
                let glyph = match row.part {
                    Part::Line(_) => v.glyph_cols(),
                    _ => 0,
                };
                let gap = match (row.text.is_empty(), row.right.is_empty()) {
                    (false, false) => DETAIL_GAP,
                    _ => 0,
                };
                let used = glyph + width(&row.text) + gap + width(&row.right);
                assert!(used <= cols, "{cols}: {row:?}");
            }
        }
    }

    #[test]
    fn hover_lands_only_on_a_line_with_a_link() {
        let feed = fed(r#"{"lines":[{"text":"a"},{"text":"b","link":"https://example.com/"}]}"#);
        for (hovered, kept) in [(Some(0), None), (Some(1), Some(1)), (Some(9), None)] {
            let v = view(&item(Show::Content), &feed, T0, hovered).0.unwrap();
            assert_eq!(v.hovered, kept);
        }
    }
}
