//! Parallel directory scanner. Reading a directory is platform dependent
//! (`windows.rs`, `unix.rs`), everything else lives here. `mft.rs` is a faster alternative for
//! complete NTFS drives.
//! Work distribution: work stealing (crossbeam-deque), each thread works LIFO (depth first),
//! idle threads steal half of another thread's queue.

use crate::util::*;
use crossbeam_deque::{Injector, Steal, Stealer, Worker};
use std::fs::File;
use std::io::{BufWriter, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "windows.rs"]
mod sys;
#[cfg(unix)]
#[path = "unix.rs"]
mod sys;

#[cfg(windows)]
mod mft;

pub use sys::{enable_backup_privilege, is_admin};

/// How the entries are read
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Method {
    /// MFT for complete NTFS drives with administrator rights, otherwise folder by folder
    #[default]
    Auto,
    /// List every folder
    Folders,
    /// Read the NTFS Master File Table (Windows, administrator)
    Mft,
}

impl Method {
    pub const ALL: [Method; 3] = [Method::Auto, Method::Folders, Method::Mft];

    /// Name in the settings file and on the command line
    pub fn id(self) -> &'static str {
        match self {
            Method::Auto => "auto",
            Method::Folders => "folders",
            Method::Mft => "mft",
        }
    }

    pub fn parse(s: &str) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.id().eq_ignore_ascii_case(s))
    }
}

/// Directory attribute (Windows numbering, also used for snapshots on Linux)
const ATTR_DIR: u32 = 0x10;

pub struct Rec {
    pub id: u32,
    pub parent: u32,
    pub name: Box<str>,
    pub is_dir: bool,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    pub attrs: u32,
    /// File ID: NTFS/ReFS or device+inode (0 = unknown). Same ID = hardlink to the same data.
    pub fid: u128,
}

struct Job {
    id: u32,
    path: sys::DirPath,
}

#[derive(Default)]
pub struct Stats {
    pub dirs: AtomicU64,
    pub files: AtomicU64,
    pub size: AtomicU64,
    pub alloc: AtomicU64,
    pub errors: AtomicU64,
    pub links_skipped: AtomicU64,
    pending: AtomicU64,
    next_id: AtomicU64,
}

pub struct ScanResult {
    pub recs: Vec<Rec>,
    pub stats: Stats,
    pub elapsed: Duration,
}

pub struct Logger(Option<Mutex<BufWriter<File>>>);

impl Logger {
    pub fn new(path: Option<&Path>) -> std::io::Result<Self> {
        Ok(Logger(match path {
            Some(p) => Some(Mutex::new(BufWriter::new(File::create(p)?))),
            None => None,
        }))
    }
    pub fn line(&self, s: &str) {
        if let Some(m) = &self.0 {
            let mut w = m.lock().unwrap();
            let _ = writeln!(w, "{s}");
        }
    }
    fn err(&self, code: u32, text: &str, op: &str, path: &str) {
        if self.0.is_some() {
            self.line(&format!("ERROR\t{code}\t{text}\t{op}\t{path}"));
        }
    }
    pub fn flush(&self) {
        if let Some(m) = &self.0 {
            let _ = m.lock().unwrap().flush();
        }
    }
}

/// Scans `root`. `collect=false` only counts (for the benchmark).
pub fn scan(root: &str, threads: usize, collect: bool, log: &Logger, progress: bool) -> std::io::Result<ScanResult> {
    let st = Stats::default();
    let (recs, elapsed) = scan_with(root, threads, collect, log, progress, &st)?;
    Ok(ScanResult { recs, stats: st, elapsed })
}

