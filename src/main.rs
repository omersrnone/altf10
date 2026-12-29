#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod capture;
mod clip;
mod clipboard;
mod config;
mod icon;
mod journal;
mod lang;
mod migrate;
mod platform;
mod player;
mod recorder;
mod ring;
mod save;
mod text;
mod ui;
mod update;
mod vault;

use crate::lang::tr;
use anyhow::{Context, Result};
use config::Config;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// altf10 [config.toml]                  kaydı başlatır; zaten çalışıyorsa arayüzü açar
/// altf10 ui [config.toml]               arayüz
/// altf10 save [config.toml]             çalışan kayda "şimdi kaydet" der (Wayland kısayolu için)
/// altf10 clipboard [config.toml]        pano geçmişini açar (sonda "hidden": yalnızca arka planda başlar)
/// altf10 transcribe config.toml klip    klibi yazıya döker
/// altf10 check                          paketi denetler, sürümü yazar (güncelleme kullanır)
fn main() -> Result<()> {
    // build.rs kitaplıkları geç yükletir; ilk GStreamer çağrısından önce yerleri bilinmeli.
    // Dağıtılan pakette programın yanındadırlar, geliştirirken kurulu GStreamer'da.
    #[cfg(target_env = "msvc")]
    {
        let beside = std::env::current_exe()?.with_file_name("");
        let bin = if beside.join("gstreamer-1.0-0.dll").exists() { beside } else { env!("GSTREAMER_BIN").into() };
        let path = std::env::var_os("PATH").unwrap_or_default();
        // Henüz başka iş parçacığı yok.
        unsafe { std::env::set_var("PATH", std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))?) };
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "check") {
        return update::check();
    }
    // Ayarlar okununca oradaki seçim geçerli olur.
    lang::set("");
    let mut save_after = None;
    if let Some(i) = args.iter().position(|a| a == "--save-after") {
        // Test için: kaydeder ve çıkar.
        save_after = Some(Duration::from_secs(args.get(i + 1).context(tr("Saniye eksik", "Seconds missing"))?.parse()?));
        args.drain(i..=i + 1);
    }
    let command = match args.first().map(String::as_str) {
        Some("ui" | "save" | "clipboard" | "transcribe") => args.remove(0),
        // Hâlâ açık olan eski kayıt süreci bu adla çağırır.
        Some("pano") => {
            args.remove(0);
            "clipboard".into()
        }
        _ => "run".into(),
    };
    let config = args.first().map_or_else(default_config, |a| Ok(PathBuf::from(a)))?;

    let base = std::path::absolute(&config)?.parent().context(tr("config klasörü yok", "no config folder"))?.to_path_buf();
    if let Ok(c) = Config::read(&config) {
        lang::set(&c.ui_language);
    }
    journal::init(base.clone(), match command.as_str() {
        "ui" => tr("Arayüz", "Window"),
        "clipboard" => tr("Pano", "Clipboard"),
        "transcribe" => tr("Yazıya dökme", "Transcription"),
        "save" => tr("Kaydet komutu", "Save command"),
        _ => tr("Kayıt", "Recording"),
    }, command != "clipboard");
    if command != "save" {
        info_tr!("Başladı, sürüm {}", "Started, version {}", env!("CARGO_PKG_VERSION"));
    }
    let done = migrate::run(&base).and_then(|()| start(&command, config, &args, save_after));
    match &done {
        Ok(()) => info_tr!("Kapandı", "Closed"),
        Err(e) => log::error!("{e:#}"),
    }
    done
}

fn start(command: &str, config: PathBuf, args: &[String], save_after: Option<Duration>) -> Result<()> {
    gstreamer::init()?;
    match command {
        "ui" => ui::run(config),
        "clipboard" => ui::pano::run(config, args.get(1).is_none_or(|a| a != "hidden" && a != "sessiz")),
        "save" => {
            let cfg = Config::load(&config)?;
            if !recorder::is_running(&cfg) {
                bail_tr!("Kayıt çalışmıyor", "Recording is not running");
            }
            std::fs::write(recorder::request_path(&cfg), "")?;
            Ok(())
        }
        "transcribe" => transcribe(&config, Path::new(args.get(1).context(tr("Klip eksik", "Clip missing"))?)),
        _ => {
            if save_after.is_none() && Config::load(&config).is_ok_and(|c| recorder::is_running(&c)) {
                return ui::run(config);
            }
            if save_after.is_none() {
                match update::apply(&config) {
                    Ok(true) => return recorder::spawn_self(&[config.as_os_str()], false),
                    Ok(false) => {}
                    Err(e) => log::error!("{e:#}"),
                }
            }
            recorder::run(&config, save_after)?;
            update::restart(&config)
        }
    }
}

/// Çalışılan klasörde config.toml varsa o. Yoksa Windows'ta programın yanındaki, ötekilerde kullanıcının ayar klasörü.
fn default_config() -> Result<PathBuf> {
    let here = PathBuf::from("config.toml");
    if here.exists() {
        return Ok(here);
    }
    if !cfg!(windows) {
        let dir = gstreamer::glib::user_config_dir().join("altf10");
        std::fs::create_dir_all(&dir)?;
        return Ok(dir.join("config.toml"));
    }
    Ok(std::env::current_exe()?.parent().context(tr("program klasörü yok", "no program folder"))?.join("config.toml"))
}

fn transcribe(config: &Path, clip: &Path) -> Result<()> {
    let cfg = Config::load(config)?;
    let Some(_turn) = text::wait_turn(&cfg, clip)? else {
        info_tr!("Sıradayken durduruldu: {}", "Stopped while waiting: {}", clip.display());
        return Ok(());
    };
    let prefs = clip::Prefs::load(&cfg.prefs_path());
    let done = text::transcribe(clip, &cfg, |names| prefs.apply(names));
    text::remember(&cfg, clip, &done);
    match done? {
        Some(n) => info_tr!("{n} satır: {}", "{n} lines: {}", text::txt_path(clip).display()),
        None => info_tr!("Durduruldu: {}", "Stopped: {}", clip.display()),
    }
    Ok(())
}
