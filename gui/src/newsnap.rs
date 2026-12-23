//! "New snapshot" dialog: choose a drive or any folder.

use crate::data::{self, human, thousands};
use crate::host::{Host, System};
use crate::palette;
use rustreesize::{archive, scan::Method, tr, trf};
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Drive {
    pub root: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub ready: bool,
    /// network or cloud drive
    pub remote: bool,
    /// newest snapshot of this drive
    pub last: Option<LastScan>,
}

pub struct LastScan {
    /// days since 1970 (local date)
    day: i64,
    /// (entries, seconds)
    stats: Option<(u64, f64)>,
}

pub struct Dialog {
    pub open: bool,
    folder: String,
    threads: usize,
    method: Method,
    /// administrator rights
    admin: bool,
    drives: Vec<Drive>,
    /// selected drive; empty = custom folder
    drive: String,
    folder_mode: bool,
    options: bool,
    sort: Sort,
    /// sort direction reversed (second click on the same column header)
    reversed: bool,
    host: Box<dyn Host>,
}

/// Sort column of the drive list
#[derive(Clone, Copy, PartialEq, Default)]
enum Sort {
    #[default]
    Name,
    Used,
    Free,
    Last,
}

impl Sort {
    /// Order on first click: drive A–Z, otherwise largest or newest first
    fn compare(self, a: &Drive, b: &Drive) -> std::cmp::Ordering {
        let used = |d: &Drive| d.total.saturating_sub(d.free) as f64 / d.total.max(1) as f64;
        let day = |d: &Drive| d.last.as_ref().map(|l| l.day);
        match self {
            Sort::Name => a.root.cmp(&b.root),
            Sort::Used => used(b).total_cmp(&used(a)),
            Sort::Free => b.free.cmp(&a.free),
            // never scanned goes last
            Sort::Last => day(b).cmp(&day(a)),
        }
        .then_with(|| a.root.cmp(&b.root))
    }
}

/// What the user triggered in the dialog
#[derive(Default)]
pub struct Outcome {
    /// (base path, method, threads)
    pub start: Option<(String, Method, usize)>,
    /// new snapshot folder
    pub snapshot_dir: Option<PathBuf>,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog::new(Box::new(System))
    }
}

impl Dialog {
    pub fn new(host: Box<dyn Host>) -> Self {
        Dialog {
            open: false,
            folder: String::new(),
            threads: rustreesize::settings::default_threads(),
            method: Method::Auto,
            admin: false,
            drives: Vec::new(),
            drive: String::new(),
            folder_mode: false,
            options: false,
            sort: Sort::Name,
            reversed: false,
            host,
        }
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// All drives with size, free space and label
#[cfg(windows)]
pub fn list_drives() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = wide(&root);
        let (mut free, mut total, mut tfree) = (0u64, 0u64, 0u64);
        let ready = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut tfree) } != 0;
        let mut name = [0u16; 128];
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        let label = if ok {
            let n = name.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&name[..n])
        } else {
            String::new()
        };
        // 4 = DRIVE_REMOTE; Google Drive reports itself as a local drive
        let remote = unsafe { GetDriveTypeW(w.as_ptr()) } == 4 || label.contains("Google Drive") || label.contains("OneDrive");
        out.push(Drive { root, label, total, free: tfree, ready, remote, last: None });
    }
    out
}

/// (total, free for the user) of the file system containing `p`
#[cfg(unix)]
fn statvfs(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0)
        .then(|| (s.f_blocks as u64 * s.f_frsize as u64, s.f_bavail as u64 * s.f_frsize as u64))
}

