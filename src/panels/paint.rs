use egaku::Rect;
use ishou_tokens::space::srgb_channel_to_linear;

use super::config::{Drag, OpenOn};
use super::document::Tone;
use super::layout::{Need, Placed, Type, place};
use super::store::{Card, Zone};
use super::view::{PanelView, Part, Row};
use crate::picker::pointer::Band;
use crate::terminal::Color;

const STALE_INK: f32 = 0.5;
const IDLE_RULE: f32 = 0.35;
const BORDER_INK: f32 = 0.7;

fn cover(opacity: f32) -> f32 {
    1.0 - srgb_channel_to_linear(1.0 - opacity)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub card: Color,
    pub border: Color,
    pub title: Color,
    pub text: Color,
    pub quiet: Color,
    pub bad: Color,
    pub warn: Color,
    pub good: Color,
    pub info: Color,
}

impl Palette {
    #[must_use]
    pub const fn tone(&self, tone: Tone) -> Color {
        match tone {
            Tone::Bad => self.bad,
            Tone::Warn => self.warn,
            Tone::Good => self.good,
            Tone::Info => self.info,
            Tone::Dim => self.quiet,
            Tone::Plain => self.text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    pub area: Rect,
    pub caret: Option<Rect>,
    pub set: Type,
    pub window_radius: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    pub rect: Rect,
    pub color: Color,
    pub alpha: f32,
    pub radius: f32,
    pub stroke: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    pub y: f32,
    pub thick: f32,
    pub alpha: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ink {
    pub text: String,
    pub align: Align,
    pub x: f32,
    pub y: f32,
    pub rule: Option<Rule>,
    pub clip: Rect,
    pub color: Color,
    pub alpha: f32,
    pub font_px: f32,
    pub line_h: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub fills: Vec<Fill>,
    pub inks: Vec<Ink>,
    pub zones: Vec<Zone>,
    pub cards: Vec<Card>,
}

#[must_use]
pub fn scene(views: &[PanelView], stage: &Stage, palette: &Palette) -> Scene {
    let needs: Vec<Need> = views
        .iter()
        .map(|v| Need::of(&v.item, v.place, v.wanted_rows(), &stage.set))
        .collect();
    let mut out = Scene::default();
    let placed = place(stage.area, stage.caret, &needs);
    for ((view, need), placed) in views.iter().zip(&needs).zip(placed) {
        if let Some(placed) = placed {
            out.panel(view, need, &placed, stage, palette);
        }
    }
    out
}

impl Scene {
    fn panel(
        &mut self,
        view: &PanelView,
        need: &Need,
        placed: &Placed,
        stage: &Stage,
        palette: &Palette,
    ) {
        let r = placed.rect;
        let hairline = stage.set.scale.round().max(1.0);
        self.cards.push(Card {
            panel: view.item.name.clone(),
            rect: r,
            grip: match view.item.drag {
                Drag::Card => r.height,
                Drag::Title => (need.pad_y() + need.line_h).min(r.height),
                Drag::None => 0.0,
            },
        });
        let radius = (stage.window_radius - need.margin)
            .max(need.line_h * 0.4)
            .min(r.width.min(r.height) / 2.0);
        let border = match view.tone {
            _ if view.stale.is_some() => palette.warn,
            Tone::Plain => palette.border,
            tone => palette.tone(tone),
        };
        let solid = cover(view.item.opacity) * placed.alpha;
        self.fills.push(Fill {
            rect: r,
            color: palette.card,
            alpha: solid,
            radius,
            stroke: 0.0,
        });
        self.fills.push(Fill {
            rect: Rect::new(
                r.x - hairline,
                r.y - hairline,
                r.width + 2.0 * hairline,
                r.height + 2.0 * hairline,
            ),
            color: border,
            alpha: solid * BORDER_INK,
            radius: radius + hairline,
            stroke: hairline,
        });
        for (i, row) in view.rows(placed.cols, placed.rows).iter().enumerate() {
            let y = (r.y + need.pad_y() + i as f32 * need.line_h).round();
            self.row(view, row, need, placed, y, stage, palette);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &mut self,
        view: &PanelView,
        row: &Row,
        need: &Need,
        placed: &Placed,
        y: f32,
        stage: &Stage,
        palette: &Palette,
    ) {
        let r = placed.rect;
        let left = r.x + need.pad_x();
        let right = r.x + r.width - need.pad_x();
        let ink = if view.stale.is_some() { STALE_INK } else { 1.0 } * placed.alpha;
        let mut write = |text: &str, (align, x): (Align, f32), color, alpha, rule| {
            if !text.is_empty() {
                self.inks.push(Ink {
                    text: text.to_owned(),
                    align,
                    x,
                    y,
                    rule,
                    clip: r,
                    color,
                    alpha,
                    font_px: stage.set.font_px * view.item.font_scale,
                    line_h: need.line_h,
                });
            }
        };
        let Part::Line(index) = row.part else {
            let color = match (row.part, view.tone) {
                (Part::Header, Tone::Plain) => palette.title,
                (Part::Header, tone) => palette.tone(tone),
                _ => palette.quiet,
            };
            write(&row.text, (Align::Left, left), color, ink, None);
            let mark = (Align::Right, right);
            write(&row.right, mark, palette.warn, placed.alpha, None);
            return;
        };
        let line = &view.lines[index];
        let link = line
            .link
            .as_ref()
            .filter(|_| view.item.open != OpenOn::None);
        let lit = view.hovered == Some(index);
        let thick = (need.line_h / 16.0).round().max(1.0);
        let rule = link.map(|_| Rule {
            y: (y + need.line_h * 0.9).round() - thick,
            thick,
            alpha: if lit { ink } else { ink * IDLE_RULE },
        });
        let text_x = left + view.glyph_cols() as f32 * need.cell_w;
        let color = match line.tone {
            Tone::Dim => palette.quiet,
            _ if !line.glyph.is_empty() => palette.text,
            tone => palette.tone(tone),
        };
        let toned = palette.tone(line.tone);
        write(&row.glyph, (Align::Left, left), toned, ink, None);
        write(&row.text, (Align::Left, text_x), color, ink, rule);
        write(&row.right, (Align::Right, right), palette.quiet, ink, None);
        if let Some(link) = link {
            self.zones.push(Zone {
                band: Band {
                    left: r.x,
                    top: y,
                    right: r.x + r.width,
                    bottom: y + need.line_h,
                },
                panel: view.item.name.clone(),
                line: index,
                link: link.clone(),
                open: view.item.open,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::PanelItem;
    use super::super::feed::{Arrival, Feed};
    use super::super::view::view;
    use super::*;

    const T0: u64 = 1_798_711_200_000;
    const TWO: &str = r#"{"title":"builds","stale_after_s":60,"lines":[
        {"glyph":"●","tone":"bad","text":"api: tests red","detail":"12m","link":"https://example.com/1"},
        {"glyph":"●","tone":"good","text":"web: green"}]}"#;

    fn palette() -> Palette {
        let c = |n: u8| Color::new(n, n, n);
        Palette {
            card: c(1),
            border: c(2),
            title: c(3),
            text: c(4),
            quiet: c(5),
            bad: c(6),
            warn: c(7),
            good: c(8),
            info: c(9),
        }
    }

    fn stage(caret: Option<Rect>) -> Stage {
        Stage {
            area: Rect::new(0.0, 0.0, 1200.0, 800.0),
            caret,
            set: Type {
                scale: 2.0,
                cell_w: 10.0,
                font_px: 16.0,
                line_height: 1.4,
            },
            window_radius: 0.0,
        }
    }

    fn drawn(item: PanelItem, now: u64, hovered: Option<usize>, caret: Option<Rect>) -> Scene {
        let mut feed = Feed::default();
        feed.accept(
            Arrival::Bytes {
                bytes: TWO.as_bytes().to_vec(),
                written_ms: T0,
            },
            T0,
        );
        let item = PanelItem {
            name: "board".into(),
            ..item
        };
        let views: Vec<PanelView> = view(&item, &feed, now, hovered).0.into_iter().collect();
        scene(&views, &stage(caret), &palette())
    }

    fn ink<'s>(scene: &'s Scene, text: &str) -> &'s Ink {
        scene
            .inks
            .iter()
            .find(|i| i.text == text)
            .unwrap_or_else(|| panic!("{text} is not drawn: {scene:?}"))
    }

    #[test]
    fn nothing_to_show_draws_nothing() {
        assert_eq!(scene(&[], &stage(None), &palette()), Scene::default());
    }

    #[test]
    fn a_glyph_carries_the_tone_and_the_text_stays_readable() {
        let s = drawn(PanelItem::default(), T0, None, None);
        let glyphs: Vec<&Ink> = s.inks.iter().filter(|i| i.text == "●").collect();
        assert_eq!(glyphs[0].color, palette().bad);
        assert_eq!(glyphs[1].color, palette().good);
        assert_eq!(ink(&s, "api: tests red").color, palette().text);
        assert_eq!(ink(&s, "builds").color, palette().title);
        assert!(s.inks.iter().all(|i| (i.alpha - 1.0).abs() < f32::EPSILON));
    }

    #[test]
    fn a_stale_panel_dims_its_lines_under_a_bright_warning() {
        let s = drawn(PanelItem::default(), T0 + 60_000, None, None);
        for text in ["builds", "api: tests red", "12m", "web: green"] {
            assert!((ink(&s, text).alpha - STALE_INK).abs() < f32::EPSILON);
        }
        let mark = ink(&s, "stale <1m \u{b7} no update");
        assert_eq!(mark.color, palette().warn);
        assert!((mark.alpha - 1.0).abs() < f32::EPSILON);
        assert_eq!(mark.y, ink(&s, "builds").y);
    }

    #[test]
    fn the_eye_sees_no_more_of_what_is_behind_a_card_than_its_opacity_says() {
        let lin = srgb_channel_to_linear;
        let (card, bright) = (59.0 / 255.0, 236.0 / 255.0);
        for step in 0..=20 {
            let opacity = step as f32 / 20.0;
            let solid = cover(opacity);
            let seen = lin(card) * solid + lin(bright) * (1.0 - solid);
            let most = card + (bright - card) * (1.0 - opacity);
            assert!(seen <= lin(most) + 1e-4, "{opacity}: {seen}");
        }
        assert_eq!((cover(0.0), cover(1.0)), (0.0, 1.0));
        let s = drawn(PanelItem::default(), T0, None, None);
        assert_eq!(s.fills[0].alpha, cover(PanelItem::default().opacity));
    }

    #[test]
    fn only_a_linked_line_is_a_zone_and_it_covers_exactly_its_row() {
        let s = drawn(PanelItem::default(), T0, None, None);
        assert_eq!(s.zones.len(), 1);
        let zone = &s.zones[0];
        assert_eq!(
            (zone.line, zone.link.as_str()),
            (0, "https://example.com/1")
        );
        let linked = ink(&s, "api: tests red");
        let plain = ink(&s, "web: green");
        assert!(zone.band.contains(linked.x + 1.0, linked.y + 1.0));
        assert!(!zone.band.contains(plain.x + 1.0, plain.y + 1.0));
        assert!(
            !zone
                .band
                .contains(linked.x + 1.0, ink(&s, "builds").y + 1.0)
        );
        let card = s.fills[0].rect;
        assert!(
            !zone
                .band
                .contains(card.x + card.width + 1.0, linked.y + 1.0)
        );
    }

    #[test]
    fn open_none_leaves_no_link_to_press() {
        let s = drawn(
            PanelItem {
                open: OpenOn::None,
                ..PanelItem::default()
            },
            T0,
            None,
            None,
        );
        assert!(s.zones.is_empty());
        assert!(s.inks.iter().all(|i| i.rule.is_none()));
    }

    #[test]
    fn hover_brightens_the_rule_under_the_line() {
        let idle = drawn(PanelItem::default(), T0, None, None);
        let lit = drawn(PanelItem::default(), T0, Some(0), None);
        let rule = |s: &Scene| ink(s, "api: tests red").rule.unwrap();
        assert!(rule(&lit).alpha > rule(&idle).alpha);
        assert!(ink(&idle, "web: green").rule.is_none());
    }

    #[test]
    fn every_drawn_knob_changes_the_scene() {
        let base = drawn(PanelItem::default(), T0, None, None);
        let under = Some(Rect::new(40.0, 40.0, 10.0, 22.0));
        let moved = drawn(PanelItem::default(), T0, None, under);
        assert_ne!(base, moved, "slide");
        let with = |change: fn(&mut PanelItem)| {
            let mut item = PanelItem::default();
            change(&mut item);
            item
        };
        let knobs: [(&str, PanelItem); 7] = [
            ("corner", with(|i| i.corner = i.corner.mirrored())),
            ("cols", with(|i| i.cols = 30)),
            ("max_rows", with(|i| i.max_rows = 1)),
            ("font_scale", with(|i| i.font_scale = 1.0)),
            ("margin", with(|i| i.margin = 30.0)),
            ("opacity", with(|i| i.opacity = 0.5)),
            ("open", with(|i| i.open = OpenOn::ModifierClick)),
        ];
        for (knob, item) in knobs {
            assert_ne!(drawn(item, T0, None, None), base, "{knob} changes nothing");
        }
        let fade = with(|i| i.dodge = super::super::config::Dodge::Fade);
        assert_ne!(drawn(fade, T0, None, under), moved, "dodge");
    }
}
