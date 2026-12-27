//! Headless UI tests: synthetic snapshots, rendered without a window by egui_kittest.
//!
//! How to use them, and where the images are: see "UI tests" in `AGENTS.md`.

use crate::data::Snapshot;
use crate::host::Host;
use crate::newsnap::{Dialog, Drive};
use crate::search::Options;
use crate::{explorer, menu, palette, pathbar, sunburst, treemap};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, Rect};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotOptions};
use rustreesize::scan::{Method, Rec};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;
const HIDDEN: u32 = 0x2;
const DIR: u32 = 0x10;
/// 2025-06-15 15:06:40 UTC
const MTIME: i64 = 1_750_000_000;

/// Theme, language and hatching are process-wide, so scenes must not run at the same time.
static LOOK: Mutex<()> = Mutex::new(());

/// Windows (WARP) and Linux (lavapipe) round colors differently by up to 2/255.
/// The default threshold of 0.6 rejects that; from 3.0 on both systems accept the same reference images.
const THRESHOLD: f32 = 4.0;

/// Sets the process-wide look; keep the guard as long as the scene lives.
fn set_look(theme: &str, language: &str) -> MutexGuard<'static, ()> {
    let guard = LOOK.lock().unwrap_or_else(PoisonError::into_inner);
    rustreesize::i18n::apply(language);
    palette::set_theme(theme);
    palette::set_hatch_hidden(true);
    guard
}

/// Compares with `tests/snapshots/<name>.png`
fn check<S>(h: &mut Harness<'_, S>, name: &str) {
    h.snapshot_options(name, &SnapshotOptions::new().threshold(THRESHOLD));
}

/// Synthetic directory tree; parents have to be added before their children.
struct Tree(Vec<Rec>);

impl Tree {
    fn new(root: &str) -> Self {
        let mut t = Tree(Vec::new());
        t.add(0, root, DIR, 0, 0);
        t
    }

    fn add(&mut self, parent: u32, name: &str, attrs: u32, size: u64, fid: u128) -> u32 {
        let id = self.0.len() as u32;
        let is_dir = attrs & DIR != 0;
        self.0.push(Rec { id, parent, name: name.into(), is_dir, size, alloc: size, mtime: MTIME, attrs, fid });
        id
    }

    fn dir(&mut self, parent: u32, name: &str) -> u32 {
        self.add(parent, name, DIR, 0, 0)
    }

    fn file(&mut self, parent: u32, name: &str, size: u64) -> u32 {
        self.add(parent, name, 0, size, 0)
    }

    /// Goes through the real database code, so the views see exactly what a scan would give them.
    fn open(&self) -> (Snapshot, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("synthetic.db");
        let agg = rustreesize::db::aggregate(&self.0);
        let meta = [("basis", self.0[0].name.to_string()), ("gestartet", "2025-06-15 12:00:00".to_string())];
        rustreesize::db::write(&db, &self.0, &agg, &meta).unwrap();
        (Snapshot::open(&db, false).unwrap(), dir)
    }
}

/// Small drive with the special cases: hidden folder, hardlink, long name, empty folder, many tiny files
fn sample() -> Tree {
    let mut t = Tree::new("C:\\");
    let users = t.dir(0, "Users");
    let anna = t.dir(users, "anna");
    let videos = t.dir(anna, "Videos");
    t.file(videos, "holiday.mp4", 18 * GB);
    t.file(videos, "a very long file name that certainly does not fit into its tile.mkv", 6 * GB);
    let app = t.add(anna, "AppData", DIR | HIDDEN, 0, 0);
    t.file(app, "cache.bin", 9 * GB);
    t.file(app, "index.db", 3 * GB);
    let win = t.dir(0, "Windows");
    let sys = t.dir(win, "System32");
    t.add(sys, "shell32.dll", 0, 4 * GB, 7);
    let sxs = t.dir(win, "WinSxS");
    t.add(sxs, "shell32-link.dll", 0, 4 * GB, 7);
    t.file(sxs, "store.cab", 8 * GB);
    let small = t.dir(0, "many small files");
    for i in 0..2000u64 {
        t.file(small, &format!("part-{i:04}.dat"), (1 + i % 7) * MB);
    }
    t.dir(0, "empty");
    t.add(0, "pagefile.sys", HIDDEN, 12 * GB, 0);
    t
}

#[derive(Clone, Copy)]
enum Chart {
    Tiles,
    Sunburst,
}

