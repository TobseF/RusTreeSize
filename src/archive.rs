//! Compressed snapshots.
//!
//! New snapshots are named `.trsnp`, whether compressed or not (SQLite); the two are told
//! apart by content. A compressed one is a ZIP with `info.ini`, `thumbnail.png` (see
//! `snapinfo`) and `snapshot.db.zst`. The database is compressed in chunks, so it can be read
//! without unpacking it (see `blocks`).
//!
//! Unpacking is still needed in these cases:
//! - Older snapshots: `.db.zst` and `.trsnp` with a single zstd stream, `.zip` files containing a .db.
//! - The setting "disk cache", which saves RAM.
//!
//! They are unpacked once into a cache (`%TEMP%\rustreesize-cache`) and opened there. A small stamp
//! file remembers size and modification time of the archive; while both match, it is not unpacked again.
//! Changing a snapshot (rescan, delete) needs a writable database, see `WorkFile`.
//!
//! Measured on a 1.7 GB snapshot (9 million entries), zstd level 9: 334 MB in 1.8 s, a single stream
//! 272 MB; ZIP/Deflate 353 MB. More in `bench/snapshot-read`.

use crate::blocks::{self, Blocks};
use rusqlite::{Connection, OpenFlags};
use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, BufReader, BufWriter, Read, Write};
use zip::write::SimpleFileOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const ZSTD_LEVEL: i32 = 9;
/// Default extension for snapshot files (without dot)
pub const EXT: &str = "trsnp";
/// Number of unpacked snapshots kept in the cache
const CACHE_KEEP: usize = 3;
/// Name of the database inside a compressed snapshot
const DB_ENTRY: &str = "snapshot.db.zst";
/// Extension of a `WorkFile`
const WORK_EXT: &str = "work";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Db,
    Zst,
    Zip,
}

pub fn kind(p: &Path) -> Kind {
    let n = p.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
    if is_trsnp(p) {
        sniff(p)
    } else if n.ends_with(".zst") {
        Kind::Zst
    } else if n.ends_with(".zip") {
        Kind::Zip
    } else {
        Kind::Db
    }
}

pub fn is_compressed(p: &Path) -> bool {
    kind(p) != Kind::Db
}

fn is_trsnp(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case(EXT)).unwrap_or(false)
}

/// Format of a `.trsnp` based on its first bytes; missing files count as uncompressed
fn sniff(p: &Path) -> Kind {
    let mut magic = [0u8; 4];
    match File::open(p).and_then(|mut f| f.read_exact(&mut magic)) {
        Ok(()) if magic == [0x28, 0xB5, 0x2F, 0xFD] => Kind::Zst,
        Ok(()) if magic == *b"PK\x03\x04" => Kind::Zip,
        _ => Kind::Db,
    }
}

/// Should a newly written snapshot `out` be compressed? For `.trsnp` `default` decides,
/// otherwise the extension.
pub fn wants_compression(out: &Path, default: bool) -> bool {
    if is_trsnp(out) {
        default
    } else {
        kind(out) != Kind::Db
    }
}

/// Does the file look like a snapshot? (.trsnp, .db, .db.zst, .zip)
pub fn is_snapshot_file(p: &Path) -> bool {
    let n = p.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
    is_trsnp(p) || n.ends_with(".db") || n.ends_with(".db.zst") || n.ends_with(".zip")
}

/// Path without archive extension: `X.db.zst` → `X.db`, `X.zip` → `X.db`, `X.trsnp` stays
pub fn db_name(p: &Path) -> PathBuf {
    if is_trsnp(p) {
        return p.to_path_buf();
    }
    match kind(p) {
        Kind::Db => p.to_path_buf(),
        Kind::Zst => {
            let s = p.with_extension("");
            if kind(&s) == Kind::Db && s.extension().map(|e| e == "db").unwrap_or(false) {
                s
            } else {
                s.with_extension("db")
            }
        }
        Kind::Zip => p.with_extension("db"),
    }
}

/// Name of the compressed version: `X.db` and `X.zip` → `X.trsnp`; `X.trsnp` and `X.db.zst` stay
pub fn compressed_name(p: &Path) -> PathBuf {
    if !is_trsnp(p) && kind(p) == Kind::Zst {
        p.to_path_buf()
    } else {
        p.with_extension(EXT)
    }
}

