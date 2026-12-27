mod query;

use rustreesize::{archive, scan::{self, Method}, settings::Settings, util};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use util::*;

#[derive(Parser)]
#[command(
    name = "rustreesize",
    version,
    about = "Parallel disk snapshot to SQLite + fast queries",
    after_help = "Examples:\n  rustreesize scan C:\\ -t 32\n  rustreesize bench C:\\Users -t 4,8,16,32,64\n  rustreesize ls C:\\Users\n  rustreesize ls 4711 -s old\n  rustreesize top -n 50 --under C:\\Users --older-days 365\n  rustreesize ext --under C:\\Users\\user\n  rustreesize find node_modules --dirs\n  rustreesize dupes --min-gb 2\n  rustreesize compress snapshots\\C_2026-12-19_1615.trsnp\n\nWithout -d the newest snapshot in the snapshot folder (rustreesize.ini) is used.\n-d accepts .trsnp as well as older .db, .db.zst and .zip; snapshots of earlier versions are unpacked once into %TEMP%\\rustreesize-cache."
)]
struct Cli {
    /// Snapshot file .trsnp/.db/.db.zst/.zip (default: newest in the snapshot folder)
    #[arg(short, long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan a drive/folder and write a snapshot database
    Scan {
        root: String,
        /// Number of parallel scan threads (default: from rustreesize.ini, else 2 × logical cores)
        #[arg(short, long)]
        threads: Option<usize>,
        /// auto | folders | mft. mft reads the file table of an NTFS drive directly (fast, needs an
        /// administrator console); auto uses it for complete drives if possible (default: from rustreesize.ini)
        #[arg(short, long, value_parser = parse_method)]
        method: Option<Method>,
        /// Output file (default: <snapshot folder>\<drive>_<date>.trsnp); extension .zst = compressed, .db = uncompressed
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Save compressed (zstd)
        #[arg(long, conflicts_with = "no_compress")]
        compress: bool,
        /// Save uncompressed (SQLite)
        #[arg(long)]
        no_compress: bool,
        /// No progress display
        #[arg(long)]
        quiet: bool,
    },
    /// Compress a snapshot with zstd (X.trsnp in place, X.db → X.trsnp)
    Compress {
        file: PathBuf,
        /// Keep the original (not for .trsnp)
        #[arg(long)]
        keep: bool,
    },
    /// Unpack a compressed snapshot
    Decompress {
        file: PathBuf,
        /// Target file (default: X.trsnp in place, X.db.zst → X.db)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Measure scan speed for different thread counts (writes nothing)
    Bench {
        root: String,
        /// Thread counts, comma separated
        #[arg(short, long, value_delimiter = ',', default_values_t = vec![1, 2, 4, 8, 16, 24, 32, 48, 64, 96])]
        threads: Vec<usize>,
        /// Runs per thread count (the best one counts)
        #[arg(short, long, default_value_t = 2)]
        runs: usize,
        /// folders | mft
        #[arg(short, long, value_parser = parse_method, default_value = "folders")]
        method: Method,
    },
    /// Snapshot metadata
    Info,
    /// Contents of a folder (path or ID), sorted
    Ls {
        target: Option<String>,
        #[arg(short, default_value_t = 30)]
        n: usize,
        /// disk | data | files | dirs | newest | old | name
        #[arg(short, long, default_value = "disk")]
        sort: String,
    },
    /// Largest files (or with --dirs: largest folders at any depth)
    Top {
        #[arg(short, default_value_t = 30)]
        n: usize,
        #[arg(long)]
        under: Option<String>,
        /// only this extension, e.g. mp4
        #[arg(long)]
        ext: Option<String>,
        /// only entries not modified for N days
        #[arg(long)]
        older_days: Option<u32>,
        #[arg(long)]
        dirs: bool,
    },
    /// Space by file extension
    Ext {
        #[arg(short, default_value_t = 30)]
        n: usize,
        #[arg(long)]
        under: Option<String>,
    },
    /// Search by name (* and ? allowed), largest first
    Find {
        pattern: String,
        #[arg(short, default_value_t = 50)]
        n: usize,
        #[arg(long)]
        dirs: bool,
    },
    /// Possible real duplicates (same size, no hardlinks)
    Dupes {
        /// Minimum size in GB
        #[arg(long, default_value_t = 1.0)]
        min_gb: f64,
        #[arg(short, default_value_t = 30)]
        n: usize,
        /// only files with the same name
        #[arg(long)]
        same_name: bool,
    },
    /// Arbitrary SQL (tables: entries, meta)
    Sql {
        query: String,
        #[arg(short, default_value_t = 200)]
        n: usize,
    },
}

fn parse_method(s: &str) -> Result<Method, String> {
    Method::parse(s).ok_or_else(|| "expected auto, folders or mft".into())
}

fn newest_db(set: &Settings) -> Result<PathBuf, String> {
    let dirs = [set.snapshot_dir(), PathBuf::from("snapshots"), rustreesize::settings::exe_dir().join("snapshots")];
    dirs.iter()
        .flat_map(|d| archive::list_dir(d))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
        .ok_or_else(|| "no snapshot found - run 'rustreesize scan' first or pass -d".into())
}

/// Database of a snapshot file (unpacks it if it cannot be read directly, or if `disk_cache` is set)
fn open_db(p: &Path, disk_cache: bool) -> Result<archive::Db, String> {
    if let Some(db) = archive::ready(p, disk_cache) {
        return Ok(db);
    }
    eprintln!("Unpacking {} to {} …", p.display(), archive::cache_dir().display());
    archive::materialize(p, &|_, _| {}).map(archive::Db::File).map_err(|e| format!("{}: {e}", p.display()))
}

fn default_threads() -> usize {
    rustreesize::settings::default_threads()
}

fn main() {
    // the command line tool always speaks English; the library defaults to German
    rustreesize::i18n::set_de(false);
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> query::R<()> {
    let set = Settings::load();
    match cli.cmd {
        Cmd::Scan { root, threads, method, out, compress, no_compress, quiet } => {
            let comp = if compress { true } else if no_compress { false } else { set.compress };
            cmd_scan(&set, &root, method.unwrap_or(set.scan_method), threads.unwrap_or(set.threads), out, comp, quiet)
        }
        Cmd::Bench { root, threads, runs, method } => cmd_bench(&root, method, &threads, runs),
        Cmd::Compress { file, keep } => {
            if archive::is_compressed(&file) {
                return Err("is already compressed".into());
            }
            let out = archive::compressed_name(&file);
            let in_place = out == file;
            if in_place && keep {
                return Err("--keep does not work with .trsnp: the file is compressed in place".into());
            }
            let before = std::fs::metadata(&file)?.len();
            let t = std::time::Instant::now();
            let after = archive::compress(&file, &out, &|_, _| {})?;
            eprintln!(
                "{} → {}: {} → {} ({:.0} %) in {:.1}s",
                file.display(),
                out.display(),
                human(before),
                human(after),
                after as f64 * 100.0 / before.max(1) as f64,
                t.elapsed().as_secs_f64()
            );
            if !keep && !in_place {
                // with the disk cache the original becomes its content (saves unpacking later), otherwise it is deleted
                if !(set.disk_cache && archive::adopt(&file, &out)) {
                    std::fs::remove_file(&file)?;
                }
            }
            Ok(())
        }
        Cmd::Decompress { file, out } => {
            let out = out.unwrap_or_else(|| archive::db_name(&file));
            let in_place = out == file && archive::is_compressed(&file);
            if out.exists() && !in_place {
                return Err(format!("{} already exists", out.display()).into());
            }
            // write completely next to it first, then rename
            let tmp = out.with_extension("trsnp-new");
            let written = if archive::is_compressed(&file) {
                archive::unpack(&file, &tmp, &|_, _| {})
            } else {
                std::fs::copy(&file, &tmp).map(|_| ())
            };
            if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &out)) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("{}: {e}", file.display()).into());
            }
            eprintln!("{} → {}", file.display(), out.display());
            Ok(())
        }
        other => {
            let src = match cli.db {
                Some(p) => p,
                None => newest_db(&set)?,
            };
            let db = open_db(&src, set.disk_cache)?;
            let c = db.open()?;
            match other {
                Cmd::Info => {
                    println!("{:<16} {}", "file", src.display());
                    match &db {
                        archive::Db::File(p) if *p != src => println!("{:<16} {}", "unpacked", p.display()),
                        _ => {}
                    }
                    query::info(&c)
                }
                Cmd::Ls { target, n, sort } => query::ls(&c, target.as_deref(), n, &sort),
                Cmd::Top { n, under, ext, older_days, dirs } => {
                    query::top(&c, n, under.as_deref(), ext.as_deref(), older_days, dirs)
                }
                Cmd::Ext { n, under } => query::ext(&c, n, under.as_deref()),
                Cmd::Find { pattern, n, dirs } => query::find(&c, &pattern, n, dirs),
                Cmd::Sql { query: q, n } => query::sql(&c, &q, n),
                Cmd::Dupes { min_gb, n, same_name } => query::dupes(&c, min_gb, n, same_name),
                _ => unreachable!(),
            }
        }
    }
}