struct State {
    chart: Chart,
    cur: i64,
    rect: Rect,
    snap: Snapshot,
    // after `snap`: Windows cannot remove the folder while the database is open
    _dir: tempfile::TempDir,
}

impl State {
    fn ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette::bg()).inner_margin(8.0))
            .show(ctx, |ui| {
                self.rect = ui.available_rect_before_wrap();
                match self.chart {
                    Chart::Tiles => {
                        let tiles = treemap::layout(&mut self.snap, self.cur, self.rect);
                        if let treemap::Action::Open(id) = treemap::show(ui, &mut self.snap, &tiles, self.rect, None).0 {
                            self.cur = id;
                        }
                    }
                    Chart::Sunburst => {
                        let segs = sunburst::layout(&mut self.snap, self.cur);
                        if let sunburst::Action::Open(id) = sunburst::show(ui, &mut self.snap, &segs, self.cur, self.rect, None).0 {
                            self.cur = id;
                        }
                    }
                }
            });
    }
}

struct Scene {
    h: Harness<'static, State>,
    _look: MutexGuard<'static, ()>,
}

impl Scene {
    fn new(chart: Chart, theme: &str, tree: &Tree) -> Self {
        let look = set_look(theme, "en");
        let (snap, dir) = tree.open();
        let state = State { chart, cur: 0, rect: Rect::NOTHING, snap, _dir: dir };
        let mut h = Harness::builder().with_size([800.0, 500.0]).build_state(|ctx, s: &mut State| s.ui(ctx), state);
        palette::apply(&h.ctx);
        h.run();
        Scene { h, _look: look }
    }

    /// The charts are painted by hand, so there is no widget to find by name: click by position.
    fn click(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for e in [Event::PointerMoved(pos), button(true), button(false), Event::PointerGone] {
            self.h.input_mut().events.push(e);
            self.h.step();
        }
        self.h.run();
    }

    fn click_tile(&mut self, name: &str) {
        let s = self.h.state_mut();
        let tiles = treemap::layout(&mut s.snap, s.cur, s.rect);
        let t = tiles.iter().find(|t| t.label == name).unwrap_or_else(|| panic!("no tile {name:?}"));
        // the header line belongs to the folder itself, below it are its children
        let pos = t.rect.left_top() + egui::vec2(10.0, 8.0);
        self.click(pos);
    }

    fn check(&mut self, name: &str) {
        check(&mut self.h, name);
    }

    fn cur_path(&mut self) -> String {
        let s = self.h.state_mut();
        s.snap.full_path(s.cur)
    }
}

#[test]
fn tiles_overview() {
    Scene::new(Chart::Tiles, "hazelnut", &sample()).check("tiles/overview");
}

#[test]
fn tiles_light_theme() {
    Scene::new(Chart::Tiles, "paper", &sample()).check("tiles/overview_paper");
}

#[test]
fn tiles_click_zooms_in() {
    let mut s = Scene::new(Chart::Tiles, "hazelnut", &sample());
    s.click_tile("Users");
    assert_eq!(s.cur_path(), "C:\\Users");
    s.check("tiles/zoomed_users");
}

#[test]
fn sunburst_overview() {
    Scene::new(Chart::Sunburst, "hazelnut", &sample()).check("sunburst/overview");
}

/// The second name of a hardlink takes no space and must not get a tile.
#[test]
fn hardlink_is_shown_once() {
    let (mut snap, _dir) = sample().open();
    let tiles = treemap::layout(&mut snap, 0, Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 500.0)));
    let has = |name: &str| tiles.iter().any(|t| t.label == name);
    assert!(has("shell32.dll"));
    assert!(!has("shell32-link.dll"));
}

// ---------- "New snapshot" dialog ----------

/// Fixed drives, folders and date instead of the real machine
struct FakeHost {
    drives: fn() -> Vec<Drive>,
    free: u64,
    /// result of the native folder dialog; `None` = the user cancels
    picked: Option<&'static str>,
    admin: bool,
}

impl Default for FakeHost {
    fn default() -> Self {
        FakeHost { drives: sample_drives, free: 500 * GB, picked: None, admin: false }
    }
}

impl Host for FakeHost {
    fn drives(&self) -> Vec<Drive> {
        (self.drives)()
    }

    fn free_space(&self, _: &Path) -> Option<u64> {
        Some(self.free)
    }

    fn is_dir(&self, p: &Path) -> bool {
        p == Path::new(PHOTOS)
    }

    fn is_admin(&self) -> bool {
        self.admin
    }