pub fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("rustreesize-cache")
}

/// Location of the unpacked database for an archive (depends on the full path)
pub fn cache_path(src: &Path) -> PathBuf {
    let abs = std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf());
    let mut h = DefaultHasher::new();
    abs.to_string_lossy().to_lowercase().hash(&mut h);
    let stem = db_name(src).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "snapshot".into());
    cache_dir().join(format!("{stem}-{:08x}.db", h.finish() as u32))
}

fn stamp_path(cache: &Path) -> PathBuf {
    cache.with_extension("stamp")
}

fn stamp_of(src: &Path) -> Option<String> {
    let m = std::fs::metadata(src).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some(format!("{} {t}", m.len()))
}

fn write_stamp(src: &Path, cache: &Path) -> io::Result<()> {
    let s = stamp_of(src).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, src.display().to_string()))?;
    std::fs::write(stamp_path(cache), s)
}

/// Path of the directly openable database, if no unpacking is needed
pub fn ready_path(src: &Path) -> Option<PathBuf> {
    if !is_compressed(src) {
        return Some(src.to_path_buf());
    }
    let c = cache_path(src);
    let ok = c.is_file() && std::fs::read_to_string(stamp_path(&c)).ok() == stamp_of(src);
    if ok {
        // mark as most recently used
        let _ = std::fs::OpenOptions::new().append(true).open(stamp_path(&c)).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        Some(c)
    } else {
        None
    }
}

/// A snapshot database that can be opened without further preparation
#[derive(Clone)]
pub enum Db {
    /// SQLite file: an uncompressed snapshot or its unpacked copy in the cache
    File(PathBuf),
    /// read directly from the compressed snapshot
    Blocks(Arc<Blocks>),
}

impl Db {
    /// New read-only connection
    pub fn open(&self) -> rusqlite::Result<Connection> {
        match self {
            Db::File(p) => {
                let c = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                let _ = c.execute_batch("PRAGMA mmap_size=4294967296; PRAGMA cache_size=-200000;");
                Ok(c)
            }
            Db::Blocks(b) => blocks::connect(b),
        }
    }
}

/// The database of a snapshot, if it does not have to be unpacked first (see `materialize`).
/// With `disk_cache` a compressed snapshot is only used unpacked.
pub fn ready(src: &Path, disk_cache: bool) -> Option<Db> {
    if !disk_cache && is_compressed(src) {
        if let Ok(b) = open_blocks(src) {
            return Some(Db::Blocks(Arc::new(b)));
        }
    }
    ready_path(src).map(Db::File)
}

/// Fails for older snapshots with a single zstd stream
fn open_blocks(src: &Path) -> io::Result<Blocks> {
    let f = File::open(src)?;
    let (start, len) = match kind(src) {
        Kind::Zst => (0, f.metadata()?.len()),
        Kind::Zip => {
            let mut z = zip::ZipArchive::new(BufReader::new(&f)).map_err(io::Error::other)?;
            let e = z.by_name(DB_ENTRY).map_err(io::Error::other)?;
            if e.compression() != zip::CompressionMethod::Stored {
                return Err(io::ErrorKind::Unsupported.into());
            }
            (e.data_start(), e.size())
        }
        Kind::Db => return Err(io::ErrorKind::Unsupported.into()),
    };
    Blocks::new(f, start, len)
}

/// Counts bytes read (for the progress display)
struct Counting<'a, R> {
    inner: R,
    done: u64,
    total: u64,
    progress: &'a dyn Fn(u64, u64),
    last: u64,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        if self.done - self.last > 8 << 20 {
            self.last = self.done;
            (self.progress)(self.done, self.total);
        }
        Ok(n)
    }
}

