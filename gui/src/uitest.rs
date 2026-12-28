//! Headless UI tests: synthetic snapshots, rendered without a window by egui_kittest.
//!
//! How to use them, and where the images are: see "UI tests" in `AGENTS.md`.

use crate::data::Snapshot;
use crate::host::Host;
use crate::newsnap::{Dialog, Drive};
use crate::search::Options;
use crate::typeindex::TypeIndex;
use crate::types::{self, ColorBy, Legend};
use crate::{explorer, menu, palette, pathbar, sunburst, treemap};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, Rect};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotOptions};
use rustreesize::scan::{Method, Rec};
use std::path::{Path, PathBuf};
use std::rc::Rc;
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
    names: bool,
    /// colors by file type instead of by folder
    legend: Option<Legend>,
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
                        let look = treemap::Look { names: self.names, types: self.legend.as_ref() };
                        let tiles = treemap::layout(&mut self.snap, self.cur, self.rect, look);
                        if let treemap::Action::Open(id) = treemap::show(ui, &mut self.snap, &tiles, self.rect, look, None).0 {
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
        let state = State { chart, cur: 0, rect: Rect::NOTHING, names: true, legend: None, snap, _dir: dir };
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
        let look = treemap::Look { names: s.names, types: s.legend.as_ref() };
        let tiles = treemap::layout(&mut s.snap, s.cur, s.rect, look);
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
fn tiles_without_names() {
    let mut s = Scene::new(Chart::Tiles, "hazelnut", &sample());
    s.h.state_mut().names = false;
    s.h.run();
    s.check("tiles/no_names");
    // the strip of a folder can still be clicked
    let st = s.h.state_mut();
    let look = treemap::Look { names: false, types: None };
    let tiles = treemap::layout(&mut st.snap, 0, st.rect, look);
    let users = tiles.iter().find(|t| t.label == "Users").unwrap().rect;
    s.click(users.left_top() + egui::vec2(10.0, 3.0));
    assert_eq!(s.cur_path(), "C:\\Users");
}

#[test]
fn tiles_colored_by_type_and_group() {
    for (theme, by, image) in [
        ("hazelnut", ColorBy::Type, "tiles/by_type"),
        ("hazelnut", ColorBy::Group, "tiles/by_group"),
        ("paper", ColorBy::Group, "tiles/by_group_paper"),
    ] {
        let mut s = Scene::new(Chart::Tiles, theme, &sample());
        let index = load_types(&mut s.h.state_mut().snap);
        s.h.state_mut().legend = Some(Legend::new(&index, 0, by));
        s.h.run();
        s.check(image);
    }
}

// ---------- File types ----------

fn load_types(snap: &mut Snapshot) -> Rc<TypeIndex> {
    loop {
        snap.load_types();
        assert_eq!(snap.types.error(), None);
        if let Some(x) = snap.types.ready() {
            return x.clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn types_of_the_snapshot_and_of_a_folder() {
    let (mut snap, dir) = sample().open();
    let packed = dir.path().join("packed.trsnp");
    rustreesize::archive::compress(&dir.path().join("synthetic.db"), &packed, &|_, _| {}).unwrap();
    let mut packed = Snapshot::open(&packed, false).unwrap();
    let windows = snap.find_path("C:\\Windows").unwrap();
    for s in [&mut snap, &mut packed] {
        let index = load_types(s);
        let stats = |id| index.stats(id).into_iter().map(|t| (index.ext(t.ext).to_string(), t.files, t.alloc)).collect::<Vec<_>>();
        let all = stats(0);
        assert_eq!(all.iter().map(|t| t.2).sum::<u64>(), s.node(0).unwrap().alloc);
        assert_eq!(all[0], ("mp4".into(), 1, 18 * GB));
        assert_eq!(all.iter().find(|t| t.0 == "dat").unwrap().1, 2000);
        assert_eq!(stats(windows), [("cab".into(), 1, 8 * GB), ("dll".into(), 1, 4 * GB)], "a hardlink counts once");
    }
}

/// A click on a type has to find exactly the files that were counted.
#[test]
fn types_search_finds_the_counted_files() {
    let mut t = sample();
    for name in ["README", ".gitignore", "a.b.MP4", "notmp4", "x.mp4.txt"] {
        t.file(0, name, MB);
    }
    let (mut snap, _dir) = t.open();
    let index = load_types(&mut snap);
    for by in [ColorBy::Type, ColorBy::Group] {
        for e in Legend::new(&index, 0, by).entries {
            let Some(s) = e.search else { continue };
            let kind = crate::search::Kind::Files;
            let p = crate::search::Params { text: s.text, regex: s.regex, kind, under: None, excluded: vec![], min_bytes: 0, limit: 5000 };
            let hits = crate::search::run(snap.db.clone(), None, p).unwrap().items;
            assert_eq!(hits.iter().filter(|(n, _)| !n.dup).count() as u64, e.files, "{}", e.label);
        }
    }
}

/// Closing the snapshot must not wait for a running query.
#[test]
fn types_loading_can_be_stopped() {
    let (mut snap, _dir) = sample().open();
    snap.load_types();
    snap.types.stop();
    assert!(snap.types.ready().is_none());
    load_types(&mut snap);
    snap.types.stop();
    assert!(snap.types.ready().is_some(), "a finished index is kept");
}

/// A folder with more photos than can be shown, or even loaded, and folders that are too small to be divided
fn photos() -> Tree {
    let mut t = Tree::new("C:\\");
    let camera = t.dir(0, "100CANON");
    for i in 0..4000u64 {
        t.file(camera, &format!("IMG_{i:04}.JPG"), 6 * MB + i);
        t.file(camera, &format!("IMG_{i:04}.CR2"), 18 * MB + i);
    }
    let small = t.dir(0, "projects");
    for i in 0..60u64 {
        let d = t.dir(small, &format!("project {i}"));
        let sub = t.dir(d, "sub");
        t.file(sub, "clip.mp4", 100 * MB);
        t.file(d, "backup.zip", 50 * MB);
        t.file(d, "notes", MB);
    }
    t
}

/// No neutral boxes: what is too small for a tile of its own still has the color of its type.
#[test]
fn tiles_summarized_files_keep_their_colors() {
    let mut s = Scene::new(Chart::Tiles, "hazelnut", &photos());
    let index = load_types(&mut s.h.state_mut().snap);
    s.h.state_mut().legend = Some(Legend::new(&index, 0, ColorBy::Type));
    s.h.run();
    let st = s.h.state_mut();
    let legend = st.legend.as_ref().unwrap();
    let tiles = treemap::layout(&mut st.snap, 0, st.rect, treemap::Look { names: true, types: Some(legend) });
    let mix = |t: &treemap::Tile| t.mix.iter().map(|m| (legend.entries[m.entry as usize].label.clone(), m.alloc)).collect::<Vec<_>>();

    // together with the files that have tiles, nothing is missing
    let camera = tiles.iter().find(|t| t.label == "100CANON").unwrap();
    let rest = tiles.iter().find(|t| t.kind == treemap::Kind::Rest && t.id == camera.id).unwrap();
    assert_eq!(rest.mix.iter().map(|m| m.alloc).sum::<u64>(), rest.alloc);
    let mut sum = std::collections::HashMap::new();
    let single = tiles.iter().filter(|t| t.label.starts_with("IMG_"));
    for (label, alloc) in single.map(|t| (t.label[8..].to_lowercase(), t.alloc)).chain(mix(rest)) {
        *sum.entry(label).or_insert(0) += alloc;
    }
    let odd = 3999 * 4000 / 2;
    assert_eq!(sum, [(".jpg".to_string(), 24_000 * MB + odd), (".cr2".to_string(), 72_000 * MB + odd)].into());

    let project = tiles.iter().find(|t| t.label == "project 7").unwrap();
    assert_eq!(mix(project), [(".mp4".into(), 100 * MB), (".zip".into(), 50 * MB), ("no extension".into(), MB)]);
    // the areas fill the tile in proportion
    let area = |r: Rect| f64::from(r.width() * r.height());
    let part = area(project.mix[0].rect) / area(project.rect.shrink(0.5));
    assert!((0.64..0.69).contains(&part), "{part}");
    s.check("tiles/summarized");
}

#[test]
fn tile_options() {
    let _look = set_look("hazelnut", "en");
    let mut h = Harness::builder().with_size([420.0, 40.0]).build_state(
        |ctx, (names, by, changes): &mut (bool, ColorBy, u32)| {
            egui::CentralPanel::default().show(ctx, |ui| *changes += u32::from(treemap::options(ui, names, by)));
        },
        (true, ColorBy::Folder, 0),
    );
    palette::apply(&h.ctx);
    h.run();
    for (label, expected) in [
        ("Names", (false, ColorBy::Folder, 1)),
        ("File type", (false, ColorBy::Type, 2)),
        ("Type group", (false, ColorBy::Group, 3)),
    ] {
        // the tooltip covers the button in its first frame, so move there before the click
        h.get_by_label(label).hover();
        h.run();
        h.get_by_label(label).simulate_click();
        h.run();
        assert_eq!(*h.state(), expected);
    }
    h.input_mut().events.push(Event::PointerGone);
    h.run();
    check(&mut h, "types/options");
}

struct PanelState {
    open: bool,
    height: f32,
    saved: u32,
    legend: Legend,
    search: Option<types::Search>,
}

#[test]
fn types_panel_is_resized_and_docked() {
    let _look = set_look("hazelnut", "en");
    let (mut snap, _dir) = sample().open();
    let legend = Legend::new(&load_types(&mut snap), 0, ColorBy::Group);
    let mut h = Harness::builder().with_size([320.0, 500.0]).build_state(
        |ctx, s: &mut PanelState| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let full = ui.available_rect_before_wrap();
                let sp = types::split(ui, full, "Type groups", &mut s.open, &mut s.height);
                s.saved += u32::from(sp.changed);
                ui.painter().rect_filled(sp.above, 0.0, palette::bg());
                if let Some(body) = sp.body {
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body), |ui| {
                        s.search = types::list(ui, &s.legend.entries, true).or(s.search.take());
                    });
                }
            });
        },
        PanelState { open: true, height: 200.0, saved: 0, legend, search: None },
    );
    palette::apply(&h.ctx);
    h.run();
    check(&mut h, "types/panel");
    for (label, expected) in [
        ("Videos", Some((r"\.(mp4|mkv)$", true))),
        ("Archives", Some(("*.cab", false))),
        ("Other", None),
    ] {
        h.state_mut().search = None;
        h.get_by_label(label).hover();
        h.run();
        h.get_by_label(label).simulate_click();
        h.run();
        assert_eq!(h.state().search.as_ref().map(|s| (s.text.as_str(), s.regex)), expected, "{label}");
    }
    h.input_mut().events.push(Event::PointerGone);
    h.run();
    let title_y = |h: &Harness<'_, PanelState>| h.get_by_label("Type groups").raw_bounds().map(|b| (b.y0 + b.y1) as f32 / 2.0).unwrap();
    let drag = |h: &mut Harness<'_, PanelState>, to: f32| {
        let button = |y, pressed| Event::PointerButton { pos: egui::pos2(100.0, y), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let from = title_y(h);
        for e in [
            Event::PointerMoved(egui::pos2(100.0, from)),
            button(from, true),
            Event::PointerMoved(egui::pos2(100.0, (from + to) / 2.0)),
            Event::PointerMoved(egui::pos2(100.0, to)),
            button(to, false),
            Event::PointerGone,
        ] {
            h.input_mut().events.push(e);
            h.step();
        }
        h.run();
    };

    let from = title_y(&h);
    drag(&mut h, from - 50.0);
    assert!((h.state().height - 250.0).abs() < 1.0, "{}", h.state().height);
    assert_eq!(h.state().saved, 1, "only at the end");

    drag(&mut h, 495.0);
    assert!(!h.state().open);
    assert!((h.state().height - 250.0).abs() < 1.0, "comes back with the old height");
    assert!(h.query_by_label("Videos").is_none());
    check(&mut h, "types/panel_docked");

    h.get_by_label("Type groups").simulate_click();
    h.run();
    assert!(h.state().open);
    h.get_by_label("Videos");
    h.get_by_label("Type groups").simulate_click();
    h.run();
    assert!(!h.state().open);

    // pulled up out of the docked state, but the list above keeps some space
    drag(&mut h, 10.0);
    assert!(h.state().open);
    assert!(title_y(&h) > 100.0, "{}", title_y(&h));
}