    fn now(&self) -> String {
        "2025-06-15 12:00:00".into()
    }

    fn pick_folder(&self, _: &str, _: &Path) -> Option<PathBuf> {
        self.picked.map(PathBuf::from)
    }
}

/// The only folder that exists for `FakeHost`
const PHOTOS: &str = "D:\\Photos";

fn drive(root: &str, label: &str, total: u64, free: u64) -> Drive {
    Drive { root: root.into(), label: label.into(), total, free, ready: total > 0, ..Default::default() }
}

/// Nearly full, half full, not ready, and a network drive with a long name
fn sample_drives() -> Vec<Drive> {
    let mut net = drive("N:\\", "Backups of the whole family", 8000 * GB, 7200 * GB);
    net.remote = true;
    vec![drive("C:\\", "System", 1000 * GB, 40 * GB), drive("D:\\", "Data", 2000 * GB, 900 * GB), drive("E:\\", "", 0, 0), net]
}

struct DialogState {
    dialog: Dialog,
    snapshots: Vec<PathBuf>,
    busy: bool,
    started: Option<String>,
    method: Option<Method>,
    snapshot_dir: Option<PathBuf>,
    _dir: tempfile::TempDir,
}

struct DialogScene {
    h: Harness<'static, DialogState>,
    _look: MutexGuard<'static, ()>,
}

impl DialogScene {
    fn new(host: FakeHost) -> Self {
        Self::with(host, "hazelnut", "en", false)
    }

    fn with(host: FakeHost, theme: &str, language: &str, busy: bool) -> Self {
        let look = set_look(theme, language);
        // C: was scanned 5 days ago with statistics, D: long ago (date only known from the file name)
        let dir = tempfile::tempdir().unwrap();
        let c = dir.path().join("C_2025-06-10_1200.db");
        let recs = Tree::new("C:\\").0;
        let meta = [("gestartet", "2025-06-10 12:00:00"), ("ordner", "400000"), ("dateien", "3100000"), ("scan_sekunden", "83.0")];
        let meta = meta.map(|(k, v)| (k, v.to_string()));
        rustreesize::db::write(&c, &recs, &rustreesize::db::aggregate(&recs), &meta).unwrap();
        let snapshots = vec![c, dir.path().join("D_2025-03-01_0900.db")];

        let mut dialog = Dialog::new(Box::new(host));
        dialog.show_dialog(Method::Auto, rustreesize::settings::default_threads(), &snapshots);
        let state = DialogState { dialog, snapshots, busy, started: None, method: None, snapshot_dir: None, _dir: dir };
        let mut h = Harness::builder().with_size([800.0, 620.0]).build_state(
            |ctx, s: &mut DialogState| {
                egui::CentralPanel::default().frame(egui::Frame::new().fill(palette::bg())).show(ctx, |_| {});
                let out = s.dialog.ui(ctx, Path::new("C:\\Snapshots"), &s.snapshots, s.busy);
                if let Some((root, method, _)) = out.start {
                    s.started = Some(root);
                    s.method = Some(method);
                }
                s.snapshot_dir = out.snapshot_dir.or(s.snapshot_dir.take());
            },
            state,
        );
        palette::apply(&h.ctx);
        h.run();
        DialogScene { h, _look: look }
    }

    /// Real mouse click, so covered or disabled widgets do not react
    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).simulate_click();
        self.h.run();
        // no hover effects in the images
        self.h.input_mut().events.push(Event::PointerGone);
        self.h.run();
    }

    fn enter_folder(&mut self, path: &str) {
        self.h.get_by_role(egui::accesskit::Role::TextInput).simulate_click();
        self.h.run();
        self.h.input_mut().events.push(Event::Text(path.into()));
        self.h.run();
    }

    fn enabled(&self, label: &str) -> bool {
        !self.h.get_by_label(label).is_disabled()
    }

    fn started(&self) -> Option<&str> {
        self.h.state().started.as_deref()
    }

    /// Drives from top to bottom
    fn order(&self) -> Vec<&'static str> {
        let mut rows = ["C:", "D:", "N:"].map(|d| (self.h.get_by_label(d).raw_bounds().unwrap().y0, d));
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.map(|(_, d)| d).to_vec()
    }
}

#[test]
fn dialog_drives() {
    let mut s = DialogScene::new(FakeHost::default());
    assert!(s.h.query_by_label("E:").is_none(), "a drive that is not ready cannot be selected");
    check(&mut s.h, "newsnap/drives");
}

