//! The queries of the GUI and the CLI (same SQL as gui/src/data.rs, names.rs, search.rs, src/query.rs)

use rusqlite::{Connection, OptionalExtension};
use std::hash::{DefaultHasher, Hash};

#[path = "../../../src/treemap.rs"]
mod treemap;

pub struct Node {
    id: i64,
    name: String,
    is_dir: bool,
    alloc: u64,
    dup: bool,
}

const COLS: &str = "id, parent, name, is_dir, alloc, size, files, dirs, mtime, newest, path, links, dup, attrs";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Node> {
    let _path: Option<String> = r.get(10)?;
    Ok(Node { id: r.get(0)?, name: r.get(2)?, is_dir: r.get(3)?, alloc: r.get::<_, i64>(4)?.max(0) as u64, dup: r.get(12)? })
}

fn children(c: &Connection, id: i64, h: &mut DefaultHasher) -> (Vec<Node>, u64) {
    let parent: u64 = c.query_row(&format!("SELECT {COLS} FROM entries WHERE id=?1"), [id], row).optional().unwrap().map_or(0, |n| n.alloc);
    let mut st = c.prepare_cached(&format!("SELECT {COLS} FROM entries WHERE parent=?1 ORDER BY alloc DESC LIMIT 3000")).unwrap();
    let v: Vec<Node> = st.query_map([id], row).unwrap().map(|r| r.unwrap()).collect();
    if v.len() == 3000 {
        c.query_row("SELECT COUNT(*) FROM entries WHERE parent=?1", [id], |r| r.get::<_, i64>(0)).unwrap().hash(h);
    }
    for n in &v {
        (n.id, &n.name, n.alloc).hash(h);
    }
    let shown: u64 = v.iter().filter(|n| !n.dup).map(|n| n.alloc).sum();
    (v, parent.saturating_sub(shown))
}

/// All database reads of the tile view for this folder. Returns the number of folders read.
pub fn tiles(c: &Connection, id: i64, rect: [f64; 4], depth: u32, h: &mut DefaultHasher) -> usize {
    let (kids, mut rest) = children(c, id, h);
    let total = kids.iter().filter(|n| !n.dup).map(|n| n.alloc).sum::<u64>() + rest;
    if total == 0 {
        return 1;
    }
    let scale = rect[2] * rect[3] / total as f64;
    let (mut keep, mut vals) = (Vec::new(), Vec::new());
    for n in kids.iter().filter(|n| !n.dup && n.alloc > 0) {
        if n.alloc as f64 * scale >= 30.0 {
            keep.push(n);
            vals.push(n.alloc as f64 * scale);
        } else {
            rest += n.alloc;
        }
    }
    if rest as f64 * scale >= 1.0 {
        vals.push(rest as f64 * scale);
    }
    let mut count = 1;
    for (n, r) in keep.iter().zip(treemap::squarify(&vals, rect)) {
        if n.is_dir && r[2] > 34.0 && r[3] > 26.0 && r[2] * r[3] >= 900.0 && depth < 14 {
            count += tiles(c, n.id, [r[0] + 2.0, r[1] + 16.0, r[2] - 4.0, r[3] - 18.0], depth + 1, h);
        }
    }
    count
}

/// Loading all names for the search (names.rs)
pub fn names(c: &Connection, h: &mut DefaultHasher) {
    let mut st = c.prepare("SELECT id, parent, name, is_dir, alloc FROM entries ORDER BY id").unwrap();
    let mut rows = st.query([]).unwrap();
    let (mut text, mut end, mut ids, mut parents, mut allocs, mut dirs) = (String::new(), vec![], vec![], vec![], vec![], vec![]);
    while let Some(r) = rows.next().unwrap() {
        ids.push(r.get::<_, u32>(0).unwrap());
        parents.push(r.get::<_, Option<u32>>(1).unwrap().unwrap_or(0));
        text.push_str(r.get_ref(2).unwrap().as_str().unwrap());
        end.push(text.len() as u32);
        dirs.push(r.get::<_, bool>(3).unwrap());
        allocs.push(r.get::<_, i64>(4).unwrap());
    }
    (text.len(), end.len(), ids.last(), parents.last(), allocs.iter().sum::<i64>(), dirs.last()).hash(h);
}

/// Reading search hits with their paths (search.rs)
pub fn hits(c: &Connection, ids: &[i64], h: &mut DefaultHasher) {
    let tx = c.unchecked_transaction().unwrap();
    let mut st = tx
        .prepare(
            "SELECT e.id, e.name, e.alloc, e.path, p.path FROM entries e LEFT JOIN entries p ON p.id = e.parent WHERE e.id = ?1",
        )
        .unwrap();
    for id in ids {
        st.query_row([id], |r| {
            (r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(4)?).hash(h);
            Ok(())
        })
        .unwrap();
    }
}

/// `rustreesize top`
pub fn top(c: &Connection, h: &mut DefaultHasher) {
    let mut st = c.prepare(&format!("SELECT {COLS} FROM entries WHERE is_dir=0 AND dup=0 ORDER BY alloc DESC LIMIT 50")).unwrap();
    st.query_map([], row).unwrap().for_each(|n| n.unwrap().id.hash(h));
}

/// `rustreesize ext`; `scan` keeps SQLite from using an index, so it reads the table in file order
pub fn ext(c: &Connection, scan: bool, h: &mut DefaultHasher) {
    let how = if scan { "NOT INDEXED" } else { "" };
    let sql = format!("SELECT COALESCE(ext,'(none)'), COUNT(*), SUM(alloc), SUM(size) FROM entries {how} WHERE is_dir=0 AND dup=0 GROUP BY ext ORDER BY 3 DESC LIMIT 30");
    let mut st = c.prepare(&sql).unwrap();
    st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(2)?))).unwrap().for_each(|x| x.unwrap().hash(h));
}
