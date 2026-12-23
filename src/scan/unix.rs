//! Linux/Unix: `read_dir` + `lstat` per entry. "Size" is the allocated space (`st_blocks`),
//! "data" the logical file size. Symlinks are not followed, and like `du -x` the scan stays
//! on the file system of the start folder (otherwise a scan of `/` would end up in /proc, /sys
//! and all mounted drives).

use super::{Job, Logger, Rec, Stats, ATTR_DIR};
use crossbeam_deque::Worker;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;

/// "hidden" (name starts with a dot), Windows numbering as used in the snapshots
const ATTR_HIDDEN: u32 = 0x2;

pub type DirPath = PathBuf;

/// Scan root: (path for the jobs, path for display)
pub fn root_path(canon: &Path) -> (DirPath, String) {
    (canon.to_path_buf(), canon.to_string_lossy().into_owned())
}

/// State of a worker thread
pub struct Scratch {
    /// device of the start folder
    dev: u64,
}

impl Scratch {
    pub fn new(root: &Path) -> Self {
        Scratch { dev: std::fs::metadata(root).map(|m| m.dev()).unwrap_or(0) }
    }
}

fn log_err(log: &Logger, e: &std::io::Error, op: &str, path: &Path) {
    log.err(e.raw_os_error().unwrap_or(0) as u32, &e.to_string(), op, &path.to_string_lossy());
}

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
    let rd = match std::fs::read_dir(&job.path) {
        Ok(rd) => rd,
        Err(e) => {
            st.errors.fetch_add(1, Relaxed);
            log_err(log, &e, "open", &job.path);
            return;
        }
    };
    let (mut nd, mut nf, mut sz, mut al, mut links) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for entry in rd {
        // DirEntry::metadata does not follow symlinks
        let (entry, md) = match entry.and_then(|e| e.metadata().map(|m| (e, m))) {
            Ok(x) => x,
            Err(e) => {
                st.errors.fetch_add(1, Relaxed);
                log_err(log, &e, "list", &job.path);
                continue;
            }
        };
        let id = st.next_id.fetch_add(1, Relaxed) as u32;
        let name = entry.file_name();
        let is_dir = md.is_dir();
        let size = if is_dir { 0 } else { md.len() };
        let alloc = if is_dir { 0 } else { md.blocks() * 512 };
        if is_dir {
            nd += 1;
            if md.dev() == scratch.dev {
                st.pending.fetch_add(1, AcqRel);
                local.push(Job { id, path: entry.path() });
            } else {
                links += 1;
                log.line(&format!("# other file system, not scanned: {}", entry.path().display()));
            }
        } else {
            nf += 1;
            sz += size;
            al += alloc;
            if md.file_type().is_symlink() {
                links += 1;
            }
        }
        if collect {
            let name = name.to_string_lossy();
            let mut attrs = if is_dir { ATTR_DIR } else { 0 };
            if name.starts_with('.') {
                attrs |= ATTR_HIDDEN;
            }
            out.push(Rec {
                id,
                parent: job.id,
                name: name.into_owned().into_boxed_str(),
                is_dir,
                size,
                alloc,
                mtime: md.mtime(),
                attrs,
                fid: if !is_dir && md.nlink() > 1 { (u128::from(md.dev()) << 64) | u128::from(md.ino()) } else { 0 },
            });
        }
    }
    st.dirs.fetch_add(nd, Relaxed);
    st.files.fetch_add(nf, Relaxed);
    st.size.fetch_add(sz, Relaxed);
    st.alloc.fetch_add(al, Relaxed);
    st.links_skipped.fetch_add(links, Relaxed);
}

/// Only matters for the MFT scan, which does not exist here
pub fn is_admin() -> bool {
    false
}

/// SeBackupPrivilege only exists on Windows
pub fn enable_backup_privilege() -> bool {
    false
}