#[test]
fn sunburst_overview() {
    Scene::new(Chart::Sunburst, "hazelnut", &sample()).check("sunburst/overview");
}

/// The second name of a hardlink takes no space and must not get a tile.
#[test]
fn hardlink_is_shown_once() {
    let (mut snap, _dir) = sample().open();
    let tiles = treemap::layout(&mut snap, 0, Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 500.0)), treemap::Look { names: true, types: None });
    let has = |name: &str| tiles.iter().any(|t| t.label == name);
    assert!(has("shell32.dll"));
    assert!(!has("shell32-link.dll"));
}

// ---------- Hiding entries ----------

/// Names and totals of everything that is left, which have to fit together in every folder
fn visible(snap: &mut Snapshot, id: i64, out: &mut Vec<String>) {
    let me = snap.node(id).unwrap();
    out.push(me.name.clone());
    if !me.is_dir {
        return;
    }
    let kids = snap.children(id);
    assert_eq!(kids.total, kids.items.len() + kids.rest_count);
    assert!(kids.items.windows(2).all(|w| w[0].alloc >= w[1].alloc), "sorted by size");
    if kids.rest_count == 0 {
        assert_eq!(kids.rest_alloc, 0, "{}", me.name);
        assert_eq!(me.files, kids.items.iter().map(|n| if n.is_dir { n.files } else { 1 }).sum::<u64>(), "{}", me.name);
        assert_eq!(me.dirs, kids.items.iter().map(|n| if n.is_dir { n.dirs + 1 } else { 0 }).sum::<u64>(), "{}", me.name);
    }
    for n in &kids.items {
        visible(snap, n.id, out);
    }
}