fn cmd_scan(set: &Settings, root: &str, method: Method, threads: usize, out: Option<PathBuf>, compress: bool, quiet: bool) -> query::R<()> {
    let (stamp, _) = local_stamp();
    let out = out.unwrap_or_else(|| set.snapshot_dir().join(format!("{}_{stamp}.{}", rustreesize::snapshot::label_for(root), archive::EXT)));
    let compress = archive::wants_compression(&out, compress);
    let st = scan::Stats::default();
    rustreesize::snapshot::create(root, method, threads, &out, compress, set.disk_cache, &st, !quiet, &|_| {})?;
    Ok(())
}

fn cmd_bench(root: &str, method: Method, threads: &[usize], runs: usize) -> query::R<()> {
    let log = scan::Logger::new(None)?;
    // (entries, time)
    let run = |threads: usize, progress: bool| -> std::io::Result<(u64, std::time::Duration)> {
        let st = scan::Stats::default();
        let t = if method == Method::Folders {
            scan::scan_with(root, threads, false, &log, progress, &st)?.1
        } else {
            scan::scan_method(root, method, threads, &log, progress, &st)?.1
        };
        let relaxed = std::sync::atomic::Ordering::Relaxed;
        Ok((st.dirs.load(relaxed) + st.files.load(relaxed), t))
    };
    let backup = scan::enable_backup_privilege();
    eprintln!(
        "Benchmark on {root} │ logical cores {} │ backup privilege {backup}",
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0)
    );
    eprintln!("Warming up (fills the file system cache, not counted) …");
    let (n, cold) = run(default_threads(), true)?;
    eprintln!("  {} entries in {:.2}s (cold)", thousands(n), cold.as_secs_f64());
    println!("{:>8} {:>10} {:>14} {:>9}", "Threads", "Time", "Entries/s", "Speedup");
    let mut base = 0f64;
    let mut best = (0usize, 0f64);
    for &t in threads {
        let mut best_secs = f64::MAX;
        for _ in 0..runs.max(1) {
            best_secs = best_secs.min(run(t, false)?.1.as_secs_f64());
        }
        let rate = n as f64 / best_secs;
        if base == 0.0 {
            base = rate;
        }
        if rate > best.1 {
            best = (t, rate);
        }
        println!("{:>8} {:>9.2}s {:>14} {:>8.2}x", t, best_secs, thousands(rate as u64), rate / base);
    }
    println!("Best: {} threads ({} entries/s)", best.0, thousands(best.1 as u64));
    Ok(())
}