#[test]
fn dialog_german_light() {
    let mut s = DialogScene::with(FakeHost::default(), "paper", "de", false);
    check(&mut s.h, "newsnap/drives_de_paper");
}

#[test]
fn dialog_scans_the_selected_drive() {
    let mut s = DialogScene::new(FakeHost::default());
    s.click("N:");
    check(&mut s.h, "newsnap/network_drive");
    s.click("Scan N:");
    assert_eq!(s.started(), Some("N:\\"));
    assert!(!s.h.state().dialog.open);
}

#[test]
fn dialog_cancel_starts_nothing() {
    for label in ["Cancel", "Close"] {
        let mut s = DialogScene::new(FakeHost::default());
        s.click(label);
        assert!(!s.h.state().dialog.open, "{label}");
        assert_eq!(s.started(), None, "{label}");
    }
}

#[test]
fn dialog_sorts_by_column() {
    let mut s = DialogScene::new(FakeHost::default());
    assert_eq!(s.order(), ["C:", "D:", "N:"]);
    s.click("Free");
    assert_eq!(s.order(), ["N:", "D:", "C:"]);
    s.click("Free");
    assert_eq!(s.order(), ["C:", "D:", "N:"]);
    for column in ["Used", "Last scan"] {
        s.click(column);
        assert_eq!(s.order(), ["C:", "D:", "N:"], "{column}");
        s.click(column);
        assert_eq!(s.order(), ["N:", "D:", "C:"], "{column} reversed");
    }
}

#[test]
fn dialog_folder_must_exist() {
    let mut s = DialogScene::new(FakeHost::default());
    s.click("Scan a single folder");
    assert!(!s.enabled("Scan folder"), "no folder entered yet");
    s.enter_folder("D:\\Photo");
    assert!(!s.enabled("Scan folder"));
    check(&mut s.h, "newsnap/folder_missing");
    s.enter_folder("s");
    assert!(s.enabled("Scan folder"));
    s.click("Scan folder");
    assert_eq!(s.started(), Some(PHOTOS));
}

#[test]
fn dialog_browse_takes_the_picked_folder() {
    let mut s = DialogScene::new(FakeHost { picked: Some(PHOTOS), ..Default::default() });
    s.click("Scan a single folder");
    s.click("Browse");
    check(&mut s.h, "newsnap/folder_picked");
    s.click("Scan folder");
    assert_eq!(s.started(), Some(PHOTOS));
}

#[test]
fn dialog_browse_cancelled_keeps_the_folder() {
    let mut s = DialogScene::new(FakeHost::default());
    s.click("Scan a single folder");
    s.enter_folder(PHOTOS);
    s.click("Browse");
    s.click("Scan folder");
    assert_eq!(s.started(), Some(PHOTOS));
}

#[test]
fn dialog_accepts_a_dropped_folder() {
    let mut s = DialogScene::new(FakeHost::default());
    let file = egui::DroppedFile { path: Some(PHOTOS.into()), ..Default::default() };
    s.h.input_mut().dropped_files.push(file);
    s.h.step();
    s.h.input_mut().dropped_files.clear();
    s.h.run();
    s.click("Scan folder");
    assert_eq!(s.started(), Some(PHOTOS));
}

#[test]
fn dialog_options_and_low_space() {
    let mut s = DialogScene::new(FakeHost { free: 2 * GB, picked: Some(PHOTOS), ..Default::default() });
    s.click("Options");
    check(&mut s.h, "newsnap/options_low_space");
    s.click("Change");
    assert_eq!(s.h.state().snapshot_dir.as_deref(), Some(Path::new(PHOTOS)));
}

/// The MFT scan only exists on Windows
#[cfg(windows)]
#[test]
fn dialog_scan_method() {
    const HINT: &str = "MFT needs a start as administrator";
    let mut s = DialogScene::new(FakeHost::default());
    s.click("Options");
    assert!(s.h.query_by_label(HINT).is_some());
    let boxes = s.h.query_all_by_role(egui::accesskit::Role::ComboBox).count();
    assert_eq!(boxes, 2, "threads and method");
    s.h.query_all_by_role(egui::accesskit::Role::ComboBox).last().unwrap().simulate_click();
    s.h.run();
    s.click("MFT (NTFS only)");
    check(&mut s.h, "newsnap/method_mft");
    s.click("Scan C:");
    assert_eq!(s.h.state().method, Some(Method::Mft));

    drop(s);
    let mut s = DialogScene::new(FakeHost { admin: true, ..Default::default() });
    s.click("Options");
    assert!(s.h.query_by_label(HINT).is_none(), "administrators need no hint");
}