fn find(snap: &mut Snapshot, folder: &str, name: &str) -> i64 {
    let p = snap.find_path(folder).unwrap();
    snap.children(p).items.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}")).id
}

#[test]
fn exclude_removes_entries_from_all_views() {
    let (mut snap, dir) = sample().open();
    let check = |snap: &mut Snapshot, gone: &[&str], alloc: u64| {
        let mut names = Vec::new();
        visible(snap, 0, &mut names);
        for g in gone {
            assert!(!names.iter().any(|n| n == g), "{g} is still there");
        }
        assert_eq!(snap.node(0).unwrap().alloc, alloc);
        // the types and the tiles come from different sources than the lists
        let index = load_types(snap);
        assert_eq!(index.stats(0).iter().map(|s| s.alloc).sum::<u64>(), alloc);
        let tiles = treemap::layout(snap, 0, Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 500.0)), treemap::Look { names: true, types: None });
        assert_eq!(tiles.iter().filter(|t| t.depth == 0).map(|t| t.alloc).sum::<u64>(), alloc);
        assert!(!tiles.iter().any(|t| gone.contains(&t.label.as_str())));
        assert_eq!(sunburst::layout(snap, 0).iter().any(|s| gone.contains(&s.label.as_str())), false);
        let excluded = snap.excluded().iter().map(|x| (x.id, x.path.clone())).collect();
        let kind = crate::search::Kind::All;
        let p = crate::search::Params { text: "*".into(), regex: false, kind, under: None, excluded, min_bytes: 0, limit: 5000 };
        let mut hits: Vec<_> = crate::search::run(snap.db.clone(), None, p).unwrap().items.into_iter().map(|x| x.0.name).collect();
        hits.sort();
        names.sort();
        assert_eq!(hits, names);
    };
    let all = snap.node(0).unwrap().alloc;
    check(&mut snap, &[], all);

    // a file, before and after the types are loaded
    let mp4 = find(&mut snap, "C:\\Users\\anna\\Videos", "holiday.mp4");
    snap.exclude(mp4);
    check(&mut snap, &["holiday.mp4"], all - 18 * GB);
    // a folder next to it, and the additional name of a hardlink, which takes no space
    let app = find(&mut snap, "C:\\Users\\anna", "AppData");
    let link = find(&mut snap, "C:\\Windows\\WinSxS", "shell32-link.dll");
    snap.exclude(app);
    snap.exclude(link);
    check(&mut snap, &["holiday.mp4", "AppData", "cache.bin", "index.db", "shell32-link.dll"], all - 30 * GB);
    assert!(snap.is_excluded(app) && !snap.is_excluded(0));

    // the folder above replaces both
    let anna = find(&mut snap, "C:\\Users", "anna");
    snap.exclude(anna);
    assert_eq!(snap.excluded().iter().map(|x| (x.name.as_str(), x.alloc)).collect::<Vec<_>>(), [("shell32-link.dll", 0), ("anna", 36 * GB)]);
    assert!(snap.is_excluded(mp4));
    snap.exclude(mp4);
    assert_eq!(snap.excluded().len(), 2, "already hidden");
    check(&mut snap, &["anna", "holiday.mp4"], all - 36 * GB);

    // a rescan changes the ids
    let windows = snap.find_path("C:\\Windows").unwrap();
    let mut t = Tree::new("C:\\Windows");
    let sxs = t.dir(0, "WinSxS");
    t.file(sxs, "new.dll", GB);
    t.file(sxs, "shell32-link.dll", 4 * GB);
    let db = dir.path().join("synthetic.db");
    rustreesize::db::patch(&db, windows, Some((&t.0, &rustreesize::db::aggregate(&t.0)))).unwrap();
    snap.invalidate();
    assert_eq!(snap.excluded().len(), 2);
    let rescanned = all - 12 * GB + 5 * GB;
    check(&mut snap, &["anna", "shell32-link.dll"], rescanned - 40 * GB);

    let anna = snap.excluded().iter().position(|x| x.name == "anna").unwrap();
    snap.include(anna);
    check(&mut snap, &["shell32-link.dll"], rescanned - 4 * GB);
    snap.include_all();
    check(&mut snap, &[], rescanned);
}

