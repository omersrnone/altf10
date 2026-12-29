use crate::{clip::canon, lang::{self, en, tr}, tf};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Storage {
    Ram,
    Disk,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Screen,
    Audio,
}

/// Pano geçmişi.
#[derive(Deserialize, Serialize, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Pano {
    pub on: bool,
    pub hotkey: String,
    /// Son kullanımdan bu kadar dakika sonra kilitlenir; 0: program kapanana kadar açık kalır.
    pub lock_minutes: u64,
    /// Sabitlenmeyen kopyalar bu kadar gün saklanır; 0: hep.
    pub keep_days: u64,
}

impl Default for Pano {
    fn default() -> Self {
        Self { on: false, hotkey: "Ctrl+Alt+V".into(), lock_minutes: 0, keep_days: 0 }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub minutes: u64,
    pub storage: Storage,
    pub mode: Mode,
    pub hotkey: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: i32,
    pub exclude: Vec<String>,
    pub output_dir: PathBuf,
    pub buffer_dir: PathBuf,
    pub transcribe: bool,
    pub language: String,
    /// Klip listesinin küçük resimleri diskte saklansın.
    pub keep_covers: bool,
    /// Arayüz dili: "tr", "en"; boşsa sistemin dili.
    pub ui_language: String,
    /// Yeni sürüm kendiliğinden indirilip kurulsun.
    pub auto_update: bool,
    #[serde(rename = "clipboard", alias = "pano")]
    pub pano: Pano,
    /// config.toml dosyasının klasörü; whisper ve kanal seçimleri burada durur.
    #[serde(skip)]
    pub base: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            minutes: 5,
            storage: Storage::Ram,
            mode: Mode::Screen,
            hotkey: "Alt+F10".into(),
            fps: 60,
            bitrate_kbps: 10_000,
            monitor: -1,
            exclude: vec![],
            output_dir: PathBuf::new(),
            buffer_dir: PathBuf::new(),
            transcribe: true,
            language: if en() { "auto" } else { "tr" }.into(),
            keep_covers: false,
            ui_language: String::new(),
            auto_update: true,
            pano: Pano::default(),
            base: PathBuf::new(),
        }
    }
}

impl Config {
    /// Dosyada yazanı olduğu gibi okur (boş klasörler boş kalır); ayar ekranı bunu düzenler.
    pub fn read(path: &Path) -> Result<Self> {
        let c: Result<Self> = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| tf!("{} okunamadı", "Could not read {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| tf!("{} açılamadı", "Could not open {}", path.display())),
        };
        let mut c = c?;
        c.exclude.iter_mut().for_each(|n| *n = canon(n));
        Ok(c)
    }

    pub fn check(&self) -> Result<()> {
        ensure!((1..=180).contains(&self.minutes), "{}", tr("Süre 1-180 dakika arasında olmalı", "Length must be 1-180 minutes"));
        ensure!((10..=240).contains(&self.fps), "{}", tr("FPS 10-240 arasında olmalı", "FPS must be 10-240"));
        ensure!((500..=200_000).contains(&self.bitrate_kbps), "{}", tr("Bitrate 500-200000 kbps arasında olmalı", "Bitrate must be 500-200000 kbps"));
        ensure!(
            self.language == "auto" || (2..=3).contains(&self.language.len()),
            "{}", tr("Dil \"auto\" veya \"tr\" gibi bir kod olmalı", "Language must be \"auto\" or a code like \"en\"")
        );
        for k in [&self.hotkey, &self.pano.hotkey] {
            ensure!(k.parse::<global_hotkey::hotkey::HotKey>().is_ok(), "{}", tf!("Kısayol anlaşılamadı: {k}", "Could not read the shortcut: {k}"));
        }
        ensure!(self.hotkey != self.pano.hotkey, "{}", tr("Klip ve pano kısayolu aynı olamaz", "The clip and clipboard shortcuts cannot be the same"));
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut c = Self::read(path)?;
        lang::set(&c.ui_language);
        c.check()?;
        c.base = std::path::absolute(path)?.parent().context(tr("config klasörü yok", "no config folder"))?.to_path_buf();
        if c.output_dir.as_os_str().is_empty() {
            c.output_dir = gstreamer::glib::user_special_dir(gstreamer::glib::UserDirectory::Videos)
                .context(tr("Videolar klasörü bulunamadı, kayıt klasörünü seç", "Videos folder not found, choose a clip folder"))?
                .join("altf10");
        }
        if c.buffer_dir.as_os_str().is_empty() {
            // Linux'ta /tmp çoğu zaman RAM'dedir; disk tamponu orada işe yaramaz.
            let base = if cfg!(windows) { std::env::temp_dir() } else { gstreamer::glib::user_cache_dir() };
            c.buffer_dir = base.join("altf10");
        }
        Ok(c)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.check()?;
        let part = path.with_extension("toml.part");
        std::fs::write(&part, toml::to_string(self)?)?;
        Ok(std::fs::rename(part, path)?)
    }

    /// Kaydı ilgilendiren bir ayar farklıysa tampon baştan başlamalı.
    pub fn same_recording(&self, other: &Self) -> bool {
        let part = |c: &Self| toml::to_string(&Self { keep_covers: false, pano: Pano::default(), ui_language: String::new(), auto_update: true, ..c.clone() }).ok();
        part(self) == part(other)
    }

    pub fn pano_dir(&self) -> PathBuf {
        self.base.join("clipboard")
    }

    pub fn covers_dir(&self) -> PathBuf {
        self.base.join("thumbnails")
    }

    pub fn prefs_path(&self) -> PathBuf {
        self.base.join("channels.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r2(path: &Path) -> Config {
        Config::read(path).unwrap()
    }

    #[test]
    fn saved_settings_read_back() {
        let path = std::env::temp_dir().join(format!("altf10-config-{}.toml", std::process::id()));
        let c = Config { minutes: 12, storage: Storage::Disk, exclude: vec!["A".into()], ..Default::default() };
        c.save(&path).unwrap();
        let r = Config::read(&path).unwrap();
        assert_eq!((r.minutes, r.storage, r.exclude, r.output_dir), (12, Storage::Disk, c.exclude.clone(), PathBuf::new()));
        let mut other = r2(&path);
        other.pano.on = true;
        assert!(other.same_recording(&r2(&path)));
        other.fps = 30;
        assert!(!other.same_recording(&r2(&path)));
        assert!(Config { minutes: 0, ..c.clone() }.save(&path).is_err());
        assert_eq!(Config::read(&path).unwrap().minutes, 12);
        std::fs::remove_file(path).unwrap();
    }
}