#[test]
fn dialog_busy_cannot_start() {
    let mut s = DialogScene::with(FakeHost::default(), "hazelnut", "en", true);
    assert!(!s.enabled("Scan C:"));
    check(&mut s.h, "newsnap/busy");
}

#[test]
fn dialog_without_drives_offers_a_folder() {
    let mut s = DialogScene::new(FakeHost { drives: Vec::new, ..Default::default() });
    assert!(!s.enabled("Scan folder"));
    check(&mut s.h, "newsnap/no_drives");
}

// ---------- Fonts ----------

/// egui shows an empty box for characters that its built-in fonts do not have.
#[test]
fn all_symbols_are_in_the_fonts() {
    let gui = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut missing = Vec::new();
    let mut h = Harness::new(|_| {});
    h.run();
    for file in std::fs::read_dir(gui.join("src")).unwrap().map(|e| e.unwrap().path()) {
        // this file is not part of the app
        if file.extension().is_none_or(|e| e != "rs") || file.ends_with("uitest.rs") {
            continue;
        }
        for (i, line) in std::fs::read_to_string(&file).unwrap().lines().enumerate() {
            let code = line.split("//").next().unwrap();
            for c in code.chars().filter(|c| !c.is_ascii()) {
                if !h.ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), c)) {
                    missing.push(format!("{c} U+{:04X} {}:{}", c as u32, file.display(), i + 1));
                }
            }
        }
    }
    assert!(missing.is_empty(), "not in the fonts:\n{}", missing.join("\n"));
}

// ---------- Search ----------

#[test]
fn search_options() {
    let _look = set_look("hazelnut", "en");
    let mut h = Harness::builder().with_size([900.0, 120.0]).build_state(
        |ctx, (o, changes): &mut (Options, u32)| {
            egui::CentralPanel::default().show(ctx, |ui| *changes += u32::from(o.ui(ui, "C:\\Users", false).1));
        },
        (Options::default(), 0),
    );
    palette::apply(&h.ctx);
    h.run();
    h.get_by_label("* and ? as wildcards, otherwise “contains”");
    assert_eq!(h.state().1, 0);
    h.get_by_label("Folders").simulate_click();
    h.run();
    assert_eq!(h.state().1, 1, "a new type has to search again");
    h.get_by_label("All").simulate_click();
    h.run();
    assert_eq!(h.state().1, 2);
    // the tooltip covers the checkbox in its first frame, so move there before the click
    h.get_by_label("Regex").hover();
    h.run();
    h.get_by_label("Regex").simulate_click();
    h.run();
    assert!(h.state().0.regex);
    assert_eq!(h.state().1, 3);
    h.get_by_label("^ and $ for start and end, otherwise “contains”");
    h.input_mut().events.push(Event::PointerGone);
    h.run();
    check(&mut h, "search/options_regex");
}

#[test]
fn search_field_shows_that_enter_is_needed() {
    let _look = set_look("hazelnut", "en");
    // (text, searched text, search while typing)
    let mut h = Harness::builder().with_size([260.0, 40.0]).build_state(
        |ctx, (text, searched, live): &mut (String, String, bool)| {
            egui::CentralPanel::default().show(ctx, |ui| crate::search::field(ui, text, searched, *live));
        },
        (String::new(), String::new(), false),
    );
    palette::apply(&h.ctx);
    h.run();
    let hint = "Press Enter to search";
    assert!(h.query_by_label(hint).is_none(), "nothing to search");
    h.state_mut().0 = "holiday photos of the last summer".into();
    h.run();
    h.get_by_label(hint);
    check(&mut h, "search/field_enter");
    h.state_mut().1 = h.state().0.clone();
    h.run();
    assert!(h.query_by_label(hint).is_none(), "already searched");
    h.state_mut().0.push('!');
    h.run();
    h.get_by_label(hint);
    h.state_mut().2 = true;
    h.run();
    assert!(h.query_by_label(hint).is_none(), "searches while typing");
}

