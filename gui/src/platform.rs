//! Open and "show in file manager" depending on the operating system.

use std::ffi::OsStr;
use std::process::Command;

/// Open a file or folder with the default program
pub fn open(p: impl AsRef<OsStr>) -> std::io::Result<()> {
    let program = if cfg!(windows) { "explorer.exe" } else { "xdg-open" };
    Command::new(program).arg(p).spawn().map(drop)
}

/// Show an entry selected in the file manager
#[cfg(windows)]
pub fn reveal(p: &str) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{p}\"")).spawn();
}

/// Show an entry selected in the file manager (freedesktop D-Bus, otherwise just open the parent folder)
#[cfg(unix)]
pub fn reveal(p: &str) {
    let path = p.to_string();
    std::thread::spawn(move || {
        let mut uri = String::from("file://");
        for b in path.bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                uri.push(b as char);
            } else {
                uri.push_str(&format!("%{b:02X}"));
            }
        }
        let shown = Command::new("dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
                &format!("array:string:{uri}"),
                "string:",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !shown {
            let parent = std::path::Path::new(&path).parent().unwrap_or(std::path::Path::new("/"));
            let _ = open(parent);
        }
    });
}

/// The calling thread only gets the CPU and the drive when nobody else needs them.
pub fn background_thread() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
    // On Linux this applies to the thread, not to the whole process
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
}
