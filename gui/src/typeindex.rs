//! Space per file extension of every folder, in RAM. The tiles need it for thousands of folders at once,
//! which is far too much for a database query each. Files are summed up per folder and extension,
//! and the folders are in depth-first order: everything below a folder is one contiguous range.

use crate::data::Node;
use crate::names::Foreground;
use rusqlite::{Connection, InterruptHandle};
use rustreesize::archive::Db;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The files with one extension directly in one folder
#[derive(Clone)]
struct Part {
    alloc: Cell<u64>,
    ext: u32,
    files: Cell<u32>,
}

/// All files with one extension
#[derive(Clone, Debug, PartialEq)]
pub struct Stat {
    /// index in [`TypeIndex::ext`]
    pub ext: u32,
    pub files: u64,
    pub alloc: u64,
}

#[derive(Default)]
pub struct TypeIndex {
    /// lower case, empty = no extension
    exts: Vec<String>,
    ext_ids: HashMap<String, u32>,
    /// ids of all folders, ascending, and their positions in depth-first order
    folders: Vec<u32>,
    pos: Vec<u32>,
    /// by position: end of the subtree, and start in `parts` (one more at the end)
    end: Vec<u32>,
    first: Vec<u32>,
    parts: Vec<Part>,
    /// original values of the parts changed by `exclude`: (index, space, files)
    changed: RefCell<Vec<(usize, u64, u32)>>,
}

/// Takes the entries in the order of their ids; a parent has a smaller id than its children.
#[derive(Default)]
struct Builder {
    exts: Vec<String>,
    ext_ids: HashMap<String, u32>,
    folders: Vec<u32>,
    parents: Vec<u32>,
    /// (folder id, files)
    parts: Vec<(u32, Part)>,
    /// start of the parts of the folder seen last
    run: usize,
}

impl Builder {
    fn folder(&mut self, id: u32, parent: u32) {
        self.folders.push(id);
        self.parents.push(parent);
    }

    fn file(&mut self, parent: u32, ext: &str, alloc: u64) {
        let ext = match self.ext_ids.get(ext) {
            Some(&i) => i,
            None => {
                let i = self.exts.len() as u32;
                self.exts.push(ext.into());
                self.ext_ids.insert(ext.into(), i);
                i
            }
        };
        // files of a folder mostly follow each other; what is left over is merged in `finish`
        if self.parts.get(self.run).is_none_or(|p| p.0 != parent) {
            self.run = self.parts.len();
        }
        if let Some((_, p)) = self.parts[self.run..].iter_mut().find(|(_, p)| p.ext == ext) {
            *p.alloc.get_mut() += alloc;
            *p.files.get_mut() += 1;
        } else {
            self.parts.push((parent, Part { alloc: alloc.into(), ext, files: 1.into() }));
        }
    }

    fn finish(mut self) -> TypeIndex {
        let n = self.folders.len();
        let mut index = vec![0u32; self.folders.last().map_or(0, |&i| i as usize + 1)];
        for (i, &id) in self.folders.iter().enumerate() {
            index[id as usize] = i as u32;
        }
        let at = |id: u32| index.get(id as usize).copied().unwrap_or(0) as usize;

        // size of the subtrees, then positions: the children of a folder one after the other
        let mut size = vec![1u32; n];
        for i in (1..n).rev() {
            size[at(self.parents[i])] += size[i];
        }
        let (mut pos, mut next, mut end) = (vec![0u32; n], vec![1u32; n], vec![0u32; n]);
        for i in 0..n {
            if i > 0 {
                let p = at(self.parents[i]);
                pos[i] = next[p];
                next[p] += size[i];
                next[i] = pos[i] + 1;
            }
            end[pos[i] as usize] = pos[i] + size[i];
        }

        for (folder, _) in &mut self.parts {
            *folder = pos.get(at(*folder)).copied().unwrap_or(0);
        }
        self.parts.sort_unstable_by_key(|(f, p)| (*f, p.ext));
        self.parts.dedup_by(|b, a| {
            let same = (a.0, a.1.ext) == (b.0, b.1.ext);
            if same {
                *a.1.alloc.get_mut() += b.1.alloc.get();
                *a.1.files.get_mut() += b.1.files.get();
            }
            same
        });
        let mut first = vec![0u32; n + 1];
        for (f, _) in self.parts.iter().filter(|_| n > 0) {
            first[*f as usize + 1] += 1;
        }
        for i in 0..n {
            first[i + 1] += first[i];
        }
        self.folders.shrink_to_fit();
        let parts = self.parts.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
        TypeIndex { exts: self.exts, ext_ids: self.ext_ids, folders: self.folders, pos, end, first, parts, changed: RefCell::default() }
    }
}

