#![windows_subsystem = "windows"]
//! rustreesize-gui: visualization of a rustreesize snapshot (tiles, sunburst, explorer).

mod data;
mod explorer;
mod host;
mod menu;
mod newsnap;
mod search;
mod palette;
mod platform;
mod prefs;
mod recycle;
use recycle::recycle;
mod sunburst;
mod treemap;
#[cfg(test)]
mod uitest;

use data::{date, human, thousands, Snapshot};
use rustreesize::scan::{Method, Stats};
use rustreesize::settings::Settings;
use rustreesize::{archive, tr, trf};
use eframe::egui::{self, RichText, Vec2};
use menu::Cmd;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Tiles,
    Sunburst,
    Explorer,
    Search,
}

struct TrashItem {
    id: i64,
    name: String,
    path: String,
    alloc: u64,
}

/// Background work (rescan or delete) so that the window stays usable
struct Job {
    label: String,
    stats: Option<Arc<Stats>>,
    /// current step (scanning / summing up / writing database)
    phase: Arc<Mutex<String>>,
    started: Instant,
    handle: JoinHandle<Result<String, String>>,
    done: Done,
}

/// What happens after a background task has finished
enum Done {
    /// reload the loaded snapshot (rescan, delete)
    Refresh,
    /// load a new snapshot
    Load(PathBuf),
    /// move the refreshed snapshot (tmp) over the old one and load it; then jump to the path
    Replace { tmp: PathBuf, orig: PathBuf, keep: String },
    /// compressed snapshot was unpacked -> open it
    Open(PathBuf),
    /// snapshot `db` was compressed to `zst`; remove the original if wanted, then load `zst`
    Compressed { db: PathBuf, zst: PathBuf, delete: bool },
}

/// Temporary file when a `.trsnp` is compressed in place
fn in_place_tmp(db: &Path) -> PathBuf {
    db.with_extension("trsnp-neu")
}

/// Progress as text for the status line
fn pct_phase<'a>(ph: &'a Arc<Mutex<String>>, label: &'static str) -> impl Fn(u64, u64) + 'a {
    move |done, total| *ph.lock().unwrap() = format!("{label} {:.0} %", done as f64 * 100.0 / total.max(1) as f64)
}

/// After changes to the unpacked database, rewrite the archive (compressed snapshots only)
fn store_back(db: &Path, source: &Path, ph: &Arc<Mutex<String>>) -> Result<(), String> {
    if !archive::is_compressed(source) {
        return Ok(());
    }
    archive::store_back(db, source, &pct_phase(ph, tr!("Komprimiere", "Compressing")))
        .map(|_| ())
        .map_err(|e| trf!("Komprimieren: {e}", "Compressing: {e}"))
}

struct App {
    snap: Option<Snapshot>,
    error: Option<String>,
    snapshots: Vec<PathBuf>,
    cur: i64,
    back: Vec<i64>,
    fwd: Vec<i64>,
    view: View,
    tiles: Option<(i64, egui::Rect, Vec<treemap::Tile>)>,
    segs: Option<(i64, Vec<sunburst::Seg>)>,
    ex: explorer::State,
    hover_list: Option<i64>,
    /// target of the context menu last opened by right-click (tiles/sunburst)
    menu_target: Option<i64>,
    trash: Vec<TrashItem>,
    confirm_delete: bool,
    job: Option<Job>,
    status: Option<String>,
    newsnap: newsnap::Dialog,
    search_text: String,
    search_kind: search::Kind,
    search_here: bool,
    search_min_mb: f64,
    search_res: Option<search::Results>,
    search_job: Option<JoinHandle<Result<search::Results, String>>>,
    search_state: explorer::State,
    search_error: Option<String>,
    focus_search: bool,
    set: Settings,
    prefs: prefs::Prefs,
    /// "Compress snapshot" confirmation: (file, delete original)
    compress_ask: Option<(PathBuf, bool)>,
}

impl App {
    fn new(cc: &eframe::CreationContext, path: Option<PathBuf>) -> Self {
        let set = Settings::load();
        if !set.exists() {
            // first start: create settings (next to the exe only if an INI is already there)
            let _ = set.save();
        }
        rustreesize::i18n::apply(&set.language);
        palette::set_theme(&set.theme);
        palette::set_hatch_hidden(set.hatch_hidden);
        palette::apply(&cc.egui_ctx);
        let snapshots = data::find_snapshots(&set.snapshot_dir());
        let mut app = App {
            snap: None,
            error: None,
            snapshots,
            cur: 0,
            back: vec![],
            fwd: vec![],
            view: View::Tiles,
            tiles: None,
            segs: None,
            ex: explorer::State::default(),
            hover_list: None,
            menu_target: None,
            trash: vec![],
            confirm_delete: false,
            job: None,
            status: None,
            newsnap: newsnap::Dialog::default(),
            search_text: String::new(),
            search_kind: search::Kind::All,
            search_here: false,
            search_min_mb: 0.0,
            search_res: None,
            search_job: None,
            search_state: explorer::State::default(),
            search_error: None,
            focus_search: false,
            set,
            prefs: prefs::Prefs::default(),
            compress_ask: None,
        };
        if let Some(p) = path.or_else(|| app.snapshots.first().cloned()) {
            app.load(p);
        } else {
            app.error = Some(tr!("Kein Snapshot gefunden – oben „➕ Neuer Snapshot“ wählen.", "No snapshot found – choose “➕ New snapshot” above.").into());
        }
        app
    }