/// Scans with the given method and also returns the one that was used (never `Auto`).
/// `Auto` falls back to listing the folders if the MFT cannot be read, `Mft` returns the error.
pub fn scan_method(
    root: &str,
    method: Method,
    threads: usize,
    log: &Logger,
    progress: bool,
    st: &Stats,
) -> std::io::Result<(Vec<Rec>, Duration, Method)> {
    let try_mft = match method {
        Method::Auto => is_admin() && is_ntfs_volume(root),
        Method::Folders => false,
        Method::Mft => true,
    };
    if try_mft {
        match scan_mft(root, threads, log, progress, st) {
            Ok((recs, elapsed)) => return Ok((recs, elapsed, Method::Mft)),
            Err(e) if method == Method::Mft => return Err(e),
            Err(e) => {
                log.line(&format!("# MFT scan failed, listing the folders instead: {e}"));
                for c in [&st.dirs, &st.files, &st.size, &st.alloc, &st.errors, &st.links_skipped] {
                    c.store(0, SeqCst);
                }
            }
        }
    }
    let (recs, elapsed) = scan_with(root, threads, true, log, progress, st)?;
    Ok((recs, elapsed, Method::Folders))
}

#[cfg(windows)]
fn scan_mft(root: &str, threads: usize, log: &Logger, progress: bool, st: &Stats) -> std::io::Result<(Vec<Rec>, Duration)> {
    let done = AtomicBool::new(false);
    let start = Instant::now();
    let recs = thread::scope(|s| {
        s.spawn(|| progress_loop(st, &done, start, progress));
        let r = mft::scan(root, threads, log, st);
        done.store(true, Release);
        r
    })?;
    let elapsed = start.elapsed();
    log.flush();
    Ok((recs, elapsed))
}

#[cfg(not(windows))]
fn scan_mft(_: &str, _: usize, _: &Logger, _: bool, _: &Stats) -> std::io::Result<(Vec<Rec>, Duration)> {
    let msg = crate::tr!("MFT-Scan gibt es nur unter Windows", "the MFT scan is only available on Windows");
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, msg))
}

/// Is `root` a complete NTFS drive?
fn is_ntfs_volume(root: &str) -> bool {
    #[cfg(windows)]
    return mft::is_ntfs_volume(root);
    #[cfg(not(windows))]
    {
        let _ = root;
        false
    }
}

/// Like `scan`, but with counters visible from outside (for progress displays, e.g. in the GUI).
/// `st` must be fresh (Stats::default()).
pub fn scan_with(
    root: &str,
    threads: usize,
    collect: bool,
    log: &Logger,
    progress: bool,
    st: &Stats,
) -> std::io::Result<(Vec<Rec>, Duration)> {
    let canon = std::fs::canonicalize(root)?; // Windows: returns \\?\C:\... (long path capable)
    let (rootp, root_display) = sys::root_path(&canon);
    let root_mtime = std::fs::metadata(&canon)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let threads = threads.max(1);
    st.pending.store(1, SeqCst);
    st.next_id.store(1, SeqCst);
    st.dirs.store(1, SeqCst);
    let injector = Injector::new();
    injector.push(Job { id: 0, path: rootp });
    let workers: Vec<Worker<Job>> = (0..threads).map(|_| Worker::new_lifo()).collect();
    let stealers: Vec<Stealer<Job>> = workers.iter().map(|w| w.stealer()).collect();
    let done = AtomicBool::new(false);
    let start = Instant::now();

    let mut parts: Vec<Vec<Rec>> = Vec::with_capacity(threads);
    thread::scope(|s| {
        let prog = s.spawn(|| progress_loop(st, &done, start, progress));
        let handles: Vec<_> = workers
            .into_iter()
            .enumerate()
            .map(|(i, w)| {
                let (inj, stl) = (&injector, &stealers);
                let scratch = sys::Scratch::new(&canon);
                s.spawn(move || run_worker(i, w, inj, stl, scratch, st, collect, log))
            })
            .collect();
        for h in handles {
            parts.push(h.join().expect("worker thread panicked"));
        }
        done.store(true, Release);
        let _ = prog.join();
    });
    let elapsed = start.elapsed();

    let mut recs = Vec::new();
    if collect {
        let total: usize = parts.iter().map(|p| p.len()).sum();
        recs.reserve_exact(total + 1);
        recs.push(Rec {
            id: 0,
            parent: 0,
            name: root_display.into_boxed_str(),
            is_dir: true,
            size: 0,
            alloc: 0,
            mtime: root_mtime,
            attrs: ATTR_DIR,
            fid: 0,
        });
        for p in parts {
            recs.extend(p);
        }
        recs.sort_unstable_by_key(|r| r.id);
    }
    log.flush();
    Ok((recs, elapsed))
}

