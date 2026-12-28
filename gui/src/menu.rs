//! Context menu for tiles, sunburst, side list and explorer.

use crate::data::{human, Snapshot};
use rustreesize::tr;
use eframe::egui::{self, RichText};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    Zoom(i64),
    Open(i64),
    Reveal(i64),
    Copy(i64),
    CopyName(i64),
    Rescan(i64),
    Collect(i64),
    Exclude(i64),
}

/// State the menu needs, and collected commands
pub struct Ctx {
    /// is a scan/delete running?
    pub busy: bool,
    pub collected: HashSet<i64>,
    pub out: Vec<Cmd>,
}

/// Attaches the context menu to a response (right-click opens it)
pub fn attach(resp: &egui::Response, snap: &mut Snapshot, id: i64, m: &mut Ctx) {
    resp.context_menu(|ui| items(ui, snap, id, m));
}

pub fn items(ui: &mut egui::Ui, snap: &mut Snapshot, id: i64, m: &mut Ctx) {
    let Some(n) = snap.node(id) else {
        ui.label(tr!("Eintrag nicht mehr im Snapshot", "Entry no longer in snapshot"));
        return;
    };
    ui.set_min_width(230.0);
    ui.label(RichText::new(format!("{}  ·  {}", n.name, human(n.alloc))).weak());
    ui.separator();
    let mut pick = |ui: &mut egui::Ui, enabled: bool, text: &str, cmd: Cmd| {
        if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
            m.out.push(cmd);
            ui.close_menu();
        }
    };
    pick(ui, n.is_dir, tr!("🔍  Hineinzoomen", "🔍  Zoom in"), Cmd::Zoom(id));
    pick(ui, true, tr!("🗋  Öffnen", "🗋  Open"), Cmd::Open(id));
    pick(ui, true, tr!("🗀  Im Dateimanager zeigen", "🗀  Show in file manager"), Cmd::Reveal(id));
    pick(ui, true, tr!("📋  Pfad kopieren", "📋  Copy path"), Cmd::Copy(id));
    pick(ui, true, tr!("📋  Dateinamen kopieren", "📋  Copy file name"), Cmd::CopyName(id));
    let rescan_text = if n.is_dir { tr!("⟳  Erneut scannen", "⟳  Rescan") } else { tr!("⟳  Ordner erneut scannen", "⟳  Rescan folder") };
    pick(ui, !m.busy, rescan_text, Cmd::Rescan(id));
    pick(ui, n.parent.is_some(), tr!("🚫  Ausblenden", "🚫  Hide"), Cmd::Exclude(id));
    let collect_text = if m.collected.contains(&id) {
        tr!("🗑  Bereits zum Löschen gesammelt", "🗑  Already collected for deletion")
    } else {
        tr!("🗑  Zum Löschen sammeln", "🗑  Collect for deletion")
    };
    pick(ui, id != 0 && n.parent.is_some() && !m.collected.contains(&id), collect_text, Cmd::Collect(id));
}