    /// Load a snapshot; compressed ones are unpacked in the background first
    fn load(&mut self, p: PathBuf) {
        if archive::ready_path(&p).is_none() {
            if self.job.is_some() {
                self.status = Some(tr!("Bitte warten, bis die laufende Aufgabe fertig ist.", "Please wait for the running task to finish.").into());
                return;
            }
            let phase = Arc::new(Mutex::new(String::new()));
            let (ph, src) = (phase.clone(), p.clone());
            let handle = std::thread::spawn(move || -> Result<String, String> {
                let t = Instant::now();
                archive::materialize(&src, &pct_phase(&ph, tr!("Entpacke", "Unpacking"))).map_err(|e| format!("{}: {e}", src.display()))?;
                let name = src.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                let secs = t.elapsed().as_secs_f64();
                Ok(trf!("{name} entpackt in {secs:.1}s", "{name} unpacked in {secs:.1}s"))
            });
            let name = p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            self.job = Some(Job {
                label: trf!("Öffne {name}", "Opening {name}"),
                stats: None,
                phase,
                started: Instant::now(),
                handle,
                done: Done::Open(p),
            });
            return;
        }
        match Snapshot::open(&p) {
            Ok(s) => {
                self.snap = Some(s);
                self.error = None;
                self.cur = 0;
                self.back.clear();
                self.fwd.clear();
                self.trash.clear();
                self.invalidate_views();
                self.ex = explorer::State::default();
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn invalidate_views(&mut self) {
        self.tiles = None;
        self.segs = None;
    }

    fn open(&mut self, id: i64) {
        let Some(s) = self.snap.as_mut() else { return };
        let Some(n) = s.node(id) else { return };
        if !n.is_dir || id == self.cur {
            return;
        }
        self.back.push(self.cur);
        self.fwd.clear();
        self.cur = id;
        for a in s.ancestors(id) {
            self.ex.expanded.insert(a);
        }
    }

    fn up(&mut self) {
        let parent = self.snap.as_mut().and_then(|s| s.node(self.cur)).and_then(|n| n.parent);
        if let Some(p) = parent {
            self.open(p);
        }
    }

    /// A history entry may be missing after delete/rescan -> skip it
    fn exists(&mut self, id: i64) -> bool {
        self.snap.as_mut().map(|s| s.node(id).is_some()).unwrap_or(false)
    }

    fn go_back(&mut self) {
        while let Some(b) = self.back.pop() {
            if self.exists(b) {
                self.fwd.push(self.cur);
                self.cur = b;
                return;
            }
        }
    }

    fn go_fwd(&mut self) {
        while let Some(f) = self.fwd.pop() {
            if self.exists(f) {
                self.back.push(self.cur);
                self.cur = f;
                return;
            }
        }
    }

    fn menu_ctx(&self) -> menu::Ctx {
        menu::Ctx {
            busy: self.job.is_some(),
            collected: self.trash.iter().map(|t| t.id).collect(),
            out: Vec::new(),
        }
    }

    // ---------- Commands from the context menu ----------

    fn run(&mut self, cmd: Cmd, ctx: &egui::Context) {
        let Some(s) = self.snap.as_mut() else { return };
        match cmd {
            Cmd::Zoom(id) => self.open(id),
            Cmd::Open(id) => {
                let p = s.full_path(id);
                if let Err(e) = platform::open(&p) {
                    self.status = Some(trf!("Öffnen fehlgeschlagen: {e}", "Opening failed: {e}"));
                }
            }
            Cmd::Reveal(id) => {
                let p = s.full_path(id);
                platform::reveal(&p);
            }
            Cmd::Copy(id) => {
                let p = s.full_path(id);
                ctx.copy_text(p.clone());
                self.status = Some(trf!("Pfad kopiert: {p}", "Path copied: {p}"));
            }
            Cmd::Rescan(id) => {
                let target = match s.node(id) {
                    Some(n) if n.is_dir => id,
                    Some(n) => n.parent.unwrap_or(0),
                    None => return,
                };
                self.start_rescan(target);
            }
            Cmd::Collect(id) => self.collect(id),
        }
    }

    fn collect(&mut self, id: i64) {
        let Some(s) = self.snap.as_mut() else { return };
        let Some(n) = s.node(id) else { return };
        let path = s.full_path(id);
        let is_under = |child: &str, parent: &str| {
            let sep = rustreesize::util::sep_of(parent);
            // Windows paths are case insensitive, Linux paths are not
            let fold = |s: &str| if sep == '/' { s.to_string() } else { s.to_lowercase() };
            let p = fold(parent.trim_end_matches(sep));
            fold(child).starts_with(&format!("{p}{sep}"))
        };
        // already covered by a parent folder?
        if self.trash.iter().any(|t| t.id == id || is_under(&path, &t.path)) {
            self.status = Some(tr!("Schon in der Löschliste (über einen übergeordneten Ordner).", "Already in the delete list (via a parent folder).").into());
            return;
        }
        // remove children that are now contained in the new entry
        self.trash.retain(|t| !is_under(&t.path, &path));
        let alloc = if n.dup { 0 } else { n.alloc };
        self.trash.push(TrashItem { id, name: n.name, path, alloc });
    }

    fn start_rescan(&mut self, target: i64) {
        if self.job.is_some() {
            return;
        }
        let Some(s) = self.snap.as_mut() else { return };
        let path = s.full_path(target);
        let db = s.path.clone();
        let source = s.source.clone();
        let stats = Arc::new(Stats::default());
        let st = stats.clone();
        let p2 = path.clone();
        let threads = self.set.threads.max(1);
        let phase = Arc::new(Mutex::new(String::new()));
        let ph = phase.clone();
        let handle = std::thread::spawn(move || -> Result<String, String> {
            let log = rustreesize::scan::Logger::new(None).map_err(|e| e.to_string())?;
            let (recs, dur) =
                rustreesize::scan::scan_with(&p2, threads, true, &log, false, &st).map_err(|e| format!("{p2}: {e}"))?;
            if recs.is_empty() {
                return Err(trf!("{p2}: nichts gefunden", "{p2}: nothing found"));
            }
            let agg = rustreesize::db::aggregate(&recs);
            rustreesize::db::patch(&db, target, Some((&recs, &agg)))
                .map_err(|e| trf!("Snapshot aktualisieren: {e}", "Updating snapshot: {e}"))?;
            store_back(&db, &source, &ph)?;
            let (secs, a, n, err) = (dur.as_secs_f64(), human(agg.alloc[0]), thousands(recs.len() as u64), st.errors.load(Relaxed));
            Ok(trf!("{p2} neu gescannt in {secs:.1}s: {a}, {n} Einträge, {err} Fehler", "{p2} rescanned in {secs:.1}s: {a}, {n} entries, {err} errors"))
        });
        self.job = Some(Job {
            label: trf!("Scanne {path}", "Scanning {path}"),
            stats: Some(stats),
            phase,
            started: Instant::now(),
            handle,
            done: Done::Refresh,
        });
    }

    fn start_delete(&mut self) {
        if self.job.is_some() || self.trash.is_empty() {
            return;
        }
        let Some(s) = self.snap.as_ref() else { return };
        let db = s.path.clone();
        let source = s.source.clone();
        let items: Vec<(i64, String, u64)> = self.trash.iter().map(|t| (t.id, t.path.clone(), t.alloc)).collect();
        let n = items.len();
        let phase = Arc::new(Mutex::new(String::new()));
        let ph = phase.clone();
        let handle = std::thread::spawn(move || -> Result<String, String> {
            let paths: Vec<&str> = items.iter().map(|(_, p, _)| p.as_str()).collect();
            let aborted = recycle(&paths);
            let (mut ok, mut freed, mut failed) = (0usize, 0u64, Vec::new());
            for (id, p, a) in &items {
                // On Linux, names that are not valid UTF-8 are stored altered: never treat them as deleted.
                // symlink_metadata so that a dangling symlink still counts as existing.
                if (cfg!(unix) && p.contains('\u{FFFD}')) || Path::new(p).symlink_metadata().is_ok() {
                    failed.push(p.clone());
                } else {
                    rustreesize::db::patch(&db, *id, None).map_err(|e| trf!("Snapshot aktualisieren: {e}", "Updating snapshot: {e}"))?;
                    ok += 1;
                    freed += a;
                }
            }
            if ok > 0 {
                store_back(&db, &source, &ph)?;
            }
            let (all, f) = (items.len(), human(freed));
            let mut msg = trf!("{ok} von {all} in den Papierkorb verschoben ({f})", "{ok} of {all} moved to the recycle bin ({f})");
            if aborted {
                msg += tr!(" · Vorgang wurde abgebrochen", " · operation was cancelled");
            }
            if !failed.is_empty() {
                let l = failed.join(", ");
                msg += &trf!(" · nicht gelöscht: {l}", " · not deleted: {l}");
            }
            Ok(msg)
        });
        self.job = Some(Job {
            label: trf!("Verschiebe {n} Einträge in den Papierkorb", "Moving {n} entries to the recycle bin"),
            stats: None,
            phase,
            started: Instant::now(),
            handle,
            done: Done::Refresh,
        });
    }

    /// Create a complete snapshot of `root` at `out` (background)
    fn start_create(&mut self, root: String, method: Method, threads: usize, out: PathBuf, compress: bool, done: Done, label: String) {
        if self.job.is_some() {
            return;
        }
        let stats = Arc::new(Stats::default());
        let phase = Arc::new(Mutex::new(String::from(tr!("Scanne", "Scanning"))));
        let (st, ph) = (stats.clone(), phase.clone());
        let handle = std::thread::spawn(move || -> Result<String, String> {
            rustreesize::snapshot::create(&root, method, threads, &out, compress, &st, false, &|p| *ph.lock().unwrap() = p.to_string())
        });
        self.job = Some(Job { label, stats: Some(stats), phase, started: Instant::now(), handle, done });
    }

    /// Rescan the loaded snapshot using its base path and replace it
    fn start_update(&mut self) {
        let Some(s) = self.snap.as_mut() else { return };
        let Some(basis) = s.basis() else {
            self.status = Some(tr!("Dieser Snapshot kennt seinen Basispfad nicht.", "This snapshot does not know its base path.").into());
            return;
        };
        if !Path::new(&basis).is_dir() {
            self.status = Some(trf!("Basispfad {basis} ist nicht erreichbar.", "Base path {basis} is not reachable."));
            return;
        }
        let src = s.source.clone();
        // The format is kept: uncompressed stays uncompressed, compressed stays compressed (ZIP becomes .trsnp)
        let compress = archive::is_compressed(&src);
        let (orig, tmp) = if !compress {
            (src.clone(), src.with_extension("db-neu"))
        } else {
            let orig = archive::compressed_name(&src);
            let tmp = if orig.extension().map(|e| e == "zst").unwrap_or(false) {
                archive::db_name(&orig).with_extension("neu.db.zst")
            } else {
                orig.with_extension("neu.trsnp")
            };
            (orig, tmp)
        };
        let keep = s.full_path(self.cur);
        let threads = self.set.threads.max(1);
        self.start_create(basis.clone(), self.set.scan_method, threads, tmp.clone(), compress, Done::Replace { tmp, orig, keep }, trf!("Aktualisiere Snapshot {basis}", "Updating snapshot {basis}"));
    }

    fn start_search(&mut self) {
        let Some(s) = self.snap.as_mut() else { return };
        if self.search_text.trim().is_empty() || self.search_job.is_some() {
            return;
        }
        let under = if self.search_here && self.cur != 0 { Some(s.full_path(self.cur)) } else { None };
        let params = search::Params {
            text: self.search_text.clone(),
            kind: self.search_kind,
            under,
            min_bytes: (self.search_min_mb.max(0.0) * 1_048_576.0) as u64,
            limit: 5000,
        };
        let db = s.path.clone();
        self.search_error = None;
        self.search_job = Some(std::thread::spawn(move || search::run(db, params)));
        self.view = View::Search;
    }

    fn poll_search(&mut self, ctx: &egui::Context) {
        let Some(h) = &self.search_job else { return };
        if !h.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        match self.search_job.take().unwrap().join() {
            Ok(Ok(r)) => self.search_res = Some(r),
            Ok(Err(e)) => self.search_error = Some(e),
            Err(_) => self.search_error = Some(tr!("Suche abgestürzt", "Search crashed").into()),
        }
    }

    /// File: jump to its folder (explorer view) and select it
    fn locate(&mut self, id: i64) {
        let parent = self.snap.as_mut().and_then(|s| s.node(id)).and_then(|n| n.parent);
        if let Some(p) = parent {
            self.open(p);
            self.view = View::Explorer;
            self.ex.selected = Some(id);
        }
    }

    fn search_view(&mut self, ui: &mut egui::Ui, m: &mut menu::Ctx) {
        ui.horizontal(|ui| {
            ui.label(tr!("Typ:", "Type:"));
            ui.selectable_value(&mut self.search_kind, search::Kind::All, tr!("Alle", "All"));
            ui.selectable_value(&mut self.search_kind, search::Kind::Files, tr!("Dateien", "Files"));
            ui.selectable_value(&mut self.search_kind, search::Kind::Dirs, tr!("Ordner", "Folders"));
            ui.separator();
            let here = self.snap.as_mut().map(|s| s.full_path(self.cur)).unwrap_or_default();
            ui.checkbox(&mut self.search_here, tr!("nur im aktuellen Ordner", "only in current folder")).on_hover_text(here);
            ui.separator();
            ui.label(tr!("min. Größe:", "min. size:"));
            ui.add(egui::DragValue::new(&mut self.search_min_mb).range(0.0..=10_000_000.0).speed(10.0).suffix(" MB"));
            ui.separator();
            if ui.add_enabled(self.search_job.is_none(), egui::Button::new(tr!("Suchen", "Search"))).clicked() {
                self.start_search();
            }
            ui.weak(tr!("* und ? als Platzhalter, sonst „enthält“", "* and ? as wildcards, otherwise “contains”"));
        });
        ui.add_space(4.0);
        if self.search_job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                let q = self.search_text.trim();
                ui.label(trf!("Suche „{q}“ in allen Einträgen …", "Searching “{q}” in all entries …"));
            });
            return;
        }
        if let Some(e) = &self.search_error {
            ui.colored_label(palette::theme().danger, trf!("Fehler: {e}", "Error: {e}"));
            return;
        }
        let Some(res) = &self.search_res else {
            ui.weak(tr!("Suchbegriff oben eingeben und Enter drücken.", "Enter a search term above and press Enter."));
            return;
        };
        let total: u64 = res.items.iter().filter(|(n, _)| !n.dup).map(|(n, _)| n.alloc).sum();
        let (first, n, q, inside, tot, secs) = (
            if res.truncated { tr!("erste ", "first ") } else { "" },
            thousands(res.items.len() as u64),
            res.params.text.trim(),
            res.params.under.as_ref().map(|u| format!(" in {u}")).unwrap_or_default(),
            human(total),
            res.secs,
        );
        ui.label(trf!(
            "{first}{n} Treffer für „{q}“{inside} · zusammen {tot} · {secs:.2}s",
            "{first}{n} hits for “{q}”{inside} · total {tot} · {secs:.2}s"
        ));
        ui.weak(tr!(
            "Doppelklick: Ordner öffnen bzw. Datei im Ordner zeigen · Rechtsklick: Menü",
            "Double-click: open folder or show file in its folder · right-click: menu"
        ));
        ui.add_space(4.0);
        let items = res.items.clone();
        let root_alloc = self.snap.as_mut().and_then(|s| s.node(0)).map(|n| n.alloc).unwrap_or(1);
        let s = self.snap.as_mut().unwrap();
        match explorer::list(ui, s, &mut self.search_state, items, root_alloc, None, m) {
            explorer::Action::Open(id) => {
                self.open(id);
                self.view = View::Explorer;
            }
            explorer::Action::Locate(id) => self.locate(id),
            explorer::Action::None => {}
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let done = self.job.as_ref().map(|j| j.handle.is_finished()).unwrap_or(false);
        if !done {
            if self.job.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
            return;
        }
        let job = self.job.take().unwrap();
        let result = match job.handle.join() {
            Ok(r) => r,
            Err(_) => Err(tr!("Hintergrundaufgabe abgestürzt", "Background task crashed").into()),
        };
        self.status = Some(match &result {
            Ok(m) => m.clone(),
            Err(e) => trf!("Fehler: {e}", "Error: {e}"),
        });
        match job.done {
            Done::Refresh => {}
            Done::Open(p) => {
                if result.is_ok() {
                    let st = self.status.take();
                    self.load(p);
                    self.status = st;
                }
                return;
            }
            Done::Compressed { db, zst, delete } => {
                if result.is_err() {
                    return;
                }
                let st = self.status.take();
                // if the snapshot was open, close it first, otherwise the file cannot be moved
                if self.snap.as_ref().map(|s| s.path == db).unwrap_or(false) {
                    self.snap = None;
                }
                let mut note = String::new();
                if db == zst {
                    // .trsnp: the compressed version is still next to it and now replaces the original
                    self.snap = None;
                    if let Err(e) = archive::rename(&in_place_tmp(&db), &zst) {
                        note = trf!(" · Original nicht ersetzt: {e}", " · original not replaced: {e}");
                    }
                } else if delete && !archive::adopt(&db, &zst) {
                    if let Err(e) = std::fs::remove_file(&db) {
                        note = trf!(" · Original nicht gelöscht: {e}", " · original not deleted: {e}");
                    }
                }
                self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
                self.load(zst);
                self.status = st.map(|m| m + &note);
                return;
            }
            Done::Load(p) => {
                self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
                if result.is_ok() {
                    let st = self.status.take();
                    self.load(p);
                    self.status = st;
                }
                return;
            }
            Done::Replace { tmp, orig, keep } => {
                if result.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                    return;
                }
                let view = self.view;
                self.snap = None; // close the connection, otherwise the file cannot be replaced
                if let Err(e) = archive::rename(&tmp, &orig) {
                    let t = tmp.display();
                    self.status = Some(trf!(
                        "Neuer Stand liegt unter {t} – alter Snapshot ließ sich nicht ersetzen (in anderem Fenster geöffnet?): {e}",
                        "New state is at {t} – the old snapshot could not be replaced (open in another window?): {e}"
                    ));
                    self.load(orig);
                    return;
                }
                let st = self.status.take();
                self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
                self.load(orig);
                self.status = st.map(|m| trf!("Aktualisiert: {m}", "Updated: {m}"));
                self.view = view;
                if let Some(id) = self.snap.as_ref().and_then(|s| s.find_path(&keep)) {
                    self.open(id);
                    self.back.clear();
                }
                return;
            }
        }
        if let Some(s) = self.snap.as_mut() {
            s.invalidate();
        }
        self.invalidate_views();
        // remove deleted items from list and history
        let ids: Vec<i64> = self.trash.iter().map(|t| t.id).collect();
        let gone: Vec<i64> = ids.into_iter().filter(|id| !self.exists(*id)).collect();
        self.trash.retain(|t| !gone.contains(&t.id));
        if !self.exists(self.cur) {
            self.cur = 0;
        }
    }