impl TypeIndex {
    fn read(c: &Connection) -> Result<Self, Box<dyn std::error::Error>> {
        let mut b = Builder::default();
        let mut st = c.prepare("SELECT id, parent, is_dir, dup, alloc, ext FROM entries ORDER BY id")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let parent = r.get::<_, Option<u32>>(1)?.unwrap_or(0);
            if r.get::<_, bool>(2)? {
                b.folder(r.get(0)?, parent);
            } else if !r.get::<_, bool>(3)? {
                b.file(parent, r.get_ref(5)?.as_str_or_null()?.unwrap_or(""), r.get::<_, i64>(4)?.max(0) as u64);
            }
        }
        Ok(b.finish())
    }

    pub fn ext(&self, i: u32) -> &str {
        &self.exts[i as usize]
    }

    /// Number of different extensions
    pub fn exts(&self) -> usize {
        self.exts.len()
    }

    pub fn ext_of(&self, file_name: &str) -> Option<u32> {
        self.ext_ids.get(&rustreesize::db::ext_of(file_name).unwrap_or_default()).copied()
    }

    /// Calls `f(extension, files, space)` for everything below a folder; an extension can come more than once.
    pub fn below(&self, folder: i64, mut f: impl FnMut(u32, u32, u64)) {
        let Some(p) = self.position(folder) else { return };
        for p in self.parts[self.range(p, self.end[p] as usize)].iter().filter(|p| p.files.get() > 0) {
            f(p.ext, p.files.get(), p.alloc.get());
        }
    }

    fn position(&self, folder: i64) -> Option<usize> {
        let i = self.folders.binary_search(&u32::try_from(folder).ok()?).ok()?;
        Some(self.pos[i] as usize)
    }

    /// Parts of the folders from one position up to another
    fn range(&self, from: usize, to: usize) -> Range<usize> {
        self.first[from] as usize..self.first[to] as usize
    }

    /// Leaves these entries out from now on, and only these
    pub fn exclude(&self, entries: &[Node]) {
        let mut changed = self.changed.borrow_mut();
        // backwards, because a part can have been changed more than once
        for (i, alloc, files) in changed.drain(..).rev() {
            self.parts[i].alloc.set(alloc);
            self.parts[i].files.set(files);
        }
        for n in entries {
            let Some(p) = self.position(if n.is_dir { n.id } else { n.parent.unwrap_or(0) }) else { continue };
            let range = self.range(p, if n.is_dir { self.end[p] as usize } else { p + 1 });
            let ext = if n.is_dir { None } else { self.ext_of(&n.name) };
            // an additional hardlink name was not counted
            if n.dup || (!n.is_dir && ext.is_none()) {
                continue;
            }
            for i in range {
                let p = &self.parts[i];
                if p.files.get() == 0 || ext.is_some_and(|e| e != p.ext) {
                    continue;
                }
                changed.push((i, p.alloc.get(), p.files.get()));
                let (alloc, files) = if n.is_dir { (p.alloc.get(), p.files.get()) } else { (n.alloc, 1) };
                p.alloc.set(p.alloc.get().saturating_sub(alloc));
                p.files.set(p.files.get() - files);
            }
        }
    }

    /// Everything below a folder, largest type first
    pub fn stats(&self, folder: i64) -> Vec<Stat> {
        let mut sum: Vec<_> = (0..self.exts.len() as u32).map(|ext| Stat { ext, files: 0, alloc: 0 }).collect();
        self.below(folder, |e, files, alloc| {
            sum[e as usize].files += u64::from(files);
            sum[e as usize].alloc += alloc;
        });
        sum.retain(|s| s.files > 0);
        sum.sort_by(|a, b| b.alloc.cmp(&a.alloc).then_with(|| self.ext(a.ext).cmp(self.ext(b.ext))));
        sum
    }
}

