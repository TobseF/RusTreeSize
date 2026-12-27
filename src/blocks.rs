//! Reading a compressed database without unpacking it.
//!
//! SQLite needs random access, which a single zstd stream cannot give. So the database is
//! compressed in independent chunks with a seek table at the end. This is the official
//! "zstd seekable format": other zstd programs see a normal `.zst` file.
//! `Blocks` reads such a file; a small read-only SQLite VFS gives SQLite access to it.
//! Only the chunks that are needed are decompressed, the last used ones stay in RAM.

use rayon::prelude::*;
use rusqlite::{ffi, Connection, OpenFlags};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Uncompressed size of a chunk. Larger ones compress better, but every access decompresses a whole one.
const CHUNK: usize = 64 << 10;
/// Read at once when a query goes through the file in order
const READ_AHEAD: usize = 4 << 20;
/// Maximum size of the decompressed chunks in RAM, per snapshot
const CACHE: usize = 32 << 20;
/// Larger chunks in a foreign file: better unpack it completely
const MAX_CHUNK: usize = 1 << 20;

const SKIPPABLE_MAGIC: u32 = 0x184D_2A5E;
const SEEKABLE_MAGIC: u32 = 0x8F92_EAB1;
const FOOTER: usize = 9;

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Reads until `buf` is full or the input ends
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Compresses `r` in chunks, on all cores, and appends the seek table
pub fn write(r: &mut impl Read, w: &mut impl Write, level: i32) -> io::Result<()> {
    let threads = rayon::current_num_threads();
    let mut buf = vec![0; threads * READ_AHEAD];
    let mut table = Vec::new();
    loop {
        let n = read_full(r, &mut buf)?;
        if n == 0 {
            break;
        }
        // a compressor is reused for many chunks: creating one costs more than compressing a chunk
        let parts: Vec<(Vec<u8>, Vec<[u32; 2]>)> = buf[..n]
            .par_chunks(READ_AHEAD)
            .map(|group| {
                let mut enc = zstd::bulk::Compressor::new(level)?;
                // damaged files are noticed when reading
                enc.include_checksum(true)?;
                let mut out = vec![0; zstd::zstd_safe::compress_bound(CHUNK)];
                let (mut data, mut lens) = (Vec::with_capacity(group.len() / 3), Vec::new());
                for c in group.chunks(CHUNK) {
                    let k = enc.compress_to_buffer(c, &mut out)?;
                    data.extend_from_slice(&out[..k]);
                    lens.push([k as u32, c.len() as u32]);
                }
                Ok((data, lens))
            })
            .collect::<io::Result<_>>()?;
        for (data, lens) in &parts {
            w.write_all(data)?;
            table.extend(lens.iter().flatten().flat_map(|v| v.to_le_bytes()));
        }
    }
    w.write_all(&SKIPPABLE_MAGIC.to_le_bytes())?;
    w.write_all(&((table.len() + FOOTER) as u32).to_le_bytes())?;
    w.write_all(&table)?;
    w.write_all(&(table.len() as u32 / 8).to_le_bytes())?;
    w.write_all(&[0])?;
    w.write_all(&SEEKABLE_MAGIC.to_le_bytes())
}

/// Decompressed chunks, replaced by the CLOCK algorithm (approximately least recently used)
struct Cache {
    slots: Vec<Option<Arc<Vec<u8>>>>,
    used: Vec<bool>,
    ring: VecDeque<u32>,
    bytes: usize,
}

/// A chunk-compressed database inside a file. The file stays open as long as this exists.
pub struct Blocks {
    file: File,
    chunk: usize,
    size: u64,
    /// start of every chunk in the file, plus the end of the last one
    pos: Vec<u64>,
    cache: Mutex<Cache>,
}

