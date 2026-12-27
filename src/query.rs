//! Queries on a snapshot. Output is deliberately compact (at most n rows).

use rustreesize::util::*;
use rusqlite::{types::Value, Connection, OptionalExtension};

pub type R<T> = Result<T, Box<dyn std::error::Error>>;

struct Row {
    id: i64,
    parent: Option<i64>,
    name: String,
    is_dir: bool,
    size: i64,
    alloc: i64,
    files: i64,
    dirs: i64,
    mtime: i64,
    newest: i64,
    path: Option<String>,
    links: i64,
    dup: bool,
}

const COLS: &str = "id, parent, name, is_dir, size, alloc, files, dirs, mtime, newest, path, links, dup";

/// Marker for hardlinks in lists
fn link_mark(r: &Row) -> String {
    if r.dup {
        format!("  [hardlink {}×, space counted under another name]", r.links)
    } else if r.links > 1 {
        format!("  [hardlink {}×, space counted once]", r.links)
    } else {
        String::new()
    }
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        parent: r.get(1)?,
        name: r.get(2)?,
        is_dir: r.get::<_, i64>(3)? != 0,
        size: r.get(4)?,
        alloc: r.get(5)?,
        files: r.get(6)?,
        dirs: r.get(7)?,
        mtime: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
        newest: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
        path: r.get(10)?,
        links: r.get(11)?,
        dup: r.get::<_, i64>(12)? != 0,
    })
}

fn get(c: &Connection, id: i64) -> R<Row> {
    Ok(c.query_row(&format!("SELECT {COLS} FROM entries WHERE id=?1"), [id], row)?)
}

/// Resolve a target: number (or #number) = ID, otherwise path (case insensitive). Empty = root.
fn resolve(c: &Connection, target: Option<&str>) -> R<i64> {
    let t = match target {
        None => return Ok(0),
        Some(t) => t.trim(),
    };
    let digits = t.trim_start_matches('#');
    if !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit()) {
        return Ok(digits.parse()?);
    }
    let root: String = c.query_row("SELECT path FROM entries WHERE id=0", [], |r| r.get(0))?;
    let sep = sep_of(&root);
    let mut p = if sep == '\\' { t.replace('/', "\\") } else { t.to_string() };
    if sep == '\\' && p.len() == 2 && p.ends_with(':') {
        p.push(sep);
    }
    // "C:\" and "/" keep their separator
    let min = if sep == '\\' { 3 } else { 1 };
    while p.len() > min && p.ends_with(sep) {
        p.pop();
    }
    let id: Option<i64> = c
        .query_row("SELECT id FROM entries WHERE path=?1", [&p], |r| r.get(0))
        .optional()?;
    if let Some(id) = id {
        return Ok(id);
    }
    let id: Option<i64> = c
        .query_row(
            "SELECT id FROM entries WHERE path IS NOT NULL AND path=?1 COLLATE NOCASE",
            [&p],
            |r| r.get(0),
        )
        .optional()?;
    id.ok_or_else(|| format!("folder not in snapshot: {p}").into())
}

fn full_path(c: &Connection, r: &Row) -> R<String> {
    if let Some(p) = &r.path {
        return Ok(p.clone());
    }
    let pp: String = match r.parent {
        Some(pid) => c.query_row("SELECT path FROM entries WHERE id=?1", [pid], |x| x.get(0))?,
        None => String::new(),
    };
    Ok(join(&pp, &r.name))
}

/// SQL condition "lies below folder id" (for files via parent).
fn under_clause(c: &Connection, id: i64, args: &mut Vec<Value>) -> R<String> {
    if id == 0 {
        return Ok(String::new());
    }
    let r = get(c, id)?;
    let p = r.path.ok_or("--under must be a folder")?;
    let sep = sep_of(&p);
    let base = p.trim_end_matches(sep).to_string();
    args.push(Value::Text(p.clone()));
    args.push(Value::Text(format!("{base}{sep}")));
    args.push(Value::Text(format!("{base}{}", char::from(sep as u8 + 1)))); // character right after the separator
    let k = args.len();
    Ok(format!(
        " AND parent IN (SELECT id FROM entries WHERE path=?{} OR (path>=?{} AND path<?{}))",
        k - 2,
        k - 1,
        k
    ))
}

fn pct(part: i64, whole: i64) -> String {
    if whole <= 0 {
        "-".into()
    } else {
        format!("{:.1}%", part as f64 * 100.0 / whole as f64)
    }
}

