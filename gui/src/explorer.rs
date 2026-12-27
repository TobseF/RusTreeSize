//! Explorer view: folder tree on the left, detail table of the current folder on the right.

use crate::data::{date, human, thousands, Node, Snapshot};
use crate::menu;
use crate::palette;
use rustreesize::{tr, trf};
use eframe::egui::{self, Align2, FontId, RichText, Sense, Stroke, StrokeKind, Vec2};
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq)]
pub enum SortCol {
    Name,
    Alloc,
    Size,
    Files,
    Dirs,
    Changed,
}

pub struct State {
    pub expanded: HashSet<i64>,
    pub sort: SortCol,
    pub desc: bool,
    pub selected: Option<i64>,
}

impl Default for State {
    fn default() -> Self {
        let mut expanded = HashSet::new();
        expanded.insert(0);
        State { expanded, sort: SortCol::Alloc, desc: true, selected: None }
    }
}

struct TreeRow {
    id: i64,
    depth: usize,
    /// pseudo row "[n files]" of folder id
    files: Option<(usize, u64)>,
    alloc: u64,
    share: f32,
    has_kids: bool,
    name: String,
    hidden: bool,
}

fn build(snap: &mut Snapshot, id: i64, depth: usize, share: f32, st: &State, out: &mut Vec<TreeRow>) {
    let Some(me) = snap.node(id) else { return };
    out.push(TreeRow {
        id,
        depth,
        files: None,
        alloc: me.alloc,
        share,
        has_kids: me.dirs > 0 || me.files > 0,
        name: me.name.clone(),
        hidden: me.hidden(),
    });
    if !st.expanded.contains(&id) || out.len() > 200_000 {
        return;
    }
    let kids = snap.children(id);
    // folders + one summarized file row, sorted by size
    let file_n = kids.items.iter().filter(|c| !c.is_dir).count();
    let file_alloc: u64 = kids.items.iter().filter(|c| !c.is_dir && !c.dup).map(|c| c.alloc).sum();
    let mut entries: Vec<(u64, Option<Node>)> = kids.items.iter().filter(|c| c.is_dir).map(|c| (c.alloc, Some(c.clone()))).collect();
    if file_n > 0 {
        entries.push((file_alloc, None));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    let parent = me.alloc.max(1) as f32;
    for (alloc, e) in entries {
        match e {
            Some(c) => build(snap, c.id, depth + 1, alloc as f32 / parent, st, out),
            None => out.push(TreeRow {
                id,
                depth: depth + 1,
                files: Some((file_n, file_alloc)),
                alloc,
                share: alloc as f32 / parent,
                has_kids: false,
                name: String::new(),
                hidden: false,
            }),
        }
    }
}

pub enum Action {
    None,
    Open(i64),
    /// double-click on a file
    File(i64),
    /// middle-click on a file
    Reveal(i64),
}

pub fn tree(ui: &mut egui::Ui, snap: &mut Snapshot, st: &mut State, cur: i64, m: &mut menu::Ctx) -> Action {
    let mut rows = Vec::new();
    build(snap, 0, 0, 1.0, st, &mut rows);
    let mut action = Action::None;
    let row_h = 20.0;
    let t = palette::theme();
    egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
        for r in &rows[range] {
            ui.horizontal(|ui| {
                ui.set_height(row_h);
                ui.add_space(r.depth as f32 * 14.0);
                if r.files.is_none() && r.has_kids {
                    let open = st.expanded.contains(&r.id);
                    if ui.add(egui::Button::new(if open { "⏷" } else { "⏵" }).frame(false).small()).clicked() {
                        if open {
                            st.expanded.remove(&r.id);
                        } else {
                            st.expanded.insert(r.id);
                        }
                    }
                } else {
                    ui.add_space(16.0);
                }
                // size bar with value
                let (rect, _) = ui.allocate_exact_size(Vec2::new(78.0, 16.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, 2.0, t.track);
                let mut bar = rect;
                bar.set_width(rect.width() * r.share.clamp(0.0, 1.0));
                p.rect_filled(bar, 2.0, t.bar.gamma_multiply(0.8));
                p.text(rect.right_center() - Vec2::new(4.0, 0.0), Align2::RIGHT_CENTER, human(r.alloc), FontId::proportional(11.5), t.text);
                match r.files {
                    Some((n, _)) => {
                        let n = thousands(n as u64);
                        ui.label(RichText::new(trf!("🗋 [{n} Dateien]", "🗋 [{n} files]")).color(t.weak));
                    }
                    None => {
                        let sel = r.id == cur;
                        let mut txt = RichText::new(format!("🗀 {}", r.name));
                        if r.hidden {
                            txt = txt.color(t.weak).italics();
                        }
                        let resp = ui.selectable_label(sel, txt);
                        let resp = if r.hidden { resp.on_hover_text(tr!("Versteckter Ordner", "Hidden folder")) } else { resp };
                        if resp.clicked() {
                            action = Action::Open(r.id);
                        }
                        menu::attach(&resp, snap, r.id, m);
                    }
                }
            });
        }
    });
    action
}