impl Blocks {
    /// `start` and `len`: where the compressed data is in `file`.
    /// Fails if it has no (usable) seek table, i.e. is a plain zstd stream.
    pub fn new(file: File, start: u64, len: u64) -> io::Result<Self> {
        let foot_at = len.checked_sub(FOOTER as u64).ok_or_else(|| invalid("too short"))?;
        let mut foot = [0; FOOTER];
        read_at(&file, &mut foot, start + foot_at)?;
        // the descriptor (byte 4) is 0 without checksums in the table
        if u32_at(&foot, 5) != SEEKABLE_MAGIC || foot[4] != 0 {
            return Err(invalid("no seek table"));
        }
        let n = u32_at(&foot, 0) as usize;
        let table_at = foot_at.checked_sub(8 * n as u64).filter(|t| *t >= 8).ok_or_else(|| invalid("damaged seek table"))?;
        let mut table = vec![0; 8 * n];
        read_at(&file, &mut table, start + table_at)?;
        let chunk = if n > 0 { u32_at(&table, 4) as usize } else { 0 };
        if chunk == 0 || chunk > MAX_CHUNK {
            return Err(invalid("unsuitable chunk size"));
        }
        let (mut pos, mut at, mut size) = (Vec::with_capacity(n + 1), start, 0u64);
        pos.push(at);
        for (i, e) in table.chunks_exact(8).enumerate() {
            let len = u32_at(e, 4) as usize;
            // all have the same size, only the last one may be shorter
            if len == 0 || len > chunk || (len < chunk && i + 1 < n) {
                return Err(invalid("chunks of different size"));
            }
            at += u64::from(u32_at(e, 0));
            pos.push(at);
            size += len as u64;
        }
        if at + 8 != start + table_at {
            return Err(invalid("damaged seek table"));
        }
        let cache = Cache { slots: vec![None; n], used: vec![false; n], ring: VecDeque::new(), bytes: 0 };
        Ok(Blocks { file, chunk, size, pos, cache: Mutex::new(cache) })
    }

    /// Size of the uncompressed database
    pub fn size(&self) -> u64 {
        self.size
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn decode(&self, i: usize, src: &[u8]) -> io::Result<Arc<Vec<u8>>> {
        thread_local! {
            static ZSTD: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
        }
        let len = (self.size - (i * self.chunk) as u64).min(self.chunk as u64) as usize;
        let mut out = vec![0; len];
        let n = ZSTD.with_borrow_mut(|d| {
            if d.is_none() {
                *d = Some(zstd::bulk::Decompressor::new()?);
            }
            d.as_mut().expect("just created").decompress_to_buffer(src, &mut out)
        })?;
        if n != len {
            return Err(invalid("chunk has the wrong size"));
        }
        Ok(Arc::new(out))
    }

    /// Chunk `i`. If it is not in RAM, `ahead` chunks are loaded at once.
    fn get(&self, i: usize, ahead: usize) -> io::Result<Arc<Vec<u8>>> {
        {
            let mut c = self.cache();
            if let Some(d) = c.slots[i].clone() {
                c.used[i] = true;
                return Ok(d);
            }
        }
        let to = (i + ahead).min(self.pos.len() - 1);
        let base = self.pos[i];
        let mut packed = vec![0; (self.pos[to] - base) as usize];
        read_at(&self.file, &mut packed, base)?;
        let one = |k: usize| self.decode(k, &packed[(self.pos[k] - base) as usize..(self.pos[k + 1] - base) as usize]);
        let new: Vec<Arc<Vec<u8>>> =
            if to - i > 1 { (i..to).into_par_iter().map(one).collect::<io::Result<_>>()? } else { vec![one(i)?] };

        let mut guard = self.cache();
        let c = &mut *guard;
        for (k, d) in (i..to).zip(&new) {
            if c.slots[k].is_none() {
                c.bytes += d.len();
                c.slots[k] = Some(d.clone());
                c.used[k] = false;
                c.ring.push_back(k as u32);
            }
        }
        while c.bytes > CACHE {
            let Some(k) = c.ring.pop_front() else { break };
            if std::mem::take(&mut c.used[k as usize]) {
                c.ring.push_back(k);
            } else if let Some(d) = c.slots[k as usize].take() {
                c.bytes -= d.len();
            }
        }
        Ok(new[0].clone())
    }

    /// Fills `dst` from position `at`, which has to be inside the database
    fn read(&self, mut at: u64, mut dst: &mut [u8], seq: &mut Sequence) -> io::Result<()> {
        while !dst.is_empty() {
            let i = (at / self.chunk as u64) as usize;
            if i != seq.last {
                seq.run = if i == seq.last.wrapping_add(1) { seq.run + 1 } else { 0 };
                seq.last = i;
            }
            // several chunks in a row look like a scan of the whole table
            let ahead = if seq.run >= 2 { READ_AHEAD / self.chunk } else { 1 };
            let d = self.get(i, ahead)?;
            let off = (at % self.chunk as u64) as usize;
            let n = dst.len().min(d.len() - off);
            dst[..n].copy_from_slice(&d[off..off + n]);
            dst = &mut dst[n..];
            at += n as u64;
        }
        Ok(())
    }
}

/// Detects reading in order, per connection
#[derive(Clone, Copy, Default)]
struct Sequence {
    last: usize,
    run: usize,
}

#[cfg(windows)]
fn read_at(f: &File, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match f.seek_read(buf, at) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, at)
}

