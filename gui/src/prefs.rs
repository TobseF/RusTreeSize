//! Settings dialog: theme, language, snapshot folder, threads, compression, hatching.
//! Changes apply immediately and are written straight to the INI file.

use crate::data::human;
use crate::palette::{self, Theme, THEMES};
use rustreesize::settings::Settings;
use rustreesize::{tr, trf};
use eframe::egui::{self, epaint::Mesh, Align2, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use std::f32::consts::{FRAC_PI_2, TAU};

#[derive(Default)]
pub struct Prefs {
    pub open: bool,
    cache: Option<u64>,
    msg: Option<String>,
}

/// What has changed (so the app only rebuilds what is needed)
#[derive(Default)]
pub struct Changes {
    /// colors/language/hatching: rebuild the views
    pub look: bool,
    /// snapshot folder: reload the list
    pub dir: bool,
}

impl Prefs {
    pub fn show(&mut self) {
        self.open = true;
        self.cache = Some(rustreesize::archive::cache_size());
        self.msg = None;
    }

    pub fn ui(&mut self, ctx: &egui::Context, set: &mut Settings) -> Changes {
        let mut ch = Changes::default();
        if !self.open {
            return ch;
        }
        let before = set.clone();
        let mut open = true;
        egui::Window::new(RichText::new(tr!("Einstellungen", "Settings")).size(20.0).strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(880.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.weak(tr!("Darstellung, Sprache und Speicherorte.", "Appearance, language and storage."));
                ui.add_space(10.0);
                section(ui, tr!("DESIGN", "THEME"));
                theme_grid(ui, set);
                ui.add_space(14.0);

                row(ui, tr!("Sprache", "Language"), tr!("Automatisch folgt der Systemsprache", "Automatic follows the system language"), |ui| {
                    let sys = if rustreesize::i18n::system_is_de() { "Deutsch" } else { "English" };
                    let auto = trf!("Automatisch ({sys})", "Automatic ({sys})");
                    let cur = match set.language.as_str() {
                        "de" => "Deutsch".to_string(),
                        "en" => "English".to_string(),
                        _ => auto.clone(),
                    };
                    egui::ComboBox::from_id_salt("lang").selected_text(RichText::new(cur).strong()).width(300.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut set.language, "auto".to_string(), auto);
                        ui.selectable_value(&mut set.language, "de".to_string(), "Deutsch");
                        ui.selectable_value(&mut set.language, "en".to_string(), "English");
                    });
                });
                ui.add_space(14.0);
                section(ui, tr!("SNAPSHOTS", "SNAPSHOTS"));
                row(ui, tr!("Snapshot-Ordner", "Snapshot folder"), tr!("Hier werden Snapshots gespeichert und zuerst gesucht", "New snapshots are saved and looked up here"), |ui| {
                    if ui.button("🗀").on_hover_text(tr!("Im Explorer öffnen", "Open in Explorer")).clicked() {
                        let d = set.snapshot_dir();
                        let _ = std::fs::create_dir_all(&d);
                        let _ = crate::platform::open(d);
                    }
                    if ui.button(tr!("Durchsuchen …", "Browse …")).clicked() {
                        let mut dlg = rfd::FileDialog::new().set_title(tr!("Snapshot-Ordner wählen", "Choose snapshot folder"));
                        if set.snapshot_dir().is_dir() {
                            dlg = dlg.set_directory(set.snapshot_dir());
                        }
                        if let Some(p) = dlg.pick_folder() {
                            set.snapshot_dir = p.display().to_string();
                        }
                    }
                    ui.add(egui::TextEdit::singleline(&mut set.snapshot_dir).desired_width(330.0));
                });
                if !set.snapshot_dir().is_dir() {
                    ui.colored_label(palette::theme().warn, tr!("Ordner existiert noch nicht – wird beim ersten Snapshot angelegt.", "Folder does not exist yet – it is created with the first snapshot."));
                }
                ui.add_space(6.0);
                row(ui, tr!("Scan-Threads", "Scan threads"), tr!("Parallele Leser beim Scannen (Benchmark: ab ~12 kaum schneller)", "Parallel readers while scanning (benchmark: little gain above ~12)"), |ui| {
                    if ui.button(tr!("Standard", "Default")).clicked() {
                        set.threads = rustreesize::settings::default_threads();
                    }
                    ui.add(egui::DragValue::new(&mut set.threads).range(1..=256));
                });
                ui.add_space(6.0);
                if cfg!(windows) {
                    let desc = tr!(
                        "Automatisch: ganze NTFS-Laufwerke schnell über die MFT, wenn als Administrator gestartet",
                        "Automatic: complete NTFS drives quickly via the MFT if started as administrator"
                    );
                    row(ui, tr!("Scan-Methode", "Scan method"), desc, |ui| {
                        crate::newsnap::method_box(ui, "prefs_method", &mut set.scan_method, 200.0);
                    });
                    ui.add_space(6.0);
                }
                row(
                    ui,
                    tr!("Komprimiert speichern", "Save compressed"),
                    tr!("zstd: ~1/5 der Größe, öffnet genauso schnell", "zstd: ~1/5 of the size, opens just as fast"),
                    |ui| {
                        toggle(ui, tr!("Komprimiert speichern", "Save compressed"), &mut set.compress);
                    },
                );
                ui.add_space(6.0);
                row(
                    ui,
                    tr!("Festplatten-Cache (spart RAM)", "Disk cache (saves RAM)"),
                    tr!(
                        "Entpackt komprimierte Snapshots in den Temp-Ordner, statt sie direkt zu lesen. Gilt ab dem nächsten Öffnen",
                        "Unpacks compressed snapshots to the temp folder instead of reading them directly. Applies from the next opening"
                    ),
                    |ui| {
                        toggle(ui, tr!("Festplatten-Cache", "Disk cache"), &mut set.disk_cache);
                    },
                );
                ui.add_space(6.0);
                row(
                    ui,
                    tr!("Versteckte schraffieren", "Hatch hidden items"),
                    tr!("Versteckte Ordner/Dateien und ihr Inhalt erscheinen schraffiert", "Hidden folders/files and their content are hatched"),
                    |ui| {
                        toggle(ui, tr!("Versteckte schraffieren", "Hatch hidden items"), &mut set.hatch_hidden);
                    },
                );
                ui.add_space(6.0);
                row(
                    ui,
                    tr!("Suche beschleunigen", "Speed up search"),
                    tr!("Hält alle Namen des Snapshots im RAM: ~60 MB pro 1 Mio. Einträge", "Keeps all names of the snapshot in RAM: ~60 MB per million entries"),
                    |ui| {
                        toggle(ui, tr!("Suche beschleunigen", "Speed up search"), &mut set.search_in_ram);
                    },
                );
                ui.add_space(14.0);
                section(ui, tr!("SPEICHER", "STORAGE"));
                row(
                    ui,
                    tr!("Entpack-Cache", "Unpack cache"),
                    &rustreesize::archive::cache_dir().display().to_string(),
                    |ui| {
                        if ui.button(tr!("Leeren", "Clear")).on_hover_text(tr!("Geöffnete Snapshots bleiben erhalten", "Open snapshots are kept")).clicked() {
                            let f = rustreesize::archive::clear_cache();
                            self.msg = Some(trf!("{} freigegeben", "{} freed", human(f)));
                            self.cache = Some(rustreesize::archive::cache_size());
                        }
                        if let Some(c) = self.cache {
                            ui.label(human(c));
                        }
                    },
                );
                ui.add_space(6.0);
                let where_ = if set.portable { tr!("Portabel (neben der exe)", "Portable (next to the exe)") } else { tr!("Im Benutzerordner", "In the user profile") };
                row(ui, tr!("Einstellungsdatei", "Settings file"), &format!("{where_}: {}", set.file.display()), |ui| {
                    if !set.portable
                        && ui
                            .button(tr!("Portabel machen", "Make portable"))
                            .on_hover_text(tr!(
                                "Speichert die Einstellungen künftig als rustreesize.ini neben der exe – sie hat dann Vorrang.",
                                "Stores settings as rustreesize.ini next to the exe from now on – it then takes precedence."
                            ))
                            .clicked()
                    {
                        self.msg = Some(match set.make_portable() {
                            Ok(()) => tr!("Einstellungen liegen jetzt neben der exe.", "Settings now live next to the exe.").to_string(),
                            Err(e) => trf!("Konnte nicht neben der exe speichern: {e}", "Could not save next to the exe: {e}"),
                        });
                    }
                });
                if let Some(m) = &self.msg {
                    ui.add_space(6.0);
                    ui.colored_label(palette::theme().info, m);
                }
            });
        if !open {
            self.open = false;
        }
        if *set != before {
            ch.look = set.theme != before.theme || set.language != before.language || set.hatch_hidden != before.hatch_hidden;
            ch.dir = set.snapshot_dir != before.snapshot_dir;
            if let Err(e) = set.save() {
                self.msg = Some(trf!("Speichern fehlgeschlagen: {e}", "Saving failed: {e}"));
            }
        }
        ch
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(13.0).strong().color(palette::theme().weak));
    ui.add_space(4.0);
}

