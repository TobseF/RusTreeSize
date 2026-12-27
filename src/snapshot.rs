//! Create a complete snapshot (scan + aggregation + writing the database).
//! Used by the CLI (`rustreesize scan`) and by the GUI (new snapshot / refresh).

use crate::scan::{self, Method, Stats};
use crate::util::*;
use crate::{archive, db, tr, trf};
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;

/// File name suggestion from the base path: "C:\" -> "C", "C:\Users\user" -> "C_Users_user"
pub fn label_for(root: &str) -> String {
    let mut s: String = root
        .trim_start_matches(r"\\?\")
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '.' { c } else { '_' })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    let s = s.trim_matches('_').to_string();
    let s: String = s.chars().take(60).collect();
    if s.is_empty() {
        "scan".into()
    } else {
        s
    }
}

/// Scans `root` and writes the snapshot to `out` (+ error log `<name>.log`).
/// With `compressed` the database is built in the temp folder and stored compressed;
/// with `disk_cache` it stays there, so that it does not have to be unpacked for opening.
/// `phase` reports the current step (for progress displays).
pub fn create(
    root: &str,
    method: Method,
    threads: usize,
    out: &Path,
    compressed: bool,
    disk_cache: bool,
    st: &Stats,
    progress: bool,
    phase: &dyn Fn(&str),
) -> Result<String, String> {
    let (_, started) = local_stamp();
    let logp = archive::db_name(out).with_extension("log");
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let backup = scan::enable_backup_privilege();
    if progress {
        eprintln!("rustreesize scan {root}  →  {}", out.display());
        eprintln!(
            "Threads: {threads} │ SeBackupPrivilege: {} │ error log: {}",
            if backup {
                "active (admin)"
            } else if cfg!(windows) {
                "not available (no administrator console)"
            } else {
                "Windows only (on Linux run with sudo if needed)"
            },
            logp.display()
        );
    }
    let log = scan::Logger::new(Some(&logp)).map_err(|e| format!("{}: {e}", logp.display()))?;
    log.line(&format!("# rustreesize scan {root} started {started}, threads {threads}, backup privilege {backup}"));
    log.line("# columns: ERROR  code  description  operation  path");

    phase(tr!("Scanne", "Scanning"));
    let (recs, elapsed, used) = scan::scan_method(root, method, threads, &log, progress, st).map_err(|e| format!("{root}: {e}"))?;
    log.line(&format!("# scan method: {}", used.id()));
    let secs = elapsed.as_secs_f64();
    let dirs = st.dirs.load(Relaxed);
    let files = st.files.load(Relaxed);
    let errors = st.errors.load(Relaxed);
    let links = st.links_skipped.load(Relaxed);
    if progress {
        eprintln!(
            "Scan finished in {secs:.1}s (method: {}): {} folders, {} files, {} entries/s, errors {errors}, skipped links/junctions {links}",
            used.id(),
            thousands(dirs),
            thousands(files),
            thousands(((dirs + files) as f64 / secs.max(0.001)) as u64)
        );
        eprintln!("Aggregating …");
    }
    phase(tr!("Summiere", "Summing up"));
    let agg = db::aggregate(&recs);
    let hl = trf!("{} zusätzliche Namen, {} nur einmal gezählt", "{} additional names, {} counted only once", thousands(agg.hardlink_files), human(agg.hardlink_saved));
    if progress {
        eprintln!("Hardlinks: {hl}");
    }
    let basis = recs[0].name.to_string();
    let meta = vec![
        // "basis" = scanned path; this allows the snapshot to be refreshed later
        ("basis", basis.clone()),
        ("scan_typ", crate::snapinfo::scan_type(&basis).into()),
        ("root", basis),
        ("gestartet", started),
        ("scan_sekunden", format!("{secs:.1}")),
        ("threads", threads.to_string()),
        ("scan_methode", used.id().into()),
        ("ordner", dirs.to_string()),
        ("dateien", files.to_string()),
        ("groesse_disk", format!("{} ({})", agg.alloc[0], human(agg.alloc[0]))),
        ("belegt_daten", format!("{} ({})", agg.size[0], human(agg.size[0]))),
        ("fehler", errors.to_string()),
        ("hardlinks", hl),
        ("links_uebersprungen", links.to_string()),
        ("backup_privileg", backup.to_string()),
        ("log", logp.display().to_string()),
        ("hinweis", tr!("Hardlinks zählen nur einmal (dup=1 = weiterer Name); Junctions/Symlinks werden nicht verfolgt", "Hardlinks count only once (dup=1 = additional name); junctions/symlinks are not followed").into()),
    ];
    phase(tr!("Schreibe Datenbank", "Writing database"));
    let t = std::time::Instant::now();
    let cache_error = |e: std::io::Error| format!("{}: {e}", archive::cache_dir().display());
    // deleted at the end
    let work = if compressed && !disk_cache { Some(archive::WorkFile::new(out).map_err(cache_error)?) } else { None };
    let db_path = match &work {
        Some(w) => w.path().to_path_buf(),
        None if compressed => archive::prepare_cache(out).map_err(cache_error)?,
        None => out.to_path_buf(),
    };
    db::write(&db_path, &recs, &agg, &meta).map_err(|e| format!("{}: {e}", db_path.display()))?;
    let raw = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    if compressed {
        phase(tr!("Komprimiere", "Compressing"));
        if progress {
            eprintln!("  Compressing (zstd {}) …", archive::ZSTD_LEVEL);
        }
        archive::compress(&db_path, out, &|_, _| {}).map_err(|e| format!("{}: {e}", out.display()))?;
        if disk_cache {
            archive::mark_cached(out).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    let mb = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    let db_info = if compressed { format!("{} ➡ {}", human(raw), human(mb)) } else { human(mb) };
    log.line(&format!("# finished: {errors} errors"));
    // read by the "New snapshot" dialog without having to unpack the snapshot
    log.line(&format!("# statistik eintraege={} sekunden={secs:.1}", dirs + files));
    log.flush();
    let (nd, nf, a0, s0, dbs) = (thousands(dirs), thousands(files), human(agg.alloc[0]), human(agg.size[0]), t.elapsed().as_secs_f64());
    let summary = trf!(
        "{root}: {nd} Ordner, {nf} Dateien, Größe {a0} · Belegt {s0} · Scan {secs:.1}s, DB {dbs:.1}s ({db_info}) · {errors} gesperrte Pfade",
        "{root}: {nd} folders, {nf} files, size {a0} · data {s0} · scan {secs:.1}s, DB {dbs:.1}s ({db_info}) · {errors} locked paths"
    );
    if progress {
        eprintln!("Done. {summary}");
    }
    Ok(summary)
}