// ---------- SQLite VFS ----------

const VFS: &std::ffi::CStr = c"rustreesize-blocks";

thread_local! {
    /// The database for the `x_open` call that `connect` triggers on the same thread
    static OPENING: RefCell<Option<Arc<Blocks>>> = const { RefCell::new(None) };
}

/// New read-only connection to `blocks`; connections share the decompressed chunks
pub fn connect(blocks: &Arc<Blocks>) -> rusqlite::Result<Connection> {
    static REGISTERED: OnceLock<c_int> = OnceLock::new();
    // SAFETY: called once, before any connection uses the VFS
    let rc = *REGISTERED.get_or_init(|| unsafe { register() });
    if rc != ffi::SQLITE_OK {
        return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(rc), Some("cannot register the VFS".into())));
    }
    OPENING.set(Some(blocks.clone()));
    let c = Connection::open_with_flags_and_vfs("snapshot", OpenFlags::SQLITE_OPEN_READ_ONLY, "rustreesize-blocks");
    OPENING.set(None);
    let c = c?;
    // the VFS has no temporary files; the pages are already in our cache
    c.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA cache_size=-8000;")?;
    Ok(c)
}

/// What SQLite allocates per open file (`szOsFile`)
#[repr(C)]
struct Handle {
    base: ffi::sqlite3_file,
    /// from `Arc::into_raw`, released in `x_close`
    blocks: *const Blocks,
    seq: Sequence,
}

// SAFETY of all callbacks: SQLite passes the `Handle` that `x_open` has filled in, valid pointers for the
// results, and uses a file from one thread at a time.

unsafe extern "C" fn x_read(f: *mut ffi::sqlite3_file, buf: *mut c_void, n: c_int, at: i64) -> c_int {
    let h = &mut *(f as *mut Handle);
    let blocks = &*h.blocks;
    let dst = std::slice::from_raw_parts_mut(buf as *mut u8, n as usize);
    let have = (blocks.size.saturating_sub(at as u64)).min(n as u64) as usize;
    // SQLite wants zeros behind the end of the file
    dst[have..].fill(0);
    if blocks.read(at as u64, &mut dst[..have], &mut h.seq).is_err() {
        return ffi::SQLITE_IOERR_READ;
    }
    if have < n as usize {
        ffi::SQLITE_IOERR_SHORT_READ
    } else {
        ffi::SQLITE_OK
    }
}

