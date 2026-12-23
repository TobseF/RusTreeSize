//! Compressed snapshots.
//!
//! SQLite needs random access, so a compressed snapshot is unpacked once into a
//! cache (`%TEMP%\rustreesize-cache`) and opened there. A small stamp file remembers
//! size and modification time of the archive; while both match, it is not unpacked again.
//!
//! New snapshots are named `.trsnp`, whether compressed or not (SQLite); the two are told
//! apart by content. A compressed one is a ZIP with `info.ini`, `thumbnail.png` (see
//! `snapinfo`) and `snapshot.db.zst`. Older `.db`, `.db.zst` and plain zstd `.trsnp` files
//! remain readable.
//!
//! Database compression: zstd (stored as is inside the ZIP). Measured on a 1.6 GB snapshot (8.9 million entries):
//! zstd level 9 → 271 MB in 2.8 s, unpacking 1.5 s; ZIP/Deflate → 349 MB in 35 s, unpacking 3.6 s.
//! Other `.zip` files containing a .db are read as well.

use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, BufReader, BufWriter, Read, Write};
use zip::write::SimpleFileOptions;
use std::path::{Path, PathBuf};

pub const ZSTD_LEVEL: i32 = 9;
/// Default extension for snapshot files (without dot)
pub const EXT: &str = "trsnp";
/// Number of unpacked snapshots kept in the cache
const CACHE_KEEP: usize = 3;
/// Name of the database inside a compressed snapshot
const DB_ENTRY: &str = "snapshot.db.zst";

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

/// Returns an openable database; compressed snapshots are unpacked if needed.
/// `progress(read, total)` refers to the archive file.
pub fn materialize(src: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<PathBuf> {
    if let Some(p) = ready_path(src) {
        return Ok(p);
    }
    let cache = cache_path(src);
    std::fs::create_dir_all(cache_dir())?;
    prune_cache(&cache);
    let tmp = cache.with_extension("tmp");
    let total = std::fs::metadata(src)?.len();
    {
        let out = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(4 << 20, out);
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
            Kind::Db => unreachable!(),
        }
        w.flush()?;
    }
    let _ = std::fs::remove_file(&cache);
    std::fs::rename(&tmp, &cache)?;
    write_stamp(src, &cache)?;
    progress(total, total);
    Ok(cache)
}

/// Compresses `db` to `out` (via a temporary file, so there are never partial archives).
/// The result is a snapshot ZIP, or a bare zstd stream if `out` ends in `.zst`.
/// Returns the size of the archive.
pub fn compress(db: &Path, out: &Path, progress: &dyn Fn(u64, u64)) -> io::Result<u64> {
    let total = std::fs::metadata(db)?.len();
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let r = Counting { inner: File::open(db)?, done: 0, total, progress, last: 0 };
        let mut r = BufReader::with_capacity(4 << 20, r);
        let w = BufWriter::with_capacity(4 << 20, File::create(&tmp)?);
        if out.extension().map(|e| e.eq_ignore_ascii_case("zst")).unwrap_or(false) {
            zstd_to(&mut r, w, total)?.flush()?;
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
            zstd_to(&mut r, &mut zip, total)?;
            zip.finish()?.flush()?;
        }
    }
    // replaces an existing file; `out` may also be `db` itself
    std::fs::rename(&tmp, out)?;
    progress(total, total);
    Ok(std::fs::metadata(out)?.len())
}

fn zstd_to<W: Write>(r: &mut impl Read, w: W, total: u64) -> io::Result<W> {
    let mut enc = zstd::stream::Encoder::new(w, ZSTD_LEVEL)?;
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) as u32;
    enc.multithread(threads)?;
    enc.include_contentsize(true)?;
    enc.set_pledged_src_size(Some(total))?;
    io::copy(r, &mut enc)?;
    enc.finish()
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
    let _ = std::fs::remove_file(to);
    std::fs::rename(from, to)?;
    if cached && cf != ct {
        let _ = std::fs::remove_file(&ct);
        if std::fs::rename(&cf, &ct).is_ok() {
            let _ = std::fs::remove_file(stamp_path(&cf));
            let _ = write_stamp(to, &ct);
        }
    } else if cached {
        let _ = write_stamp(to, &ct);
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