pub fn ls(c: &Connection, target: Option<&str>, n: usize, sort: &str) -> R<()> {
    let id = resolve(c, target)?;
    let me = get(c, id)?;
    let order = match sort {
        "disk" | "alloc" | "groesse" => "alloc DESC",
        "data" | "size" | "belegt" => "size DESC",
        "files" | "dateien" => "files DESC",
        "dirs" | "ordner" => "dirs DESC",
        "newest" | "datum" => "newest DESC",
        "old" | "alt" => "newest ASC",
        "name" => "name COLLATE NOCASE ASC",
        o => return Err(format!("unknown sort order: {o}").into()),
    };
    println!(
        "{}  (#{})\nsize {} │ data {} │ {} files │ {} folders │ last change {}",
        full_path(c, &me)?,
        me.id,
        human(me.alloc as u64),
        human(me.size as u64),
        thousands(me.files as u64),
        thousands(me.dirs as u64),
        date(me.newest)
    );
    if !me.is_dir {
        return Ok(());
    }
    let mut st = c.prepare(&format!(
        "SELECT {COLS} FROM entries WHERE parent=?1 ORDER BY {order} LIMIT ?2"
    ))?;
    let rows: Vec<Row> = st.query_map(rusqlite::params![id, n as i64], row)?.collect::<Result<_, _>>()?;
    let (total_children, total_alloc): (i64, i64) = c.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN dup=0 THEN alloc END),0) FROM entries WHERE parent=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    println!(
        "{:>9} {:>10} {:>6} {:>10} {:>10} {:>8} {:>10}  Name",
        "id", "Size", "Share", "Data", "Files", "Folders", "Modified"
    );
    let mut shown_alloc = 0;
    for r in &rows {
        if !r.dup {
            shown_alloc += r.alloc;
        }
        println!(
            "{:>9} {:>10} {:>6} {:>10} {:>10} {:>8} {:>10}  {}{}{}",
            r.id,
            human(r.alloc as u64),
            pct(r.alloc, me.alloc),
            human(r.size as u64),
            if r.is_dir { thousands(r.files as u64) } else { String::new() },
            if r.is_dir { thousands(r.dirs as u64) } else { String::new() },
            date(if r.is_dir { r.newest } else { r.mtime }),
            r.name,
            if r.is_dir { std::path::MAIN_SEPARATOR_STR } else { "" },
            link_mark(r)
        );
    }
    let rest = total_children - rows.len() as i64;
    if rest > 0 {
        println!(
            "          … {} more entries, {} in total",
            thousands(rest as u64),
            human((total_alloc - shown_alloc).max(0) as u64)
        );
    }
    Ok(())
}

pub fn top(
    c: &Connection,
    n: usize,
    under: Option<&str>,
    ext: Option<&str>,
    older_days: Option<u32>,
    dirs: bool,
) -> R<()> {
    let mut args: Vec<Value> = Vec::new();
    let mut sql = format!("SELECT {COLS} FROM entries WHERE is_dir={} AND dup=0", dirs as i32);
    if let Some(u) = under {
        let id = resolve(c, Some(u))?;
        sql += &under_clause(c, id, &mut args)?;
    }
    if let Some(e) = ext {
        args.push(Value::Text(e.trim_start_matches('.').to_lowercase()));
        sql += &format!(" AND ext=?{}", args.len());
    }
    if let Some(d) = older_days {
        args.push(Value::Integer(now_unix() - d as i64 * 86_400));
        sql += &format!(" AND {}<?{}", if dirs { "newest" } else { "mtime" }, args.len());
    }
    sql += &format!(" ORDER BY alloc DESC LIMIT {n}");
    let mut st = c.prepare(&sql)?;
    let rows: Vec<Row> = st
        .query_map(rusqlite::params_from_iter(args.iter()), row)?
        .collect::<Result<_, _>>()?;
    println!("{:>9} {:>10} {:>10} {:>10}  Path", "id", "Size", "Data", "Modified");
    for r in &rows {
        println!(
            "{:>9} {:>10} {:>10} {:>10}  {}{}",
            r.id,
            human(r.alloc as u64),
            human(r.size as u64),
            date(if dirs { r.newest } else { r.mtime }),
            full_path(c, r)?,
            link_mark(r)
        );
    }
    Ok(())
}

pub fn ext(c: &Connection, n: usize, under: Option<&str>) -> R<()> {
    let mut args: Vec<Value> = Vec::new();
    let mut filter = String::new();
    if let Some(u) = under {
        let id = resolve(c, Some(u))?;
        filter = under_clause(c, id, &mut args)?;
    }
    // Nearly every row is needed: reading the table in order is faster than jumping around in it for
    // every index entry, by far if the chunks of a compressed snapshot have to be decompressed for that.
    let from = if filter.is_empty() { "entries NOT INDEXED" } else { "entries" };
    let total: i64 = c.query_row(
        &format!("SELECT COALESCE(SUM(alloc),0) FROM entries WHERE is_dir=0 AND dup=0{filter}"),
        rusqlite::params_from_iter(args.iter()),
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT COALESCE(ext,'(none)'), COUNT(*), SUM(alloc), SUM(size) FROM {from}
         WHERE is_dir=0 AND dup=0{filter} GROUP BY ext ORDER BY 3 DESC LIMIT {n}"
    );
    let mut st = c.prepare(&sql)?;
    let mut q = st.query(rusqlite::params_from_iter(args.iter()))?;
    println!("{:<12} {:>12} {:>10} {:>6} {:>10}", "Ext", "Files", "Size", "Share", "Data");
    while let Some(r) = q.next()? {
        let a: i64 = r.get(2)?;
        println!(
            "{:<12} {:>12} {:>10} {:>6} {:>10}",
            r.get::<_, String>(0)?,
            thousands(r.get::<_, i64>(1)? as u64),
            human(a as u64),
            pct(a, total),
            human(r.get::<_, i64>(3)? as u64)
        );
    }
    Ok(())
}

