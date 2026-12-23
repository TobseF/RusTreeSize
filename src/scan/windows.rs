//! Windows: one CreateFileW + a few GetFileInformationByHandleEx(FileFullDirectoryInfo)
//! calls per directory. These already deliver logical size, allocated size
//! (AllocationSize), attributes and modification time per entry, without an extra syscall per file.

use super::{Job, Logger, Rec, Stats, ATTR_DIR};
use crate::util::*;
use crossbeam_deque::Worker;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::*};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;

const ATTR_REPARSE: u32 = 0x400;
/// Reparse tags with the "name surrogate" bit are junctions/symlinks -> do not follow.
const TAG_NAME_SURROGATE: u32 = 0x2000_0000;
const BUF_BYTES: usize = 256 * 1024;

pub type DirPath = Vec<u16>;

/// Scan root: (path for the jobs, path for display)
pub fn root_path(canon: &Path) -> (DirPath, String) {
    let mut rootw: Vec<u16> = canon.as_os_str().to_string_lossy().encode_utf16().collect();
    // \\?\C: without backslash would be the device, not the root directory
    if rootw.last() == Some(&(b':' as u16)) {
        rootw.push(b'\\' as u16);
    }
    let display = display_path(&rootw);
    (rootw, display)
}

/// Buffers of a worker thread, reused for every directory
pub struct Scratch {
    buf: Vec<u64>, // 8-byte aligned
    ents: Vec<Ent>,
    pool: Vec<u16>,
}

impl Scratch {
    pub fn new(_root: &Path) -> Self {
        Scratch {
            buf: vec![0; BUF_BYTES / 8],
            ents: Vec::with_capacity(512),
            pool: Vec::with_capacity(16 * 1024),
        }
    }
}

struct Ent {
    name_off: usize,
    name_len: usize,
    attrs: u32,
    size: u64,
    alloc: u64,
    mtime: i64,
    tag: u32,
    fid: u128,
}

/// FileIdExtdDirectoryInfo additionally returns the 128-bit file ID (for hardlink detection).
/// Not every file system supports it (e.g. FAT); then FileFullDirectoryInfo is used instead.
static EXTD_UNSUPPORTED: AtomicBool = AtomicBool::new(false);