    // ---------- User interface ----------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let mut nav: Option<i64> = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.back.is_empty(), egui::Button::new("⏴")).on_hover_text(tr!("Zurück (Maustaste Zurück, Alt+⬅)", "Back (mouse back button, Alt+⬅)")).clicked() {
                self.go_back();
            }
            if ui.add_enabled(!self.fwd.is_empty(), egui::Button::new("⏵")).on_hover_text(tr!("Vor (Maustaste Vor, Alt+➡)", "Forward (mouse forward button, Alt+➡)")).clicked() {
                self.go_fwd();
            }
            if ui.add_enabled(self.cur != 0, egui::Button::new("⏶")).on_hover_text(tr!("Eine Ebene hoch (Backspace)", "One level up (Backspace)")).clicked() {
                self.up();
            }
            ui.separator();
            if let Some(s) = self.snap.as_mut() {
                let anc = s.ancestors(self.cur);
                for (i, a) in anc.iter().enumerate() {
                    let name = s.node(*a).map(|n| n.name).unwrap_or_default();
                    let last = i + 1 == anc.len();
                    let txt = if last { RichText::new(name).strong() } else { RichText::new(name) };
                    if ui.add(egui::Button::new(txt).frame(false)).clicked() && !last {
                        nav = Some(*a);
                    }
                    if !last {
                        ui.weak("›");
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let busy = self.job.is_some();
                if ui.button("⚙").on_hover_text(tr!("Einstellungen", "Settings")).clicked() {
                    self.prefs.show();
                }
                ui.separator();
                let file_name = |p: &Path| p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                let cur_src = self.snap.as_ref().map(|s| s.source.clone());
                let cur_name = cur_src.as_deref().map(file_name).unwrap_or_else(|| "–".into());
                let mut pick: Option<PathBuf> = None;
                egui::ComboBox::from_id_salt("snap").selected_text(cur_name).width(250.0).show_ui(ui, |ui| {
                    for p in &self.snapshots {
                        let size = std::fs::metadata(p).map(|m| human(m.len())).unwrap_or_default();
                        let icon = if archive::is_compressed(p) { "🗄 " } else { "" };
                        let sel = cur_src.as_deref() == Some(p.as_path());
                        if ui.selectable_label(sel, format!("{icon}{}  ·  {size}", file_name(p))).on_hover_text(p.display().to_string()).clicked() {
                            pick = Some(p.clone());
                        }
                    }
                });
                if ui.button("⟳").on_hover_text(tr!("Snapshot-Liste neu einlesen", "Reload snapshot list")).clicked() {
                    self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
                }
                if ui.add_enabled(!busy, egui::Button::new("📂")).on_hover_text(tr!("Snapshot-Datei öffnen …", "Open snapshot file …")).clicked() {
                    let mut dlg = rfd::FileDialog::new()
                        .set_title(tr!("Snapshot öffnen", "Open snapshot"))
                        .add_filter("Snapshots", &["trsnp", "db", "zst", "zip"]);
                    let dir = self.set.snapshot_dir();
                    if dir.is_dir() {
                        dlg = dlg.set_directory(dir);
                    }
                    if let Some(p) = dlg.pick_file() {
                        pick = Some(p);
                    }
                }
                if let Some(src) = cur_src.as_ref().filter(|p| !archive::is_compressed(p)) {
                    let r = ui
                        .add_enabled(!busy, egui::Button::new("🗄"))
                        .on_hover_text(tr!("Diesen Snapshot komprimieren (zstd)", "Compress this snapshot (zstd)"));
                    if r.clicked() {
                        self.compress_ask = Some((src.clone(), true));
                    }
                }
                ui.weak("Snapshot:");
                ui.separator();
                let basis = self.snap.as_ref().and_then(|s| s.basis());
                let upd = ui
                    .add_enabled(!busy && basis.is_some(), egui::Button::new(tr!("⟲ Aktualisieren", "⟲ Refresh")))
                    .on_hover_text(match &basis {
                        Some(b) => trf!("{b} komplett neu scannen und diesen Snapshot ersetzen", "Rescan {b} completely and replace this snapshot"),
                        None => tr!("Kein Basispfad im Snapshot hinterlegt", "No base path stored in the snapshot").into(),
                    });
                if upd.clicked() {
                    self.start_update();
                }
                if ui.add_enabled(!busy, egui::Button::new(tr!("➕ Neuer Snapshot", "➕ New snapshot"))).clicked() {
                    self.newsnap.show_dialog(self.set.scan_method, self.set.threads, &self.snapshots);
                }
                if let Some(p) = pick {
                    if self.job.is_none() {
                        self.load(p);
                    }
                }
            });
        });
        if let Some(id) = nav {
            self.open(id);
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view, View::Tiles, tr!("⊞ Kacheln", "⊞ Tiles"));
            ui.selectable_value(&mut self.view, View::Sunburst, "◎ Sunburst");
            ui.selectable_value(&mut self.view, View::Explorer, "🗀 Explorer");
            ui.selectable_value(&mut self.view, View::Search, tr!("🔍 Suche", "🔍 Search"));
            let te = ui.add(
                egui::TextEdit::singleline(&mut self.search_text)
                    .hint_text(tr!("Dateien/Ordner suchen … (Strg+F)", "Search files/folders … (Ctrl+F)"))
                    .desired_width(220.0),
            );
            if self.focus_search {
                te.request_focus();
                self.focus_search = false;
            }
            if te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.start_search();
            }
            ui.separator();
            if let Some(s) = self.snap.as_mut() {
                if let Some(n) = s.node(self.cur) {
                    let (a, sz, f, d, nw) = (human(n.alloc), human(n.size), thousands(n.files), thousands(n.dirs), date(n.newest));
                    ui.label(RichText::new(trf!("Größe: {a}", "Size: {a}")).strong());
                    ui.label(trf!("Belegt: {sz}", "Data: {sz}"));
                    ui.label(trf!("Dateien: {f}", "Files: {f}"));
                    ui.label(trf!("Ordner: {d}", "Folders: {d}"));
                    ui.label(trf!("Letzte Änderung: {nw}", "Last change: {nw}"));
                }
                ui.separator();
                let started = s.meta("gestartet").unwrap_or("?").to_string();
                ui.weak(format!("Scan: {started}"));
                if archive::is_compressed(&s.source) {
                    let size = std::fs::metadata(&s.source).map(|m| human(m.len())).unwrap_or_default();
                    ui.weak(trf!("· komprimiert ({size})", "· compressed ({size})"))
                        .on_hover_text(trf!("Entpackt nach {}", "Unpacked to {}", s.path.display()));
                }
                if let Some(h) = s.meta("hardlinks") {
                    ui.weak("· Hardlinks").on_hover_text(h.to_string());
                }
                if let Some(g) = s.meta("geaendert") {
                    ui.weak(tr!("· nachträglich geändert", "· modified later")).on_hover_text(g.to_string());
                }
            }
        });
    }

    fn side_list(&mut self, ui: &mut egui::Ui, m: &mut menu::Ctx) {
        let Some(s) = self.snap.as_mut() else { return };
        let Some(me) = s.node(self.cur) else { return };
        let kids = s.children(self.cur);
        ui.horizontal(|ui| {
            ui.heading(&me.name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.heading(human(me.alloc));
            });
        });
        let (f, o) = (thousands(me.files), thousands(kids.total as u64));
        ui.weak(trf!("{f} Dateien · {o} Objekte", "{f} files · {o} items"));
        ui.separator();
        let items: Vec<_> = kids.counted().filter(|n| n.alloc > 0).cloned().collect();
        let n = items.len();
        let mut nav = None;
        self.hover_list = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, c) in items.iter().enumerate().take(300) {
                let col = palette::ring(palette::hue_for(i, n), 0, true);
                let r = ui
                    .horizontal(|ui| {
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.5, if c.is_dir { col } else { palette::theme().weak });
                        let name = if c.hidden() { RichText::new(&c.name).italics().color(palette::theme().weak) } else { RichText::new(&c.name) };
                        let r = ui.add(egui::Label::new(name).truncate().sense(egui::Sense::click()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(human(c.alloc));
                        });
                        r
                    })
                    .inner;
                if r.hovered() {
                    self.hover_list = Some(c.id);
                }
                if r.clicked() {
                    nav = Some(c.id);
                }
                menu::attach(&r, s, c.id, m);
            }
            if items.len() > 300 || kids.rest_count > 0 {
                let (k, a) = (thousands((kids.total.saturating_sub(300.min(items.len()))) as u64), human(kids.rest_alloc));
                ui.weak(trf!("… {k} weitere Objekte ({a})", "… {k} more items ({a})"));
            }
        });
        if let Some(id) = nav {
            self.open(id);
        }
    }

    fn trash_bar(&mut self, ui: &mut egui::Ui) {
        let total: u64 = self.trash.iter().map(|t| t.alloc).sum();
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            let (n, tot) = (self.trash.len(), human(total));
            ui.label(RichText::new(trf!("🗑 Löschliste: {n} Einträge · {tot}", "🗑 Delete list: {n} entries · {tot}")).strong());
            ui.separator();
            let th = palette::theme();
            for (i, t) in self.trash.iter().enumerate() {
                egui::Frame::new()
                    .fill(th.panel.lerp_to_gamma(th.accent, 0.35))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(&t.name).on_hover_text(&t.path);
                            ui.weak(human(t.alloc));
                            if ui.add(egui::Button::new("✖").frame(false).small()).on_hover_text(tr!("Aus der Liste entfernen", "Remove from list")).clicked() {
                                remove = Some(i);
                            }
                        });
                    });
            }
            ui.separator();
            if ui.add_enabled(self.job.is_none(), egui::Button::new(tr!("In den Papierkorb …", "To recycle bin …"))).clicked() {
                self.confirm_delete = true;
            }
            if ui.button(tr!("Liste leeren", "Clear list")).clicked() {
                self.trash.clear();
            }
        });
        if let Some(i) = remove {
            self.trash.remove(i);
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_delete {
            return;
        }
        let total: u64 = self.trash.iter().map(|t| t.alloc).sum();
        let mut go = false;
        let mut cancel = false;
        egui::Window::new(tr!("Löschen bestätigen", "Confirm deletion"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let (n, tot) = (self.trash.len(), human(total));
                ui.label(trf!("{n} Einträge mit zusammen {tot} in den Papierkorb verschieben?", "Move {n} entries totalling {tot} to the recycle bin?"));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for t in &self.trash {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(human(t.alloc)).monospace());
                            ui.label(&t.path);
                        });
                    }
                });
                ui.add_space(4.0);
                ui.weak(if cfg!(windows) {
                    tr!(
                        "Ist ein Eintrag zu groß für den Papierkorb, fragt Windows vor dem endgültigen Löschen nach.",
                        "If an entry is too large for the recycle bin, Windows asks before deleting it permanently."
                    )
                } else {
                    tr!(
                        "Was nicht in den Papierkorb passt oder darf, bleibt liegen und wird nicht endgültig gelöscht.",
                        "Anything that cannot go to the trash stays where it is and is not deleted permanently."
                    )
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(tr!("In den Papierkorb verschieben", "Move to recycle bin")).color(palette::theme().danger)).clicked() {
                        go = true;
                    }
                    if ui.button(tr!("Abbrechen", "Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if go {
            self.confirm_delete = false;
            self.start_delete();
        } else if cancel {
            self.confirm_delete = false;
        }
    }
}