pub fn find(c: &Connection, pattern: &str, n: usize, dirs_only: bool) -> R<()> {
    let mut p = pattern.replace('*', "%").replace('?', "_");
    if !p.contains('%') && !p.contains('_') {
        p = format!("%{p}%");
    }
    let sql = format!(
        "SELECT {COLS} FROM entries WHERE name LIKE ?1 {} ORDER BY alloc DESC LIMIT {n}",
        if dirs_only { "AND is_dir=1" } else { "" }
    );
    let mut st = c.prepare(&sql)?;
    let rows: Vec<Row> = st.query_map([&p], row)?.collect::<Result<_, _>>()?;
    println!("{:>9} {:>10} {:>10} {:>10}  Path", "id", "Size", "Files", "Modified");
    for r in &rows {
        println!(
            "{:>9} {:>10} {:>10} {:>10}  {}{}{}",
            r.id,
            human(r.alloc as u64),
            if r.is_dir { thousands(r.files as u64) } else { String::new() },
            date(if r.is_dir { r.newest } else { r.mtime }),
            full_path(c, r)?,
            if r.is_dir { std::path::MAIN_SEPARATOR_STR } else { "" },
            link_mark(r)
        );
    }
    Ok(())
}

/// Possible real duplicates: different files (no hardlinks) with exactly the same size.
/// Same size is a strong hint but no proof; check the content before deleting.
pub fn dupes(c: &Connection, min_gb: f64, n: usize, same_name: bool) -> R<()> {
    let min = (min_gb * 1073741824.0) as i64;
    let key = if same_name { "size, name COLLATE NOCASE" } else { "size" };
    // in order, see `ext`
    let sql = format!(
        "SELECT size, COUNT(*) k, group_concat(id) FROM entries NOT INDEXED
         WHERE is_dir=0 AND dup=0 AND size>=?1 GROUP BY {key} HAVING k>1
         ORDER BY (k-1)*MAX(alloc) DESC LIMIT {n}"
    );
    let mut st = c.prepare(&sql)?;
    let groups: Vec<(i64, i64, String)> = st
        .query_map([min], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut total = 0i64;
    for (size, k, ids) in &groups {
        let mut items: Vec<(String, String)> = Vec::new();
        for id in ids.split(',') {
            let r = get(c, id.parse()?)?;
            let p = full_path(c, &r)?;
            items.push((r.name, p));
        }
        let same = items.iter().all(|(n, _)| n.eq_ignore_ascii_case(&items[0].0));
        let saved = (k - 1) * size;
        total += saved;
        println!(
            "{} × {}  → {} reclaimable{}",
            k,
            human(*size as u64),
            human(saved as u64),
            if same { "  (same name)" } else { "  (different names - check the content!)" }
        );
        for (_, p) in &items {
            println!("    {p}");
        }
    }
    println!("Total potential savings: {}", human(total.max(0) as u64));
    Ok(())
}

/// English label for a key of the meta table
fn meta_label(key: &str) -> &str {
    match key {
        "basis" => "base",
        "gestartet" => "started",
        "scan_sekunden" => "scan_seconds",
        "ordner" => "folders",
        "dateien" => "files",
        "groesse_disk" => "size_on_disk",
        "belegt_daten" => "data_size",
        "fehler" => "errors",
        "links_uebersprungen" => "links_skipped",
        "backup_privileg" => "backup_privilege",
        "hinweis" => "note",
        "geaendert" => "modified",
        other => other,
    }
}

pub fn info(c: &Connection) -> R<()> {
    let mut st = c.prepare("SELECT key, value FROM meta ORDER BY rowid")?;
    let mut q = st.query([])?;
    while let Some(r) = q.next()? {
        println!("{:<16} {}", meta_label(&r.get::<_, String>(0)?), r.get::<_, String>(1)?);
    }
    Ok(())
}

pub fn sql(c: &Connection, q: &str, max: usize) -> R<()> {
    let mut st = c.prepare(q)?;
    let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    println!("{}", names.join("\t"));
    let ncol = names.len();
    let mut rows = st.query([])?;
    let mut k = 0;
    while let Some(r) = rows.next()? {
        if k >= max {
            println!("… (truncated after {max} rows)");
            break;
        }
        let vals: Vec<String> = (0..ncol)
            .map(|i| match r.get_ref(i) {
                Ok(v) => match v {
                    rusqlite::types::ValueRef::Null => "NULL".into(),
                    rusqlite::types::ValueRef::Integer(x) => x.to_string(),
                    rusqlite::types::ValueRef::Real(x) => x.to_string(),
                    rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into(),
                    rusqlite::types::ValueRef::Blob(b) => format!("<{} Bytes>", b.len()),
                },
                Err(_) => "?".into(),
            })
            .collect();
        println!("{}", vals.join("\t"));
        k += 1;
    }
    Ok(())
}