#[test]
fn explorer_double_and_middle_click_on_a_file() {
    let _look = set_look("hazelnut", "en");
    let mut tree = Tree::new("C:\\");
    let file = i64::from(tree.file(0, "notes.txt", MB));
    let (snap, _dir) = tree.open();
    let mut h = Harness::builder().with_size([900.0, 120.0]).build_state(
        |ctx, (snap, st, seen): &mut (Snapshot, explorer::State, Vec<(&'static str, i64)>)| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut m = menu::Ctx { busy: false, collected: Default::default(), out: Vec::new() };
                match explorer::table(ui, snap, st, 0, &mut m) {
                    explorer::Action::File(id) => seen.push(("file", id)),
                    explorer::Action::Reveal(id) => seen.push(("reveal", id)),
                    _ => {}
                }
            });
        },
        (snap, explorer::State::default(), Vec::new()),
    );
    h.run();
    h.get_by_label("🗋 notes.txt").hover();
    h.run();
    let pos = h.ctx.input(|i| i.pointer.latest_pos()).unwrap();
    let button = |button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(button(PointerButton::Primary, pressed));
    }
    h.run();
    assert_eq!(h.state().2, [("file", file)]);
    for pressed in [true, false] {
        h.input_mut().events.push(button(PointerButton::Middle, pressed));
        h.step();
    }
    h.run();
    assert_eq!(h.state().2, [("file", file), ("reveal", file)]);
}

#[test]
fn path_bar_hover_and_click() {
    let _look = set_look("hazelnut", "en");
    let mut h = Harness::builder().with_size([260.0, 40.0]).build_state(
        |ctx, clicked: &mut Vec<usize>| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let names = ["C:\\", "Users", "anna"].map(String::from);
                ui.horizontal(|ui| clicked.extend(pathbar::show(ui, &names)));
            });
        },
        Vec::new(),
    );
    palette::apply(&h.ctx);
    h.run();
    h.get_by_label("Users").hover();
    h.run();
    check(&mut h, "pathbar/hover");
    h.get_by_label("Users").simulate_click();
    h.run();
    // the current folder is no link
    h.get_by_label("anna").simulate_click();
    h.run();
    assert_eq!(*h.state(), [1]);
}

#[test]
fn side_list_hover_opens_the_folder_and_click_hits_the_whole_row() {
    let _look = set_look("hazelnut", "en");
    let mut h = Harness::builder().with_size([320.0, 90.0]).build_state(
        |ctx, clicked: &mut Vec<&'static str>| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let col = palette::ring(palette::hue_for(0, 2), 0, true);
                for (name, is_dir) in [("Users", true), ("a very long file name that certainly does not fit into the side panel.mkv", false), ("Windows", true)] {
                    if crate::sidelist::row(ui, name, is_dir, false, 3 * GB, col).clicked() {
                        clicked.push(name);
                    }
                }
            });
        },
        Vec::new(),
    );
    palette::apply(&h.ctx);
    h.run();
    // far right of the name, where only the row itself is
    let pos = egui::pos2(230.0, 17.0);
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.run();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default);
    check(&mut h, "sidelist/hover");
    // on the name itself, which must not swallow the click or show a text cursor
    let pos = egui::pos2(60.0, 17.0);
    let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for e in [Event::PointerMoved(pos), button(true), button(false)] {
        h.input_mut().events.push(e);
        h.step();
    }
    h.run();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default);
    assert_eq!(h.state(), &["Users"]);
}

// ---------- Settings ----------

#[test]
fn settings_disk_cache_is_saved() {
    // the dialog shows the path, so it has to be the same in every run
    let file = std::env::temp_dir().join("rustreesize-uitest.ini");
    for (lang, label, image) in [("de", "Festplatten-Cache", "settings/german"), ("en", "Disk cache", "settings/english")] {
        let _look = set_look("hazelnut", lang);
        let mut set = rustreesize::settings::Settings::load();
        // fixed values instead of the ones of this machine; only this file is written
        set.file.clone_from(&file);
        (set.language, set.theme, set.threads, set.portable) = (lang.into(), "hazelnut".into(), 16, true);
        (set.compress, set.disk_cache, set.hatch_hidden, set.search_in_ram) = (true, false, true, true);
        set.snapshot_dir = "snapshots".into();
        // not `show()`, which reads the size of the real cache
        let mut prefs = crate::prefs::Prefs::default();
        prefs.open = true;
        let mut h = Harness::builder().with_size([960.0, 900.0]).build_state(
            |ctx, (prefs, set): &mut (crate::prefs::Prefs, rustreesize::settings::Settings)| {
                prefs.ui(ctx, set);
            },
            (prefs, set),
        );
        palette::apply(&h.ctx);
        h.run();
        h.get_by_label(label).simulate_click();
        h.run();
        assert!(h.state().1.disk_cache);
        let ini = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(ini.contains("disk_cache=true"), "{ini}");
        check(&mut h, image);
    }
}