/// Mounted drives (real devices and network drives) with size and free space
#[cfg(unix)]
pub fn list_drives() -> Vec<Drive> {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut out: Vec<Drive> = Vec::new();
    for line in mounts.lines() {
        let mut f = line.split_whitespace();
        let (Some(dev), Some(mount), Some(fs)) = (f.next(), f.next(), f.next()) else { continue };
        let real = dev.starts_with("/dev/") && !dev.starts_with("/dev/loop")
            || matches!(fs, "zfs" | "nfs" | "nfs4" | "cifs" | "fuseblk" | "9p");
        // /proc/mounts encodes spaces etc. as octal
        let root = mount.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        if !(real || root == "/") || !Path::new(&root).is_dir() || out.iter().any(|d| d.root == root) {
            continue;
        }
        let space = statvfs(Path::new(&root));
        let (total, free) = space.unwrap_or((0, 0));
        let remote = matches!(fs, "nfs" | "nfs4" | "cifs" | "9p");
        out.push(Drive { root, label: dev.to_string(), total, free, ready: space.is_some(), remote, last: None });
    }
    out
}

/// Free space on the drive containing `p`
#[cfg(unix)]
pub fn free_space(p: &Path) -> Option<u64> {
    let mut probe = p.to_path_buf();
    while !probe.exists() {
        probe = probe.parent()?.to_path_buf();
    }
    statvfs(&probe).map(|(_, free)| free)
}

/// Free space on the drive containing `p`
#[cfg(windows)]
pub fn free_space(p: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut probe = p.to_path_buf();
    while !probe.exists() {
        probe = probe.parent()?.to_path_buf();
    }
    let w = wide(&probe.to_string_lossy());
    let (mut free, mut total, mut tfree) = (0u64, 0u64, 0u64);
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut tfree) } != 0).then_some(free)
}

const WIDTH: f32 = 720.0;
const ROW: f32 = 40.0;
/// Column widths: drive, free, last scan, gap (used gets the rest)
const COL_NAME: f32 = 176.0;
const COL_FREE: f32 = 158.0;
const COL_LAST: f32 = 104.0;
const GAP: f32 = 20.0;

/// Colors of the dialog, derived from the active theme
struct Look {
    selected: Color32,
    hover: Color32,
    track: Color32,
    track_sel: Color32,
    bar_sel: Color32,
    line: Color32,
    footer: Color32,
    primary: Color32,
    button: Color32,
    text: Color32,
    weak: Color32,
    accent: Color32,
    bar: Color32,
    danger: Color32,
    warn: Color32,
}

fn look() -> Look {
    let t = palette::theme();
    Look {
        selected: t.panel.lerp_to_gamma(t.accent, if t.dark { 0.45 } else { 0.28 }),
        hover: t.panel.lerp_to_gamma(t.text, 0.06),
        track: t.track,
        track_sel: t.panel.lerp_to_gamma(t.accent, if t.dark { 0.25 } else { 0.45 }),
        bar_sel: t.accent.lerp_to_gamma(if t.dark { Color32::WHITE } else { Color32::BLACK }, 0.4),
        line: t.panel.lerp_to_gamma(t.text, 0.13),
        footer: t.panel.lerp_to_gamma(t.bg, 0.5),
        primary: t.accent.lerp_to_gamma(Color32::BLACK, 0.2),
        button: t.panel.lerp_to_gamma(t.text, 0.1),
        text: t.text,
        weak: t.weak,
        accent: t.accent,
        bar: t.bar,
        danger: t.danger,
        warn: t.warn,
    }
}

