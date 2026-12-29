//! Arka plan süreci: tampon, kısayol ve tray ikonu. Arayüz ayrı süreçtir.
use crate::{
    lang::tr, tf, bail_tr, error_tr, info_tr,
    capture,
    config::{Config, Mode, Storage},
    icon, platform, update,
    ring::{self, Ring},
    save, text,
};
use anyhow::{Context, Result};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gstreamer as gst;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::Ordering},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

/// Arayüzün okuduğu tek satırlık durum.
pub fn status_path(cfg: &Config) -> PathBuf {
    cfg.buffer_dir.join("status")
}

/// Bu dosya oluşunca kayıt yapılır ("altf10 save" ve arayüzdeki düğme).
pub fn request_path(cfg: &Config) -> PathBuf {
    cfg.buffer_dir.join("save")
}

pub fn is_running(cfg: &Config) -> bool {
    File::open(cfg.buffer_dir.join("lock")).is_ok_and(|f| f.try_lock().is_err())
}

/// Aynı programı başka bir görev için başlatır. `idle`: oyunu yavaşlatmayacak öncelikte.
pub fn spawn_self(args: &[&std::ffi::OsStr], idle: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new(exe);
        // IDLE_PRIORITY_CLASS | CREATE_NO_WINDOW; whisper da bu önceliği devralır.
        std::os::windows::process::CommandExt::creation_flags(&mut c, if idle { 0x0800_0040 } else { 0x0800_0000 });
        c
    };
    #[cfg(not(windows))]
    let mut cmd = if idle {
        let mut c = Command::new("nice");
        c.args(["-n", "19"]).arg(exe);
        c
    } else {
        Command::new(exe)
    };
    let mut child = cmd.args(args).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    pano: MenuItem,
    save: MenuItem,
    update: MenuItem,
    quit: MenuItem,
    color: [u8; 3],
}

const RED: [u8; 3] = [229, 72, 77];
const GREEN: [u8; 3] = [70, 180, 110];
const GRAY: [u8; 3] = [140, 140, 145];

fn mark(color: [u8; 3]) -> Icon {
    const N: u32 = 32;
    Icon::from_rgba(icon::draw(N, None, color), N, N).unwrap()
}

