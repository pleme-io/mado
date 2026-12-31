use egaku::Rect;

use super::config::{Corner, Dodge};

pub const FADED: f32 = 0.16;
const MIN_COLS: usize = 8;
const MIN_SHRUNK_ROWS: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Need {
    pub corner: Corner,
    pub dodge: Dodge,
    pub margin: f32,
    pub cols: usize,
    pub rows: usize,
    pub cell_w: f32,
    pub line_h: f32,
}

impl Need {
    #[must_use]
    pub fn pad_x(&self) -> f32 {
        self.cell_w
    }

    #[must_use]
    pub fn pad_y(&self) -> f32 {
        self.line_h * 0.3
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub rect: Rect,
    pub corner: Corner,
    pub cols: usize,
    pub rows: usize,
    pub alpha: f32,
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn put(area: &Rect, need: &Need, corner: Corner, offset: f32) -> Option<Placed> {
    let (pad_x, pad_y) = (need.pad_x(), need.pad_y());
    let room_w = area.width - 2.0 * need.margin - 2.0 * pad_x;
    let room_h = area.height - need.margin - offset - 2.0 * pad_y;
    let cols = need
        .cols
        .min((room_w / need.cell_w).floor().max(0.0) as usize);
    let rows = need
        .rows
        .min((room_h / need.line_h).floor().max(0.0) as usize);
    if cols < MIN_COLS || rows == 0 {
        return None;
    }
    let width = (cols as f32 * need.cell_w + 2.0 * pad_x).floor();
    let height = (rows as f32 * need.line_h + 2.0 * pad_y).floor();
    let x = if corner.is_left() {
        area.x + need.margin
    } else {
        area.x + area.width - need.margin - width
    };
    let y = if corner.is_top() {
        area.y + offset
    } else {
        area.y + area.height - offset - height
    };
    Some(Placed {
        rect: Rect::new(x.round(), y.round(), width, height),
        corner,
        cols,
        rows,
        alpha: 1.0,
    })
}

fn settle(area: &Rect, need: &Need, corner: Corner, others: &[Rect]) -> Option<Placed> {
    let gap = need.line_h * 0.3;
    let blocker = |p: &Placed| others.iter().find(|o| overlaps(&p.rect, o));
    let mut offset = need.margin;
    for _ in 0..=others.len() {
        let placed = put(area, need, corner, offset)?;
        let Some(other) = blocker(&placed) else {
            return Some(placed);
        };
        let near = if corner.is_top() {
            other.y - area.y
        } else {
            area.y + area.height - other.y - other.height
        };
        let rows = (near - offset - gap - 2.0 * need.pad_y()) / need.line_h;
        if rows >= MIN_SHRUNK_ROWS {
            let shorter = Need {
                rows: need.rows.min(rows.floor() as usize),
                ..*need
            };
            let placed = put(area, &shorter, corner, offset)?;
            if blocker(&placed).is_none() {
                return Some(placed);
            }
        }
        offset = near + other.height + gap;
    }
    None
}

#[must_use]
pub fn place(area: Rect, caret: Option<Rect>, needs: &[Need]) -> Vec<Option<Placed>> {
    let mut rects: Vec<Rect> = Vec::with_capacity(needs.len());
    let mut out: Vec<Option<Placed>> = needs
        .iter()
        .map(|need| {
            let placed = settle(&area, need, need.corner, &rects)?;
            rects.push(placed.rect);
            Some(placed)
        })
        .collect();
    let Some(caret) = caret else {
        return out;
    };
    for (need, slot) in needs.iter().zip(&mut out) {
        let Some(home) = slot.filter(|p| overlaps(&p.rect, &caret)) else {
            continue;
        };
        let faint = Placed {
            alpha: FADED,
            ..home
        };
        let others: Vec<Rect> = rects.iter().copied().filter(|r| *r != home.rect).collect();
        *slot = Some(match need.dodge {
            Dodge::None => home,
            Dodge::Fade => faint,
            Dodge::Slide => settle(&area, need, need.corner.mirrored(), &others)
                .filter(|p| p.rows == home.rows && !overlaps(&p.rect, &caret))
                .inspect(|p| rects.push(p.rect))
                .unwrap_or(faint),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 30.0,
        width: 1200.0,
        height: 770.0,
    };

    fn need(corner: Corner, dodge: Dodge) -> Need {
        Need {
            corner,
            dodge,
            margin: 10.0,
            cols: 40,
            rows: 6,
            cell_w: 8.0,
            line_h: 18.0,
        }
    }

    fn inside(area: &Rect, r: &Rect) -> bool {
        r.x >= area.x
            && r.y >= area.y
            && r.x + r.width <= area.x + area.width
            && r.y + r.height <= area.y + area.height
    }

    fn caret_in(r: &Rect) -> Rect {
        Rect::new(r.x + r.width / 2.0, r.y + r.height / 2.0, 9.0, 20.0)
    }

    #[test]
    fn each_corner_keeps_its_margin_from_its_two_edges() {
        for corner in Corner::ALL {
            let p = place(AREA, None, &[need(*corner, Dodge::Slide)])[0].unwrap();
            assert_eq!(p.corner, *corner);
            assert!(inside(&AREA, &p.rect), "{corner:?} {:?}", p.rect);
            let near_x = if corner.is_left() {
                p.rect.x - AREA.x
            } else {
                AREA.x + AREA.width - p.rect.x - p.rect.width
            };
            let near_y = if corner.is_top() {
                p.rect.y - AREA.y
            } else {
                AREA.y + AREA.height - p.rect.y - p.rect.height
            };
            assert!((near_x - 10.0).abs() <= 1.0, "{corner:?} {near_x}");
            assert!((near_y - 10.0).abs() <= 1.0, "{corner:?} {near_y}");
        }
    }

    #[test]
    fn under_the_caret_every_corner_and_dodge_does_what_it_says() {
        for corner in Corner::ALL {
            for dodge in Dodge::ALL {
                let needs = [need(*corner, *dodge)];
                let home = place(AREA, None, &needs)[0].unwrap();
                let caret = caret_in(&home.rect);
                let p = place(AREA, Some(caret), &needs)[0].unwrap();
                match dodge {
                    Dodge::Slide => {
                        assert_eq!(p.corner, corner.mirrored());
                        assert!(!overlaps(&p.rect, &caret));
                        assert!((p.alpha - 1.0).abs() < f32::EPSILON);
                    }
                    Dodge::Fade => {
                        assert_eq!(p.rect, home.rect);
                        assert!((p.alpha - FADED).abs() < f32::EPSILON);
                    }
                    Dodge::None => assert_eq!(p, home),
                }
                let away = Rect::new(600.0, 400.0, 9.0, 20.0);
                assert_eq!(place(AREA, Some(away), &needs)[0], Some(home));
            }
        }
    }

    #[test]
    fn a_window_too_narrow_to_slide_in_fades_instead() {
        let narrow = Rect::new(0.0, 0.0, 400.0, 400.0);
        let needs = [need(Corner::TopLeft, Dodge::Slide)];
        let home = place(narrow, None, &needs)[0].unwrap();
        let p = place(narrow, Some(caret_in(&home.rect)), &needs)[0].unwrap();
        assert_eq!(p.rect, home.rect);
        assert!((p.alpha - FADED).abs() < f32::EPSILON);
    }

    #[test]
    fn panels_in_one_corner_stack_and_one_that_slides_never_lands_on_another() {
        for corner in Corner::ALL {
            let needs = [
                need(*corner, Dodge::Slide),
                need(*corner, Dodge::Slide),
                need(corner.mirrored(), Dodge::Slide),
            ];
            let homes = place(AREA, None, &needs);
            for caret in [None]
                .into_iter()
                .chain(homes.iter().flatten().map(|p| Some(caret_in(&p.rect))))
            {
                let placed: Vec<Placed> =
                    place(AREA, caret, &needs).into_iter().flatten().collect();
                assert_eq!(placed.len(), 3);
                for (i, a) in placed.iter().enumerate() {
                    assert!(inside(&AREA, &a.rect));
                    for b in &placed[i + 1..] {
                        assert!(!overlaps(&a.rect, &b.rect), "{corner:?} {a:?} {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_small_window_shrinks_the_panel_and_a_tiny_one_drops_it() {
        let needs: Vec<Need> = Corner::ALL.iter().map(|c| need(*c, Dodge::Slide)).collect();
        for w in (0..900).step_by(37) {
            for h in (0..500).step_by(23) {
                let area = Rect::new(0.0, 0.0, w as f32, h as f32);
                let placed: Vec<Placed> = place(area, None, &needs).into_iter().flatten().collect();
                for (i, p) in placed.iter().enumerate() {
                    assert!(inside(&area, &p.rect), "{w}x{h} {:?}", p.rect);
                    assert!(p.cols >= MIN_COLS && p.rows >= 1);
                    for q in &placed[i + 1..] {
                        assert!(!overlaps(&p.rect, &q.rect), "{w}x{h} {p:?} {q:?}");
                    }
                }
            }
        }
        let tiny = Rect::new(0.0, 0.0, 60.0, 20.0);
        assert_eq!(
            place(tiny, None, &[need(Corner::TopLeft, Dodge::Slide)]),
            [None]
        );
    }
}