/// Returns the path of an openable database; compressed snapshots are unpacked into the cache if needed.
/// `progress(read, total)` refers to the archive file.
pub fn materialize(src: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<PathBuf> {
    if let Some(p) = ready_path(src) {
        return Ok(p);
    }
    let cache = cache_path(src);
    std::fs::create_dir_all(cache_dir())?;
    prune_cache(&cache);
    let tmp = cache.with_extension("tmp");
    unpack(src, &tmp, progress)?;
    let _ = std::fs::remove_file(&cache);
    std::fs::rename(&tmp, &cache)?;
    write_stamp(src, &cache)?;
    Ok(cache)
}

/// Unpacks the database of a compressed snapshot to `out`.
/// `progress(read, total)` refers to the archive file.
pub fn unpack(src: &Path, out: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<()> {
    let total = std::fs::metadata(src)?.len();
    let mut w = BufWriter::with_capacity(4 << 20, File::create(out)?);
    match kind(src) {
        Kind::Zst => {
            let r = Counting { inner: File::open(src)?, done: 0, total, progress, last: 0 };
            zstd::stream::copy_decode(BufReader::with_capacity(4 << 20, r), &mut w)?;
        }
        Kind::Zip => {
            let mut z = zip::ZipArchive::new(BufReader::new(File::open(src)?)).map_err(io::Error::other)?;
            let names: Vec<String> = z.file_names().map(str::to_string).collect();
            let name = names
                .iter()
                .find(|n| n.as_str() == DB_ENTRY)
                .or_else(|| names.iter().find(|n| n.to_lowercase().ends_with(".db") || n.to_lowercase().ends_with(".trsnp")))
                .or_else(|| names.iter().find(|n| !n.ends_with('/')))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, crate::tr!("ZIP enthält keine .db", "ZIP contains no .db")))?;
            let f = z.by_name(name).map_err(io::Error::other)?;
            // progress refers to the size of the entry here
            let size = f.size().max(1);
            let mut r = Counting { inner: f, done: 0, total: size, progress, last: 0 };
            if name.to_lowercase().ends_with(".zst") {
                zstd::stream::copy_decode(r, &mut w)?;
            } else {
                io::copy(&mut r, &mut w)?;
            }
        }
        Kind::Db => return Err(io::Error::new(io::ErrorKind::InvalidInput, "not compressed")),
    }
    w.flush()?;
    progress(total, total);
    Ok(())
}

/// Temporary unpacked database, to create or change a snapshot. Deleted when dropped.
pub struct WorkFile(PathBuf);

impl WorkFile {
    /// Only reserves a name in the cache folder, `for_archive` makes it recognizable
    pub fn new(for_archive: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(cache_dir())?;
        remove_stale();
        Ok(WorkFile(cache_path(for_archive).with_extension(format!("{}.{WORK_EXT}", std::process::id()))))
    }

