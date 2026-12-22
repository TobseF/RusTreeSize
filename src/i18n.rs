//! UI language (German/English). Texts are written directly in the code as pairs:
//! `tr!("Deutsch", "English")` or `trf!("{n} Dateien", "{n} files")` for format! texts.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static DE: AtomicBool = AtomicBool::new(true);

pub fn is_de() -> bool {
    DE.load(Relaxed)
}

pub fn set_de(de: bool) {
    DE.store(de, Relaxed);
}

/// Is the Windows UI language German?
#[cfg(windows)]
pub fn system_is_de() -> bool {
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x3ff == 0x07
}

/// Is the system language (LC_ALL, LC_MESSAGES, LANG) German?
#[cfg(unix)]
pub fn system_is_de() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .is_some_and(|v| v.starts_with("de"))
}

/// Apply the language from the setting ("auto", "de", "en")
pub fn apply(setting: &str) {
    set_de(match setting {
        "de" => true,
        "en" => false,
        _ => system_is_de(),
    });
}

#[macro_export]
macro_rules! tr {
    ($de:expr, $en:expr) => {
        if $crate::i18n::is_de() {
            $de
        } else {
            $en
        }
    };
}

#[macro_export]
macro_rules! trf {
    ($de:literal, $en:literal $(, $($a:tt)*)?) => {
        if $crate::i18n::is_de() {
            format!($de $(, $($a)*)?)
        } else {
            format!($en $(, $($a)*)?)
        }
    };
}
