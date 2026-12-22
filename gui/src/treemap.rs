//! Nested tile view (squarified treemap).

use crate::data::{human, Snapshot};
use crate::palette;
use rustreesize::{tr, trf};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Dir,
    File,
    /// summarized small entries of a folder
    Rest,
}

#[allow(dead_code)]
pub struct Tile {
    pub rect: Rect,
    /// entry; for Rest the folder the rest belongs to
    pub id: i64,
    pub kind: Kind,
    pub label: String,
    pub alloc: u64,
    pub color: Color32,
    pub header: bool,
    pub rest_count: usize,
    pub depth: u32,
    /// hidden (itself or a parent folder)
    pub hidden: bool,
}

const HEADER: f32 = 16.0;
const PAD: f32 = 2.0;
/// folders below this area (px²) are not subdivided further
const MIN_SPLIT_AREA: f32 = 900.0;
/// children below this area are summarized as "smaller items"
const MIN_TILE_AREA: f32 = 30.0;
const MAX_DEPTH: u32 = 14;
const MAX_TILES: usize = 40_000;

pub fn layout(snap: &mut Snapshot, root: i64, rect: Rect) -> Vec<Tile> {
    let mut out = Vec::new();
    let kids = snap.children(root);
    let items: Vec<_> = kids.counted().filter(|n| n.alloc > 0).cloned().collect();
    let n = items.len();
    let hidden = snap.ancestors(root).iter().any(|a| snap.node(*a).map(|n| n.hidden()).unwrap_or(false));
    fill(snap, &items, kids.rest_alloc, kids.rest_count, root, rect, 0, None, n, hidden, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
fn fill(
    snap: &mut Snapshot,
    items: &[crate::data::Node],
    rest_alloc: u64,
    rest_count: usize,
    parent_id: i64,
    rect: Rect,
    depth: u32,
    hue: Option<f32>,
    top_n: usize,
    parent_hidden: bool,
    out: &mut Vec<Tile>,
) {
    let total: f64 = items.iter().map(|n| n.alloc as f64).sum::<f64>() + rest_alloc as f64;
    if total <= 0.0 || rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let area = (rect.width() * rect.height()) as f64;
    let scale = area / total;
    // move small children into the rest
    let mut vals: Vec<f64> = Vec::new();
    let mut keep = 0;
    let mut rest = rest_alloc as f64;
    let mut rest_n = rest_count;
    for n in items {
        let a = n.alloc as f64 * scale;
        if a >= MIN_TILE_AREA as f64 && out.len() + keep < MAX_TILES {
            vals.push(a);
            keep += 1;
        } else {
            rest += n.alloc as f64;
            rest_n += 1;
        }
    }
    if rest * scale >= 1.0 {
        vals.push(rest * scale);
    }
    let rects = squarify(&vals, rect);
    for (i, r) in rects.iter().enumerate() {
        if i < keep {
            let n = &items[i];
            let h = hue.unwrap_or_else(|| palette::hue_for(i, top_n));
            let is_dir = n.is_dir;
            let color = palette::tile(h, depth, is_dir);
            let big = r.width() > 34.0 && r.height() > HEADER + 10.0;
            let hidden = parent_hidden || n.hidden();
            let idx = out.len();
            out.push(Tile {
                rect: *r,
                id: n.id,
                kind: if is_dir { Kind::Dir } else { Kind::File },
                label: n.name.clone(),
                alloc: n.alloc,
                color,
                header: is_dir && big,
                rest_count: 0,
                depth,
                hidden,
            });
            if is_dir && big && r.width() * r.height() >= MIN_SPLIT_AREA && depth < MAX_DEPTH && out.len() < MAX_TILES {
                let inner = Rect::from_min_max(
                    Pos2::new(r.min.x + PAD, r.min.y + HEADER),
                    Pos2::new(r.max.x - PAD, r.max.y - PAD),
                );
                if inner.width() > 4.0 && inner.height() > 4.0 {
                    let kids = snap.children(n.id);
                    let sub: Vec<_> = kids.counted().filter(|c| c.alloc > 0).cloned().collect();
                    let tn = sub.len();
                    // if the folder dominates (>60 %), its children get new colors, otherwise everything would look the same
                    let fresh = n.alloc as f64 >= total * 0.6 && tn > 1;
                    fill(snap, &sub, kids.rest_alloc, kids.rest_count, n.id, inner, depth + 1, if fresh { None } else { Some(h) }, tn, hidden, out);
                } else {
                    out[idx].header = false;
                }
            } else {
                out[idx].header = false;
            }
        } else {
            out.push(Tile {
                rect: *r,
                id: parent_id,
                kind: Kind::Rest,
                label: trf!("{rest_n} kleinere", "{rest_n} smaller"),
                alloc: rest as u64,
                color: palette::rest(),
                header: false,
                rest_count: rest_n,
                depth,
                hidden: parent_hidden,
            });
        }
    }
}

/// Squarified treemap (Bruls et al.). `vals` descending, sum = area of `rect`.
pub fn squarify(vals: &[f64], rect: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(vals.len());
    let (mut x, mut y, mut w, mut h) = (rect.min.x as f64, rect.min.y as f64, rect.width() as f64, rect.height() as f64);
    let mut i = 0;
    while i < vals.len() {
        let side = w.min(h).max(1e-9);
        let mut j = i;
        let mut sum = 0.0;
        let mut best = f64::MAX;
        while j < vals.len() {
            let s2 = sum + vals[j];
            let rmax = vals[i];
            let rmin = vals[j];
            let worst = ((side * side * rmax) / (s2 * s2)).max((s2 * s2) / (side * side * rmin.max(1e-9)));
            if worst > best {
                break;
            }
            best = worst;
            sum = s2;
            j += 1;
        }
        let row = &vals[i..j];
        if w >= h {
            let sw = if h > 0.0 { sum / h } else { 0.0 };
            let mut yy = y;
            for v in row {
                let hh = if sw > 0.0 { v / sw } else { 0.0 };
                out.push(Rect::from_min_size(Pos2::new(x as f32, yy as f32), Vec2::new(sw as f32, hh as f32)));
                yy += hh;
            }
            x += sw;
            w -= sw;
        } else {
            let sh = if w > 0.0 { sum / w } else { 0.0 };
            let mut xx = x;
            for v in row {
                let ww = if sh > 0.0 { v / sh } else { 0.0 };
                out.push(Rect::from_min_size(Pos2::new(xx as f32, y as f32), Vec2::new(ww as f32, sh as f32)));
                xx += ww;
            }
            y += sh;
            h -= sh;
        }
        i = j;
    }
    out
}

pub enum Action {
    None,
    Open(i64),
}

/// Draws the tiles and returns the user action
pub fn show(ui: &mut egui::Ui, snap: &mut Snapshot, tiles: &[Tile], rect: Rect, highlight: Option<i64>) -> (Action, Option<i64>, egui::Response) {
    let resp = ui.allocate_rect(rect, Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, palette::bg());
    let font = FontId::proportional(11.0);
    let small = FontId::proportional(10.0);
    let hatch = palette::hatch_hidden();
    let outline = palette::outline();
    // 1st pass: areas, hatching, borders
    for t in tiles {
        let r = t.rect.shrink(0.5);
        if r.width() < 0.8 || r.height() < 0.8 {
            continue;
        }
        painter.rect_filled(r, if r.width() > 6.0 && r.height() > 6.0 { 2.0 } else { 0.0 }, t.color);
        if t.hidden && hatch {
            palette::hatch_rect(&painter, r, palette::hatch_on(t.color));
        }
        if r.width() > 3.0 && r.height() > 3.0 {
            painter.rect_stroke(r, 2.0, Stroke::new(1.0, Color32::from_black_alpha(70)), StrokeKind::Inside);
        }
    }
    // 2nd pass: labels on top of everything
    for t in tiles {
        let r = t.rect.shrink(0.5);
        if r.width() < 0.8 || r.height() < 0.8 {
            continue;
        }
        let tc = palette::text_on(t.color);
        let clip = painter.with_clip_rect(r.intersect(rect));
        if t.header {
            clip.text(Pos2::new(r.min.x + 4.0, r.min.y + 2.0), Align2::LEFT_TOP, &t.label, font.clone(), tc);
            if r.width() > 110.0 {
                clip.text(Pos2::new(r.max.x - 4.0, r.min.y + 2.0), Align2::RIGHT_TOP, human(t.alloc), small.clone(), tc.gamma_multiply(0.8));
            }
        } else if r.width() > 38.0 && r.height() > 16.0 {
            clip.text(Pos2::new(r.min.x + 4.0, r.min.y + 3.0), Align2::LEFT_TOP, &t.label, font.clone(), tc);
            if r.height() > 30.0 {
                clip.text(Pos2::new(r.min.x + 4.0, r.min.y + 16.0), Align2::LEFT_TOP, human(t.alloc), small.clone(), tc.gamma_multiply(0.8));
            }
        }
    }
    // highlight from the side list
    if let Some(h) = highlight {
        if let Some(t) = tiles.iter().find(|t| t.id == h && t.kind != Kind::Rest) {
            painter.rect_stroke(t.rect, 2.0, Stroke::new(2.0, outline), StrokeKind::Inside);
        }
    }
    let mut action = Action::None;
    let mut hovered = None;
    if let Some(pos) = resp.hover_pos() {
        // deepest tile under the mouse pointer
        if let Some(t) = tiles.iter().rev().find(|t| t.rect.contains(pos)) {
            hovered = Some(t.id);
            painter.rect_stroke(t.rect, 2.0, Stroke::new(2.0, outline), StrokeKind::Inside);
            let path = snap.full_path(t.id);
            let node = snap.node(t.id);
            resp.clone().on_hover_ui_at_pointer(|ui| {
                match t.kind {
                    Kind::Rest => {
                        ui.strong(trf!("{} kleinere Objekte", "{} smaller items", t.rest_count));
                        ui.label(trf!("in {path}", "in {path}"));
                    }
                    _ => {
                        ui.strong(&t.label);
                        ui.label(path.clone());
                    }
                }
                ui.label(trf!("Größe auf Platte: {}", "Size on disk: {}", human(t.alloc)));
                if let Some(n) = &node {
                    if t.kind == Kind::Dir {
                        let (f, d) = (crate::data::thousands(n.files), crate::data::thousands(n.dirs));
                        ui.label(trf!("{f} Dateien · {d} Ordner", "{f} files · {d} folders"));
                    }
                    if t.kind != Kind::Rest {
                        ui.label(trf!("Geändert: {}", "Modified: {}", crate::data::date(n.changed())));
                        if n.links > 1 {
                            ui.label(trf!("Hardlink: {} Namen, Platz nur einmal gezählt", "Hardlink: {} names, space counted once", n.links));
                        }
                        if n.hidden() {
                            ui.label(tr!("Versteckt", "Hidden"));
                        } else if t.hidden {
                            ui.label(tr!("In verstecktem Ordner", "Inside a hidden folder"));
                        }
                    }
                }
                ui.weak(tr!("Klick: hineinzoomen · Rechtsklick: Menü", "Click: zoom in · right-click: menu"));
            });
            if resp.clicked() {
                action = match t.kind {
                    Kind::Dir => Action::Open(t.id),
                    Kind::Rest => Action::Open(t.id),
                    Kind::File => {
                        // file: zoom into the folder containing it (if not already there)
                        snap.node(t.id).and_then(|n| n.parent).map(Action::Open).unwrap_or(Action::None)
                    }
                };
            }
        }
    }
    (action, hovered, resp)
}