    /// With the database of the compressed snapshot `src`
    pub fn unpack(src: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<Self> {
        let f = WorkFile::new(src)?;
        unpack(src, &f.0, progress)?;
        Ok(f)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Removes work files of a crashed program. Newer ones may belong to another running one.
fn remove_stale() {
    let Ok(rd) = std::fs::read_dir(cache_dir()) else { return };
    for e in rd.flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if e.path().extension().is_some_and(|x| x == WORK_EXT) && age.is_some_and(|a| a.as_secs() > 24 * 3600) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Compresses `db` to `out` (via a temporary file, so there are never partial archives).
/// The result is a snapshot ZIP, or a bare zstd file if `out` ends in `.zst`.
/// Returns the size of the archive.
pub fn compress(db: &Path, out: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<u64> {
    let total = std::fs::metadata(db)?.len();
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let r = Counting { inner: File::open(db)?, done: 0, total, progress, last: 0 };
        let mut r = BufReader::with_capacity(4 << 20, r);
        let mut w = BufWriter::with_capacity(4 << 20, File::create(&tmp)?);
        if out.extension().map(|e| e.eq_ignore_ascii_case("zst")).unwrap_or(false) {
            blocks::write(&mut r, &mut w, ZSTD_LEVEL)?;
            w.flush()?;
        } else {
            let mut zip = zip::ZipWriter::new(w);
            let deflate = SimpleFileOptions::default();
            let stored = deflate.compression_method(zip::CompressionMethod::Stored);
            // info and thumbnail first; a file that is no snapshot database is stored without them
            if let Ok((ini, png)) = crate::snapinfo::describe(db) {
                zip.start_file(crate::snapinfo::INFO_NAME, deflate)?;
                zip.write_all(ini.as_bytes())?;
                zip.start_file(crate::snapinfo::THUMBNAIL_NAME, stored)?;
                zip.write_all(&png)?;
            }
            zip.start_file(DB_ENTRY, stored.large_file(true))?;
            blocks::write(&mut r, &mut zip, ZSTD_LEVEL)?;
            zip.finish()?.flush()?;
        }
    }
    // replaces an existing file; `out` may also be `db` itself
    std::fs::rename(&tmp, out)?;
    progress(total, total);
    Ok(std::fs::metadata(out)?.len())
}

/// After changes to the unpacked database: rewrite the archive and update the cache stamp.
pub fn store_back(cache_db: &Path, archive: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<u64> {
    let out = if kind(archive) == Kind::Zip {
        // a `.zip` becomes `.trsnp` when written back
        compressed_name(archive)
    } else {
        archive.to_path_buf()
    };
    let n = compress(cache_db, &out, progress)?;
    if out == archive {
        write_stamp(archive, cache_db)?;
    }
    Ok(n)
}

/// Rename an archive and take its cache along (the cache file must not be open).
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let (cf, ct) = (cache_path(from), cache_path(to));
    let cached = ready_path(from).is_some() && is_compressed(from);
    // replaces an existing file; if that fails, the old one is still there
    std::fs::rename(from, to)?;
    if cached && cf != ct {
        let _ = std::fs::remove_file(&ct);
        if std::fs::rename(&cf, &ct).is_ok() {
            let _ = std::fs::remove_file(stamp_path(&cf));
            let _ = write_stamp(to, &ct);
        }
    } else if cached {
        let _ = write_stamp(to, &ct);
    } else {
        // belongs to the replaced file and can never be used again
        let _ = std::fs::remove_file(stamp_path(&ct));
        let _ = std::fs::remove_file(&ct);
    }
    Ok(())
}

/// Mark the cache file of `archive` (already in place) as valid
pub fn mark_cached(archive: &Path) -> io::Result<()> {
    write_stamp(archive, &cache_path(archive))
}

/// Create the cache folder and prune old entries before a new cache file is created
pub fn prepare_cache(for_archive: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(cache_dir())?;
    let c = cache_path(for_archive);
    prune_cache(&c);
    Ok(c)
}

/// Adopt (move) an existing database as cache content for `archive`.
/// If that fails (different drive), nothing happens; it is unpacked later.
pub fn adopt(db: &Path, archive: &Path) -> bool {
    let c = cache_path(archive);
    if std::fs::create_dir_all(cache_dir()).is_err() {
        return false;
    }
    prune_cache(&c);
    let _ = std::fs::remove_file(&c);
    std::fs::rename(db, &c).is_ok() && write_stamp(archive, &c).is_ok()
}

/// Remove older cache entries (the most recently used stay). Open files are simply left alone.
fn prune_cache(keep: &Path) {
    let Ok(rd) = std::fs::read_dir(cache_dir()) else { return };
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "stamp").unwrap_or(false))
        .filter(|p| p.with_extension("db") != keep)
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, stamp) in v.into_iter().skip(CACHE_KEEP.saturating_sub(1)) {
        if std::fs::remove_file(stamp.with_extension("db")).is_ok() {
            let _ = std::fs::remove_file(&stamp);
        }
    }
    // leftovers of aborted unpacking
    if let Ok(rd) = std::fs::read_dir(cache_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "tmp").unwrap_or(false) && p != keep.with_extension("tmp") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

/// Space used by the cache
pub fn cache_size() -> u64 {
    std::fs::read_dir(cache_dir())
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Clear the cache (open files stay). Returns the bytes freed.
pub fn clear_cache() -> u64 {
    remove_stale();
    let mut freed = 0;
    if let Ok(rd) = std::fs::read_dir(cache_dir()) {
        for e in rd.flatten() {
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            let p = e.path();
            if p.extension().map(|x| x == "db").unwrap_or(false) {
                if std::fs::remove_file(&p).is_ok() {
                    freed += len;
                    let _ = std::fs::remove_file(stamp_path(&p));
                }
            }
        }
    }
    freed
}

/// All snapshot files in a folder: (modification time, path)
pub fn list_dir(dir: &Path) -> Vec<(std::time::SystemTime, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && is_snapshot_file(&p) {
                let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                out.push((t, p));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Rec;

    /// Snapshot with enough entries for many chunks
    fn database(dir: &Path) -> PathBuf {
        let rec = |id: u32| Rec {
            id,
            // folders with 49 files each
            parent: if id % 50 == 0 { 0 } else { id / 50 * 50 },
            name: if id == 0 { "C:\\".into() } else { format!("entry {:x}", id.wrapping_mul(2_654_435_761)).into() },
            is_dir: id % 50 == 0,
            size: u64::from(id) * 7,
            alloc: u64::from(id) * 8,
            mtime: 0,
            attrs: 0,
            fid: 0,
        };
        let recs: Vec<Rec> = (0..60_000).map(rec).collect();
        let db = dir.join("a.db");
        crate::db::write(&db, &recs, &crate::db::aggregate(&recs), &[]).unwrap();
        db
    }

    /// Goes through table and index
    fn sums(db: &Db) -> (i64, i64, String) {
        let c = db.open().unwrap();
        let ok: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(ok, "ok");
        c.query_row("SELECT COUNT(*), SUM(alloc), (SELECT name FROM entries WHERE parent=100 ORDER BY alloc DESC LIMIT 1) FROM entries", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
    }

    #[test]
    fn compressed_snapshots_are_read_directly() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        let want = sums(&Db::File(db.clone()));
        for name in ["a.trsnp", "b.db.zst"] {
            let packed = dir.path().join(name);
            compress(&db, &packed, &|_, _| {}).unwrap();
            let direct = ready(&packed, false).unwrap();
            assert!(matches!(direct, Db::Blocks(_)));
            // several connections at the same time
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| assert_eq!(sums(&direct), want));
                }
            });
            let c = direct.open().unwrap();
            assert!(c.execute("DELETE FROM entries", []).is_err(), "read only");
            assert!(ready(&packed, true).is_none(), "the disk cache needs it unpacked");
            // the usual way still works
            let out = dir.path().join("unpacked.db");
            unpack(&packed, &out, &|_, _| {}).unwrap();
            assert!(std::fs::read(&out).unwrap() == std::fs::read(&db).unwrap());
        }
    }

