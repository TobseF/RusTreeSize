//! Search for file and folder names in the snapshot (runs in its own thread).

use crate::data::{self, Node};
use rusqlite::{types::Value, Connection, OpenFlags};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    All,
    Files,
    Dirs,
}

#[derive(Clone)]
pub struct Params {
    pub text: String,
    pub kind: Kind,
    /// only below this folder (path from the snapshot)
    pub under: Option<String>,
    pub min_bytes: u64,
    pub limit: usize,
}

pub struct Results {
    pub items: Vec<(Node, Option<String>)>,
    pub truncated: bool,
    pub secs: f64,
    pub params: Params,
}

/// Search text -> LIKE pattern. * and ? are wildcards; without wildcards it searches "contains".
fn pattern(text: &str) -> String {
    let t = text.trim();
    let esc: String = t
        .chars()
        .flat_map(|c| match c {
            '^' => vec!['^', '^'],
            '%' => vec!['^', '%'],
            '_' => vec!['^', '_'],
            '*' => vec!['%'],
            '?' => vec!['_'],
            c => vec![c],
        })
        .collect();
    if t.contains('*') || t.contains('?') {
        esc
    } else {
        format!("%{esc}%")
    }
}

/// Searches the (unpacked) database `db`
pub fn run(db: PathBuf, p: Params) -> Result<Results, String> {
    let t0 = Instant::now();
    let c = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
    let _ = c.execute_batch("PRAGMA mmap_size=4294967296; PRAGMA cache_size=-200000;");
    let mut args: Vec<Value> = vec![Value::Text(pattern(&p.text))];
    let mut sql = String::from(
        "SELECT e.id, e.parent, e.name, e.is_dir, e.alloc, e.size, e.files, e.dirs, e.mtime, e.newest, e.path, e.links, e.dup, e.attrs,
                CASE WHEN e.path IS NOT NULL THEN e.path
                     WHEN substr(p.path, -1) IN ('\\', '/') THEN p.path || e.name
                     WHEN substr(p.path, 1, 1) = '/' THEN p.path || '/' || e.name
                     ELSE p.path || '\\' || e.name END
         FROM entries e LEFT JOIN entries p ON p.id = e.parent
         WHERE e.name LIKE ?1 ESCAPE '^'",
    );
    match p.kind {
        Kind::Files => sql += " AND e.is_dir = 0",
        Kind::Dirs => sql += " AND e.is_dir = 1",
        Kind::All => {}
    }
    if p.min_bytes > 0 {
        args.push(Value::Integer(p.min_bytes as i64));
        sql += &format!(" AND e.alloc >= ?{}", args.len());
    }
    if let Some(u) = &p.under {
        let sep = rustreesize::util::sep_of(u);
        let base = u.trim_end_matches(sep).to_string();
        args.push(Value::Text(u.clone()));
        args.push(Value::Text(format!("{base}{sep}")));
        args.push(Value::Text(format!("{base}{}", char::from(sep as u8 + 1))));
        let k = args.len();
        sql += &format!(
            " AND e.parent IN (SELECT id FROM entries WHERE path = ?{} OR (path >= ?{} AND path < ?{}))",
            k - 2,
            k - 1,
            k
        );
    }
    sql += &format!(" ORDER BY e.alloc DESC LIMIT {}", p.limit + 1);
    let mut st = c.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = st
        .query_map(rusqlite::params_from_iter(args.iter()), |r| Ok((data::row(r)?, r.get::<_, Option<String>>(14)?)))
        .map_err(|e| e.to_string())?;
    let mut items: Vec<(Node, Option<String>)> = rows.flatten().collect();
    let truncated = items.len() > p.limit;
    items.truncate(p.limit);
    Ok(Results { items, truncated, secs: t0.elapsed().as_secs_f64(), params: p })
}
