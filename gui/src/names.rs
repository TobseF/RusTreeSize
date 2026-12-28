//! All names of a snapshot in RAM, so that a search does not have to read the whole database.
//! There is no index over the text: comparing every name on all cores takes a few hundredths of a
//! second for millions of entries, and unlike a database index it works for any regular expression.

use regex::Regex;
use rustreesize::archive::Db;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Time between the first complete frame of a snapshot and the start of loading
const START_DELAY: Duration = Duration::from_millis(500);

/// Number of queries that somebody is waiting for
static FOREGROUND: AtomicUsize = AtomicUsize::new(0);

/// Loading pauses as long as one of these exists. Hold it during every query the user waits for.
pub struct Foreground(());

impl Foreground {
    pub fn begin() -> Self {
        FOREGROUND.fetch_add(1, Relaxed);
        Foreground(())
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        FOREGROUND.fetch_sub(1, Relaxed);
    }
}

/// What a search needs to know about every entry, in the order of the ids
#[derive(Default)]
pub struct NameIndex {
    /// all names in one piece, without separators
    text: String,
    /// end of every name in `text`
    end: Vec<u32>,
    id: Vec<u32>,
    parent: Vec<u32>,
    alloc: Vec<u64>,
    is_dir: Vec<bool>,
}

pub struct Filter {
    /// `Some(true)`: only folders, `Some(false)`: only files
    pub dirs: Option<bool>,
    pub min_bytes: u64,
    /// only below this folder
    pub under: Option<i64>,
    /// without these entries and everything below them
    pub excluded: HashSet<i64>,
}

impl NameIndex {
    /// Returns `None` if `cancel` was set.
    fn load(db: &Db, cancel: &AtomicBool) -> Result<Option<Self>, String> {
        Self::read(db, cancel).map_err(|e| e.to_string())
    }

    fn read(db: &Db, cancel: &AtomicBool) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let c = db.open()?;
        let mut x = NameIndex::default();
        let mut st = c.prepare("SELECT id, parent, name, is_dir, alloc FROM entries ORDER BY id")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if x.id.len() % 256 == 0 {
                while FOREGROUND.load(Relaxed) > 0 && !cancel.load(Relaxed) {
                    thread::sleep(Duration::from_millis(1));
                }
                if cancel.load(Relaxed) {
                    return Ok(None);
                }
            }
            x.id.push(r.get(0)?);
            x.parent.push(r.get::<_, Option<u32>>(1)?.unwrap_or(0));
            x.text.push_str(r.get_ref(2)?.as_str()?);
            x.end.push(u32::try_from(x.text.len())?);
            x.is_dir.push(r.get(3)?);
            x.alloc.push(r.get::<_, i64>(4)?.max(0) as u64);
        }
        x.text.shrink_to_fit();
        x.end.shrink_to_fit();
        x.id.shrink_to_fit();
        x.parent.shrink_to_fit();
        x.alloc.shrink_to_fit();
        x.is_dir.shrink_to_fit();
        Ok(Some(x))
    }

    fn name(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.end[i - 1] as usize };
        &self.text[start..self.end[i] as usize]
    }

    /// For every id: is it the folder `top` or a folder below it?
    fn folders_below(&self, top: i64) -> Vec<bool> {
        let mut below = vec![false; self.id.last().map_or(0, |&n| n as usize + 1)];
        for i in 0..self.id.len() {
            // a parent always has a smaller id than its children, also after a rescan
            let id = self.id[i] as usize;
            below[id] = self.is_dir[i] && (id as i64 == top || (i > 0 && below[self.parent[i] as usize]));
        }
        below
    }

    /// For every id: is it one of these entries or below one of them?
    fn with_below(&self, top: &HashSet<i64>) -> Vec<bool> {
        let mut below = vec![false; self.id.last().map_or(0, |&n| n as usize + 1)];
        for i in 0..self.id.len() {
            let id = self.id[i];
            below[id as usize] = top.contains(&i64::from(id)) || (i > 0 && below[self.parent[i] as usize]);
        }
        below
    }

    /// Ids of the `limit` largest matches, largest first
    pub fn search(&self, re: &Regex, f: &Filter, limit: usize) -> Vec<i64> {
        let n = self.id.len();
        let below = f.under.map(|top| self.folders_below(top));
        let excluded = (!f.excluded.is_empty()).then(|| self.with_below(&f.excluded));
        let part = n.div_ceil(thread::available_parallelism().map_or(4, |n| n.get())).max(1);
        let mut hits: Vec<usize> = thread::scope(|s| {
            let work: Vec<_> = (0..n)
                .step_by(part)
                .map(|from| {
                    // every thread needs its own copy, otherwise they wait for each other's buffers
                    let (re, below, excluded) = (re.clone(), &below, &excluded);
                    s.spawn(move || {
                        (from..(from + part).min(n))
                            .filter(|&i| {
                                self.alloc[i] >= f.min_bytes
                                    && f.dirs.is_none_or(|d| d == self.is_dir[i])
                                    && below.as_ref().is_none_or(|b| i > 0 && b[self.parent[i] as usize])
                                    && excluded.as_ref().is_none_or(|x| !x[self.id[i] as usize])
                                    && re.is_match(self.name(i))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            work.into_iter().flat_map(|h| h.join().expect("search thread panicked")).collect()
        });
        let key = |&i: &usize| (std::cmp::Reverse(self.alloc[i]), i);
        if limit < hits.len() {
            hits.select_nth_unstable_by_key(limit, key);
            hits.truncate(limit);
        }
        hits.sort_unstable_by_key(key);
        hits.into_iter().map(|i| i64::from(self.id[i])).collect()
    }
}

/// The names of one snapshot, loaded in the background
#[derive(Default)]
pub enum Names {
    #[default]
    Off,
    /// the snapshot is on the screen since then; what it needs first goes first
    Waiting(Instant),
    Loading(Loader),
    Ready(Arc<NameIndex>),
    /// not tried again; the search uses the database
    Failed,
}

pub struct Loader {
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<Option<NameIndex>, String>>>,
}

impl Loader {
    fn start(db: Db) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        Loader { cancel, handle: Some(thread::spawn(move || {
            crate::platform::background_thread();
            NameIndex::load(&db, &c)
        })) }
    }
}

impl Drop for Loader {
    /// Waits for the thread: Windows cannot replace the file while it is still open.
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Names {
    /// Starts, finishes or drops the names, depending on whether they are wanted.
    /// Cheap, call it at the end of every frame that shows the snapshot.
    pub fn update(&mut self, db: &Db, wanted: bool) {
        match self {
            _ if !wanted => *self = Names::Off,
            Names::Off => *self = Names::Waiting(Instant::now()),
            Names::Waiting(t) if t.elapsed() >= START_DELAY => *self = Names::Loading(Loader::start(db.clone())),
            Names::Loading(l) if l.handle.as_ref().is_some_and(|h| h.is_finished()) => {
                let result = l.handle.take().map(|h| h.join());
                *self = match result {
                    Some(Ok(Ok(Some(x)))) => Names::Ready(Arc::new(x)),
                    _ => Names::Failed,
                };
            }
            _ => {}
        }
    }

    /// Not there yet, but will be
    pub fn loading(&self) -> bool {
        matches!(self, Names::Waiting(_) | Names::Loading(_))
    }

    pub fn ready(&self) -> Option<Arc<NameIndex>> {
        match self {
            Names::Ready(x) => Some(x.clone()),
            _ => None,
        }
    }
}