unsafe extern "C" fn x_close(f: *mut ffi::sqlite3_file) -> c_int {
    drop(Arc::from_raw((*(f as *mut Handle)).blocks));
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_file_size(f: *mut ffi::sqlite3_file, out: *mut i64) -> c_int {
    *out = (*(*(f as *mut Handle)).blocks).size as i64;
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_write(_: *mut ffi::sqlite3_file, _: *const c_void, _: c_int, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn x_truncate(_: *mut ffi::sqlite3_file, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}

/// Sync and locks: nothing to do, the data never changes
unsafe extern "C" fn x_nothing(_: *mut ffi::sqlite3_file, _: c_int) -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_reserved(_: *mut ffi::sqlite3_file, out: *mut c_int) -> c_int {
    *out = 0;
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_control(_: *mut ffi::sqlite3_file, _: c_int, _: *mut c_void) -> c_int {
    ffi::SQLITE_NOTFOUND
}

unsafe extern "C" fn x_sector(_: *mut ffi::sqlite3_file) -> c_int {
    4096
}

unsafe extern "C" fn x_device(_: *mut ffi::sqlite3_file) -> c_int {
    ffi::SQLITE_IOCAP_IMMUTABLE
}

static METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(x_close),
    xRead: Some(x_read),
    xWrite: Some(x_write),
    xTruncate: Some(x_truncate),
    xSync: Some(x_nothing),
    xFileSize: Some(x_file_size),
    xLock: Some(x_nothing),
    xUnlock: Some(x_nothing),
    xCheckReservedLock: Some(x_reserved),
    xFileControl: Some(x_control),
    xSectorSize: Some(x_sector),
    xDeviceCharacteristics: Some(x_device),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};

unsafe extern "C" fn x_open(_: *mut ffi::sqlite3_vfs, _: *const c_char, f: *mut ffi::sqlite3_file, flags: c_int, out: *mut c_int) -> c_int {
    // tells SQLite not to call x_close if this fails
    (*f).pMethods = std::ptr::null();
    if flags & ffi::SQLITE_OPEN_MAIN_DB == 0 {
        return ffi::SQLITE_CANTOPEN;
    }
    let Some(blocks) = OPENING.take() else { return ffi::SQLITE_CANTOPEN };
    let h = f as *mut Handle;
    std::ptr::addr_of_mut!((*h).blocks).write(Arc::into_raw(blocks));
    std::ptr::addr_of_mut!((*h).seq).write(Sequence::default());
    (*f).pMethods = &METHODS;
    if !out.is_null() {
        *out = ffi::SQLITE_OPEN_READONLY;
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_delete(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int) -> c_int {
    ffi::SQLITE_OK
}

/// No journal or other file next to the database
unsafe extern "C" fn x_access(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int, out: *mut c_int) -> c_int {
    *out = 0;
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_full_path(_: *mut ffi::sqlite3_vfs, name: *const c_char, n: c_int, out: *mut c_char) -> c_int {
    let len = std::ffi::CStr::from_ptr(name).to_bytes_with_nul().len();
    if len > n as usize {
        return ffi::SQLITE_CANTOPEN;
    }
    std::ptr::copy_nonoverlapping(name, out, len);
    ffi::SQLITE_OK
}

unsafe fn register() -> c_int {
    let default = ffi::sqlite3_vfs_find(std::ptr::null());
    if default.is_null() {
        return ffi::SQLITE_ERROR;
    }
    // time, random numbers and sleep come from the default VFS
    let mut v = std::ptr::read(default);
    v.szOsFile = std::mem::size_of::<Handle>() as c_int;
    v.pNext = std::ptr::null_mut();
    v.zName = VFS.as_ptr();
    v.xOpen = Some(x_open);
    v.xDelete = Some(x_delete);
    v.xAccess = Some(x_access);
    v.xFullPathname = Some(x_full_path);
    // SQLite keeps the pointer until the program ends
    ffi::sqlite3_vfs_register(Box::into_raw(Box::new(v)), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;

    /// `n` bytes that compress a little
    fn sample(n: usize) -> Vec<u8> {
        let mut x = 1u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 28) as u8
            })
            .collect()
    }

    fn pack(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write(&mut &data[..], &mut out, 3).unwrap();
        out
    }

    /// The packed data in a file, with something else around it like in a ZIP
    fn open(packed: &[u8]) -> io::Result<Blocks> {
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(b"before").unwrap();
        f.write_all(packed).unwrap();
        f.write_all(b"behind").unwrap();
        f.rewind().unwrap();
        Blocks::new(f, 6, packed.len() as u64)
    }

    fn read(b: &Blocks, at: usize, n: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; n];
        b.read(at as u64, &mut out, &mut Sequence::default()).map(|()| out)
    }

    #[test]
    fn reads_any_range() {
        // more than the cache holds, and a shorter chunk at the end
        let data = sample(CACHE + 3 * CHUNK + 77);
        let b = open(&pack(&data)).unwrap();
        assert_eq!(b.size(), data.len() as u64);
        for (at, n) in [(0, 100), (CHUNK - 5, 10), (data.len() - 80, 80), (5 * CHUNK, 3 * CHUNK), (0, data.len())] {
            assert!(read(&b, at, n).unwrap() == data[at..at + n], "{at} {n}");
        }
        let c = b.cache();
        assert!(c.bytes <= CACHE);
        assert_eq!(c.bytes, c.slots.iter().flatten().map(|d| d.len()).sum::<usize>());
        assert_eq!(c.ring.len(), c.slots.iter().flatten().count());
    }

    #[test]
    fn is_a_normal_zstd_file() {
        let data = sample(3 * CHUNK + 1);
        assert!(zstd::stream::decode_all(&pack(&data)[..]).unwrap() == data);
    }

    #[test]
    fn a_plain_stream_is_refused() {
        assert!(open(&zstd::stream::encode_all(&sample(1000)[..], 3).unwrap()).is_err());
        assert!(open(b"").is_err());
        assert!(open(&pack(b"")).is_err());
    }

    #[test]
    fn damage_is_an_error() {
        let data = sample(4 * CHUNK);
        let good = pack(&data);
        // cut off, or a wrong length in the table
        assert!(open(&good[1..]).is_err());
        let mut bad = good.clone();
        let n = bad.len();
        bad[n - FOOTER - 8] ^= 1;
        assert!(open(&bad).is_err());
        // damaged content: only the chunk concerned
        let mut bad = good;
        bad[CHUNK / 4] ^= 1;
        let b = open(&bad).unwrap();
        assert!(read(&b, 0, 10).is_err());
        assert!(read(&b, 3 * CHUNK, 10).unwrap() == data[3 * CHUNK..][..10]);
    }
}