/// Row: title + description on the left, control on the right
fn row(ui: &mut egui::Ui, title: &str, desc: &str, right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(16.0).strong());
            ui.weak(desc);
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
    });
}

/// Toggle switch; the label is only for screen readers and tests
fn toggle(ui: &mut egui::Ui, label: &str, on: &mut bool) {
    let size = Vec2::new(44.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let t = palette::theme();
    let k = ui.ctx().animate_bool_responsive(resp.id, *on);
    let fill = t.track.lerp_to_gamma(t.accent, k);
    ui.painter().rect_filled(rect, 12.0, fill);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, k);
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), 9.0, if t.dark || *on { egui::Color32::WHITE } else { t.panel });
    let on = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, label));
}

fn theme_grid(ui: &mut egui::Ui, set: &mut Settings) {
    let w = 200.0;
    let h = 104.0;
    let gap = 14.0;
    for chunk in THEMES.chunks(4) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for t in chunk {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
                let sel = set.theme == t.id;
                card(ui, rect, t, sel, resp.hovered());
                if resp.clicked() {
                    set.theme = t.id.to_string();
                }
            }
        });
        ui.add_space(gap);
    }
}

fn card(ui: &egui::Ui, rect: Rect, t: &Theme, selected: bool, hovered: bool) {
    let p = ui.painter();
    p.rect_filled(rect, 12.0, t.panel);
    let cur = palette::theme();
    let border = if selected {
        Stroke::new(3.0, cur.accent)
    } else if hovered {
        Stroke::new(1.5, cur.accent.gamma_multiply(0.7))
    } else {
        Stroke::new(1.0, t.panel.lerp_to_gamma(t.text, 0.18))
    };
    p.rect_stroke(rect, 12.0, border, StrokeKind::Inside);
    // color wheel from the theme colors: folders inside, deeper level outside
    let c = rect.left_top() + Vec2::new(48.0, 42.0);
    let (r_in, r_mid, r_out) = (11.0, 22.0, 31.0);
    p.circle_filled(c, r_in, t.bg);
    let n = t.colors.len();
    for i in 0..n {
        let a0 = -FRAC_PI_2 + TAU * i as f32 / n as f32;
        let a1 = a0 + TAU / n as f32;
        ring(p, c, r_in, r_mid, a0, a1, palette::ring_in(t, i as f32, 0, true));
        // outer ring split in two like in the sunburst
        let am = (a0 + a1) * 0.5;
        ring(p, c, r_mid + 1.0, r_out, a0, am, palette::ring_in(t, i as f32, 2, true));
        ring(p, c, r_mid + 1.0, r_out, am, a1, palette::ring_in(t, i as f32, 0, false));
    }
    // placeholder for lines of text
    let x0 = rect.left() + 92.0;
    for (k, len) in [(0, 86.0), (1, 72.0), (2, 58.0)] {
        let y = rect.top() + 28.0 + k as f32 * 15.0;
        let r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(len, 5.0));
        p.rect_filled(r, 2.5, t.weak.gamma_multiply(0.85));
    }
    p.text(
        rect.left_bottom() + Vec2::new(14.0, -14.0),
        Align2::LEFT_BOTTOM,
        t.name,
        FontId::proportional(16.0),
        t.text,
    );
}

fn ring(p: &egui::Painter, c: Pos2, r0: f32, r1: f32, a0: f32, a1: f32, col: egui::Color32) {
    let steps = 6;
    let mut mesh = Mesh::default();
    for s in 0..=steps {
        let a = a0 + (a1 - a0) * s as f32 / steps as f32;
        let d = Vec2::new(a.cos(), a.sin());
        mesh.colored_vertex(c + d * r0, col);
        mesh.colored_vertex(c + d * r1, col);
        if s > 0 {
            let k = (s * 2) as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(Shape::mesh(mesh));
    // thin separator like in the sunburst
    let d = Vec2::new(a0.cos(), a0.sin());
    p.line_segment([c + d * r0, c + d * r1], Stroke::new(0.8, egui::Color32::from_black_alpha(60)));
}
