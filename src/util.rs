/// Path separator of a snapshot, derived from one of its paths: Linux paths start with '/'.
/// This way snapshots can also be read on the other system.
pub fn sep_of(path: &str) -> char {
    if path.starts_with('/') {
        '/'
    } else {
        '\\'
    }
}

/// `dir` + `name` with the snapshot's separator
pub fn join(dir: &str, name: &str) -> String {
    let sep = sep_of(dir);
    if dir.ends_with(sep) {
        format!("{dir}{name}")
    } else {
        format!("{dir}{sep}{name}")
    }
}

/// Bytes in human readable form (base 1024 like Explorer).
pub fn human(b: u64) -> String {
    const U: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Thousands separator (German: dot, English: comma).
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let sep = if crate::i18n::is_de() { '.' } else { ',' };
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// Compact number: 1.2k, 3.4M
pub fn short(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{:.0}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Windows FILETIME (100ns since 1601) -> Unix seconds
#[cfg(windows)]
pub fn filetime_to_unix(ft: i64) -> i64 {
    if ft <= 0 {
        0
    } else {
        ft / 10_000_000 - 11_644_473_600
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Unix seconds -> YYYY-MM-DD (UTC)
pub fn date(unix: i64) -> String {
    if unix <= 0 {
        return "-".into();
    }
    let (y, m, d) = civil_from_days(unix.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Local time: (for file names, for display)
pub fn local_stamp() -> (String, String) {
    let (y, mo, d, h, mi, s) = local_time();
    (
        format!("{y:04}-{mo:02}-{d:02}_{h:02}{mi:02}"),
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"),
    )
}

#[cfg(windows)]
fn local_time() -> (u32, u32, u32, u32, u32, u32) {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    (t.wYear.into(), t.wMonth.into(), t.wDay.into(), t.wHour.into(), t.wMinute.into(), t.wSecond.into())
}

#[cfg(unix)]
fn local_time() -> (u32, u32, u32, u32, u32, u32) {
    let now = now_unix() as libc::time_t;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut t) };
    let n = |v: libc::c_int| v as u32;
    (n(t.tm_year + 1900), n(t.tm_mon + 1), n(t.tm_mday), n(t.tm_hour), n(t.tm_min), n(t.tm_sec))
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// UTF-16 path (with \\?\ prefix) for display
#[cfg(windows)]
pub fn display_path(w: &[u16]) -> String {
    let s = String::from_utf16_lossy(w);
    match s.strip_prefix(r"\\?\") {
        Some(r) => r.to_string(),
        None => s,
    }
}

#[cfg(windows)]
pub fn win_error_text(code: u32) -> &'static str {
    match code {
        2 | 3 => "not found",
        5 => "access denied",
        21 => "device not ready",
        32 => "sharing violation (in use)",
        123 => "invalid name",
        206 => "name too long",
        1920 => "file cannot be accessed by the system",
        4390 => "not a reparse point / cloud error",
        _ => "error",
    }
}
