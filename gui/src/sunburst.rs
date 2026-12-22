//! Sunburst: concentric rings, angle proportional to the size on disk.

use crate::data::{human, Snapshot};
use crate::palette;
use rustreesize::{tr, trf};
use eframe::egui::{self, epaint::Mesh, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use std::f32::consts::{FRAC_PI_2, TAU};

pub struct Seg {
    pub id: i64,
    pub depth: u32,
    pub a0: f32,
    pub a1: f32,
    pub color: Color32,
    pub rest: bool,
    pub label: String,
    pub alloc: u64,
    /// hidden (itself or a parent folder)
    pub hidden: bool,
}

pub const RINGS: u32 = 8;
const MIN_ANGLE: f32 = 0.0035;
const MAX_SEGS: usize = 60_000;

pub fn layout(snap: &mut Snapshot, root: i64) -> Vec<Seg> {
    let mut out = Vec::new();
    let a_start = -FRAC_PI_2;
    let hidden = snap.ancestors(root).iter().any(|a| snap.node(*a).map(|n| n.hidden()).unwrap_or(false));
    rec(snap, root, a_start, a_start + TAU, 0, None, hidden, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
fn rec(snap: &mut Snapshot, id: i64, a0: f32, a1: f32, depth: u32, hue: Option<f32>, parent_hidden: bool, out: &mut Vec<Seg>) {
    if depth >= RINGS || out.len() >= MAX_SEGS {
        return;
    }
    let Some(me) = snap.node(id) else { return };
    if me.alloc == 0 {
        return;
    }
    let kids = snap.children(id);
    let items: Vec<_> = kids.counted().filter(|n| n.alloc > 0).cloned().collect();
    let n = items.len();
    let span = a1 - a0;
    let mut a = a0;
    let mut rest = kids.rest_alloc;
    for (i, c) in items.iter().enumerate() {
        let w = span * (c.alloc as f32 / me.alloc as f32);
        if w < MIN_ANGLE {
            rest += c.alloc;
            continue;
        }
        let h = hue.unwrap_or_else(|| palette::hue_for(i, n));
        let hidden = parent_hidden || c.hidden();
        out.push(Seg {
            id: c.id,
            depth,
            a0: a,
            a1: a + w,
            color: palette::ring(h, depth, c.is_dir),
            rest: false,
            label: c.name.clone(),
            alloc: c.alloc,
            hidden,
        });
        if c.is_dir && w > MIN_ANGLE * 2.0 {
            let fresh = c.alloc as f64 >= me.alloc as f64 * 0.6;
            rec(snap, c.id, a, a + w, depth + 1, if fresh { None } else { Some(h) }, hidden, out);
        }
        a += w;
    }
    let w = span * (rest as f32 / me.alloc as f32);
    if w >= MIN_ANGLE {
        out.push(Seg {
            id,
            depth,
            a0: a,
            a1: (a + w).min(a1),
            color: palette::rest(),
            rest: true,
            label: tr!("kleinere Objekte", "smaller items").into(),
            alloc: rest,
            hidden: parent_hidden,
        });
    }
}

fn arc(center: Pos2, r0: f32, r1: f32, a0: f32, a1: f32, color: Color32) -> (Mesh, Vec<Pos2>) {
    let steps = (((a1 - a0) * r1 / 3.0).ceil() as usize).clamp(1, 256);
    let mut mesh = Mesh::default();
    let mut outer = Vec::with_capacity(steps + 1);
    let mut inner = Vec::with_capacity(steps + 1);
    for s in 0..=steps {
        let a = a0 + (a1 - a0) * s as f32 / steps as f32;
        let d = Vec2::new(a.cos(), a.sin());
        let pi = center + d * r0;
        let po = center + d * r1;
        mesh.colored_vertex(pi, color);
        mesh.colored_vertex(po, color);
        inner.push(pi);
        outer.push(po);
        if s > 0 {
            let k = (s * 2) as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k + 1, k);
        }
    }
    inner.reverse();
    outer.extend(inner);
    (mesh, outer)
}

/// Hatching in a ring segment: slanted strokes from inside to outside
fn hatch_arc(p: &egui::Painter, center: Pos2, r0: f32, r1: f32, a0: f32, a1: f32, color: Color32) {
    let rm = (r0 + r1) * 0.5;
    let step = palette::HATCH_PERIOD / rm; // spacing on the center line as on the tiles
    let tilt = (r1 - r0) * 0.6 / rm; // slant of the strokes
    if a1 - a0 < step * 0.5 {
        return;
    }
    let stroke = Stroke::new(palette::HATCH_BAND * 0.7, color);
    let mut a = a0 - tilt;
    while a < a1 {
        // stroke from (r0, a) to (r1, a + tilt), clipped to the segment
        let (mut s0, mut s1) = (0.0f32, 1.0f32);
        let ang = |t: f32| a + tilt * t;
        if ang(0.0) < a0 {
            s0 = (a0 - a) / tilt;
        }
        if ang(1.0) > a1 {
            s1 = (a1 - a) / tilt;
        }
        if s1 > s0 {
            let pt = |t: f32| {
                let r = r0 + (r1 - r0) * t;
                let an = ang(t);
                center + Vec2::new(an.cos(), an.sin()) * r
            };
            p.line_segment([pt(s0), pt(s1)], stroke);
        }
        a += step;
    }
}

pub enum Action {
    None,
    Open(i64),
    Up,
}

pub fn show(ui: &mut egui::Ui, snap: &mut Snapshot, segs: &[Seg], root: i64, rect: Rect, highlight: Option<i64>) -> (Action, Option<i64>, egui::Response) {
    let resp = ui.allocate_rect(rect, Sense::click());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = rect.width().min(rect.height()) * 0.48;
    let r_core = radius * 0.17;
    let ring_w = (radius - r_core) / RINGS as f32;
    let sep = Stroke::new(0.8, palette::bg());
    let hatch = palette::hatch_hidden();

    // mouse pointer in polar coordinates
    let hovered: Option<usize> = resp.hover_pos().and_then(|p| {
        let v = p - center;
        let r = v.length();
        if r < r_core {
            return None;
        }
        let ring = ((r - r_core) / ring_w) as u32;
        let mut a = v.y.atan2(v.x);
        if a < -FRAC_PI_2 {
            a += TAU;
        }
        segs.iter().position(|s| s.depth == ring && a >= s.a0 && a < s.a1)
    });

    for (i, s) in segs.iter().enumerate() {
        let r0 = r_core + s.depth as f32 * ring_w;
        let r1 = r0 + ring_w;
        let mut c = s.color;
        if hovered == Some(i) || highlight == Some(s.id) && !s.rest {
            c = c.lerp_to_gamma(Color32::WHITE, 0.35);
        }
        let (mesh, outline) = arc(center, r0, r1, s.a0, s.a1, c);
        painter.add(Shape::mesh(mesh));
        if s.hidden && hatch {
            hatch_arc(&painter, center, r0, r1, s.a0, s.a1, palette::hatch_on(c));
        }
        if (s.a1 - s.a0) * r1 > 2.0 {
            painter.add(Shape::closed_line(outline, sep));
        }
        // label in the first ring if there is room
        if s.depth == 0 && (s.a1 - s.a0) * (r0 + ring_w * 0.5) > 60.0 && !s.rest {
            let am = (s.a0 + s.a1) * 0.5;
            let p = center + Vec2::new(am.cos(), am.sin()) * (r0 + ring_w * 0.5);
            painter.text(p, Align2::CENTER_CENTER, &s.label, FontId::proportional(11.0), palette::text_on(c));
        }
    }
    // center
    let me = snap.node(root);
    painter.circle_filled(center, r_core - 2.0, palette::panel());
    if let Some(m) = &me {
        let t = palette::theme();
        painter.text(center - Vec2::new(0.0, 8.0), Align2::CENTER_CENTER, human(m.alloc), FontId::proportional(24.0), t.text);
        painter.text(center + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, &m.name, FontId::proportional(12.0), t.weak);
    }

    let mut action = Action::None;
    // target for the context menu: segment under the mouse, otherwise (center) the current folder
    let target = hovered.map(|i| segs[i].id).or(resp.hover_pos().map(|_| root));
    if let Some(i) = hovered {
        let s = &segs[i];
        let path = snap.full_path(s.id);
        let node = snap.node(s.id);
        resp.clone().on_hover_ui_at_pointer(|ui| {
            if s.rest {
                ui.strong(tr!("kleinere Objekte", "smaller items"));
                ui.label(format!("in {path}"));
            } else {
                ui.strong(&s.label);
                ui.label(path.clone());
            }
            ui.label(trf!("Größe auf Platte: {}", "Size on disk: {}", human(s.alloc)));
            if let (Some(n), false) = (&node, s.rest) {
                if n.is_dir {
                    let (f, d) = (crate::data::thousands(n.files), crate::data::thousands(n.dirs));
                    ui.label(trf!("{f} Dateien · {d} Ordner", "{f} files · {d} folders"));
                }
                ui.label(trf!("Geändert: {}", "Modified: {}", crate::data::date(n.changed())));
                if n.hidden() {
                    ui.label(tr!("Versteckt", "Hidden"));
                } else if s.hidden {
                    ui.label(tr!("In verstecktem Ordner", "Inside a hidden folder"));
                }
            }
            ui.weak(tr!("Klick: hineinzoomen · Mitte: hoch · Rechtsklick: Menü", "Click: zoom in · centre: up · right-click: menu"));
        });
        if resp.clicked() {
            let is_dir = node.as_ref().map(|n| n.is_dir).unwrap_or(false);
            if is_dir && !s.rest {
                action = Action::Open(s.id);
            }
        }
    } else if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            if (p - center).length() < r_core {
                action = Action::Up;
            }
        }
    }
    (action, target, resp)
}