/// Days since 1970 for a date at the start of `s` ("YYYY-MM-DD…")
fn day_number(s: &str) -> Option<i64> {
    let mut it = s.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

fn ago(days: i64) -> String {
    match days {
        i64::MIN..=0 => tr!("heute", "today").into(),
        1 => tr!("gestern", "yesterday").into(),
        2..=13 => trf!("vor {days} Tagen", "{days} days ago"),
        14..=59 => {
            let n = days / 7;
            trf!("vor {n} Wochen", "{n} weeks ago")
        }
        60..=729 => {
            let n = days / 30;
            trf!("vor {n} Monaten", "{n} months ago")
        }
        _ => {
            let n = days / 365;
            trf!("vor {n} Jahren", "{n} years ago")
        }
    }
}

/// Statistics line at the end of the scan log (for snapshots that are not unpacked)
fn log_stats(snapshot: &Path) -> Option<(u64, f64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(archive::db_name(snapshot).with_extension("log")).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(512))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let rest = text.lines().rev().find_map(|l| l.strip_prefix("# statistik "))?;
    let value = |key: &str| rest.split_whitespace().find_map(|p| p.strip_prefix(key));
    Some((value("eintraege=")?.parse().ok()?, value("sekunden=")?.parse().ok()?))
}

/// Newest snapshot of `root` (file name `<label>_YYYY-MM-DD_HHMM.…`)
fn last_scan(root: &str, snapshots: &[PathBuf]) -> Option<LastScan> {
    let prefix = format!("{}_", rustreesize::snapshot::label_for(root));
    snapshots
        .iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            let stamp = name.strip_prefix(&prefix)?;
            // otherwise "C" would also match "C_Users_…"
            let mut day = day_number(stamp)?;
            let mut stats = None;
            if archive::ready_path(p).is_some() {
                if let Ok(s) = data::Snapshot::open(p) {
                    day = s.meta("gestartet").and_then(day_number).unwrap_or(day);
                    let num = |k: &str| s.meta(k).and_then(|v| v.parse::<f64>().ok());
                    if let (Some(d), Some(f), Some(sec)) = (num("ordner"), num("dateien"), num("scan_sekunden")) {
                        stats = Some(((d + f) as u64, sec));
                    }
                }
            }
            Some(LastScan { day, stats: stats.or_else(|| log_stats(p)) })
        })
        .max_by_key(|l| l.day)
}

fn stats_text(entries: u64, secs: f64) -> String {
    let n = if entries >= 1_000_000 {
        let m = format!("{:.1}", entries as f64 / 1e6);
        if rustreesize::i18n::is_de() {
            format!("{} Mio.", m.replace('.', ","))
        } else {
            format!("{m} M")
        }
    } else {
        thousands(entries)
    };
    let s = secs.round().max(1.0) as u64;
    let (min, sec) = (s / 60, s % 60);
    trf!("Letzter Scan: {n} Einträge in {min}:{sec:02} min", "Last scan: {n} entries in {min}:{sec:02} min")
}

fn short_root(root: &str) -> &str {
    let r = root.trim_end_matches('\\');
    if r.is_empty() {
        root
    } else {
        r
    }
}

/// Text on one line, truncated if space is short. Returns the width.
fn text(p: &egui::Painter, pos: egui::Pos2, anchor: Align2, s: &str, size: f32, color: Color32, max: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max.max(1.0));
    let galley = p.layout_job(job);
    let rect = anchor.anchor_size(pos, galley.size());
    p.galley(rect.min, galley, color);
    rect.width()
}

/// Horizontal block with a fixed margin left and right
fn padded<R>(ui: &mut egui::Ui, left: i8, right: i8, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(Margin { left, right, top: 0, bottom: 0 })
        .show(ui, |ui| {
            ui.set_width(WIDTH - f32::from(left) - f32::from(right));
            add(ui)
        })
        .inner
}

fn divider(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(WIDTH, 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, color);
}

fn button(label: impl Into<egui::WidgetText>, fill: Color32, height: f32) -> egui::Button<'static> {
    egui::Button::new(label).fill(fill).corner_radius(8.0).min_size(vec2(0.0, height))
}

/// Folder icon
fn folder_icon(p: &egui::Painter, at: egui::Pos2, color: Color32) {
    let pts = [(0.0, 2.0), (6.0, 2.0), (8.5, 4.5), (17.0, 4.5), (17.0, 15.0), (0.0, 15.0)];
    let pts = pts.iter().map(|&(x, y)| at + vec2(x, y)).collect();
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.5, color)));
}

