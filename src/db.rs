//! Snapshot -> SQLite. Directories hold recursively summed values.

use crate::scan::Rec;
use rusqlite::{params, Connection};
use std::path::Path;

pub const SCHEMA: &str = r#"
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE entries(
    id      INTEGER PRIMARY KEY,
    parent  INTEGER,            -- NULL = scan root
    name    TEXT NOT NULL,
    is_dir  INTEGER NOT NULL,
    size    INTEGER NOT NULL,   -- "data": actual (logical) file size in bytes, folders recursive
    alloc   INTEGER NOT NULL,   -- "size": space used on disk in bytes, folders recursive
    files   INTEGER NOT NULL,   -- number of files (recursive)
    dirs    INTEGER NOT NULL,   -- number of subfolders (recursive)
    mtime   INTEGER,            -- last modification of the entry itself (Unix seconds, UTC)
    newest  INTEGER,            -- newest modification in the whole subtree
    ext     TEXT,               -- file extension, lowercase, without dot
    attrs   INTEGER,            -- Windows file attributes
    path    TEXT,               -- full path, folders only
    links   INTEGER NOT NULL,   -- number of names (hardlinks) of this file in the snapshot, 1 = normal
    dup     INTEGER NOT NULL    -- 1 = additional hardlink name: NOT counted in folder totals
);
"#;

pub struct Agg {
    pub size: Vec<u64>,
    pub alloc: Vec<u64>,
    pub files: Vec<u32>,
    pub dirs: Vec<u32>,
    pub newest: Vec<i64>,
    pub paths: Vec<Option<String>>,
    pub links: Vec<u32>,
    pub dup: Vec<bool>,
    /// Bytes (disk) that would have been counted twice without hardlink detection
    pub hardlink_saved: u64,
    pub hardlink_files: u64,
}

/// Sums children into parents. Precondition: recs[i].id == i and parent < id.
pub fn aggregate(recs: &[Rec]) -> Agg {
    let n = recs.len();
    for (i, r) in recs.iter().enumerate() {
        assert_eq!(r.id as usize, i, "IDs not contiguous");
    }
    // Hardlinks: same file ID = same data. The name with the smallest ID counts,
    // all others are marked as dup and not added to folder totals.
    let mut links = vec![1u32; n];
    let mut dup = vec![false; n];
    let (mut hardlink_saved, mut hardlink_files) = (0u64, 0u64);
    {
        let mut v: Vec<(u128, u32)> =
            recs.iter().filter(|r| !r.is_dir && r.fid != 0).map(|r| (r.fid, r.id)).collect();
        v.sort_unstable();
        let mut i = 0;
        while i < v.len() {
            let mut j = i + 1;
            while j < v.len() && v[j].0 == v[i].0 {
                j += 1;
            }
            let k = (j - i) as u32;
            if k > 1 {
                for (x, &(_, id)) in v[i..j].iter().enumerate() {
                    links[id as usize] = k;
                    if x > 0 {
                        dup[id as usize] = true;
                        hardlink_saved += recs[id as usize].alloc;
                        hardlink_files += 1;
                    }
                }
            }
            i = j;
        }
    }
    let mut size: Vec<u64> = recs.iter().map(|r| r.size).collect();
    let mut alloc: Vec<u64> = recs.iter().map(|r| r.alloc).collect();
    let mut files = vec![0u32; n];
    let mut dirs = vec![0u32; n];
    let mut newest: Vec<i64> = recs.iter().map(|r| r.mtime).collect();
    for i in (1..n).rev() {
        let p = recs[i].parent as usize;
        if !dup[i] {
            size[p] += size[i];
            alloc[p] += alloc[i];
        }
        if recs[i].is_dir {
            dirs[p] += 1 + dirs[i];
            files[p] += files[i];
        } else {
            files[p] += 1;
        }
        if newest[i] > newest[p] {
            newest[p] = newest[i];
        }
    }
    let mut paths: Vec<Option<String>> = vec![None; n];
    if n > 0 {
        paths[0] = Some(recs[0].name.to_string());
    }
    for i in 1..n {
        if recs[i].is_dir {
            let pp = paths[recs[i].parent as usize].as_deref().unwrap_or("");
            paths[i] = Some(crate::util::join(pp, &recs[i].name));
        }
    }
    Agg { size, alloc, files, dirs, newest, paths, links, dup, hardlink_saved, hardlink_files }
}