    #[test]
    fn older_snapshots_have_to_be_unpacked() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        let stream = zstd::stream::encode_all(File::open(&db).unwrap(), 3).unwrap();
        let bare = dir.path().join("bare.trsnp");
        std::fs::write(&bare, &stream).unwrap();
        let zipped = dir.path().join("zipped.trsnp");
        let mut z = zip::ZipWriter::new(File::create(&zipped).unwrap());
        z.start_file(DB_ENTRY, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        z.write_all(&stream).unwrap();
        z.finish().unwrap();
        for p in [bare, zipped] {
            assert!(ready(&p, false).is_none());
            let out = dir.path().join("out.db");
            unpack(&p, &out, &|_, _| {}).unwrap();
            assert!(std::fs::read(&out).unwrap() == std::fs::read(&db).unwrap());
        }
    }

    /// Another window may have the snapshot open
    #[test]
    fn an_open_snapshot_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let db = database(dir.path());
        let (a, b) = (dir.path().join("a.trsnp"), dir.path().join("a.neu.trsnp"));
        compress(&db, &a, &|_, _| {}).unwrap();
        let old = ready(&a, false).unwrap();
        let want = sums(&old);
        crate::db::patch(&db, 200, None).unwrap();
        compress(&db, &b, &|_, _| {}).unwrap();
        rename(&b, &a).unwrap();
        assert_eq!(sums(&old), want, "still the old state");
        assert_eq!(sums(&ready(&a, false).unwrap()).0, want.0 - 50);
        assert!(!b.exists());
    }

    #[test]
    fn work_files_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let packed = dir.path().join("w.trsnp");
        compress(&database(dir.path()), &packed, &|_, _| {}).unwrap();
        let w = WorkFile::unpack(&packed, &|_, _| {}).unwrap();
        let p = w.path().to_path_buf();
        assert!(p.is_file());
        drop(w);
        assert!(!p.exists());
    }
}