impl App {
    /// Confirmation and start of "Compress snapshot"
    fn compress_window(&mut self, ctx: &egui::Context) {
        let Some((db, mut delete)) = self.compress_ask.clone() else { return };
        let zst = archive::compressed_name(&db);
        let in_place = zst == db;
        let (mut go, mut cancel) = (false, false);
        let before = std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0);
        egui::Window::new(tr!("Snapshot komprimieren", "Compress snapshot"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("{} ({})", db.display(), human(before)));
                ui.label(format!("➡ {}", zst.display()));
                ui.weak(tr!(
                    "zstd, Stufe 9: typisch ~1/6 der Größe, dauert einige Sekunden.",
                    "zstd, level 9: typically ~1/6 of the size, takes a few seconds."
                ));
                ui.add_space(4.0);
                if !in_place {
                    ui.checkbox(&mut delete, tr!("Unkomprimiertes Original danach entfernen", "Remove the uncompressed original afterwards"));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(tr!("Komprimieren", "Compress")).strong()).clicked() {
                        go = true;
                    }
                    if ui.button(tr!("Abbrechen", "Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        self.compress_ask = if go || cancel { None } else { Some((db.clone(), delete)) };
        if !go || self.job.is_some() {
            return;
        }
        let phase = Arc::new(Mutex::new(String::new()));
        let (ph, d2, z2) = (phase.clone(), db.clone(), if in_place { in_place_tmp(&db) } else { zst.clone() });
        let handle = std::thread::spawn(move || -> Result<String, String> {
            let t = Instant::now();
            let before = std::fs::metadata(&d2).map(|m| m.len()).unwrap_or(0);
            let after = archive::compress(&d2, &z2, &pct_phase(&ph, tr!("Komprimiere", "Compressing")))
                .map_err(|e| format!("{}: {e}", z2.display()))?;
            let (a, b, secs) = (human(before), human(after), t.elapsed().as_secs_f64());
            let pct = after as f64 * 100.0 / before.max(1) as f64;
            Ok(trf!("Komprimiert: {a} ➡ {b} ({pct:.0} %) in {secs:.1}s", "Compressed: {a} ➡ {b} ({pct:.0} %) in {secs:.1}s"))
        });
        let name = db.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        self.job = Some(Job {
            label: trf!("Komprimiere {name}", "Compressing {name}"),
            stats: None,
            phase,
            started: Instant::now(),
            handle,
            done: Done::Compressed { db, zst, delete },
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_job(ctx);
        self.poll_search(ctx);
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.focus_search = true;
        }

        // Navigation: mouse back/forward buttons, Alt+arrows, Backspace
        let (back, fwd, up) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Extra1) || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)),
                i.pointer.button_pressed(egui::PointerButton::Extra2) || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight)),
                i.key_pressed(egui::Key::Backspace),
            )
        });
        if back {
            self.go_back();
        }
        if fwd {
            self.go_fwd();
        }
        if up && !ctx.wants_keyboard_input() {
            self.up();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(j) = &self.job {
                    ui.spinner();
                    let ph = j.phase.lock().unwrap().clone();
                    let mut t = format!("{}{} … {:.0}s", j.label, if ph.is_empty() { String::new() } else { format!(" · {ph}") }, j.started.elapsed().as_secs_f64());
                    if let Some(st) = &j.stats {
                    let (n, a) = (thousands(st.dirs.load(Relaxed) + st.files.load(Relaxed)), human(st.alloc.load(Relaxed)));
                    t += &trf!(" · {n} Einträge · {a}", " · {n} entries · {a}");
                    }
                    ui.label(t);
                    ui.separator();
                } else if let Some(m) = &self.status {
                    ui.label(RichText::new(m).color(palette::theme().info));
                    ui.separator();
                }
                if let Some(s) = self.snap.as_mut() {
                    let p = s.full_path(self.cur);
                    if ui.button(tr!("Im Explorer öffnen", "Open in Explorer")).clicked() {
                        let _ = platform::open(&p);
                    }
                    ui.label(p);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(tr!("Rechtsklick: Menü · Maus Zurück/Vor: Verlauf", "Right-click: menu · mouse back/forward: history"));
                    });
                }
            });
        });

        if !self.trash.is_empty() {
            egui::TopBottomPanel::bottom("trash").show(ctx, |ui| {
                ui.add_space(3.0);
                self.trash_bar(ui);
                ui.add_space(3.0);
            });
        }

        let snap_dir = self.set.snapshot_dir();
        let snap = self.newsnap.ui(ctx, &snap_dir, &self.snapshots, self.job.is_some());
        if let Some(dir) = snap.snapshot_dir {
            self.set.snapshot_dir = dir.display().to_string();
            if let Err(e) = self.set.save() {
                self.status = Some(trf!("Speichern fehlgeschlagen: {e}", "Saving failed: {e}"));
            }
            self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
        }
        if let Some((root, method, threads)) = snap.start {
            let out = newsnap::new_snapshot_path(&snap_dir, &root);
            let compress = self.set.compress;
            self.start_create(root.clone(), method, threads, out.clone(), compress, Done::Load(out), trf!("Neuer Snapshot {root}", "New snapshot {root}"));
        }
        let ch = self.prefs.ui(ctx, &mut self.set);
        if ch.look {
            rustreesize::i18n::apply(&self.set.language);
            palette::set_theme(&self.set.theme);
            palette::set_hatch_hidden(self.set.hatch_hidden);
            palette::apply(ctx);
            self.invalidate_views();
        }
        if ch.dir {
            self.snapshots = data::find_snapshots(&self.set.snapshot_dir());
        }
        self.compress_window(ctx);

        if self.snap.is_none() {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(200.0);
                    ui.label(RichText::new(self.error.clone().unwrap_or_default()).size(16.0));
                    ui.add_space(12.0);
                    if self.job.is_none() {
                        if ui.button(RichText::new(tr!("➕ Neuen Snapshot erstellen", "➕ Create new snapshot")).size(16.0)).clicked() {
                            self.newsnap.show_dialog(self.set.scan_method, self.set.threads, &self.snapshots);
                        }
                        if !self.snapshots.is_empty() && ui.button(RichText::new(tr!("Neuesten Snapshot öffnen", "Open newest snapshot")).size(16.0)).clicked() {
                            let p = self.snapshots[0].clone();
                            self.load(p);
                        }
                    }
                });
            });
            return;
        }

        let mut m = self.menu_ctx();

        match self.view {
            View::Tiles | View::Sunburst => {
                egui::SidePanel::right("list").default_width(320.0).resizable(true).show(ctx, |ui| self.side_list(ui, &mut m));
            }
            View::Explorer => {
                egui::SidePanel::left("tree").default_width(430.0).resizable(true).show(ctx, |ui| {
                    let s = self.snap.as_mut().unwrap();
                    if let explorer::Action::Open(id) = explorer::tree(ui, s, &mut self.ex, self.cur, &mut m) {
                        self.open(id);
                    }
                });
            }
            View::Search => {}
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette::bg()).inner_margin(8.0))
            .show(ctx, |ui| {
                let rect = ui.available_rect_before_wrap();
                let cur = self.cur;
                let hl = self.hover_list;
                let s = self.snap.as_mut().unwrap();
                match self.view {
                    View::Tiles => {
                        let stale = match &self.tiles {
                            Some((id, r, _)) => *id != cur || (r.width() - rect.width()).abs() > 0.5 || (r.height() - rect.height()).abs() > 0.5 || r.min != rect.min,
                            None => true,
                        };
                        if stale {
                            let t = treemap::layout(s, cur, rect);
                            self.tiles = Some((cur, rect, t));
                        }
                        let tiles = &self.tiles.as_ref().unwrap().2;
                        let (action, hovered, resp) = treemap::show(ui, s, tiles, rect, hl);
                        if resp.secondary_clicked() {
                            self.menu_target = hovered;
                        }
                        if let Some(t) = self.menu_target {
                            menu::attach(&resp, s, t, &mut m);
                        }
                        if let treemap::Action::Open(id) = action {
                            self.open(id);
                        }
                    }
                    View::Sunburst => {
                        if self.segs.as_ref().map(|(id, _)| *id != cur).unwrap_or(true) {
                            let sg = sunburst::layout(s, cur);
                            self.segs = Some((cur, sg));
                        }
                        let segs = &self.segs.as_ref().unwrap().1;
                        let (action, target, resp) = sunburst::show(ui, s, segs, cur, rect, hl);
                        if resp.secondary_clicked() {
                            self.menu_target = target;
                        }
                        if let Some(t) = self.menu_target {
                            menu::attach(&resp, s, t, &mut m);
                        }
                        match action {
                            sunburst::Action::Open(id) => self.open(id),
                            sunburst::Action::Up => self.up(),
                            sunburst::Action::None => {}
                        }
                    }
                    View::Explorer => match explorer::table(ui, s, &mut self.ex, cur, &mut m) {
                        explorer::Action::Open(id) => self.open(id),
                        explorer::Action::Locate(_) | explorer::Action::None => {}
                    },
                    View::Search => self.search_view(ui, &mut m),
                }
            });

        self.confirm_window(ctx);

        for cmd in std::mem::take(&mut m.out) {
            self.run(cmd, ctx);
        }
    }
}

fn main() -> eframe::Result {
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RusTreeSize")
            .with_inner_size([1600.0, 1000.0])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(std::sync::Arc::new(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon_256.png")).unwrap_or_default(),
            )),
        ..Default::default()
    };
    eframe::run_native("rustreesize-gui", opts, Box::new(|cc| Ok(Box::new(App::new(cc, path)))))
}