/// Row with selection behavior; draws background and keyboard focus
fn choice_row(ui: &mut egui::Ui, selected: bool, name: &str, l: &Look) -> (Rect, egui::Response) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, name));
    if selected {
        ui.painter().rect_filled(rect, 8.0, l.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, l.hover);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, 8.0, Stroke::new(2.0, l.accent), StrokeKind::Inside);
    }
    (rect, resp.on_hover_cursor(egui::CursorIcon::PointingHand))
}

fn drive_row(ui: &mut egui::Ui, d: &Drive, selected: bool, today: i64, l: &Look) -> egui::Response {
    let root = short_root(&d.root);
    let (rect, resp) = choice_row(ui, selected, root, l);
    let p = ui.painter();
    let y = rect.center().y;
    let dim = if selected { l.text.gamma_multiply(0.85) } else { l.weak };
    let mut x = rect.left() + 12.0;

    let w = text(p, pos2(x, y), Align2::LEFT_CENTER, root, 15.0, l.text, COL_NAME);
    let off = (w + 10.0).max(30.0);
    text(p, pos2(x + off, y), Align2::LEFT_CENTER, &d.label, 15.0, l.text, COL_NAME - off);
    x += COL_NAME + GAP;

    let bar_w = rect.width() - 24.0 - COL_NAME - COL_FREE - COL_LAST - 3.0 * GAP;
    let track = Rect::from_min_size(pos2(x, y - 4.0), vec2(bar_w, 8.0));
    p.rect_filled(track, 4.0, if selected { l.track_sel } else { l.track });
    let used = if d.total > 0 { d.total.saturating_sub(d.free) as f32 / d.total as f32 } else { 0.0 };
    let full = used >= 0.9;
    let mut fill = track;
    fill.set_width(bar_w * used);
    let color = if full { l.danger } else if selected { l.bar_sel } else { l.bar };
    p.rect_filled(fill, 4.0, color);
    x += bar_w + GAP + COL_FREE;

    let total = human(d.total);
    let w = text(p, pos2(x, y), Align2::RIGHT_CENTER, &trf!(" von {total}", " of {total}"), 15.0, dim, COL_FREE);
    text(p, pos2(x - w, y), Align2::RIGHT_CENTER, &human(d.free), 15.0, if full { l.danger } else { l.text }, COL_FREE - w);
    x += GAP + COL_LAST;

    let last = match &d.last {
        Some(s) => ago(today - s.day),
        None => tr!("nie", "never").into(),
    };
    text(p, pos2(x, y), Align2::RIGHT_CENTER, &last, 15.0, dim, COL_LAST);
    resp
}

impl Dialog {
    pub fn show_dialog(&mut self, method: Method, threads: usize, snapshots: &[PathBuf]) {
        self.open = true;
        self.threads = threads;
        self.method = method;
        self.admin = self.host.is_admin();
        self.options = false;
        self.reload(snapshots);
    }

    fn reload(&mut self, snapshots: &[PathBuf]) {
        self.drives = self.host.drives();
        for d in self.drives.iter_mut().filter(|d| d.ready) {
            d.last = last_scan(&d.root, snapshots);
        }
        let usable = |d: &Drive| d.ready && d.total > 0;
        if !self.drives.iter().any(|d| usable(d) && d.root == self.drive) {
            self.drive = self.drives.iter().find(|d| usable(d)).map(|d| d.root.clone()).unwrap_or_default();
            self.folder_mode |= self.drive.is_empty();
        }
    }