pub fn table(ui: &mut egui::Ui, snap: &mut Snapshot, st: &mut State, cur: i64, m: &mut menu::Ctx) -> Action {
    let Some(me) = snap.node(cur) else { return Action::None };
    let kids = snap.children(cur);
    let items: Vec<(Node, Option<String>)> = kids.items.iter().map(|n| (n.clone(), None)).collect();
    let rest = if kids.rest_count > 0 { Some((kids.rest_count, kids.rest_alloc)) } else { None };
    list(ui, snap, st, items, me.alloc, rest, m)
}

/// Sorts a list by the selected column
pub fn sort(items: &mut [(Node, Option<String>)], st: &State) {
    let key = st.sort;
    items.sort_by(|(a, _), (b, _)| {
        let o = match key {
            SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortCol::Alloc => a.alloc.cmp(&b.alloc),
            SortCol::Size => a.size.cmp(&b.size),
            SortCol::Files => a.files.cmp(&b.files),
            SortCol::Dirs => a.dirs.cmp(&b.dirs),
            SortCol::Changed => a.changed().cmp(&b.changed()),
        };
        // folders before files when sorting by name
        let o = if key == SortCol::Name { b.is_dir.cmp(&a.is_dir).then(o) } else { o };
        if st.desc && key != SortCol::Name || !st.desc && key == SortCol::Name { o.reverse() } else { o }
    });
}