fn run_worker(
    me: usize,
    local: Worker<Job>,
    inj: &Injector<Job>,
    stealers: &[Stealer<Job>],
    mut scratch: sys::Scratch,
    st: &Stats,
    collect: bool,
    log: &Logger,
) -> Vec<Rec> {
    let mut out = Vec::new();
    let mut idle = 0u32;
    loop {
        let job = local.pop().or_else(|| steal(&local, inj, stealers, me));
        match job {
            Some(job) => {
                idle = 0;
                sys::process(&job, &local, &mut scratch, st, collect, log, &mut out);
                st.pending.fetch_sub(1, AcqRel);
            }
            None => {
                if st.pending.load(Acquire) == 0 {
                    break;
                }
                idle += 1;
                if idle < 64 {
                    std::hint::spin_loop();
                } else if idle < 128 {
                    thread::yield_now();
                } else {
                    thread::sleep(Duration::from_micros(200));
                }
            }
        }
    }
    out
}

fn steal(local: &Worker<Job>, inj: &Injector<Job>, stealers: &[Stealer<Job>], me: usize) -> Option<Job> {
    loop {
        let mut retry = false;
        match inj.steal_batch_and_pop(local) {
            Steal::Success(j) => return Some(j),
            Steal::Retry => retry = true,
            Steal::Empty => {}
        }
        let n = stealers.len();
        for k in 1..n {
            let s = &stealers[(me + k) % n];
            match s.steal_batch_and_pop(local) {
                Steal::Success(j) => return Some(j),
                Steal::Retry => retry = true,
                Steal::Empty => {}
            }
        }
        if !retry {
            return None;
        }
    }
}

fn progress_loop(st: &Stats, done: &AtomicBool, start: Instant, enabled: bool) {
    if !enabled {
        return;
    }
    let tty = std::io::stderr().is_terminal();
    let pb = if tty {
        let pb = indicatif::ProgressBar::new_spinner();
        pb.set_style(
            indicatif::ProgressStyle::with_template("{spinner:.cyan} [{elapsed_precise}] {msg}").unwrap(),
        );
        Some(pb)
    } else {
        None
    };
    let mut last_entries = 0u64;
    let mut last_t = Instant::now();
    let mut last_print = Instant::now();
    let mut rate = 0f64;
    while !done.load(Acquire) {
        thread::sleep(Duration::from_millis(100));
        let d = st.dirs.load(Relaxed);
        let f = st.files.load(Relaxed);
        let entries = d + f;
        let dt = last_t.elapsed().as_secs_f64();
        if dt >= 0.5 {
            let inst = (entries - last_entries) as f64 / dt;
            rate = if rate == 0.0 { inst } else { rate * 0.6 + inst * 0.4 };
            last_entries = entries;
            last_t = Instant::now();
        }
        let msg = format!(
            "folders {:>8} │ files {:>8} │ disk {:>10} │ {:>7} entries/s │ queue {:>7} │ errors {}",
            short(d),
            short(f),
            human(st.alloc.load(Relaxed)),
            short(rate as u64),
            short(st.pending.load(Relaxed)),
            st.errors.load(Relaxed)
        );
        if let Some(pb) = &pb {
            pb.set_message(msg);
            pb.tick();
        } else if last_print.elapsed() >= Duration::from_secs(5) {
            eprintln!("[{:>7.1}s] {msg}", start.elapsed().as_secs_f64());
            last_print = Instant::now();
        }
    }
    if let Some(pb) = pb {
        pb.finish_and_clear();
    }
}
