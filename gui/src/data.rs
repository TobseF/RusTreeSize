//! Read access to a rustreesize snapshot with cache (children are loaded on demand).

use crate::names::{Foreground, Names};
use crate::typeindex::Types;
use rusqlite::{Connection, OptionalExtension};
use rustreesize::archive::{self, Db};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Maximum number of directly loaded children per folder; the rest is summarized.
pub const MAX_CHILDREN: usize = 3000;

#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub parent: Option<i64>,
    pub name: String,
    pub is_dir: bool,
    pub alloc: u64,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub mtime: i64,
    pub newest: i64,
    pub path: Option<String>,
    pub links: u32,
    /// additional hardlink name: space is counted under another name
    pub dup: bool,
    /// Windows file attributes
    pub attrs: u32,
}

impl Node {
    /// "hidden" attribute
    pub fn hidden(&self) -> bool {
        self.attrs & 0x2 != 0
    }

    pub fn changed(&self) -> i64 {
        if self.is_dir {
            self.newest
        } else {
            self.mtime
        }
    }
}

pub struct Children {
    /// sorted by size descending, including hardlink duplicates
    pub items: Vec<Node>,
    /// total number of direct children
    pub total: usize,
    /// space of the children not loaded
    pub rest_alloc: u64,
    pub rest_count: usize,
}

impl Children {
    /// children that actually occupy space (without hardlink duplicates)
    pub fn counted(&self) -> impl Iterator<Item = &Node> {
        self.items.iter().filter(|n| !n.dup)
    }
}

/// A file or folder the user has hidden in the program (not the "hidden" attribute)
#[derive(Clone, Debug)]
pub struct Excluded {
    pub id: i64,
    pub name: String,
    pub path: String,
    /// space that is missing in the totals
    pub alloc: u64,
    /// path of the parent folder; only folders can be found by their path
    parent: String,
}

/// What excluded entries take away from the totals of a folder above them
#[derive(Default)]
struct Minus {
    alloc: u64,
    size: u64,
    files: u64,
    dirs: u64,
}

pub struct Snapshot {
    conn: Connection,
    /// opened database, for further connections
    pub db: Db,
    /// file chosen by the user (.trsnp, .db, .db.zst, .zip)
    pub source: PathBuf,
    pub meta: Vec<(String, String)>,
    nodes: HashMap<i64, Node>,
    kids: HashMap<i64, Rc<Children>>,
    /// for a fast search
    pub names: Names,
    /// file types of every folder
    pub types: Types,
    excluded: Vec<Excluded>,
    minus: HashMap<i64, Minus>,
}

const COLS: &str = "id, parent, name, is_dir, alloc, size, files, dirs, mtime, newest, path, links, dup, attrs";

pub fn row(r: &rusqlite::Row) -> rusqlite::Result<Node> {
    Ok(Node {
        id: r.get(0)?,
        parent: r.get(1)?,
        name: r.get(2)?,
        is_dir: r.get::<_, i64>(3)? != 0,
        alloc: r.get::<_, i64>(4)?.max(0) as u64,
        size: r.get::<_, i64>(5)?.max(0) as u64,
        files: r.get::<_, i64>(6)?.max(0) as u64,
        dirs: r.get::<_, i64>(7)?.max(0) as u64,
        mtime: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
        newest: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
        path: r.get(10)?,
        links: r.get::<_, i64>(11)?.max(1) as u32,
        dup: r.get::<_, i64>(12)? != 0,
        attrs: r.get::<_, Option<i64>>(13)?.unwrap_or(0) as u32,
    })
}

