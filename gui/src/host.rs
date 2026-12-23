//! What the "New snapshot" dialog needs from the operating system. Tests replace it with fixed values.

use crate::newsnap::{self, Drive};
use std::path::{Path, PathBuf};

pub trait Host {
    fn drives(&self) -> Vec<Drive>;
    /// Free space on the drive that contains `p`
    fn free_space(&self, p: &Path) -> Option<u64>;
    fn is_dir(&self, p: &Path) -> bool;
    /// Administrator rights, needed for the MFT scan
    fn is_admin(&self) -> bool;
    /// Local date, "YYYY-MM-DD…"
    fn now(&self) -> String;
    /// Native folder dialog, opened in `start` if that exists; `None` = cancelled
    fn pick_folder(&self, title: &str, start: &Path) -> Option<PathBuf>;
}

/// The real system
pub struct System;

impl Host for System {
    fn drives(&self) -> Vec<Drive> {
        newsnap::list_drives()
    }

    fn free_space(&self, p: &Path) -> Option<u64> {
        newsnap::free_space(p)
    }

    fn is_dir(&self, p: &Path) -> bool {
        p.is_dir()
    }

    fn is_admin(&self) -> bool {
        rustreesize::scan::is_admin()
    }

    fn now(&self) -> String {
        rustreesize::util::local_stamp().1
    }

    fn pick_folder(&self, title: &str, start: &Path) -> Option<PathBuf> {
        let mut dlg = rfd::FileDialog::new().set_title(title);
        if start.is_dir() {
            dlg = dlg.set_directory(start);
        }
        dlg.pick_folder()
    }
}
