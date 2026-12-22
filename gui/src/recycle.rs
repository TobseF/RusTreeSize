//! Recycle bin: Windows shell or freedesktop.org trash on Linux.

/// Moves files/folders to the recycle bin. Returns: aborted by the user?
#[cfg(windows)]
pub fn recycle(paths: &[&str]) -> bool {
    use windows_sys::Win32::UI::Shell::*;
    // double null-terminated list
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE as _;
    op.pFrom = from.as_ptr();
    // recycle bin, no prompt per file, but warn if something would be deleted permanently
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING) as _;
    let r = unsafe { SHFileOperationW(&mut op) };
    r != 0 || op.fAnyOperationsAborted != 0
}

/// Moves files/folders to the trash. What cannot be moved stays (no permanent deletion);
/// the caller notices because the path still exists.
#[cfg(unix)]
pub fn recycle(paths: &[&str]) -> bool {
    for p in paths.iter().filter(|p| !p.contains('\u{FFFD}')) {
        if let Err(e) = trash::delete(p) {
            eprintln!("{p}: {e}");
        }
    }
    false
}