impl Snapshot {
    /// Opens a snapshot. If `archive::ready` finds no database, it must be unpacked first (`archive::materialize`).
    pub fn open(source: &Path, disk_cache: bool) -> Result<Self, String> {
        let db = archive::ready(source, disk_cache)
            .ok_or_else(|| format!("{}: {}", source.display(), rustreesize::tr!("noch nicht entpackt", "not unpacked yet")))?;
        let conn = db.open().map_err(|e| format!("{}: {e}", source.display()))?;
        // check that this is a snapshot with hardlink columns
        conn.query_row("SELECT links, dup FROM entries WHERE id=0", [], |_| Ok(()))
            .map_err(|e| rustreesize::trf!("Kein gültiger rustreesize-Snapshot (bitte neu scannen): {e}", "Not a valid rustreesize snapshot (please rescan): {e}"))?;
        let mut meta = Vec::new();
        if let Ok(mut st) = conn.prepare("SELECT key, value FROM meta ORDER BY rowid") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                meta = rows.flatten().collect();
            }
        }
        Ok(Snapshot { conn, db, source: source.to_path_buf(), meta, nodes: HashMap::new(), kids: HashMap::new(), names: Names::Off, types: Types::Off, excluded: Vec::new(), minus: HashMap::new() })
    }

    /// Drop all caches after changes to the database (rescan, delete)
    pub fn invalidate(&mut self) {
        self.nodes.clear();
        self.kids.clear();
        self.names = Names::Off;
        self.types = Types::Off;
        if let Ok(mut st) = self.conn.prepare("SELECT key, value FROM meta ORDER BY rowid") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                self.meta = rows.flatten().collect();
            }
        }
        // a rescan gives the entries new ids
        let old = std::mem::take(&mut self.excluded);
        self.exclude_again(&old);
    }

    // ---------- Hiding entries ----------
    // Done here, so that every view gets the same entries and totals.

    pub fn excluded(&self) -> &[Excluded] {
        &self.excluded
    }

    /// Hides an entry with everything below it
    pub fn exclude(&mut self, id: i64) {
        if self.is_excluded(id) {
            return;
        }
        let Some(n) = self.raw_node(id) else { return };
        let Some(p) = n.parent else { return };
        let (parent, path) = (self.full_path(p), self.full_path(id));
        let mut list = std::mem::take(&mut self.excluded);
        // what is below it is hidden with it now
        list.retain(|x| !self.ancestors(x.id).contains(&id));
        list.push(Excluded { id, name: n.name, path, alloc: if n.dup { 0 } else { n.alloc }, parent });
        self.set_excluded(list);
    }

    /// Shows an entry again (index in `excluded`)
    pub fn include(&mut self, i: usize) {
        let mut list = std::mem::take(&mut self.excluded);
        list.remove(i);
        self.set_excluded(list);
    }

    pub fn include_all(&mut self) {
        self.set_excluded(Vec::new());
    }

    /// Hides the same paths as in another state of the snapshot, as far as they still exist
    pub fn exclude_again(&mut self, old: &[Excluded]) {
        let mut list = Vec::new();
        for x in old {
            let Some(parent) = self.find_path(&x.parent) else { continue };
            let id = self.conn.query_row("SELECT id FROM entries WHERE parent=?1 AND name=?2", rusqlite::params![parent, x.name], |r| r.get(0));
            let Some(n) = id.ok().and_then(|id| self.raw_node(id)) else { continue };
            list.push(Excluded { id: n.id, alloc: if n.dup { 0 } else { n.alloc }, ..x.clone() });
        }
        self.set_excluded(list);
    }

    fn set_excluded(&mut self, list: Vec<Excluded>) {
        self.minus.clear();
        for x in &list {
            let Some(n) = self.raw_node(x.id) else { continue };
            for a in self.ancestors(x.id).into_iter().filter(|a| *a != x.id) {
                let m = self.minus.entry(a).or_default();
                if !n.dup {
                    m.alloc += n.alloc;
                    m.size += n.size;
                }
                m.files += if n.is_dir { n.files } else { 1 };
                m.dirs += if n.is_dir { n.dirs + 1 } else { 0 };
            }
        }
        self.excluded = list;
        self.nodes.clear();
        self.kids.clear();
        self.exclude_types();
    }

    fn exclude_types(&mut self) {
        let Some(index) = self.types.ready().cloned() else { return };
        let list: Vec<Node> = self.excluded.iter().map(|x| x.id).collect::<Vec<_>>().into_iter().filter_map(|id| self.raw_node(id)).collect();
        index.exclude(&list);
    }

    /// Is the entry or a folder above it hidden by the user?
    pub fn is_excluded(&mut self, id: i64) -> bool {
        if self.excluded.is_empty() {
            return false;
        }
        let ids: HashSet<i64> = self.excluded.iter().map(|x| x.id).collect();
        self.ancestors(id).iter().any(|a| ids.contains(a))
    }

    /// Takes hidden entries out of the totals of a folder
    pub fn adjust(&self, n: &mut Node) {
        if let Some(m) = self.minus.get(&n.id) {
            n.alloc = n.alloc.saturating_sub(m.alloc);
            n.size = n.size.saturating_sub(m.size);
            n.files = n.files.saturating_sub(m.files);
            n.dirs = n.dirs.saturating_sub(m.dirs);
        }
    }

    /// Entry as in the database, with everything that is hidden
    pub fn raw_node(&self, id: i64) -> Option<Node> {
        let _first = Foreground::begin();
        self.conn.query_row(&format!("SELECT {COLS} FROM entries WHERE id=?1"), [id], row).optional().ok().flatten()
    }

    /// Loads or drops the names for the search, see [`Names::update`]
    pub fn update_names(&mut self, wanted: bool) {
        self.names.update(&self.db, wanted);
    }

    /// Starts or finishes loading the file types, see [`Types::load`]
    pub fn load_types(&mut self) {
        let before = self.types.ready().is_some();
        self.types.load(&self.db);
        if !before {
            self.exclude_types();
        }
    }

    /// Folder ID for a path (exact match, otherwise case insensitive)
    pub fn find_path(&self, p: &str) -> Option<i64> {
        self.conn
            .query_row("SELECT id FROM entries WHERE path=?1", [p], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .or_else(|| {
                self.conn
                    .query_row("SELECT id FROM entries WHERE path IS NOT NULL AND path=?1 COLLATE NOCASE", [p], |r| r.get(0))
                    .optional()
                    .ok()
                    .flatten()
            })
    }

    /// Scanned base path (newer snapshots: "basis", older ones: "root")
    pub fn basis(&self) -> Option<String> {
        self.meta("basis").or_else(|| self.meta("root")).map(|s| s.to_string())
    }

    pub fn meta(&self, key: &str) -> Option<&str> {
        self.meta.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn node(&mut self, id: i64) -> Option<Node> {
        if let Some(n) = self.nodes.get(&id) {
            return Some(n.clone());
        }
        let mut n = self.raw_node(id)?;
        self.adjust(&mut n);
        self.nodes.insert(id, n.clone());
        Some(n)
    }

    pub fn children(&mut self, id: i64) -> Rc<Children> {
        if let Some(c) = self.kids.get(&id) {
            return c.clone();
        }
        let _first = Foreground::begin();
        let parent_alloc = self.node(id).map(|n| n.alloc).unwrap_or(0);
        let mut items: Vec<Node> = Vec::new();
        if let Ok(mut st) = self
            .conn
            .prepare_cached(&format!("SELECT {COLS} FROM entries WHERE parent=?1 ORDER BY alloc DESC LIMIT ?2"))
        {
            if let Ok(rows) = st.query_map(rusqlite::params![id, MAX_CHILDREN as i64], row) {
                items = rows.flatten().collect();
            }
        }
        let mut total = if items.len() < MAX_CHILDREN {
            items.len()
        } else {
            self.conn
                .query_row("SELECT COUNT(*) FROM entries WHERE parent=?1", [id], |r| r.get::<_, i64>(0))
                .unwrap_or(0) as usize
        };
        if !self.excluded.is_empty() {
            let ids: HashSet<i64> = self.excluded.iter().map(|x| x.id).collect();
            items.retain(|n| !ids.contains(&n.id));
            total -= ids.iter().filter(|x| self.node(**x).is_some_and(|n| n.parent == Some(id))).count();
            items.iter_mut().for_each(|n| self.adjust(n));
            items.sort_by(|a, b| b.alloc.cmp(&a.alloc));
        }
        let shown: u64 = items.iter().filter(|n| !n.dup).map(|n| n.alloc).sum();
        for n in &items {
            self.nodes.entry(n.id).or_insert_with(|| n.clone());
        }
        let c = Rc::new(Children {
            rest_alloc: parent_alloc.saturating_sub(shown),
            rest_count: total - items.len(),
            items,
            total,
        });
        self.kids.insert(id, c.clone());
        c
    }

    /// Full path of an entry
    pub fn full_path(&mut self, id: i64) -> String {
        let Some(n) = self.node(id) else { return String::new() };
        if let Some(p) = n.path {
            return p;
        }
        let pp = n.parent.map(|p| self.full_path(p)).unwrap_or_default();
        rustreesize::util::join(&pp, &n.name)
    }

    /// Ancestors from the root up to and including id
    pub fn ancestors(&mut self, id: i64) -> Vec<i64> {
        let mut v = vec![id];
        let mut cur = id;
        while let Some(p) = self.node(cur).and_then(|n| n.parent) {
            v.push(p);
            cur = p;
            if v.len() > 4096 {
                break;
            }
        }
        v.reverse();
        v
    }
}

/// All snapshots (.trsnp, .db, .db.zst, .zip) in the configured folder and the usual places, newest first
pub fn find_snapshots(snapshot_dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![snapshot_dir.to_path_buf(), PathBuf::from("snapshots")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("snapshots"));
            if let Some(dd) = d.parent() {
                dirs.push(dd.join("snapshots"));
                if let Some(ddd) = dd.parent() {
                    dirs.push(ddd.join("snapshots"));
                }
            }
        }
    }
    let mut out: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in dirs {
        for (t, p) in archive::list_dir(&d) {
            let canon = std::fs::canonicalize(&p).unwrap_or(p.clone());
            if seen.insert(canon) {
                out.push((t, p));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, p)| p).collect()
}

pub fn human(b: u64) -> String {
    const U: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", U[i])
    } else if rustreesize::i18n::is_de() {
        format!("{v:.1} {}", U[i]).replacen('.', ",", 1)
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn thousands(n: u64) -> String {
    rustreesize::util::thousands(n)
}

pub fn date(unix: i64) -> String {
    if unix <= 0 || unix > 4_102_444_800 {
        return "-".into();
    }
    let z = unix.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    if rustreesize::i18n::is_de() {
        format!("{d:02}.{m:02}.{y:04}")
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}