/// File extension as in the column `ext`
pub fn ext_of(name: &str) -> Option<String> {
    let pos = name.rfind('.')?;
    let e = &name[pos + 1..];
    if pos == 0 || e.is_empty() || e.len() > 16 || e.contains(' ') {
        return None;
    }
    Some(e.to_lowercase())
}

pub fn write(path: &Path, recs: &[Rec], agg: &Agg, meta: &[(&str, String)]) -> rusqlite::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut c = Connection::open(path)?;
    c.execute_batch(
        "PRAGMA page_size=16384; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;
         PRAGMA cache_size=-1000000; PRAGMA temp_store=MEMORY;",
    )?;
    c.execute_batch(SCHEMA)?;

    let n = recs.len() as u64;
    let pb = indicatif::ProgressBar::new(n);
    pb.set_style(
        indicatif::ProgressStyle::with_template(
            "  Writing DB [{bar:40.cyan/blue}] {pos}/{len} ({per_sec}, {eta} left)",
        )
        .unwrap()
        .progress_chars("█▉▊▋▌▍▎▏ "),
    );
    let tx = c.transaction()?;
    {
        let mut st = tx.prepare("INSERT INTO entries VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)")?;
        for (i, r) in recs.iter().enumerate() {
            let parent: Option<i64> = if i == 0 { None } else { Some(r.parent as i64) };
            let ext = if r.is_dir { None } else { ext_of(&r.name) };
            st.execute(params![
                i as i64,
                parent,
                &*r.name,
                r.is_dir as i64,
                agg.size[i] as i64,
                agg.alloc[i] as i64,
                agg.files[i] as i64,
                agg.dirs[i] as i64,
                r.mtime,
                agg.newest[i],
                ext,
                r.attrs as i64,
                agg.paths[i].as_deref(),
                agg.links[i] as i64,
                agg.dup[i] as i64,
            ])?;
            if i % 50_000 == 0 {
                pb.set_position(i as u64);
            }
        }
        let mut m = tx.prepare("INSERT INTO meta VALUES (?1, ?2)")?;
        for (k, v) in meta {
            m.execute(params![k, v])?;
        }
    }
    tx.commit()?;
    pb.finish_and_clear();

    let steps = [
        ("Index parent", "CREATE INDEX idx_parent ON entries(parent, alloc)"),
        ("Index size", "CREATE INDEX idx_files_alloc ON entries(is_dir, alloc) WHERE dup=0"),
        ("Index path", "CREATE INDEX idx_path ON entries(path) WHERE path IS NOT NULL"),
        ("Index extension", "CREATE INDEX idx_ext ON entries(ext) WHERE ext IS NOT NULL"),
        ("ANALYZE", "ANALYZE"),
    ];
    for (label, sql) in steps {
        eprintln!("  {label} …");
        c.execute_batch(sql)?;
    }
    Ok(())
}

