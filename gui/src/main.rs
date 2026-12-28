#![windows_subsystem = "windows"]
//! rustreesize-gui: visualization of a rustreesize snapshot (tiles, sunburst, explorer).

mod data;
mod excludebar;
mod explorer;
mod host;
mod menu;
mod names;
mod newsnap;
mod pathbar;
mod search;
mod sidelist;
mod palette;
mod platform;
mod prefs;
mod recycle;
use recycle::recycle;
mod sunburst;
mod treemap;
mod typeindex;
mod types;
#[cfg(test)]
mod uitest;

use data::{date, human, thousands, Snapshot};
use rustreesize::scan::{Method, Stats};
use rustreesize::settings::Settings;
use rustreesize::archive::{self, Db};
use rustreesize::{tr, trf};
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
    /// reload the loaded snapshot (rescan, delete); its changed version may be in this file, see `Edit`
    Refresh(Option<PathBuf>),
    /// load a new snapshot
    Load(PathBuf),
    /// move the refreshed snapshot (tmp) over the old one and load it; then jump to the path
    Replace { tmp: PathBuf, orig: PathBuf, keep: String },
    /// compressed snapshot was unpacked -> open it
    Open(PathBuf),
    /// snapshot `db` was compressed to `zst`; remove the original if wanted, then load `zst`
    Compressed { db: PathBuf, zst: PathBuf, delete: bool },
}

/// Is `child` below the folder `parent`?
fn is_under(child: &str, parent: &str) -> bool {
    let sep = rustreesize::util::sep_of(parent);
    // Windows paths are case insensitive, Linux paths are not
    let fold = |s: &str| if sep == '/' { s.to_string() } else { s.to_lowercase() };
    let p = fold(parent.trim_end_matches(sep));
    fold(child).starts_with(&format!("{p}{sep}"))
}

/// Temporary file when a `.trsnp` is compressed in place
fn in_place_tmp(db: &Path) -> PathBuf {
    db.with_extension("trsnp-neu")
}

/// Progress as text for the status line
fn pct_phase<'a>(ph: &'a Arc<Mutex<String>>, label: &'static str) -> impl Fn(u64, u64) + 'a {
    move |done, total| *ph.lock().unwrap() = format!("{label} {:.0} %", done as f64 * 100.0 / total.max(1) as f64)
}

/// Temporary file for the new version of a compressed snapshot
fn new_version(source: &Path) -> PathBuf {
    if source.extension().is_some_and(|e| e == "zst") {
        archive::db_name(source).with_extension("neu.db.zst")
    } else {
        source.with_extension("neu.trsnp")
    }
}

/// Changing the open snapshot (rescan, delete)
enum Edit {
    /// this database is open and is changed directly
    InPlace(PathBuf),
    /// The snapshot is read directly from the compressed file, so an unpacked copy is changed.
    /// The result goes to `new_version`, because the snapshot is still open.
    Copy(archive::WorkFile),
}

impl Edit {
    fn begin(db: &Db, source: &Path, ph: &Arc<Mutex<String>>) -> Result<Self, String> {
        match db {
            Db::File(p) => Ok(Edit::InPlace(p.clone())),
            Db::Blocks(_) => archive::WorkFile::unpack(source, &pct_phase(ph, tr!("Entpacke", "Unpacking")))
                .map(Edit::Copy)
                .map_err(|e| trf!("Entpacken: {e}", "Unpacking: {e}")),
        }
    }

    /// What has to happen afterwards
    fn done(db: &Db, source: &Path) -> Done {
        Done::Refresh(match db {
            Db::File(_) => None,
            Db::Blocks(_) => Some(new_version(source)),
        })
    }

    fn db(&self) -> &Path {
        match self {
            Edit::InPlace(p) => p,
            Edit::Copy(w) => w.path(),
        }
    }