impl Tray {
    fn new() -> Result<Self> {
        let (open, pano, save, update, quit) = (
            MenuItem::new("", true, None),
            MenuItem::new("", false, None),
            MenuItem::new("", true, None),
            MenuItem::new("", false, None),
            MenuItem::new("", true, None),
        );
        let menu = Menu::new();
        menu.append_items(&[&open, &pano, &save, &PredefinedMenuItem::separator(), &update, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_icon(mark(GRAY))
            .build()?;
        Ok(Self { icon, open, pano, save, update, quit, color: GRAY })
    }

    /// Dil değişmiş olabilir.
    fn relabel(&self) {
        self.open.set_text(tr("Klipleri aç", "Open clips"));
        self.pano.set_text(tr("Panoyu aç", "Open clipboard"));
        self.save.set_text(tr("Şimdi kaydet", "Save now"));
        let new = update::ready();
        self.update.set_enabled(new.is_some());
        self.update.set_text(match new {
            Some(v) => tf!("Güncelle ve yeniden başlat ({v})", "Update and restart ({v})"),
            None => tf!("Sürüm {}", "Version {}", env!("CARGO_PKG_VERSION")),
        });
        self.quit.set_text(tr("Çıkış", "Quit"));
    }

    fn show(&mut self, color: [u8; 3], text: &str) {
        if self.color != color {
            let _ = self.icon.set_icon(Some(mark(color)));
            self.color = color;
        }
        let _ = self.icon.set_tooltip(Some(text));
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub fn run(config: &Path, save_after: Option<Duration>) -> Result<()> {
    platform::pump();
    // Kısayol sistemi yoksa "altf10 save" ve tray menüsü yine çalışır.
    let manager = GlobalHotKeyManager::new().map_err(|e| error_tr!("Kısayol açılamadı: {e}", "Could not set the shortcut: {e}")).ok();
    // Tray yoksa (bazı Linux masaüstleri) kayıt yine de çalışır.
    let mut tray = Tray::new().map_err(|e| error_tr!("Tray ikonu açılamadı: {e:#}", "Could not create the tray icon: {e:#}")).ok();
    let mut cfg = Config::load(config)?;
    if cfg.pano.on && save_after.is_none() {
        start_pano(config, false);
    }
    if save_after.is_none() {
        update::watch(config);
    }
    loop {
        match session(config, &cfg, manager.as_ref(), &mut tray, save_after)? {
            Some(new) => cfg = new,
            None => return Ok(()),
        }
    }
}

/// Ayarlar değişirse yenisini, çıkılacaksa None döndürür.
/// ponytail: her ayar değişikliği tamponu sıfırlar; rahatsız ederse yalnız süreyi canlı değiştir.
fn session(
    config: &Path,
    cfg: &Config,
    manager: Option<&GlobalHotKeyManager>,
    tray: &mut Option<Tray>,
    save_after: Option<Duration>,
) -> Result<Option<Config>> {
    fs::create_dir_all(&cfg.buffer_dir)?;
    let lock = File::create(cfg.buffer_dir.join("lock"))?;
    if lock.try_lock().is_err() {
        bail_tr!("Program zaten çalışıyor", "altf10 is already running");
    }
    // Önceki çalışma yarıda kesildiyse kalan parçaları temizle.
    for f in fs::read_dir(&cfg.buffer_dir)?.flatten() {
        if f.path().extension().is_some_and(|e| e == "chunk") {
            let _ = fs::remove_file(f.path());
        }
    }
    let _ = fs::remove_file(request_path(cfg));

    let hotkey: HotKey = cfg.hotkey.parse().context(tr("Kısayol anlaşılamadı", "Could not read the shortcut"))?;
    let hotkey_ok = manager.is_some_and(|m| m.register(hotkey).is_ok());
    let release = || manager.map(|m| m.unregister(hotkey));
    let ring = Arc::new(Mutex::new(Ring::new(
        cfg.mode == Mode::Screen,
        cfg.minutes * 60 * ring::SEC,
        (cfg.storage == Storage::Disk).then(|| cfg.buffer_dir.clone()),
    )));
    let ready = || if let Some(hint) = platform::hotkey_blocked() {
        tf!("Son {} dakika tutuluyor. {hint}", "Keeping the last {} min. {hint}", cfg.minutes)
    } else if hotkey_ok {
        tf!("Son {} dakika tutuluyor. Kaydet: {}", "Keeping the last {} min. Save: {}", cfg.minutes, cfg.hotkey)
    } else {
        tf!("Son {} dakika tutuluyor. {} başka programda kullanılıyor, ayarlardan değiştir", "Keeping the last {} min. {} is used by another program, change it in settings", cfg.minutes, cfg.hotkey)
    };

    let mut ready_text = ready();
    if let Some(t) = tray {
        t.relabel();
    }

    let epoch = Instant::now();
    let mut seen = modified(config);
    let pano_menu = |tray: &Option<Tray>, on| {
        if let Some(t) = tray {
            t.pano.set_enabled(on);
        }
    };
    pano_menu(tray, cfg.pano.on);
    let (mut cap, mut retry) = (None, Instant::now());
    let mut saving: Option<JoinHandle<Result<PathBuf>>> = None;
    let mut flash = None;
    let mut last_status = String::new();
    let mut error = None;
    let mut ticks = 0u32;
    let mut offered = update::ready();
    let mut updating = false;
    let result = loop {
        ticks = ticks.wrapping_add(1);
        match &cap {
            Some(c) => {
                let c: &capture::Capture = c;
                if let Some(e) = c.bus.timed_pop_filtered(gst::ClockTime::from_mseconds(50), &[gst::MessageType::Error]) {
                    error = Some(tf!("Yakalama durdu, yeniden başlatılıyor: {}", "Capture stopped, restarting: {}", capture::describe(&e)));
                    cap = None;
                    retry = Instant::now() + Duration::from_secs(1);
                }
            }
            None if Instant::now() >= retry => match capture::start(cfg, &ring, epoch) {
                Ok(c) => {
                    for t in &ring.lock().unwrap().tracks {
                        info_tr!("Kanal: {}", "Track: {}", t.name);
                    }
                    cap = Some(c);
                    error = None;
                }
                Err(e) => {
                    error = Some(tf!("Yakalama başlatılamadı: {e:#}", "Could not start capture: {e:#}"));
                    retry = Instant::now() + Duration::from_secs(5);
                }
            },
            None => std::thread::sleep(Duration::from_millis(50)),
        }

        platform::pump();
        let mut save = false;
        while let Ok(e) = GlobalHotKeyEvent::receiver().try_recv() {
            save |= e.state == HotKeyState::Pressed && e.id == hotkey.id();
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            let Some(t) = &tray else { continue };
            if e.id == t.open.id() {
                open_ui(config);
            } else if e.id == t.pano.id() {
                start_pano(config, true);
            } else if e.id == t.save.id() {
                save = true;
            } else if e.id == t.update.id() {
                updating = true;
            } else if e.id == t.quit.id() {
                let _ = fs::remove_file(status_path(cfg));
                let _ = crate::ui::pano::ask(cfg, "quit");
                release();
                return Ok(None);
            }
        }
        while let Ok(e) = TrayIconEvent::receiver().try_recv() {
            if matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                open_ui(config);
            }
        }
        // Süren kayıt yarıda kalmasın.
        if updating && saving.is_none() {
            update::RESTART.store(true, Ordering::Relaxed);
            release();
            return Ok(None);
        }
        // Dosya yoklaması saniyede dört kez yeter.
        if ticks.is_multiple_of(5) {
            if update::ready() != offered {
                offered = update::ready();
                if let Some(t) = tray {
                    t.relabel();
                }
            }
            save |= fs::remove_file(request_path(cfg)).is_ok();
            if modified(config) != seen && saving.is_none() {
                match Config::load(config) {
                    // Pano ayarı bekleyen dakikaları silmesin.
                    Ok(new) if new.same_recording(cfg) => {
                        seen = modified(config);
                        ready_text = ready();
                        if let Some(t) = tray {
                            t.relabel();
                        }
                        pano_menu(tray, new.pano.on);
                        if new.pano.on {
                            start_pano(config, false);
                        }
                    }
                    Ok(new) => break Some(new),
                    Err(e) => error = Some(tf!("Ayarlar okunamadı: {e:#}", "Could not read settings: {e:#}")),
                }
            }
        }
        let quitting = save_after.is_some_and(|d| epoch.elapsed() >= d);
        if (save || quitting) && saving.is_none() {
            match ring.lock().unwrap().snapshot() {
                Some(snap) => {
                    let dir = cfg.output_dir.clone();
                    saving = Some(std::thread::spawn(move || save::save(snap, &dir)));
                }
                None => error = Some(tr("Tampon henüz boş", "Nothing recorded yet").into()),
            }
        }
        if quitting || saving.as_ref().is_some_and(|s| s.is_finished()) {
            match saving.take().map(|s| s.join().unwrap_or_else(|_| bail_tr!("kayıt çöktü", "saving crashed"))) {
                Some(Ok(clip)) => {
                    info_tr!("Kaydedildi: {}", "Saved: {}", clip.display());
                    flash = Some(Instant::now() + Duration::from_secs(3));
                    if cfg.transcribe && text::ready(cfg)
                        && let Err(e) = spawn_self(&["transcribe".as_ref(), config.as_os_str(), clip.as_os_str()], true) {
                            error_tr!("Yazıya dökme başlatılamadı: {e:#}", "Could not start transcription: {e:#}");
                        }
                }
                Some(Err(e)) => error = Some(tf!("Kaydedilemedi: {e:#}", "Could not save: {e:#}")),
                None => {}
            }
            if quitting {
                release();
                return Ok(None);
            }
        }

        flash = flash.filter(|t| *t > Instant::now());
        let (color, status) = match (&error, flash) {
            (_, Some(_)) => (GREEN, tr("Kaydedildi", "Saved")),
            (Some(e), _) => (GRAY, e.as_str()),
            _ if cap.is_none() => (GRAY, tr("Başlatılıyor", "Starting")),
            _ => (RED, ready_text.as_str()),
        };
        if status != last_status {
            match (&error, flash) {
                // Kaydedilen klip yoluyla birlikte zaten yazıldı.
                (_, Some(_)) => {}
                (Some(_), _) => log::error!("{status}"),
                _ => log::info!("{status}"),
            }
            let _ = fs::write(status_path(cfg), status);
            if let Some(t) = tray {
                t.show(color, &format!("altf10: {status}").chars().take(120).collect::<String>());
            }
            last_status = status.into();
        }
    };
    release();
    Ok(result)
}

/// Pano süreci zaten çalışıyorsa yalnızca penceresi açılır.
pub fn start_pano(config: &Path, show: bool) {
    let mut args = vec!["clipboard".as_ref(), config.as_os_str()];
    if !show {
        args.push("hidden".as_ref());
    }
    if let Err(e) = spawn_self(&args, false) {
        error_tr!("Pano açılamadı: {e:#}", "Could not open the clipboard: {e:#}");
    }
}

fn open_ui(config: &Path) {
    if let Err(e) = spawn_self(&["ui".as_ref(), config.as_os_str()], false) {
        error_tr!("Arayüz açılamadı: {e:#}", "Could not open the window: {e:#}");
    }
}
