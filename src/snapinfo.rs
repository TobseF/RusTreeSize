//! The two files stored next to the database in a compressed snapshot:
//! `info.ini` (what was scanned) and `thumbnail.png` (the tile view without labels).
//! Both are derived from the database, so they stay correct after a rescan or delete.

use crate::treemap::squarify;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

pub const INFO_NAME: &str = "info.ini";
pub const THUMBNAIL_NAME: &str = "thumbnail.png";

/// Edge length of the square thumbnail; Explorer scales it down as needed
const SIZE: usize = 512;
const MAX_DEPTH: u32 = 4;
/// children per folder that get their own tile
const MAX_CHILDREN: usize = 200;
/// smaller children (px²) are summarized
const MIN_TILE_AREA: f64 = 40.0;

type Rgb = [u8; 3];
/// Colors of the default theme "Hazelnut" (see gui/src/palette.rs)
const BG: Rgb = [24, 22, 34];
const REST: Rgb = [40, 38, 52];
const COLORS: [Rgb; 12] = [
    [178, 68, 114], [178, 68, 171], [130, 68, 178], [73, 68, 178], [68, 119, 178], [68, 175, 178],
    [68, 178, 125], [68, 178, 69], [123, 178, 68], [178, 177, 68], [178, 121, 68], [178, 68, 71],
];

/// Contents of `info.ini` and `thumbnail.png` for a snapshot database
pub fn describe(db: &Path) -> rusqlite::Result<(String, Vec<u8>)> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let meta = |key: &str| -> rusqlite::Result<Option<String>> {
        c.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).optional()
    };
    let path = meta("basis")?.unwrap_or_default();
    let date = meta("gestartet")?.unwrap_or_default();
    // older snapshots have no stored type: derive it from the path
    let kind = match meta("scan_typ")? {
        Some(k) => k,
        None => scan_type(&path).into(),
    };
    let (files, folders, alloc): (i64, i64, i64) =
        c.query_row("SELECT files, dirs, alloc FROM entries WHERE id=0", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let ini = format!("[snapshot]\r\ndate={date}\r\ntype={kind}\r\npath={path}\r\nfiles={files}\r\nfolders={folders}\r\n");

    let mut img = Image { px: BG.repeat(SIZE * SIZE) };
    let all = [0.0, 0.0, SIZE as f64, SIZE as f64];
    fill(&c, &mut img, 0, alloc.max(0) as f64, all, 0, None)?;
    Ok((ini, img.to_png()))
}

/// "drive" for a drive, share or mount point, otherwise "folder"
pub fn scan_type(path: &str) -> &'static str {
    if is_drive(path) {
        "drive"
    } else {
        "folder"
    }
}

fn is_drive(path: &str) -> bool {
    if path.starts_with('/') {
        return path == "/" || is_mount_point(Path::new(path));
    }
    let p = path.trim_end_matches('\\');
    let b = p.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return true;
    }
    // network share: \\server\share
    let share = p.strip_prefix(r"\\").or_else(|| p.strip_prefix(r"UNC\"));
    share.map(|s| !s.starts_with('?') && s.split('\\').count() == 2).unwrap_or(false)
}

#[cfg(unix)]
fn is_mount_point(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    match (dev(p), p.parent().and_then(dev)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_mount_point(_: &Path) -> bool {
    false
}

/// Draws the children of `parent` (which occupies `total` bytes) into `rect`
fn fill(c: &Connection, img: &mut Image, parent: i64, total: f64, rect: [f64; 4], depth: u32, hue: Option<usize>) -> rusqlite::Result<()> {
    if total <= 0.0 {
        return Ok(());
    }
    let scale = rect[2] * rect[3] / total;
    let mut q = c.prepare_cached("SELECT id, is_dir, alloc FROM entries WHERE parent=?1 AND dup=0 AND alloc>0 ORDER BY alloc DESC LIMIT ?2")?;
    let kids: Vec<(i64, bool, f64)> = q
        .query_map([parent, MAX_CHILDREN as i64], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, i64>(2)? as f64)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(q);
    let mut vals: Vec<f64> = kids.iter().map(|k| k.2 * scale).take_while(|a| *a >= MIN_TILE_AREA).collect();
    let keep = vals.len();
    let rest = total - kids[..keep].iter().map(|k| k.2).sum::<f64>();
    if rest * scale >= 1.0 {
        vals.push(rest * scale);
    }
    for (i, r) in squarify(&vals, rect).into_iter().enumerate() {
        if i >= keep {
            img.tile(r, REST);
            continue;
        }
        let (id, is_dir, alloc) = kids[i];
        let h = hue.unwrap_or(i);
        img.tile(r, color(h, depth, is_dir));
        let pad = 3.0;
        if is_dir && depth < MAX_DEPTH && r[2] > 16.0 && r[3] > 16.0 {
            // a folder that dominates gets new colors for its children, otherwise everything would look the same
            let fresh = alloc >= total * 0.6;
            let inner = [r[0] + pad, r[1] + pad * 2.0, r[2] - pad * 2.0, r[3] - pad * 3.0];
            fill(c, img, id, alloc, inner, depth + 1, if fresh { None } else { Some(h) })?;
        }
    }
    Ok(())
}

/// Lighter with depth; files are paler than folders
fn color(hue: usize, depth: u32, is_dir: bool) -> Rgb {
    let base = COLORS[hue % COLORS.len()];
    let white = depth as f32 * 0.07 + if is_dir { 0.0 } else { 0.25 };
    base.map(|v| (v as f32 + (255.0 - v as f32) * white.min(0.7)) as u8)
}

struct Image {
    px: Vec<u8>,
}

impl Image {
    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, c: Rgb) {
        for y in y0..y1.min(SIZE) {
            for x in x0..x1.min(SIZE) {
                self.px[(y * SIZE + x) * 3..][..3].copy_from_slice(&c);
            }
        }
    }

    /// Filled rectangle with a darker 1px border
    fn tile(&mut self, [x, y, w, h]: [f64; 4], c: Rgb) {
        let (x0, y0) = (x.round().max(0.0) as usize, y.round().max(0.0) as usize);
        let (x1, y1) = ((x + w).round().max(0.0) as usize, (y + h).round().max(0.0) as usize);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        if x1 - x0 < 3 || y1 - y0 < 3 {
            return self.rect(x0, y0, x1, y1, c);
        }
        self.rect(x0, y0, x1, y1, c.map(|v| (v as u32 * 6 / 10) as u8));
        self.rect(x0 + 1, y0 + 1, x1 - 1, y1 - 1, c);
    }

    fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, SIZE as u32, SIZE as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        // writing into memory cannot fail
        enc.write_header().and_then(|mut w| w.write_image_data(&self.px)).expect("PNG in memory");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_drives_from_folders() {
        for p in [r"C:\", "D:", r"\\server\share", r"UNC\server\share\", "/"] {
            assert_eq!(scan_type(p), "drive", "{p}");
        }
        for p in [r"C:\Users", r"\\server\share\dir", "/no/such/folder"] {
            assert_eq!(scan_type(p), "folder", "{p}");
        }
    }
}
