//! Search for file and folder names in the snapshot (runs in its own thread).
//! With the names in RAM (`names.rs`) only the hits are read from the database, otherwise all of it.
//! Both ways use the same `matcher`, so they find the same entries.

use crate::data::{self, Node};
use crate::names::{self, Foreground, NameIndex};
use eframe::egui;
use regex::{Regex, RegexBuilder};
use rusqlite::{functions::FunctionFlags, types::Value, Connection};
use rustreesize::archive::Db;
use rustreesize::{tr, trf};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Kind {
    #[default]
    All,
    Files,
    Dirs,
}

/// What the user can set in the search view, apart from the text
#[derive(Default)]
pub struct Options {
    pub kind: Kind,
    /// only below the current folder
    pub here: bool,
    pub min_mb: f64,
    /// the text is a regular expression
    pub regex: bool,
}

impl Options {
    /// Returns (was "Search" clicked, was a filter changed). `here` is the path of the current folder.
    pub fn ui(&mut self, ui: &mut egui::Ui, here: &str, busy: bool) -> (bool, bool) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Typ:", "Type:"));
            let mut changed = ui.selectable_value(&mut self.kind, Kind::All, tr!("Alle", "All")).changed();
            changed |= ui.selectable_value(&mut self.kind, Kind::Files, tr!("Dateien", "Files")).changed();
            changed |= ui.selectable_value(&mut self.kind, Kind::Dirs, tr!("Ordner", "Folders")).changed();
            ui.separator();
            changed |= ui.checkbox(&mut self.here, tr!("nur im aktuellen Ordner", "only in current folder")).on_hover_text(here).changed();
            ui.separator();
            ui.label(tr!("min. Größe:", "min. size:"));
            let size = ui.add(egui::DragValue::new(&mut self.min_mb).range(0.0..=10_000_000.0).speed(10.0).suffix(" MB"));
            // while dragging wait for the release, otherwise every step starts a search
            changed |= size.drag_stopped() || (size.changed() && !size.dragged());
            ui.separator();
            let regex = ui.checkbox(&mut self.regex, "Regex").on_hover_text(tr!(
                "Der Suchtext ist ein regulärer Ausdruck, z. B. ^IMG_\\d{4}\\.jpe?g$",
                "The search text is a regular expression, e.g. ^IMG_\\d{4}\\.jpe?g$"
            ));
            changed |= regex.changed();
            ui.separator();
            let clicked = ui.add_enabled(!busy, egui::Button::new(tr!("Suchen", "Search"))).clicked();
            ui.weak(if self.regex {
                tr!("^ und $ für Anfang und Ende, sonst „enthält“", "^ and $ for start and end, otherwise “contains”")
            } else {
                tr!("* und ? als Platzhalter, sonst „enthält“", "* and ? as wildcards, otherwise “contains”")
            });
            (clicked, changed)
        })
        .inner
    }
}

/// The search field. With `needs_enter` it shows an Enter symbol at its end: the text is not searched yet.
pub fn field(ui: &mut egui::Ui, text: &mut String, searched: &str, live: bool) -> egui::Response {
    let te = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(tr!("Dateien/Ordner suchen … (Strg+F)", "Search files/folders … (Ctrl+F)"))
            .desired_width(220.0)
            // room for the symbol, always, so the width does not change
            .margin(egui::Margin { left: 4, right: 20, top: 2, bottom: 2 }),
    );
    if !live && !text.trim().is_empty() && text != searched {
        let rect = egui::Rect::from_min_max(egui::pos2(te.rect.right() - 20.0, te.rect.top()), te.rect.max);
        // drawn, because the fonts have no Enter symbol
        let stroke = egui::Stroke::new(1.3, ui.visuals().weak_text_color());
        let p = |x: f32, y: f32| rect.center() + egui::vec2(x, y);
        ui.painter().line(vec![p(5.0, -4.0), p(5.0, 2.0), p(-5.0, 2.0)], stroke);
        ui.painter().line(vec![p(-2.0, -1.0), p(-5.0, 2.0), p(-2.0, 5.0)], stroke);
        let hint = tr!("Enter drücken, um zu suchen", "Press Enter to search");
        let icon = ui.interact(rect, te.id.with("enter"), egui::Sense::hover());
        icon.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, hint));
        icon.on_hover_text(hint);
    }
    te
}