/// File list like in Explorer. With paths (search) there is an additional "Location" column.
/// `total` is the reference value for the share column.
pub fn list(
    ui: &mut egui::Ui,
    snap: &mut Snapshot,
    st: &mut State,
    mut items: Vec<(Node, Option<String>)>,
    total: u64,
    rest: Option<(usize, u64)>,
    m: &mut menu::Ctx,
) -> Action {
    sort(&mut items, st);
    let with_path = items.iter().any(|(_, p)| p.is_some());
    let mut action = Action::None;
    let total = total.max(1) as f32;
    let t = palette::theme();
    let extra = if rest.is_some() { 1 } else { 0 };

    let header_btn = |ui: &mut egui::Ui, label: &str, col: SortCol, st: &mut State| {
        let arrow = if st.sort == col { if st.desc { " ⏷" } else { " ⏶" } } else { "" };
        if ui.add(egui::Button::new(RichText::new(format!("{label}{arrow}")).strong()).frame(false)).clicked() {
            if st.sort == col {
                st.desc = !st.desc;
            } else {
                st.sort = col;
                st.desc = col != SortCol::Name;
            }
        }
    };

    let mut tb = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(if with_path { 260.0 } else { 320.0 }).at_least(140.0).clip(true));
    if with_path {
        tb = tb.column(Column::initial(340.0).at_least(120.0).clip(true));
    }
    tb.column(Column::initial(90.0))
        .column(Column::initial(90.0))
        .column(Column::initial(90.0))
        .column(Column::initial(80.0))
        .column(Column::initial(120.0))
        .column(Column::remainder().at_least(80.0))
        .header(22.0, |mut h| {
            h.col(|ui| header_btn(ui, "Name", SortCol::Name, st));
            if with_path {
                h.col(|ui| {
                    ui.strong(tr!("Ort", "Location"));
                });
            }
            h.col(|ui| header_btn(ui, tr!("Größe", "Size"), SortCol::Alloc, st));
            h.col(|ui| header_btn(ui, tr!("Belegt", "Data"), SortCol::Size, st));
            h.col(|ui| header_btn(ui, tr!("Dateien", "Files"), SortCol::Files, st));
            h.col(|ui| header_btn(ui, tr!("Ordner", "Folders"), SortCol::Dirs, st));
            h.col(|ui| header_btn(ui, tr!("Anteil", "Share"), SortCol::Alloc, st));
            h.col(|ui| header_btn(ui, tr!("Geändert", "Modified"), SortCol::Changed, st));
        })
        .body(|body| {
            body.rows(21.0, items.len() + extra, |mut row| {
                let i = row.index();
                if i >= items.len() {
                    if let Some((count, alloc)) = rest {
                        row.col(|ui| {
                            let c = thousands(count as u64);
                            ui.weak(trf!("… {c} weitere Einträge", "… {c} more entries"));
                        });
                        if with_path {
                            row.col(|_| {});
                        }
                        row.col(|ui| {
                            ui.weak(human(alloc));
                        });
                    }
                    return;
                }
                let (n, path) = &items[i];
                let sel = st.selected == Some(n.id);
                row.col(|ui| {
                    let icon = if n.is_dir { "🗀" } else { "🗋" };
                    let mut txt = RichText::new(format!("{icon} {}", n.name));
                    if n.dup || n.hidden() {
                        txt = txt.color(t.weak).italics();
                    }
                    let r = ui.add(egui::SelectableLabel::new(sel, txt));
                    let r = if n.links > 1 {
                        let k = n.links;
                        r.on_hover_text(if n.dup {
                            trf!("Hardlink ({k} Namen) – der Platz zählt bei einem anderen Namen", "Hardlink ({k} names) – space is counted under another name")
                        } else {
                            trf!("Hardlink ({k} Namen) – Platz nur einmal gezählt", "Hardlink ({k} names) – space counted once")
                        })
                    } else if n.hidden() {
                        r.on_hover_text(tr!("Versteckt", "Hidden"))
                    } else {
                        r
                    };
                    if r.clicked() || r.secondary_clicked() {
                        st.selected = Some(n.id);
                    }
                    if r.double_clicked() {
                        action = if n.is_dir { Action::Open(n.id) } else { Action::File(n.id) };
                    }
                    if r.middle_clicked() && !n.is_dir {
                        st.selected = Some(n.id);
                        action = Action::Reveal(n.id);
                    }
                    menu::attach(&r, snap, n.id, m);
                });
                if with_path {
                    row.col(|ui| {
                        let p = path.as_deref().unwrap_or("");
                        let parent = p.rsplit_once(rustreesize::util::sep_of(p)).map(|(a, _)| a).unwrap_or(p);
                        ui.label(RichText::new(parent).color(t.weak)).on_hover_text(p);
                    });
                }
                row.col(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(human(n.alloc)).strong());
                    });
                });
                row.col(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(human(n.size));
                    });
                });
                row.col(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if n.is_dir {
                            ui.label(thousands(n.files));
                        }
                    });
                });
                row.col(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if n.is_dir {
                            ui.label(thousands(n.dirs));
                        }
                    });
                });
                row.col(|ui| {
                    let share = if n.dup { 0.0 } else { n.alloc as f32 / total };
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 4.0, 16.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_stroke(rect, 2.0, Stroke::new(1.0, t.track), StrokeKind::Inside);
                    let mut bar = rect.shrink(1.0);
                    bar.set_width(bar.width() * share.clamp(0.0, 1.0));
                    p.rect_filled(bar, 2.0, t.bar);
                    let pct = format!("{:.1} %", share * 100.0);
                    let pct = if rustreesize::i18n::is_de() { pct.replace('.', ",") } else { pct };
                    p.text(rect.center(), Align2::CENTER_CENTER, pct, FontId::proportional(11.0), t.text);
                });
                row.col(|ui| {
                    ui.label(date(n.changed()));
                });
            });
        });
    action
}
