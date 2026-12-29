//! Uygulama günlüğü. Bütün süreçler ayar klasöründeki aynı dosyaya, her olayı tek satır olarak yazar.
//! Kopyalanan içerik ve şifreler buraya hiç verilmez.
use crate::error_tr;
use gstreamer::glib::DateTime;
use log::{Level, LevelFilter, Log, Metadata, Record};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Dolunca eskisinin yerine geçer; günlük en çok bunun iki katı yer tutar.
const LIMIT: u64 = 1 << 20;
const ERROR: &str = "ERROR";

pub fn path(base: &Path) -> PathBuf {
    base.join("log.txt")
}

fn old_path(base: &Path) -> PathBuf {
    base.join("log.old.txt")
}

pub fn size(base: &Path) -> u64 {
    fs::metadata(path(base)).map_or(0, |m| m.len())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub time: String,
    /// Yazan süreç: Kayıt, Arayüz, Pano...
    pub who: String,
    pub error: bool,
    pub text: String,
}

impl Entry {
    pub fn line(&self) -> String {
        let text = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("{} | {} | {} | {text}\n", self.time, self.who, if self.error { ERROR } else { "info" })
    }

    fn parse(line: &str) -> Option<Self> {
        let mut p = line.splitn(4, " | ").map(String::from);
        let (time, who, level, text) = (p.next()?, p.next()?, p.next()?, p.next()?);
        Some(Self { time, who, error: level == ERROR || level == "HATA", text })
    }
}

/// En yeni en başta.
pub fn read(base: &Path) -> Vec<Entry> {
    let text = |p| String::from_utf8_lossy(&fs::read(p).unwrap_or_default()).into_owned();
    let all = text(old_path(base)) + &text(path(base));
    all.lines().rev().filter_map(Entry::parse).collect()
}

fn append(base: &Path, e: &Entry) {
    if size(base) > LIMIT {
        let _ = fs::rename(path(base), old_path(base));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path(base)) {
        let _ = f.write_all(e.line().as_bytes());
    }
}

struct Journal {
    base: PathBuf,
    who: &'static str,
    last: Mutex<Option<(String, Instant)>>,
}

impl Log for Journal {
    fn enabled(&self, m: &Metadata) -> bool {
        // Kitaplıkların yalnızca hataları; bizim olanların hepsi.
        m.level() == Level::Error || m.level() <= Level::Info && m.target().starts_with("altf10")
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let text = r.args().to_string();
        eprintln!("{text}");
        // Her karede yinelenen bir hata günlüğü doldurmasın.
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref().is_some_and(|(t, at)| *t == text && at.elapsed() < Duration::from_secs(10)) {
            return;
        }
        *last = Some((text.clone(), Instant::now()));
        let time = DateTime::now_local().and_then(|t| t.format("%Y-%m-%d %H:%M:%S")).map_or(String::new(), |t| t.to_string());
        append(&self.base, &Entry { time, who: self.who.into(), error: r.level() == Level::Error, text });
    }

    fn flush(&self) {}
}

pub fn init(base: PathBuf, who: &'static str, verbose: bool) {
    if log::set_boxed_logger(Box::new(Journal { base, who, last: Mutex::new(None) })).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
    std::panic::set_hook(Box::new(move |p| match p.location() {
        // Çökme mesajı işlenen yazının bir parçasını taşıyabilir; orada (verbose = false) yalnızca yeri yazılır.
        Some(at) if !verbose => error_tr!("Program çöktü: {at}", "The program crashed: {at}"),
        _ => error_tr!("Program çöktü: {p}", "The program crashed: {p}"),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_survive_the_file_and_it_stays_small() {
        let base = std::env::temp_dir().join(format!("altf10-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let entry = |error, text: &str| Entry { time: "2026-12-29 19:00:00".into(), who: "Kayıt".into(), error, text: text.into() };
        append(&base, &entry(false, "başladı"));
        append(&base, &entry(true, "ilk | satır\nikinci"));
        assert_eq!(read(&base), [entry(true, "ilk | satır ikinci"), entry(false, "başladı")]);
        fs::write(path(&base), vec![b'\n'; LIMIT as usize + 1]).unwrap();
        append(&base, &entry(false, "yeni"));
        assert!(size(&base) < 100 && old_path(&base).exists());
        assert_eq!(read(&base), [entry(false, "yeni")]);
        fs::remove_dir_all(base).unwrap();
    }
}