#[test]
fn exclude_menu_and_bar() {
    let _look = set_look("hazelnut", "en");
    let (snap, _dir) = sample().open();
    let mut h = Harness::builder().with_size([700.0, 420.0]).build_state(
        |ctx, snap: &mut Snapshot| {
            egui::TopBottomPanel::bottom("bar").show(ctx, |ui| match crate::excludebar::show(ui, snap.excluded()) {
                Some(crate::excludebar::Action::Show(i)) => snap.include(i),
                Some(crate::excludebar::Action::ShowAll) => snap.include_all(),
                None => {}
            });
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut m = menu::Ctx { busy: false, collected: Default::default(), out: Vec::new() };
                explorer::table(ui, snap, &mut explorer::State::default(), 0, &mut m);
                for c in m.out {
                    if let menu::Cmd::Exclude(id) = c {
                        snap.exclude(id);
                    }
                }
            });
        },
        snap,
    );
    palette::apply(&h.ctx);
    h.run();
    for name in ["🗋 pagefile.sys", "🗀 Windows"] {
        h.get_by_label(name).hover();
        h.run();
        let pos = h.ctx.input(|i| i.pointer.latest_pos()).unwrap();
        for pressed in [true, false] {
            h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run();
        h.get_by_label("🚫  Hide").simulate_click();
        h.run();
        assert!(h.query_by_label(name).is_none(), "{name}");
    }
    h.input_mut().events.push(Event::PointerGone);
    h.run();
    check(&mut h, "exclude/bar");
    // the last one is the first in the bar
    h.query_all_by_label("✖").next().unwrap().simulate_click();
    h.run();
    h.get_by_label("🗀 Windows");
    assert!(h.query_by_label("🗋 pagefile.sys").is_none());
    h.get_by_label("Show all").simulate_click();
    h.run();
    h.get_by_label("🗋 pagefile.sys");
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