#[derive(Clone)]
pub struct Params {
    pub text: String,
    pub regex: bool,
    pub kind: Kind,
    /// only below this folder (id and path from the snapshot)
    pub under: Option<(i64, String)>,
    /// hidden by the user (id and path), with everything below
    pub excluded: Vec<(i64, String)>,
    pub min_bytes: u64,
    pub limit: usize,
}

pub struct Results {
    pub items: Vec<(Node, Option<String>)>,
    pub truncated: bool,
    pub secs: f64,
    pub params: Params,
}

/// Search text -> expression, ignoring case. `*` and `?` are wildcards for the whole name;
/// without wildcards it searches "contains".
fn matcher(text: &str, regex: bool) -> Result<Regex, String> {
    let t = text.trim();
    let pattern = if regex {
        text.to_string()
    } else if t.contains(['*', '?']) {
        let body: String = t
            .chars()
            .map(|c| match c {
                '*' => ".*".to_string(),
                '?' => ".".to_string(),
                c => regex::escape(c.encode_utf8(&mut [0; 4])),
            })
            .collect();
        format!("(?s)^{body}$")
    } else {
        regex::escape(t)
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .map_err(|e| trf!("Ungültiger regulärer Ausdruck: {e}", "Invalid regular expression: {e}"))
}

/// Entry with its full path; `p` is its parent folder
const SELECT: &str = "SELECT e.id, e.parent, e.name, e.is_dir, e.alloc, e.size, e.files, e.dirs, e.mtime, e.newest, e.path, e.links, e.dup, e.attrs,
                CASE WHEN e.path IS NOT NULL THEN e.path
                     WHEN substr(p.path, -1) IN ('\\', '/') THEN p.path || e.name
                     WHEN substr(p.path, 1, 1) = '/' THEN p.path || '/' || e.name
                     ELSE p.path || '\\' || e.name END
         FROM entries e LEFT JOIN entries p ON p.id = e.parent";

fn hit(r: &rusqlite::Row) -> rusqlite::Result<(Node, Option<String>)> {
    Ok((data::row(r)?, r.get(14)?))
}

/// Searches the database `db`, faster if its `names` are in RAM
pub fn run(db: Db, names: Option<Arc<NameIndex>>, p: Params) -> Result<Results, String> {
    let t0 = Instant::now();
    let re = matcher(&p.text, p.regex)?;
    let _first = Foreground::begin();
    let c = db.open().map_err(|e| e.to_string())?;
    let mut items = match names {
        Some(n) => in_ram(&c, &n, &re, &p),
        None => in_db(&c, re, &p),
    }
    .map_err(|e| e.to_string())?;
    let truncated = items.len() > p.limit;
    items.truncate(p.limit);
    Ok(Results { items, truncated, secs: t0.elapsed().as_secs_f64(), params: p })
}

fn in_ram(c: &Connection, names: &NameIndex, re: &Regex, p: &Params) -> rusqlite::Result<Vec<(Node, Option<String>)>> {
    let filter = names::Filter {
        dirs: match p.kind {
            Kind::All => None,
            Kind::Files => Some(false),
            Kind::Dirs => Some(true),
        },
        min_bytes: p.min_bytes,
        under: p.under.as_ref().map(|u| u.0),
        excluded: p.excluded.iter().map(|x| x.0).collect(),
    };
    let ids = names.search(re, &filter, p.limit + 1);
    // read them in the order of the file, neighbours are often in the same page
    let mut order: Vec<usize> = (0..ids.len()).collect();
    order.sort_unstable_by_key(|&i| ids[i]);
    // One transaction for all: otherwise SQLite locks the file for every single hit, which takes
    // longer than the whole search.
    let tx = c.unchecked_transaction()?;
    let mut st = tx.prepare(&format!("{SELECT} WHERE e.id = ?1"))?;
    let mut items = Vec::with_capacity(ids.len());
    for i in order {
        items.push((i, st.query_row([ids[i]], hit)?));
    }
    items.sort_unstable_by_key(|x| x.0);
    Ok(items.into_iter().map(|x| x.1).collect())
}

/// The paths below a folder are from "folder\" up to the character right after the separator.
fn range_below(folder: &str) -> (String, String) {
    let sep = rustreesize::util::sep_of(folder);
    let base = folder.trim_end_matches(sep);
    (format!("{base}{sep}"), format!("{base}{}", char::from(sep as u8 + 1)))
}

fn in_db(c: &Connection, re: Regex, p: &Params) -> rusqlite::Result<Vec<(Node, Option<String>)>> {
    c.create_scalar_function("matches", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, move |x| {
        Ok(re.is_match(x.get_raw(0).as_str()?))
    })?;
    let mut excluded: HashSet<i64> = p.excluded.iter().map(|x| x.0).collect();
    for (_, path) in &p.excluded {
        let (from, to) = range_below(path);
        let mut st = c.prepare_cached("SELECT id FROM entries WHERE path >= ?1 AND path < ?2")?;
        let ids = st.query_map([from, to], |r| r.get(0))?.collect::<Result<Vec<i64>, _>>()?;
        excluded.extend(ids);
    }
    let any = !excluded.is_empty();
    c.create_scalar_function("excluded", 2, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, move |x| {
        Ok(excluded.contains(&x.get(0)?) || x.get::<Option<i64>>(1)?.is_some_and(|p| excluded.contains(&p)))
    })?;
    let mut args: Vec<Value> = Vec::new();
    let mut sql = format!("{SELECT} WHERE matches(e.name)");
    if any {
        sql += " AND NOT excluded(e.id, e.parent)";
    }
    match p.kind {
        Kind::Files => sql += " AND e.is_dir = 0",
        Kind::Dirs => sql += " AND e.is_dir = 1",
        Kind::All => {}
    }
    if p.min_bytes > 0 {
        args.push(Value::Integer(p.min_bytes as i64));
        sql += &format!(" AND e.alloc >= ?{}", args.len());
    }
    if let Some((_, u)) = &p.under {
        let (from, to) = range_below(u);
        args.push(Value::Text(u.clone()));
        args.push(Value::Text(from));
        args.push(Value::Text(to));
        let k = args.len();
        sql += &format!(
            " AND e.parent IN (SELECT id FROM entries WHERE path = ?{} OR (path >= ?{} AND path < ?{}))",
            k - 2,
            k - 1,
            k
        );
    }
    sql += &format!(" ORDER BY e.alloc DESC, e.id LIMIT {}", p.limit + 1);
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(args.iter()), hit)?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Names;
    use rustreesize::scan::Rec;
    use std::path::{Path, PathBuf};

    const DIR: u32 = 0x10;

    fn rec(id: u32, parent: u32, name: &str, attrs: u32, size: u64) -> Rec {
        Rec { id, parent, name: name.into(), is_dir: attrs & DIR != 0, size, alloc: size, mtime: 0, attrs, fid: 0 }
    }

    fn snapshot() -> (PathBuf, tempfile::TempDir) {
        let recs = [
            rec(0, 0, "C:\\", DIR, 0),
            rec(1, 0, "Photos", DIR, 0),
            rec(2, 0, "Photos of Anna", DIR, 0),
            rec(3, 1, "IMG_0001.JPG", 0, 5 << 20),
            rec(4, 1, "IMG_0002.jpeg", 0, 4 << 20),
            rec(5, 1, "my IMG_0003.jpg", 0, 3 << 20),
            rec(6, 2, "IMG_0004.jpg", 0, 2 << 20),
            rec(7, 2, "Übung (100%).txt", 0, 1 << 20),
            rec(8, 1, "2024", DIR, 0),
            rec(9, 8, "a.b", 0, 10),
            rec(10, 8, "axb", 0, 10),
        ];
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("search.db");
        rustreesize::db::write(&db, &recs, &rustreesize::db::aggregate(&recs), &[]).unwrap();
        (db, dir)
    }

    fn load(db: &Db) -> Arc<NameIndex> {
        let mut n = Names::default();
        loop {
            n.update(db, true);
            if let Some(x) = n.ready() {
                return x;
            }
            assert!(n.loading(), "names could not be loaded");
            std::thread::yield_now();
        }
    }

    fn all(text: &str) -> Params {
        Params { text: text.into(), regex: false, kind: Kind::All, under: None, excluded: vec![], min_bytes: 0, limit: 100 }
    }

    /// Searches all ways (names in RAM or not, compressed or not), which have to agree, and returns the names
    fn find(db: &Path, p: Params) -> Vec<String> {
        let search = |db: &Db, names| {
            let r = run(db.clone(), names, p.clone()).unwrap();
            (r.items.into_iter().map(|(n, path)| (n.name, path)).collect::<Vec<_>>(), r.truncated)
        };
        let packed = db.with_extension("trsnp");
        rustreesize::archive::compress(db, &packed, &|_, _| {}).unwrap();
        let packed = rustreesize::archive::ready(&packed, false).unwrap();
        assert!(matches!(packed, Db::Blocks(_)));
        let db = Db::File(db.to_path_buf());
        let a = search(&db, None);
        assert_eq!(a, search(&db, Some(load(&db))), "database and RAM differ");
        assert_eq!(a, search(&packed, None), "compressed database differs");
        assert_eq!(a, search(&packed, Some(load(&packed))), "names of the compressed database differ");
        a.0.into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn text_and_wildcards() {
        let (db, _dir) = snapshot();
        assert_eq!(find(&db, all("img_")), ["IMG_0001.JPG", "IMG_0002.jpeg", "my IMG_0003.jpg", "IMG_0004.jpg"]);
        assert_eq!(find(&db, all("img*.jpg")), ["IMG_0001.JPG", "IMG_0004.jpg"]);
        assert_eq!(find(&db, all("IMG_000?.jpg")), ["IMG_0001.JPG", "IMG_0004.jpg"]);
        assert_eq!(find(&db, all("a.b")), ["a.b"], "a dot is no wildcard");
        assert_eq!(find(&db, all("übung (100%)")), ["Übung (100%).txt"]);
        assert!(find(&db, all("nothing")).is_empty());
    }

    #[test]
    fn regular_expressions() {
        let (db, _dir) = snapshot();
        let re = |t: &str| Params { regex: true, ..all(t) };
        assert_eq!(find(&db, re(r"^img_\d{4}\.jpe?g$")), ["IMG_0001.JPG", "IMG_0002.jpeg", "IMG_0004.jpg"]);
        assert_eq!(find(&db, re(r"^a[^b]b$")), ["a.b", "axb"]);
        // must not match across two names
        assert!(find(&db, re(r"JPG[^x]*IMG")).is_empty());
        let db = Db::File(db);
        for names in [None, Some(load(&db))] {
            let e = run(db.clone(), names, re("(")).err().expect("invalid expression");
            assert!(e.contains("unclosed group"), "{e}");
        }
    }

    #[test]
    fn filters() {
        let (db, _dir) = snapshot();
        assert_eq!(find(&db, Params { kind: Kind::Dirs, ..all("photos") }), ["Photos", "Photos of Anna"]);
        assert!(find(&db, Params { kind: Kind::Files, ..all("photos") }).is_empty());
        assert_eq!(find(&db, Params { min_bytes: 4 << 20, kind: Kind::Files, ..all("img") }), ["IMG_0001.JPG", "IMG_0002.jpeg"]);
        let photos = Some((1, "C:\\Photos".to_string()));
        assert_eq!(
            find(&db, Params { under: photos.clone(), ..all("*") }),
            ["IMG_0001.JPG", "IMG_0002.jpeg", "my IMG_0003.jpg", "2024", "a.b", "axb"],
            "without the folder itself and the one with a similar name"
        );
        let excluded = vec![(2, "C:\\Photos of Anna".to_string()), (8, "C:\\Photos\\2024".into()), (3, "C:\\Photos\\IMG_0001.JPG".into())];
        assert_eq!(find(&db, Params { excluded, ..all("*") }), ["C:\\", "Photos", "IMG_0002.jpeg", "my IMG_0003.jpg"]);
        assert_eq!(find(&db, Params { limit: 2, ..all("img") }), ["IMG_0001.JPG", "IMG_0002.jpeg"]);
    }

    /// A rescan gives the entries of the folder new ids, a deletion leaves gaps.
    #[test]
    fn after_changes_of_the_snapshot() {
        let (db, _dir) = snapshot();
        let recs = [rec(0, 0, "C:\\Photos", DIR, 0), rec(1, 0, "sub", DIR, 0), rec(2, 1, "IMG_0009.jpg", 0, 9 << 20)];
        rustreesize::db::patch(&db, 1, Some((&recs, &rustreesize::db::aggregate(&recs)))).unwrap();
        rustreesize::db::patch(&db, 7, None).unwrap();
        assert_eq!(find(&db, all("img")), ["IMG_0009.jpg", "IMG_0004.jpg"]);
        assert_eq!(find(&db, Params { under: Some((1, "C:\\Photos".into())), ..all("*") }), ["sub", "IMG_0009.jpg"]);
    }

    /// The file has to be free as soon as the names are dropped, or Windows cannot replace it.
    #[test]
    fn dropping_the_names_closes_the_file() {
        let (db, _dir) = snapshot();
        let mut n = Names::default();
        let f = Db::File(db.clone());
        n.update(&f, true);
        n.update(&f, false);
        assert!(!n.loading() && n.ready().is_none());
        std::fs::remove_file(&db).unwrap();
    }
}