    /// Shows the dialog
    pub fn ui(&mut self, ctx: &egui::Context, snap_dir: &Path, snapshots: &[PathBuf], busy: bool) -> Outcome {
        let mut out = Outcome::default();
        if !self.open {
            return out;
        }
        // folder dropped onto the window
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).find(|p| self.host.is_dir(p)));
        if let Some(p) = dropped {
            self.folder = p.display().to_string();
            self.folder_mode = true;
        }
        let l = look();
        let t = palette::theme();
        let frame = egui::Frame::new()
            .fill(t.panel)
            .stroke(Stroke::new(1.0, l.line))
            .corner_radius(12.0)
            .shadow(ctx.style().visuals.window_shadow);
        let mut close = false;
        let mut start = false;
        egui::Window::new("new_snapshot")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .frame(frame)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
                ui.spacing_mut().button_padding = vec2(16.0, 6.0);
                ui.spacing_mut().interact_size.y = 36.0;

                self.header(ui, &l, &mut close);
                self.drive_list(ui, ctx, &l, &mut start);
                self.folder_row(ui, &l, &mut start);
                self.not_ready(ui, snapshots, &l);
                divider(ui, l.line);
                self.option_panel(ui, snap_dir, &l, &mut out);
                divider(ui, l.line);
                self.footer(ui, snap_dir, busy, &l, &mut start, &mut close);
            });
        if start && !busy {
            if let Some(path) = self.target() {
                out.start = Some((path, self.method, self.threads.max(1)));
            }
        }
        if out.start.is_some() || close {
            self.open = false;
        }
        out
    }

    /// Path to scan, if valid
    fn target(&self) -> Option<String> {
        if !self.folder_mode {
            return Some(self.drive.clone()).filter(|d| !d.is_empty());
        }
        let f = self.folder.trim();
        (!f.is_empty() && self.host.is_dir(Path::new(f))).then(|| f.to_string())
    }

    fn header(&self, ui: &mut egui::Ui, l: &Look, close: &mut bool) {
        ui.add_space(16.0);
        padded(ui, 24, 16, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("Neuer Snapshot", "New snapshot")).size(20.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                    let name = tr!("Schließen", "Close");
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(r, 8.0, l.hover);
                    }
                    let c = r.center();
                    for d in [vec2(6.0, 6.0), vec2(6.0, -6.0)] {
                        ui.painter().line_segment([c - d, c + d], Stroke::new(1.6, l.weak));
                    }
                    *close |= resp.on_hover_text(name).clicked();
                });
            });
        });
        ui.add_space(12.0);
    }

    /// Column headers; one click sorts, a second one reverses the direction
    fn column_headers(&mut self, ui: &mut egui::Ui, l: &Look) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let used = r.left() + COL_NAME + GAP;
        let free = r.right() - COL_LAST - GAP;
        let last = r.right();
        // (column, title, left edge, right edge, right aligned)
        let columns = [
            (Sort::Name, tr!("Laufwerk", "Drive"), r.left(), used - GAP, false),
            (Sort::Used, tr!("Belegt", "Used"), used, free - COL_FREE - GAP, false),
            (Sort::Free, tr!("Frei", "Free"), free - COL_FREE, free, true),
            (Sort::Last, tr!("Letzter Scan", "Last scan"), last - COL_LAST, last, true),
        ];
        for (sort, title, x0, x1, right) in columns {
            let rect = Rect::from_x_y_ranges(x0..=x1, r.y_range()).expand2(vec2(0.0, 3.0));
            let resp = ui.interact(rect, ui.id().with(("sort", title)), Sense::click());
            let active = self.sort == sort;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, title));
            let color = if active || resp.hovered() || resp.has_focus() { l.text } else { l.weak };
            let p = ui.painter();
            let (x, anchor, dir) = if right { (x1, Align2::RIGHT_CENTER, -1.0) } else { (x0, Align2::LEFT_CENTER, 1.0) };
            let w = text(p, pos2(x, r.center().y), anchor, title, 13.0, color, x1 - x0 - 14.0);
            if active {
                // arrow next to the title: down on first click (up for drive = A–Z)
                let up = (sort == Sort::Name) != self.reversed;
                let c = pos2(x + dir * (w + 9.0), r.center().y);
                let h = if up { -2.0 } else { 2.0 };
                let pts = vec![c + vec2(-3.5, -h), c + vec2(0.0, h), c + vec2(3.5, -h)];
                p.add(egui::Shape::line(pts, Stroke::new(1.4, color)));
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.reversed = active && !self.reversed;
                self.sort = sort;
            }
        }
    }

    fn drive_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, l: &Look, start: &mut bool) {
        padded(ui, 24, 24, |ui| self.column_headers(ui, l));
        ui.add_space(6.0);
        let today = day_number(&self.host.now()).unwrap_or(0);
        // keep room for the rest of the dialog
        let rest = 300.0 + if self.folder_mode { 48.0 } else { 0.0 } + if self.options { 100.0 + if cfg!(windows) { 64.0 } else { 0.0 } } else { 0.0 };
        let max = (ctx.screen_rect().height() - rest).max(3.0 * ROW);
        padded(ui, 12, 12, |ui| {
            egui::ScrollArea::vertical().max_height(max).min_scrolled_height(max).show(ui, |ui| {
                let mut shown: Vec<&Drive> = self.drives.iter().filter(|d| d.ready && d.total > 0).collect();
                shown.sort_by(|a, b| self.sort.compare(a, b));
                if self.reversed {
                    shown.reverse();
                }
                for d in shown {
                    let sel = !self.folder_mode && self.drive == d.root;
                    let resp = drive_row(ui, d, sel, today, l);
                    if resp.clicked() {
                        self.drive = d.root.clone();
                        self.folder_mode = false;
                    }
                    *start |= resp.double_clicked();
                }
            });
        });
    }

    fn folder_row(&mut self, ui: &mut egui::Ui, l: &Look, start: &mut bool) {
        ui.add_space(6.0);
        padded(ui, 12, 12, |ui| {
            let back = ui.painter().add(egui::Shape::Noop);
            let block = ui
                .vertical(|ui| {
                    let name = tr!("Nur einen Ordner scannen", "Scan a single folder");
                    let selected = self.folder_mode;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, name));
                    if !selected && resp.hovered() {
                        ui.painter().rect_filled(r, 8.0, l.hover);
                    }
                    if resp.has_focus() {
                        ui.painter().rect_stroke(r, 8.0, Stroke::new(2.0, l.accent), StrokeKind::Inside);
                    }
                    folder_icon(ui.painter(), pos2(r.left() + 12.0, r.center().y - 9.0), l.text);
                    text(ui.painter(), pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER, name, 15.0, l.text, r.width() - 54.0);
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        self.folder_mode = true;
                    }
                    *start |= resp.double_clicked();
                    if self.folder_mode {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(32.0);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(12.0);
                                if ui.add(button(tr!("Durchsuchen", "Browse"), l.button, 36.0)).clicked() {
                                    let title = tr!("Ordner für den Snapshot wählen", "Choose folder to snapshot");
                                    if let Some(p) = self.host.pick_folder(title, Path::new(&self.folder)) {
                                        self.folder = p.display().to_string();
                                    }
                                }
                                let edit = egui::TextEdit::singleline(&mut self.folder)
                                    .desired_width(ui.available_width())
                                    .min_size(vec2(0.0, 36.0))
                                    .vertical_align(Align::Center)
                                    .margin(Margin::symmetric(12, 4))
                                    .hint_text(tr!("Pfad eingeben oder Ordner hierher ziehen", "Enter a path or drop a folder here"));
                                let r = ui.add(edit);
                                *start |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            });
                        });
                        ui.add_space(12.0);
                    }
                })
                .response
                .rect;
            if self.folder_mode {
                ui.painter().set(back, egui::Shape::rect_filled(block, 8.0, l.selected));
            }
        });
    }

    fn not_ready(&mut self, ui: &mut egui::Ui, snapshots: &[PathBuf], l: &Look) {
        ui.add_space(4.0);
        let names: Vec<String> = self.drives.iter().filter(|d| !d.ready || d.total == 0).map(|d| short_root(&d.root).to_string()).collect();
        padded(ui, 24, 16, |ui| {
            ui.horizontal(|ui| {
                if let Some((last, first)) = names.split_last() {
                    let msg = if first.is_empty() {
                        trf!("{last} ist nicht bereit", "{last} is not ready")
                    } else {
                        let first = first.join(", ");
                        trf!("{first} und {last} sind nicht bereit", "{first} and {last} are not ready")
                    };
                    ui.label(RichText::new(msg).size(13.0).color(l.weak));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = RichText::new(tr!("Neu einlesen", "Reload")).size(13.0).color(l.accent.lerp_to_gamma(l.text, 0.4));
                    if ui.add(egui::Button::new(label).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
                        self.reload(snapshots);
                    }
                });
            });
        });
        ui.add_space(4.0);
    }

    fn option_panel(&mut self, ui: &mut egui::Ui, snap_dir: &Path, l: &Look, out: &mut Outcome) {
        ui.add_space(4.0);
        padded(ui, 24, 24, |ui| {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            let name = tr!("Optionen", "Options");
            let open = self.options;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, open, name));
            let color = if resp.hovered() || resp.has_focus() { l.text } else { l.text.gamma_multiply(0.85) };
            let c = pos2(r.left() + 5.0, r.center().y);
            let pts = if open {
                [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)]
            } else {
                [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)]
            };
            ui.painter().add(egui::Shape::line(pts.iter().map(|&d| c + d).collect(), Stroke::new(1.6, color)));
            text(ui.painter(), pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, name, 15.0, color, 300.0);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.options = !self.options;
            }
            if !self.options {
                return;
            }
            let label = |ui: &mut egui::Ui, s: &str| {
                let (r, _) = ui.allocate_exact_size(vec2(120.0, 36.0), Sense::hover());
                text(ui.painter(), r.left_center(), Align2::LEFT_CENTER, s, 15.0, l.weak, 120.0);
            };
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                label(ui, tr!("Speichern in", "Save to"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(button(tr!("Ändern", "Change"), l.button, 36.0)).clicked() {
                        out.snapshot_dir = self.host.pick_folder(tr!("Snapshot-Ordner wählen", "Choose snapshot folder"), snap_dir);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(snap_dir.display().to_string()).truncate());
                    });
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                label(ui, tr!("Scan-Threads", "Scan threads"));
                let auto = rustreesize::settings::default_threads();
                let auto_name = tr!("Automatisch", "Automatic");
                let current = if self.threads == auto { auto_name.to_string() } else { self.threads.to_string() };
                egui::ComboBox::from_id_salt("newsnap_threads").selected_text(current).width(220.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.threads, auto, auto_name);
                    for n in [4, 8, 12, 16, 32] {
                        if n != auto {
                            ui.selectable_value(&mut self.threads, n, n.to_string());
                        }
                    }
                });
            });
            // everywhere else there is only one method
            if cfg!(windows) {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    label(ui, tr!("Scan-Methode", "Scan method"));
                    method_box(ui, "newsnap_method", &mut self.method, 220.0);
                    if self.method != Method::Folders && !self.admin {
                        let hint = tr!("MFT braucht einen Start als Administrator", "MFT needs a start as administrator");
                        let color = if self.method == Method::Mft { l.warn } else { l.weak };
                        ui.add(egui::Label::new(RichText::new(hint).size(13.0).color(color)).truncate());
                    }
                });
            }
            ui.add_space(14.0);
        });
        ui.add_space(4.0);
    }

    /// Hint text bottom left: warnings take priority
    fn info(&self, snap_dir: &Path, busy: bool, l: &Look) -> (String, Color32) {
        if busy {
            return (tr!("Es läuft gerade schon ein Scan oder Löschvorgang.", "A scan or delete is already running.").into(), l.warn);
        }
        if self.folder_mode && !self.folder.trim().is_empty() && self.target().is_none() {
            return (tr!("Ordner existiert nicht.", "Folder does not exist.").into(), l.danger);
        }
        if let Some(f) = self.host.free_space(snap_dir).filter(|f| *f < 3 << 30) {
            let f = human(f);
            return (trf!("Nur noch {f} frei im Snapshot-Ordner", "Only {f} free in the snapshot folder"), l.danger);
        }
        if self.folder_mode {
            let s = if self.target().is_none() {
                tr!("Wähle zuerst einen Ordner", "Choose a folder first")
            } else {
                tr!("Unterordner werden mitgescannt", "Subfolders are included")
            };
            return (s.into(), l.weak);
        }
        let Some(d) = self.drives.iter().find(|d| d.root == self.drive) else { return (String::new(), l.weak) };
        let s = match &d.last {
            Some(LastScan { stats: Some((n, secs)), .. }) => stats_text(*n, *secs),
            _ if d.remote => tr!("Netz-/Cloud-Laufwerk, der Scan kann länger dauern", "Network/cloud drive, the scan may take longer").into(),
            Some(_) => String::new(),
            None => tr!("Erster Scan dieses Laufwerks", "First scan of this drive").into(),
        };
        (s, l.weak)
    }

    fn footer(&self, ui: &mut egui::Ui, snap_dir: &Path, busy: bool, l: &Look, start: &mut bool, close: &mut bool) {
        egui::Frame::new()
            .fill(l.footer)
            .corner_radius(CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 })
            .inner_margin(Margin::symmetric(24, 14))
            .show(ui, |ui| {
                ui.set_width(WIDTH - 48.0);
                ui.allocate_ui_with_layout(vec2(WIDTH - 48.0, 40.0), Layout::right_to_left(Align::Center), |ui| {
                    let cta = if self.folder_mode {
                        tr!("Ordner scannen", "Scan folder").to_string()
                    } else {
                        let d = short_root(&self.drive);
                        trf!("{d} scannen", "Scan {d}")
                    };
                    ui.spacing_mut().button_padding.x = 20.0;
                    let ok = !busy && self.target().is_some();
                    let primary = button(RichText::new(cta).color(Color32::WHITE).strong(), l.primary, 40.0);
                    *start |= ui.add_enabled(ok, primary).clicked();
                    let cancel = button(tr!("Abbrechen", "Cancel"), Color32::TRANSPARENT, 40.0).stroke(Stroke::new(1.0, l.line.lerp_to_gamma(l.text, 0.1)));
                    *close |= ui.add(cancel).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let (info, color) = self.info(snap_dir, busy, l);
                        ui.add(egui::Label::new(RichText::new(info).size(14.0).color(color)).truncate());
                    });
                });
            });
    }
}

/// Selection of the scan method (also used by the settings)
pub fn method_box(ui: &mut egui::Ui, id: &str, method: &mut Method, width: f32) {
    let name = |m: Method| match m {
        Method::Auto => tr!("Automatisch", "Automatic"),
        Method::Folders => tr!("Ordner für Ordner", "Folder by folder"),
        Method::Mft => tr!("MFT (nur NTFS)", "MFT (NTFS only)"),
    };
    egui::ComboBox::from_id_salt(id).selected_text(name(*method)).width(width).show_ui(ui, |ui| {
        for m in Method::ALL {
            ui.selectable_value(method, m, name(m));
        }
    });
}

/// New file name for a snapshot of `root`
pub fn new_snapshot_path(dir: &Path, root: &str) -> PathBuf {
    let (stamp, _) = rustreesize::util::local_stamp();
    dir.join(format!("{}_{stamp}.{}", rustreesize::snapshot::label_for(root), archive::EXT))
}