struct Loader {
    interrupt: InterruptHandle,
    handle: Option<JoinHandle<Result<TypeIndex, String>>>,
}

impl Drop for Loader {
    /// Waits for the thread: Windows cannot replace the file while it is still open.
    fn drop(&mut self) {
        let Some(h) = self.handle.take() else { return };
        while !h.is_finished() {
            // repeated, because it has no effect before the query has started
            self.interrupt.interrupt();
            thread::sleep(Duration::from_millis(1));
        }
        let _ = h.join();
    }
}

/// The index of one snapshot, loaded in the background
#[derive(Default)]
pub enum Types {
    #[default]
    Off,
    Loading(Loading),
    Ready(Rc<TypeIndex>),
    Failed(String),
}

pub struct Loading(Loader);

impl Types {
    /// Starts or finishes loading; call it every frame while the types are visible.
    pub fn load(&mut self, db: &Db) {
        match self {
            Types::Off => {
                *self = match db.open() {
                    Ok(c) => {
                        let interrupt = c.get_interrupt_handle();
                        let handle = thread::spawn(move || {
                            let _first = Foreground::begin();
                            TypeIndex::read(&c).map_err(|e| e.to_string())
                        });
                        Types::Loading(Loading(Loader { interrupt, handle: Some(handle) }))
                    }
                    Err(e) => Types::Failed(e.to_string()),
                }
            }
            Types::Loading(l) if l.0.handle.as_ref().is_some_and(|h| h.is_finished()) => {
                let result = l.0.handle.take().map(|h| h.join());
                *self = match result {
                    Some(Ok(Ok(x))) => Types::Ready(Rc::new(x)),
                    Some(Ok(Err(e))) => Types::Failed(e),
                    _ => Types::Failed("thread panicked".into()),
                };
            }
            _ => {}
        }
    }

    /// Stops loading, but keeps a finished index
    pub fn stop(&mut self) {
        if matches!(self, Types::Loading(_)) {
            *self = Types::Off;
        }
    }

    pub fn ready(&self) -> Option<&Rc<TypeIndex>> {
        match self {
            Types::Ready(x) => Some(x),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Types::Failed(e) => Some(e),
            _ => None,
        }
    }
}

/// Folder 0 with these files, without a database
#[cfg(test)]
pub fn flat(files: &[(&str, u64)]) -> Rc<TypeIndex> {
    let mut b = Builder::default();
    b.folder(0, 0);
    for (ext, alloc) in files {
        b.file(0, ext, *alloc);
    }
    Rc::new(b.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The folders are interleaved, as in a snapshot of the file table or after a rescan.
    #[test]
    fn every_folder_has_the_files_below_it() {
        let mut b = Builder::default();
        b.folder(0, 0);
        b.folder(1, 0);
        b.folder(2, 0);
        b.folder(4, 1);
        b.file(1, "a", 1);
        b.file(2, "a", 10);
        b.file(4, "b", 100);
        b.file(1, "a", 1000);
        b.folder(9, 2);
        b.folder(11, 4);
        b.file(11, "a", 10_000);
        b.file(0, "c", 5);
        let x = b.finish();
        let stats = |id| x.stats(id).iter().map(|s| (x.ext(s.ext).to_string(), s.files, s.alloc)).collect::<Vec<_>>();
        let e = |ext: &str, files, alloc| (ext.to_string(), files, alloc);
        assert_eq!(stats(0), [e("a", 4, 11_011), e("b", 1, 100), e("c", 1, 5)]);
        assert_eq!(stats(1), [e("a", 3, 11_001), e("b", 1, 100)]);
        assert_eq!(stats(2), [e("a", 1, 10)]);
        assert_eq!(stats(4), [e("a", 1, 10_000), e("b", 1, 100)]);
        assert_eq!(stats(11), [e("a", 1, 10_000)]);
        assert!(stats(9).is_empty());
        assert!(stats(3).is_empty(), "not a folder");
    }
}
