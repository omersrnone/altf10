//! Arayüz dili. Her metin iki diliyle yan yana yazılır; seçilen dil bütün süreçte geçerlidir.
use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

pub fn en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// "tr", "en" ya da boş: sistemin dili.
pub fn set(code: &str) {
    EN.store(if code.is_empty() { !system_is_turkish() } else { code != "tr" }, Ordering::Relaxed);
}

#[cfg(windows)]
fn system_is_turkish() -> bool {
    // Alt 10 bit ana dildir; 0x1f: Türkçe.
    unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() & 0x3ff == 0x1f }
}

/// ponytail: macOS'ta Finder'dan açılan program LANG görmez ve İngilizce başlar; gerekirse NSLocale okunur.
#[cfg(not(windows))]
fn system_is_turkish() -> bool {
    gstreamer::glib::language_names().first().is_some_and(|l| l.starts_with("tr"))
}

pub fn tr(tr: &'static str, english: &'static str) -> &'static str {
    if en() { english } else { tr }
}

/// `format!` gibi, iki dilde.
#[macro_export]
macro_rules! tf {
    ($tr:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if $crate::lang::en() { format!($en $(, $a)*) } else { format!($tr $(, $a)*) }
    };
}
#[macro_export]
macro_rules! err_tr {
    ($($t:tt)*) => { anyhow::anyhow!("{}", $crate::tf!($($t)*)) };
}
#[macro_export]
macro_rules! bail_tr {
    ($($t:tt)*) => { return Err($crate::err_tr!($($t)*)) };
}
#[macro_export]
macro_rules! error_tr {
    ($($t:tt)*) => { log::error!("{}", $crate::tf!($($t)*)) };
}
#[macro_export]
macro_rules! info_tr {
    ($($t:tt)*) => { log::info!("{}", $crate::tf!($($t)*)) };
}