    /// Writes the compressed file again, unless the snapshot is uncompressed
    fn finish(self, source: &Path, ph: &Arc<Mutex<String>>) -> Result<(), String> {
        let progress = pct_phase(ph, tr!("Komprimiere", "Compressing"));
        match &self {
            Edit::InPlace(_) if !archive::is_compressed(source) => return Ok(()),
            Edit::InPlace(db) => archive::store_back(db, source, &progress),
            Edit::Copy(w) => archive::compress(w.path(), &new_version(source), &progress),
        }
        .map(|_| ())
        .map_err(|e| trf!("Komprimieren: {e}", "Compressing: {e}"))
    }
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
    /// file types of a folder, for the panel and the colors of the tiles
    legend: Option<(i64, types::ColorBy, types::Legend)>,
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
    /// the text of the last search; differs while Enter is still missing
    searched_text: String,
    search_opts: search::Options,
    search_res: Option<search::Results>,
    search_job: Option<JoinHandle<Result<search::Results, String>>>,
    /// the text changed while a search was running
    search_again: bool,
    search_state: explorer::State,
    search_error: Option<String>,
    focus_search: bool,
    set: Settings,
    prefs: prefs::Prefs,
    /// "Compress snapshot" confirmation: (file, delete original)
    compress_ask: Option<(PathBuf, bool)>,
}

