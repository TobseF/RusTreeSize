//! Settings as an INI file.
//!
//! Lookup order: `rustreesize.ini` next to the exe (portable mode) is preferred.
//! If there is none, it lives in `%USERPROFILE%\.rustreesize\rustreesize.ini` (installed mode);
//! the folder is created on the first save.

use crate::scan::Method;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "rustreesize.ini";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// "auto" (system language), "de" or "en"
    pub language: String,
    pub theme: String,
    /// Folder for snapshots; relative = relative to the folder of the INI file. Empty = default.
    pub snapshot_dir: String,
    pub threads: usize,
    pub scan_method: Method,
    /// save new snapshots zstd-compressed
    pub compress: bool,
    /// unpack compressed snapshots to the temp folder instead of reading them directly; saves RAM
    pub disk_cache: bool,
    /// show hidden folders/files hatched
    pub hatch_hidden: bool,
    /// keep the names of the open snapshot in RAM for a fast search
    pub search_in_ram: bool,
    /// tile view: show names and sizes on the tiles
    pub tile_names: bool,
    /// tile view: "folder", "type" (extension) or "group" (videos, images, ...)
    pub tile_colors: String,
    /// panel with the file types: open or docked at the bottom, and its height in points
    pub types_open: bool,
    pub types_height: f32,
    /// location of the INI file
    pub file: PathBuf,
    /// is the INI next to the exe?
    pub portable: bool,
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `%USERPROFILE%\.rustreesize` or `~/.rustreesize`
pub fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(exe_dir)
        .join(".rustreesize")
}

pub fn default_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8) * 2
}

impl Settings {
    fn defaults(file: PathBuf, portable: bool) -> Self {
        // Default snapshot folder: portable "snapshots" next to the exe; installed also there
        // if the folder already exists (previous behavior), otherwise in the home folder.
        let snapshot_dir = if portable {
            "snapshots".to_string()
        } else if exe_dir().join("snapshots").is_dir() {
            exe_dir().join("snapshots").display().to_string()
        } else {
            home_dir().join("snapshots").display().to_string()
        };
        Settings {
            language: "auto".into(),
            theme: "hazelnut".into(),
            snapshot_dir,
            threads: default_threads(),
            scan_method: Method::Auto,
            compress: true,
            disk_cache: false,
            hatch_hidden: true,
            search_in_ram: true,
            tile_names: true,
            tile_colors: "folder".into(),
            types_open: true,
            types_height: 260.0,
            file,
            portable,
        }
    }

    /// Loads the settings (creates nothing).
    pub fn load() -> Self {
        let portable_file = exe_dir().join(FILE_NAME);
        let (file, portable) = if portable_file.is_file() {
            (portable_file, true)
        } else {
            (home_dir().join(FILE_NAME), false)
        };
        let mut s = Settings::defaults(file.clone(), portable);
        if let Ok(text) = std::fs::read_to_string(&file) {
            s.parse(&text);
        }
        s
    }

    /// Does the file exist already?
    pub fn exists(&self) -> bool {
        self.file.is_file()
    }

    fn parse(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            let flag = |v: &str| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "ja" | "on");
            match k.as_str() {
                "language" => self.language = v.to_ascii_lowercase(),
                "theme" => self.theme = v.to_ascii_lowercase(),
                "snapshot_dir" if !v.is_empty() => self.snapshot_dir = v.to_string(),
                "threads" => {
                    if let Ok(n) = v.parse::<usize>() {
                        self.threads = n.clamp(1, 512);
                    }
                }
                "scan_method" => self.scan_method = Method::parse(v).unwrap_or_default(),
                "compress" => self.compress = flag(v),
                "disk_cache" => self.disk_cache = flag(v),
                "hatch_hidden" => self.hatch_hidden = flag(v),
                "search_in_ram" => self.search_in_ram = flag(v),
                "tile_names" => self.tile_names = flag(v),
                "tile_colors" => self.tile_colors = v.to_ascii_lowercase(),
                "types_open" => self.types_open = flag(v),
                "types_height" => {
                    if let Some(h) = v.parse::<f32>().ok().filter(|h| h.is_finite()) {
                        self.types_height = h;
                    }
                }
                _ => {}
            }
        }
    }

    fn render(&self) -> String {
        format!(
            "; rustreesize - settings\n\
             ; If this file is next to rustreesize-gui.exe, the program runs in portable mode.\n\
             [general]\n\
             ; auto | de | en\n\
             language={}\n\
             ; hazelnut | midnight | forest | dracula | nordic | sunset | paper\n\
             theme={}\n\
             ; relative = relative to the folder of this file\n\
             snapshot_dir={}\n\
             threads={}\n\
             ; auto | folders | mft (mft: NTFS drives, needs administrator rights)\n\
             scan_method={}\n\
             ; save new snapshots zstd-compressed\n\
             compress={}\n\
             ; unpack compressed snapshots to the temp folder instead of reading them directly (saves RAM)\n\
             disk_cache={}\n\
             hatch_hidden={}\n\
             ; keep the names of the open snapshot in RAM for a fast search (about 60 MB per million entries)\n\
             search_in_ram={}\n\
             ; tile view: names on the tiles; colors by folder | type | group\n\
             tile_names={}\n\
             tile_colors={}\n\
             ; panel with the file types: open or docked at the bottom\n\
             types_open={}\n\
             types_height={:.0}\n",
            self.language, self.theme, self.snapshot_dir, self.threads, self.scan_method.id(), self.compress, self.disk_cache, self.hatch_hidden, self.search_in_ram,
            self.tile_names, self.tile_colors, self.types_open, self.types_height
        )
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&self.file, self.render())
    }

    /// Effective snapshot folder (absolute)
    pub fn snapshot_dir(&self) -> PathBuf {
        let p = PathBuf::from(self.snapshot_dir.trim());
        if p.as_os_str().is_empty() {
            return Settings::defaults(self.file.clone(), self.portable).snapshot_dir();
        }
        if p.is_absolute() {
            p
        } else {
            self.file.parent().map(|d| d.join(&p)).unwrap_or(p)
        }
    }

    /// Save settings next to the exe from now on (portable). Paths stay valid.
    pub fn make_portable(&mut self) -> std::io::Result<()> {
        let abs = self.snapshot_dir();
        self.file = exe_dir().join(FILE_NAME);
        self.portable = true;
        // if the snapshot folder is next to the exe, store it relative (stays valid when moved)
        if let Ok(rel) = abs.strip_prefix(exe_dir()) {
            self.snapshot_dir = rel.display().to_string();
        } else {
            self.snapshot_dir = abs.display().to_string();
        }
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_are_read_again() {
        let mut a = Settings::defaults("x.ini".into(), true);
        assert!(!a.disk_cache);
        a.disk_cache = true;
        a.compress = false;
        a.theme = "paper".into();
        a.tile_names = false;
        a.tile_colors = "group".into();
        a.types_open = false;
        a.types_height = 333.0;
        let mut b = Settings::defaults("x.ini".into(), true);
        b.parse(&a.render());
        assert_eq!(a, b);
    }
}