#[allow(clippy::too_many_arguments)]
pub fn process(
    job: &Job,
    local: &Worker<Job>,
    scratch: &mut Scratch,
    st: &Stats,
    collect: bool,
    log: &Logger,
    out: &mut Vec<Rec>,
) {
    let Scratch { buf, ents, pool } = scratch;
    let mut p = job.path.clone();
    p.push(0);
    let h = unsafe {
        CreateFileW(
            p.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        let e = unsafe { GetLastError() };
        st.errors.fetch_add(1, Relaxed);
        log.err(e, win_error_text(e), "open", &display_path(&job.path));
        return;
    }
    ents.clear();
    pool.clear();
    let mut extd = !EXTD_UNSUPPORTED.load(Relaxed);
    loop {
        let class = if extd { FileIdExtdDirectoryInfo } else { FileFullDirectoryInfo };
        let ok = unsafe {
            GetFileInformationByHandleEx(h, class, buf.as_mut_ptr() as *mut _, (buf.len() * 8) as u32)
        };
        if ok == 0 {
            let e = unsafe { GetLastError() };
            if extd && e == ERROR_INVALID_PARAMETER && ents.is_empty() {
                EXTD_UNSUPPORTED.store(true, Relaxed);
                extd = false;
                continue;
            }
            if e != ERROR_NO_MORE_FILES {
                st.errors.fetch_add(1, Relaxed);
                log.err(e, win_error_text(e), "list", &display_path(&job.path));
            }
            break;
        }
        // Common beginning of both structures:
        // 0 Next u32, 4 Index u32, 8 Creation, 16 Access, 24 LastWrite, 32 Change,
        // 40 EndOfFile, 48 AllocationSize, 56 Attr u32, 60 NameLen u32 (bytes), 64 EaSize u32
        // FILE_FULL_DIR_INFO:    68 Name (the reparse tag is in EaSize then)
        // FILE_ID_EXTD_DIR_INFO: 68 ReparsePointTag u32, 72 FileId [u8;16], 88 Name
        let (name_at, tag_at) = if extd { (88usize, 68usize) } else { (68, 64) };
        let base = buf.as_ptr() as *const u8;
        let mut off = 0usize;
        unsafe {
            loop {
                let r = base.add(off);
                let next = (r as *const u32).read_unaligned() as usize;
                let nlen = (r.add(60) as *const u32).read_unaligned() as usize / 2;
                let name = std::slice::from_raw_parts(r.add(name_at) as *const u16, nlen);
                let is_dot = name == [46] || name == [46, 46];
                if !is_dot {
                    let name_off = pool.len();
                    pool.extend_from_slice(name);
                    ents.push(Ent {
                        name_off,
                        name_len: nlen,
                        mtime: (r.add(24) as *const i64).read_unaligned(),
                        size: (r.add(40) as *const i64).read_unaligned().max(0) as u64,
                        alloc: (r.add(48) as *const i64).read_unaligned().max(0) as u64,
                        attrs: (r.add(56) as *const u32).read_unaligned(),
                        tag: (r.add(tag_at) as *const u32).read_unaligned(),
                        fid: if extd { (r.add(72) as *const u128).read_unaligned() } else { 0 },
                    });
                }
                if next == 0 {
                    break;
                }
                off += next;
            }
        }
    }
    unsafe { CloseHandle(h) };

    if ents.is_empty() {
        return;
    }
    let base_id = st.next_id.fetch_add(ents.len() as u64, Relaxed) as u32;
    let (mut nd, mut nf, mut sz, mut al, mut links) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let needs_sep = job.path.last() != Some(&(b'\\' as u16));
    for (i, e) in ents.iter().enumerate() {
        let id = base_id + i as u32;
        let is_dir = e.attrs & ATTR_DIR != 0;
        let name = &pool[e.name_off..e.name_off + e.name_len];
        if is_dir {
            nd += 1;
            let is_link = e.attrs & ATTR_REPARSE != 0 && e.tag & TAG_NAME_SURROGATE != 0;
            if is_link {
                links += 1;
            } else {
                let mut cp = Vec::with_capacity(job.path.len() + 1 + name.len());
                cp.extend_from_slice(&job.path);
                if needs_sep {
                    cp.push(b'\\' as u16);
                }
                cp.extend_from_slice(name);
                st.pending.fetch_add(1, AcqRel);
                local.push(Job { id, path: cp });
            }
        } else {
            nf += 1;
            sz += e.size;
            al += e.alloc;
        }
        if collect {
            out.push(Rec {
                id,
                parent: job.id,
                name: String::from_utf16_lossy(name).into_boxed_str(),
                is_dir,
                size: if is_dir { 0 } else { e.size },
                alloc: if is_dir { 0 } else { e.alloc },
                mtime: filetime_to_unix(e.mtime),
                attrs: e.attrs,
                fid: if is_dir { 0 } else { e.fid },
            });
        }
    }
    st.dirs.fetch_add(nd, Relaxed);
    st.files.fetch_add(nf, Relaxed);
    st.size.fetch_add(sz, Relaxed);
    st.alloc.fetch_add(al, Relaxed);
    if links > 0 {
        st.links_skipped.fetch_add(links, Relaxed);
    }
}

/// Does the program run with administrator rights?
pub fn is_admin() -> bool {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0;
        let size = size_of::<TOKEN_ELEVATION>() as u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut e as *mut _ as *mut _, size, &mut len);
        CloseHandle(tok);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// Tries to enable SeBackupPrivilege (only possible in an administrator console).
/// This allows reading folders whose ACL would otherwise deny access.
pub fn enable_backup_privilege() -> bool {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let name: Vec<u16> = "SeBackupPrivilege\0".encode_utf16().collect();
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        let mut ok = false;
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            if AdjustTokenPrivileges(tok, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                ok = GetLastError() != ERROR_NOT_ALL_ASSIGNED;
            }
        }
        CloseHandle(tok);
        ok
    }
}