/// Changes an existing snapshot in one place:
/// - `Some((recs, agg))`: entry `target` was rescanned (recs[0] = target itself).
///   The old subtree is replaced, totals of all ancestors are adjusted.
/// - `None`: entry `target` no longer exists (deleted) and is removed with its subtree.
/// Hardlinks crossing the subtree boundary are not re-evaluated.
pub fn patch(path: &Path, target: i64, replacement: Option<(&[Rec], &Agg)>) -> rusqlite::Result<()> {
    let mut c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(30))?;
    let tx = c.transaction()?;
    let (old_alloc, old_size, old_files, old_dirs, is_dir, dup): (i64, i64, i64, i64, bool, bool) = tx.query_row(
        "SELECT alloc, size, files, dirs, is_dir, dup FROM entries WHERE id=?1",
        [target],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)? != 0, r.get::<_, i64>(5)? != 0)),
    )?;
    // collect ancestors
    let mut anc = Vec::new();
    let mut cur = target;
    while let Some(p) = tx
        .query_row("SELECT parent FROM entries WHERE id=?1", [cur], |r| r.get::<_, Option<i64>>(0))
        .ok()
        .flatten()
    {
        anc.push(p);
        cur = p;
    }
    // remove the old subtree (without target)
    tx.execute(
        "WITH RECURSIVE sub(id) AS (SELECT id FROM entries WHERE parent=?1
           UNION ALL SELECT e.id FROM entries e JOIN sub ON e.parent=sub.id)
         DELETE FROM entries WHERE id IN (SELECT id FROM sub)",
        [target],
    )?;

    let (d_alloc, d_size, d_files, d_dirs, newest): (i64, i64, i64, i64, i64);
    match replacement {
        Some((recs, agg)) => {
            let base: i64 = tx.query_row("SELECT COALESCE(MAX(id),0)+1 FROM entries", [], |r| r.get(0))?;
            let map = |k: u32| if k == 0 { target } else { base + k as i64 - 1 };
            {
                let mut st = tx.prepare("INSERT INTO entries VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)")?;
                for (i, r) in recs.iter().enumerate().skip(1) {
                    let ext = if r.is_dir { None } else { ext_of(&r.name) };
                    st.execute(params![
                        map(i as u32),
                        map(r.parent),
                        &*r.name,
                        r.is_dir as i64,
                        agg.size[i] as i64,
                        agg.alloc[i] as i64,
                        agg.files[i] as i64,
                        agg.dirs[i] as i64,
                        r.mtime,
                        agg.newest[i],
                        ext,
                        r.attrs as i64,
                        agg.paths[i].as_deref(),
                        agg.links[i] as i64,
                        agg.dup[i] as i64,
                    ])?;
                }
            }
            let (na, ns, nf, nd) = (agg.alloc[0] as i64, agg.size[0] as i64, agg.files[0] as i64, agg.dirs[0] as i64);
            newest = agg.newest[0];
            tx.execute(
                "UPDATE entries SET alloc=?2, size=?3, files=?4, dirs=?5, newest=?6, mtime=COALESCE(?7, mtime) WHERE id=?1",
                params![target, na, ns, nf, nd, newest, recs[0].mtime],
            )?;
            if dup {
                // additional hardlink name: does not count in the ancestors' totals
                d_alloc = 0;
                d_size = 0;
            } else {
                d_alloc = na - old_alloc;
                d_size = ns - old_size;
            }
            d_files = if is_dir { nf - old_files } else { 0 };
            d_dirs = if is_dir { nd - old_dirs } else { 0 };
        }
        None => {
            tx.execute("DELETE FROM entries WHERE id=?1", [target])?;
            d_alloc = if dup { 0 } else { -old_alloc };
            d_size = if dup { 0 } else { -old_size };
            d_files = if is_dir { -old_files } else { -1 };
            d_dirs = if is_dir { -(old_dirs + 1) } else { 0 };
            newest = 0;
        }
    }
    {
        let mut up = tx.prepare(
            "UPDATE entries SET alloc=MAX(alloc+?2,0), size=MAX(size+?3,0), files=MAX(files+?4,0),
             dirs=MAX(dirs+?5,0), newest=MAX(COALESCE(newest,0), ?6) WHERE id=?1",
        )?;
        for a in &anc {
            up.execute(params![a, d_alloc, d_size, d_files, d_dirs, newest])?;
        }
    }
    let note = match replacement {
        Some(_) => crate::trf!("Teilbaum #{target} neu gescannt", "subtree #{target} rescanned"),
        None => crate::trf!("#{target} gelöscht", "#{target} deleted"),
    };
    tx.execute(
        "INSERT INTO meta(key, value) VALUES('geaendert', ?1)
         ON CONFLICT(key) DO UPDATE SET value = value || char(10) || excluded.value",
        [note],
    )?;
    tx.commit()
}