impl App {
    fn new(cc: &eframe::CreationContext, path: Option<PathBuf>, scan: Option<String>) -> Self {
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
            legend: None,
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
            searched_text: String::new(),
            search_opts: search::Options::default(),
            search_res: None,
            search_job: None,
            search_again: false,
            search_state: explorer::State::default(),
            search_error: None,
            focus_search: false,
            set,
            prefs: prefs::Prefs::default(),
            compress_ask: None,
        };
        if let Some(root) = scan {
            // no other snapshot is loaded first: unpacking a compressed one would occupy the only job
            app.create_new(root, app.set.scan_method, app.set.threads.max(1));
        } else if let Some(p) = path.or_else(|| app.snapshots.first().cloned()) {
            app.load(p);
        } else {
            app.error = Some(tr!("Kein Snapshot gefunden – oben „➕ Neuer Snapshot“ wählen.", "No snapshot found – choose “➕ New snapshot” above.").into());
        }
        app
    }

    /// Load a snapshot; if necessary it is unpacked in the background first
    fn load(&mut self, p: PathBuf) {
        if archive::ready(&p, self.set.disk_cache).is_none() {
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
        match Snapshot::open(&p, self.set.disk_cache) {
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
        self.legend = None;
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

    /// Exists and is not hidden by the user
    fn reachable(&mut self, id: i64) -> bool {
        self.exists(id) && self.snap.as_mut().is_some_and(|s| !s.is_excluded(id))
    }

    fn go_back(&mut self) {
        while let Some(b) = self.back.pop() {
            if self.reachable(b) {
                self.fwd.push(self.cur);
                self.cur = b;
                return;
            }
        }
    }

    fn go_fwd(&mut self) {
        while let Some(f) = self.fwd.pop() {
            if self.reachable(f) {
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
            Cmd::CopyName(id) => {
                let Some(name) = s.node(id).map(|n| n.name) else { return };
                ctx.copy_text(name.clone());
                self.status = Some(trf!("Dateiname kopiert: {name}", "File name copied: {name}"));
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
            Cmd::Exclude(id) => {
                let parent = s.node(id).and_then(|n| n.parent);
                s.exclude(id);
                self.excluded_changed();
                // the current folder itself can be hidden too
                if let Some(p) = parent.filter(|_| !self.reachable(self.cur)) {
                    self.open(p);
                }
            }
        }
    }

    fn excluded_changed(&mut self) {
        self.invalidate_views();
        self.hover_list = None;
        if self.search_res.is_some() || self.search_job.is_some() {
            // search again for the same text, without leaving the current view
            let (typed, view) = (std::mem::replace(&mut self.search_text, self.searched_text.clone()), self.view);
            self.start_search();
            self.search_text = typed;
            self.view = view;
        }
    }

    fn collect(&mut self, id: i64) {
        let Some(s) = self.snap.as_mut() else { return };
        // with everything that is hidden, because that is deleted too
        let Some(n) = s.raw_node(id) else { return };
        let path = s.full_path(id);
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
        let db = s.db.clone();
        let source = s.source.clone();
        let done = Edit::done(&db, &source);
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
            let edit = Edit::begin(&db, &source, &ph)?;
            rustreesize::db::patch(edit.db(), target, Some((&recs, &agg)))
                .map_err(|e| trf!("Snapshot aktualisieren: {e}", "Updating snapshot: {e}"))?;
            edit.finish(&source, &ph)?;
            let (secs, a, n, err) = (dur.as_secs_f64(), human(agg.alloc[0]), thousands(recs.len() as u64), st.errors.load(Relaxed));
            Ok(trf!("{p2} neu gescannt in {secs:.1}s: {a}, {n} Einträge, {err} Fehler", "{p2} rescanned in {secs:.1}s: {a}, {n} entries, {err} errors"))
        });
        self.job = Some(Job {
            label: trf!("Scanne {path}", "Scanning {path}"),
            stats: Some(stats),
            phase,
            started: Instant::now(),
            handle,
            done,
        });
    }

    fn start_delete(&mut self) {
        if self.job.is_some() || self.trash.is_empty() {
            return;
        }
        let Some(s) = self.snap.as_ref() else { return };
        let db = s.db.clone();
        let source = s.source.clone();
        let done = Edit::done(&db, &source);
        let items: Vec<(i64, String, u64)> = self.trash.iter().map(|t| (t.id, t.path.clone(), t.alloc)).collect();
        let n = items.len();
        let phase = Arc::new(Mutex::new(String::new()));
        let ph = phase.clone();
        let handle = std::thread::spawn(move || -> Result<String, String> {
            // first, so that nothing is deleted if this fails
            let edit = Edit::begin(&db, &source, &ph)?;
            ph.lock().unwrap().clear();
            let paths: Vec<&str> = items.iter().map(|(_, p, _)| p.as_str()).collect();
            let aborted = recycle(&paths);
            let (mut ok, mut freed, mut failed) = (0usize, 0u64, Vec::new());
            for (id, p, a) in &items {
                // On Linux, names that are not valid UTF-8 are stored altered: never treat them as deleted.
                // symlink_metadata so that a dangling symlink still counts as existing.
                if (cfg!(unix) && p.contains('\u{FFFD}')) || Path::new(p).symlink_metadata().is_ok() {
                    failed.push(p.clone());
                } else {
                    rustreesize::db::patch(edit.db(), *id, None).map_err(|e| trf!("Snapshot aktualisieren: {e}", "Updating snapshot: {e}"))?;
                    ok += 1;
                    freed += a;
                }
            }
            if ok > 0 {
                edit.finish(&source, &ph)?;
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
            done,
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
        let disk_cache = self.set.disk_cache;
        let handle = std::thread::spawn(move || -> Result<String, String> {
            rustreesize::snapshot::create(&root, method, threads, &out, compress, disk_cache, &st, false, &|p| *ph.lock().unwrap() = p.to_string())
        });
        self.job = Some(Job { label, stats: Some(stats), phase, started: Instant::now(), handle, done });
    }

    /// Scan `root` into a new snapshot in the snapshot folder and load it
    fn create_new(&mut self, root: String, method: Method, threads: usize) {
        let out = newsnap::new_snapshot_path(&self.set.snapshot_dir(), &root);
        let compress = self.set.compress;
        self.start_create(root.clone(), method, threads, out.clone(), compress, Done::Load(out), trf!("Neuer Snapshot {root}", "New snapshot {root}"));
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
            let tmp = new_version(&orig);
            (orig, tmp)
        };
        let keep = s.full_path(self.cur);
        let threads = self.set.threads.max(1);
        self.start_create(basis.clone(), self.set.scan_method, threads, tmp.clone(), compress, Done::Replace { tmp, orig, keep }, trf!("Aktualisiere Snapshot {basis}", "Updating snapshot {basis}"));
    }

    /// Search while typing: only with the names in RAM ("Speed up search"), the database search is too slow for that
    fn live_search(&self) -> bool {
        self.set.search_in_ram && self.snap.as_ref().is_some_and(|s| s.names.ready().is_some())
    }

    fn start_search(&mut self) {
        let Some(s) = self.snap.as_mut() else { return };
        self.searched_text.clone_from(&self.search_text);
        if self.search_text.trim().is_empty() {
            self.search_res = None;
            self.search_error = None;
            return;
        }
        if self.search_job.is_some() {
            // the text changed during a running search: search again when it has finished
            self.search_again = true;
            return;
        }
        let o = &self.search_opts;
        let under = if o.here && self.cur != 0 { Some((self.cur, s.full_path(self.cur))) } else { None };
        let params = search::Params {
            text: self.search_text.clone(),
            regex: o.regex,
            kind: o.kind,
            under,
            excluded: s.excluded().iter().map(|x| (x.id, x.path.clone())).collect(),
            min_bytes: (o.min_mb.max(0.0) * 1_048_576.0) as u64,
            limit: 5000,
        };
        let (db, names) = (s.db.clone(), s.names.ready());
        self.search_error = None;
        self.search_job = Some(std::thread::spawn(move || search::run(db, names, params)));
        self.view = View::Search;
    }

    fn poll_search(&mut self, ctx: &egui::Context) {
        let Some(h) = &self.search_job else { return };
        if !h.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        match self.search_job.take().unwrap().join() {
            Ok(Ok(mut r)) => {
                if let Some(s) = &self.snap {
                    r.items.iter_mut().for_each(|(n, _)| s.adjust(n));
                }
                self.search_res = Some(r);
            }
            Ok(Err(e)) => self.search_error = Some(e),
            Err(_) => self.search_error = Some(tr!("Suche abgestürzt", "Search crashed").into()),
        }
        if std::mem::take(&mut self.search_again) {
            self.start_search();
        }
    }

    /// Keeps the names of the open snapshot in RAM, but not while its database is being changed
    fn update_names(&mut self, ctx: &egui::Context) {
        let changing = matches!(self.job, Some(Job { done: Done::Refresh(None), .. }));
        let Some(s) = self.snap.as_mut() else { return };
        s.update_names(self.set.search_in_ram && !changing);
        if s.names.loading() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn color_by(&self) -> types::ColorBy {
        types::ColorBy::parse(&self.set.tile_colors)
    }

    /// Loads the file types, if they are visible somewhere
    fn update_types(&mut self, ctx: &egui::Context) {
        let changing = matches!(self.job, Some(Job { done: Done::Refresh(None), .. }));
        let visible = match self.view {
            View::Tiles => self.set.types_open || self.color_by() != types::ColorBy::Folder,
            View::Sunburst => self.set.types_open,
            _ => false,
        };
        let Some(s) = self.snap.as_mut() else { return };
        if !visible || changing {
            s.types.stop();
            return;
        }
        if s.types.ready().is_none() && s.types.error().is_none() {
            s.load_types();
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }

    /// The legend belongs to the current folder, so it has to be renewed before the tiles use it.
    fn update_legend(&mut self) {
        let by = self.color_by();
        let Some(index) = self.snap.as_ref().and_then(|s| s.types.ready()) else { return };
        if self.legend.as_ref().is_none_or(|(id, b, _)| (*id, *b) != (self.cur, by)) {
            self.legend = Some((self.cur, by, types::Legend::new(index, self.cur, by)));
            self.tiles = None;
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.set.save() {
            self.status = Some(trf!("Speichern fehlgeschlagen: {e}", "Saving failed: {e}"));
        }
    }

    /// Right side: content of the folder and below it the file types
    fn side_panel(&mut self, ui: &mut egui::Ui, m: &mut menu::Ctx) {
        let by = self.color_by();
        let title = match by {
            types::ColorBy::Group => tr!("Typgruppen", "Type groups"),
            _ => tr!("Dateitypen", "File types"),
        };
        let full = ui.available_rect_before_wrap();
        let sp = types::split(ui, full, title, &mut self.set.types_open, &mut self.set.types_height);
        if sp.changed {
            self.save_settings();
        }
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(sp.above), |ui| self.side_list(ui, m));
        let Some(body) = sp.body else { return };
        let mut search = None;
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body), |ui| {
            if let Some(e) = self.snap.as_ref().and_then(|s| s.types.error()) {
                ui.colored_label(palette::theme().danger, trf!("Fehler: {e}", "Error: {e}"));
                return;
            }
            match &self.legend {
                Some((id, b, l)) if (*id, *b) == (self.cur, by) => {
                    search = types::list(ui, &l.entries, self.view == View::Tiles && by != types::ColorBy::Folder);
                }
                _ => {
                    ui.weak(tr!("Wird berechnet …", "Calculating …"));
                }
            }
        });
        if let Some(s) = search {
            self.search_text = s.text;
            // the same files as in the panel: everything in the current folder
            self.search_opts = search::Options { kind: search::Kind::Files, here: self.cur != 0, min_mb: 0.0, regex: s.regex };
            // the hits of the search before do not belong to this text
            self.search_res = None;
            self.view = View::Search;
            self.start_search();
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
        let here = self.snap.as_mut().map(|s| s.full_path(self.cur)).unwrap_or_default();
        let (clicked, changed) = self.search_opts.ui(ui, &here, self.search_job.is_some());
        // a changed filter applies to the search that is already shown
        let searched = self.search_res.is_some() || self.search_error.is_some() || self.search_job.is_some();
        if clicked || (changed && (searched || self.live_search())) {
            self.start_search();
        }
        if self.snap.as_ref().is_some_and(|s| s.names.loading()) {
            ui.weak(tr!("Namen werden in den RAM geladen, danach ist die Suche schneller …", "Loading the names into RAM, the search is faster afterwards …"));
        }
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
            if self.live_search() {
                ui.weak(tr!("Suchbegriff oben eingeben.", "Enter a search term above."));
            } else {
                ui.weak(tr!("Suchbegriff oben eingeben und Enter drücken.", "Enter a search term above and press Enter."));
            }
            return;
        };
        let total: u64 = res.items.iter().filter(|(n, _)| !n.dup).map(|(n, _)| n.alloc).sum();
        let (first, n, q, inside, tot, secs) = (
            if res.truncated { tr!("erste ", "first ") } else { "" },
            thousands(res.items.len() as u64),
            res.params.text.trim(),
            res.params.under.as_ref().map(|(_, u)| format!(" in {u}")).unwrap_or_default(),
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
            // in the search results a file is shown in its folder
            explorer::Action::File(id) => self.locate(id),
            explorer::Action::Reveal(_) | explorer::Action::None => {}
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
        // a search keeps the snapshot open, but it may have to be replaced now
        if self.search_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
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
            Done::Refresh(None) => {}
            Done::Refresh(Some(new)) => {
                if result.is_err() {
                    let _ = std::fs::remove_file(&new);
                } else if new.is_file() && !self.replace_open(&new) {
                    return;
                }
            }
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
                if self.snap.as_ref().map(|s| s.source == db).unwrap_or(false) {
                    self.snap = None;
                }
                let mut note = String::new();
                if db == zst {
                    // .trsnp: the compressed version is still next to it and now replaces the original
                    self.snap = None;
                    if let Err(e) = archive::rename(&in_place_tmp(&db), &zst) {
                        note = trf!(" · Original nicht ersetzt: {e}", " · original not replaced: {e}");
                    }
                } else if delete && !(self.set.disk_cache && archive::adopt(&db, &zst)) {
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
                let excluded = self.snap.as_ref().map(|s| s.excluded().to_vec()).unwrap_or_default();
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
                if let Some(s) = self.snap.as_mut() {
                    s.exclude_again(&excluded);
                }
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

    /// Replaces the file of the open snapshot by its changed version `new` and opens that, in the same place
    fn replace_open(&mut self, new: &Path) -> bool {
        let Some((source, excluded)) = self.snap.take().map(|s| (s.source.clone(), s.excluded().to_vec())) else { return false }; // closes the file
        if let Err(e) = archive::rename(new, &source) {
            let t = new.display();
            self.status = Some(trf!(
                "Neuer Stand liegt unter {t} – alter Snapshot ließ sich nicht ersetzen (in anderem Fenster geöffnet?): {e}",
                "New state is at {t} – the old snapshot could not be replaced (open in another window?): {e}"
            ));
        }
        // not `load`: position, history and delete list stay
        match Snapshot::open(&source, false) {
            Ok(mut s) => {
                s.exclude_again(&excluded);
                self.snap = Some(s);
            }
            Err(e) => self.error = Some(e),
        }
        self.snap.is_some()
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
                let names: Vec<String> = anc.iter().map(|a| s.node(*a).map(|n| n.name).unwrap_or_default()).collect();
                if let Some(i) = pathbar::show(ui, &names) {
                    nav = Some(anc[i]);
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
            let tab = ui.selectable_value(&mut self.view, View::Search, tr!("🔍 Suche", "🔍 Search"));
            let live = self.live_search();
            let te = search::field(ui, &mut self.search_text, &self.searched_text, live);
            if self.focus_search {
                te.request_focus();
                self.focus_search = false;
            }
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            // the tab also searches what was typed but not confirmed with Enter
            let clicked = tab.clicked() && !self.search_text.trim().is_empty() && self.search_text != self.searched_text;
            if enter || clicked || (te.changed() && live) {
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
                        .on_hover_text(match &s.db {
                            Db::File(p) => trf!("Entpackt nach {}", "Unpacked to {}", p.display()),
                            Db::Blocks(_) => tr!("Wird direkt gelesen, ohne zu entpacken", "Read directly, without unpacking").into(),
                        });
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
        // while the colors of the tiles stand for file types, folders have none
        let by_folder = self.view != View::Tiles || self.color_by() == types::ColorBy::Folder;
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
                let col = if by_folder { palette::ring(palette::hue_for(i, n), 0, true) } else { palette::theme().weak };
                let r = sidelist::row(ui, &c.name, c.is_dir, c.hidden(), c.alloc, col);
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
                let excluded = self.snap.as_ref().map(|s| s.excluded()).unwrap_or_default();
                if excluded.iter().any(|x| self.trash.iter().any(|t| x.path == t.path || is_under(&x.path, &t.path))) {
                    ui.colored_label(palette::theme().warn, tr!("Ausgeblendete Einträge darin werden mit gelöscht.", "Hidden entries in it are deleted too."));
                    ui.add_space(4.0);
                }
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
                    "zstd, Stufe 9: typisch ~1/5 der Größe, dauert einige Sekunden.",
                    "zstd, level 9: typically ~1/5 of the size, takes a few seconds."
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

        if let Some(s) = self.snap.as_mut().filter(|s| !s.excluded().is_empty()) {
            let action = egui::TopBottomPanel::bottom("excluded").show(ctx, |ui| {
                ui.add_space(3.0);
                let action = excludebar::show(ui, s.excluded());
                ui.add_space(3.0);
                action
            });
            if let Some(a) = action.inner {
                match a {
                    excludebar::Action::Show(i) => s.include(i),
                    excludebar::Action::ShowAll => s.include_all(),
                }
                self.excluded_changed();
            }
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
            self.create_new(root, method, threads);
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
        self.update_legend();

        match self.view {
            View::Tiles | View::Sunburst => {
                egui::SidePanel::right("list").default_width(320.0).resizable(true).show(ctx, |ui| self.side_panel(ui, &mut m));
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
                let mut by = self.color_by();
                if self.view == View::Tiles && treemap::options(ui, &mut self.set.tile_names, &mut by) {
                    self.set.tile_colors = by.id().into();
                    self.tiles = None;
                    self.save_settings();
                }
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
                        // neutral until the types are loaded; a legend of another mode would only flash up
                        let none = types::Legend::default();
                        let legend = self.legend.as_ref().filter(|(_, b, _)| *b == by).map_or(&none, |(_, _, l)| l);
                        let look = treemap::Look { names: self.set.tile_names, types: (by != types::ColorBy::Folder).then_some(legend) };
                        if stale {
                            let t = treemap::layout(s, cur, rect, look);
                            self.tiles = Some((cur, rect, t));
                        }
                        let tiles = &self.tiles.as_ref().unwrap().2;
                        let (action, hovered, resp) = treemap::show(ui, s, tiles, rect, look, hl);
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
                        explorer::Action::File(id) => self.run(Cmd::Open(id), ctx),
                        explorer::Action::Reveal(id) => self.run(Cmd::Reveal(id), ctx),
                        explorer::Action::None => {}
                    },
                    View::Search => self.search_view(ui, &mut m),
                }
            });

        self.confirm_window(ctx);

        for cmd in std::mem::take(&mut m.out) {
            self.run(cmd, ctx);
        }
        // last, so that it never delays what is on the screen
        self.update_types(ctx);
        self.update_names(ctx);
    }
}

/// Folder given with `--scan`. For a drive Explorer passes `"C:\"`, where `\"` counts as a literal quote.
fn scan_root(arg: &str) -> String {
    match arg.strip_suffix('"') {
        Some(s) => format!("{s}\\"),
        None => arg.to_string(),
    }
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let mut path = args.next().map(PathBuf::from);
    let mut scan = None;
    // used by the Explorer context menu: scan a folder right after the start
    if path.as_deref() == Some(Path::new("--scan")) {
        path = None;
        scan = args.next().map(|a| {
            let root = scan_root(&a.to_string_lossy());
            std::path::absolute(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or(root)
        });
        // Explorer starts us inside that folder, which would block deleting it
        if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
            let _ = std::env::set_current_dir(dir);
        }
    }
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
    eframe::run_native("rustreesize-gui", opts, Box::new(|cc| Ok(Box::new(App::new(cc, path, scan)))))
}

#[cfg(test)]
mod tests {
    #[test]
    fn scan_argument_of_a_drive() {
        assert_eq!(super::scan_root("C:\""), "C:\\");
        assert_eq!(super::scan_root("D:\\Photos"), "D:\\Photos");
    }

    /// Like a deletion in the GUI, for a snapshot that is read directly
    #[test]
    fn changing_an_open_compressed_snapshot() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let rec = |id: u32, name: &str, size| rustreesize::scan::Rec {
            id, parent: 0, name: name.into(), is_dir: id == 0, size, alloc: size, mtime: 0, attrs: 0, fid: 0,
        };
        let recs = [rec(0, "C:\\", 0), rec(1, "a", 10), rec(2, "b", 20)];
        let db = dir.path().join("x.db");
        rustreesize::db::write(&db, &recs, &rustreesize::db::aggregate(&recs), &[]).unwrap();
        for name in ["x.trsnp", "y.db.zst"] {
            let source = dir.path().join(name);
            archive::compress(&db, &source, &|_, _| {}).unwrap();
            let mut open = Snapshot::open(&source, false).unwrap();
            let ph = Arc::new(Mutex::new(String::new()));

            let edit = Edit::begin(&open.db, &source, &ph).unwrap();
            let work = edit.db().to_path_buf();
            rustreesize::db::patch(&work, 1, None).unwrap();
            edit.finish(&source, &ph).unwrap();
            assert!(!work.exists(), "nothing stays in the temp folder");
            assert_eq!(open.children(0).total, 2, "the open snapshot is unchanged");

            let Done::Refresh(Some(new)) = Edit::done(&open.db, &source) else { panic!("has to be replaced") };
            archive::rename(&new, &source).unwrap();
            let mut changed = Snapshot::open(&source, false).unwrap();
            assert!(matches!(changed.db, Db::Blocks(_)));
            assert_eq!(changed.children(0).items.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["b"]);
            assert_eq!(changed.node(0).unwrap().alloc, 20);
        }
    }
}
