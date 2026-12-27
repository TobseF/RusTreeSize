//! Read-only SQLite VFS on a `Store` (chunks on demand) or on a database in RAM.

use crate::store::Store;
use rusqlite::ffi::*;
use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;

pub enum Backend {
    Blocks(Store),
    Ram(Vec<u8>),
}

/// The one snapshot of this process
pub static DB: OnceLock<Backend> = OnceLock::new();
pub const NAME: &str = "snapbench";

#[repr(C)]
struct Handle {
    base: sqlite3_file,
    seq: (usize, usize),
}

fn size() -> u64 {
    match DB.get().unwrap() {
        Backend::Blocks(s) => s.size,
        Backend::Ram(v) => v.len() as u64,
    }
}

unsafe extern "C" fn read(f: *mut sqlite3_file, buf: *mut c_void, n: c_int, at: i64) -> c_int {
    let dst = std::slice::from_raw_parts_mut(buf as *mut u8, n as usize);
    let have = (size().saturating_sub(at as u64) as usize).min(dst.len());
    dst[have..].fill(0);
    match DB.get().unwrap() {
        Backend::Blocks(s) => s.read(at as u64, &mut dst[..have], &mut (*(f as *mut Handle)).seq),
        Backend::Ram(v) => dst[..have].copy_from_slice(&v[at as usize..at as usize + have]),
    }
    if have < n as usize { SQLITE_IOERR_SHORT_READ } else { SQLITE_OK }
}

/// Lets SQLite use the pages in place, like mmap
unsafe extern "C" fn fetch(_: *mut sqlite3_file, at: i64, n: c_int, out: *mut *mut c_void) -> c_int {
    *out = match DB.get().unwrap() {
        Backend::Ram(v) if at as usize + n as usize <= v.len() => v.as_ptr().add(at as usize) as *mut c_void,
        _ => std::ptr::null_mut(),
    };
    SQLITE_OK
}
unsafe extern "C" fn unfetch(_: *mut sqlite3_file, _: i64, _: *mut c_void) -> c_int { SQLITE_OK }
unsafe extern "C" fn close(_: *mut sqlite3_file) -> c_int { SQLITE_OK }
unsafe extern "C" fn no_write(_: *mut sqlite3_file, _: *const c_void, _: c_int, _: i64) -> c_int { SQLITE_READONLY }
unsafe extern "C" fn no_truncate(_: *mut sqlite3_file, _: i64) -> c_int { SQLITE_READONLY }
unsafe extern "C" fn ok_int(_: *mut sqlite3_file, _: c_int) -> c_int { SQLITE_OK }
unsafe extern "C" fn file_size(_: *mut sqlite3_file, out: *mut i64) -> c_int {
    *out = size() as i64;
    SQLITE_OK
}
unsafe extern "C" fn reserved(_: *mut sqlite3_file, out: *mut c_int) -> c_int {
    *out = 0;
    SQLITE_OK
}
unsafe extern "C" fn control(_: *mut sqlite3_file, _: c_int, _: *mut c_void) -> c_int { SQLITE_NOTFOUND }
unsafe extern "C" fn sector(_: *mut sqlite3_file) -> c_int { 4096 }
unsafe extern "C" fn device(_: *mut sqlite3_file) -> c_int { SQLITE_IOCAP_IMMUTABLE }

static METHODS: sqlite3_io_methods = sqlite3_io_methods {
    iVersion: 3,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(no_write),
    xTruncate: Some(no_truncate),
    xSync: Some(ok_int),
    xFileSize: Some(file_size),
    xLock: Some(ok_int),
    xUnlock: Some(ok_int),
    xCheckReservedLock: Some(reserved),
    xFileControl: Some(control),
    xSectorSize: Some(sector),
    xDeviceCharacteristics: Some(device),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: Some(fetch),
    xUnfetch: Some(unfetch),
};

unsafe extern "C" fn open(_: *mut sqlite3_vfs, name: *const c_char, f: *mut sqlite3_file, flags: c_int, out: *mut c_int) -> c_int {
    (*f).pMethods = std::ptr::null();
    // only the database itself; temporary files are kept in RAM (temp_store)
    if name.is_null() || flags & SQLITE_OPEN_MAIN_DB == 0 {
        return SQLITE_CANTOPEN;
    }
    (*(f as *mut Handle)).seq = (usize::MAX - 1, 0);
    (*f).pMethods = &METHODS;
    if !out.is_null() {
        *out = SQLITE_OPEN_READONLY;
    }
    SQLITE_OK
}
unsafe extern "C" fn delete(_: *mut sqlite3_vfs, _: *const c_char, _: c_int) -> c_int { SQLITE_OK }
unsafe extern "C" fn access(_: *mut sqlite3_vfs, _: *const c_char, _: c_int, out: *mut c_int) -> c_int {
    *out = 0;
    SQLITE_OK
}
unsafe extern "C" fn full_path(_: *mut sqlite3_vfs, name: *const c_char, n: c_int, out: *mut c_char) -> c_int {
    let len = std::ffi::CStr::from_ptr(name).to_bytes_with_nul().len();
    if len > n as usize {
        return SQLITE_CANTOPEN;
    }
    std::ptr::copy_nonoverlapping(name, out, len);
    SQLITE_OK
}

pub fn register() {
    unsafe {
        let def = sqlite3_vfs_find(std::ptr::null());
        // randomness, sleep, time come from the default VFS
        let mut v = std::ptr::read(def);
        v.szOsFile = std::mem::size_of::<Handle>() as c_int;
        v.pNext = std::ptr::null_mut();
        v.zName = c"snapbench".as_ptr();
        v.xOpen = Some(open);
        v.xDelete = Some(delete);
        v.xAccess = Some(access);
        v.xFullPathname = Some(full_path);
        assert_eq!(sqlite3_vfs_register(Box::into_raw(Box::new(v)), 0), SQLITE_OK);
    }
}
