//! Arayüzün durumu ve işleri. Çizim `view.rs` içindedir.
use crate::{lang::{en, tr}, tf};
pub mod pano;
mod view;

use crate::{
    autostart,
    capture,
    clip::{self, Mix, Prefs},
    config::Config,
    journal,
    player::{self, Player},
    recorder,
    text::{self, Line},
    vault::{self, Vault},
};
use anyhow::{Result, ensure};
use futures_channel::mpsc;
use futures_util::StreamExt;
use gpui_kit::{
    component::{
        button::ButtonVariant,
        input::{InputEvent, InputState},
        notification::Notification,
        slider::{SliderEvent, SliderState},
        *,
    },
    assets, *,
};
use gstreamer::{ClockTime, glib::DateTime};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

struct Clip {
    path: PathBuf,
    /// Kullanıcının verdiği ad; dosya adı hâlâ tarihse None.
    name: Option<String>,
    size: u64,
    modified: SystemTime,
    /// None: henüz yazıya dökülmedi.
    lines: Option<Vec<Line>>,
}

/// Listedeki küçük resim ve süre.
#[derive(Default)]
struct Cover {
    ms: Option<u64>,
    image: Option<Arc<RenderImage>>,
}

struct Open {
    path: PathBuf,
    player: Player,
    mix: Vec<Mix>,
    volumes: Vec<Entity<SliderState>>,
    timeline: Entity<SliderState>,
    /// Süre çubuğu sürüklenirken oynatma konumu onu geri çekmesin.
    dragging: bool,
    last_seek: Instant,
    image: Option<Arc<RenderImage>>,
    /// Çalarken metin bu satıra kaydırılır.
    line: Option<usize>,
    lines_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

struct Export {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq)]
enum Hotkey {
    Save,
    Pano,
}

struct Settings {
    draft: Config,
    saved: Config,
    minutes: Entity<InputState>,
    minutes_error: bool,
    /// Oturum açılınca başlasın; kaydı config.toml'da değil, işletim sisteminde durur.
    startup: bool,
    startup_saved: bool,
    /// Yeni tuşları beklenen kısayol.
    capturing: Option<Hotkey>,
    hotkey_error: Option<(Hotkey, &'static str)>,
    hotkey_focus: [FocusHandle; 2],
    devices: Option<Vec<String>>,
    tab: usize,
    log: Vec<journal::Entry>,
    /// Dosya bundan farklı boydaysa yeniden okunur.
    log_size: Option<u64>,
    errors_only: bool,
    pano_dir: PathBuf,
    /// Şimdiki şifre, yeni şifre, yeni şifre tekrar.
    pass: [Entity<InputState>; 3],
    pass_error: Option<(usize, &'static str)>,
    /// Var olan şifre değiştiriliyor.
    changing: bool,
    busy: bool,
    _subs: Vec<Subscription>,
}

/// Ayarlar sekmelerinin sırası.
const RECORDING_TAB: usize = 0;
const PANO_TAB: usize = 2;
const LOG_TAB: usize = 3;

fn check_passwords(change: bool, now: &str, new: &str, again: &str) -> Option<(usize, &'static str)> {
    match () {
        _ if change && now.is_empty() => Some((0, tr("Şifreni yaz.", "Type your password."))),
        _ if new.is_empty() => Some((1, tr("Bir şifre yaz.", "Type a password."))),
        _ if new != again => Some((2, tr("İki şifre aynı değil. Yeniden yaz.", "The two passwords do not match. Type them again."))),
        _ => None,
    }
}

impl Settings {
    /// Pano açık ama şifresi henüz belirlenmemiş.
    fn needs_vault(&self) -> bool {
        self.draft.pano.on && !vault::exists(&self.pano_dir)
    }
    fn typed(&self, cx: &App) -> bool {
        self.pass.iter().any(|f| !f.read(cx).value().is_empty())
    }
    fn clear_pass(&mut self, window: &mut Window, cx: &mut App) {
        (self.pass_error, self.changing, self.busy) = (None, false, false);
        for f in &self.pass {
            f.update(cx, |f, cx| f.set_value("", window, cx));
        }
    }
    fn minutes(&self, cx: &App) -> Option<u64> {
        self.minutes.read(cx).value().trim().parse().ok().filter(|m| (1..=180).contains(m))
    }
    fn dirty(&self, cx: &App) -> bool {
        self.startup != self.startup_saved || self.minutes(cx) != Some(self.saved.minutes) || toml::to_string(&self.draft).ok() != toml::to_string(&self.saved).ok()
            || self.needs_vault() && self.typed(cx)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Speech,
    Sound,
}

struct Ui {
    config: PathBuf,
    cfg: Config,
    prefs: Prefs,
    clips: Vec<Clip>,
    covers: HashMap<PathBuf, Cover>,
    loading_cover: bool,
    /// Diskteki fazlalıklar bu açılışta temizlendi.
    covers_tidy: bool,
    query: Entity<InputState>,
    status: String,
    running: bool,
    open: Option<Open>,
    opening: Option<PathBuf>,
    /// Açılamayan klip ve nedeni.
    broken: Option<(PathBuf, String)>,
    /// "Kaydet"e basıldı, klip bekleniyor.
    saving: Option<Instant>,
    renaming: Option<Entity<InputState>>,
    panel: Panel,
    panel_open: bool,
    show_copies: bool,
    cinema: bool,
    transcribing: HashSet<PathBuf>,
    /// Şu an yazıya dökülen klip ve yüzdesi; kayıt süreci de başlatmış olabilir.
    stt: Option<(PathBuf, u8)>,
    /// Durdurulması istendi, süreç henüz bırakmadı.
    stopping: Option<PathBuf>,
    installing: bool,
    separate: bool,
    export: Option<Export>,
    settings: Option<Settings>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

pub fn run(config: PathBuf) -> Result<()> {
    if bring_to_front() {
        return Ok(());
    }
    let cfg = Config::load(&config)?;
    gpui_kit::application().with_assets(assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        view::theme(cx);
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1360.), px(840.)), cx)),
            window_min_size: Some(size(px(900.), px(600.))),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            window.set_window_title(TITLES[en() as usize]);
            cx.new(|cx| Ui::new(config, cfg, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

const TITLES: [&str; 2] = ["altf10 klipler", "altf10 clips"];

/// Arayüz zaten açıksa öne getirir.
fn bring_to_front() -> bool {
    #[cfg(windows)]
    for t in TITLES {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let title: Vec<u16> = t.encode_utf16().chain([0]).collect();
        let w = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if !w.is_null() {
            unsafe {
            if IsIconic(w) != 0 {
                ShowWindow(w, SW_RESTORE);
            }
            SetForegroundWindow(w);
            }
            return true;
        }
    }
    false
}

fn scan(dir: &Path, old: Vec<Clip>) -> Vec<Clip> {
    let mut old: std::collections::HashMap<_, _> = old.into_iter().map(|c| (c.path.clone(), c)).collect();
    let mut clips: Vec<Clip> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let path = f.path();
            if path.extension()? != "mkv" {
                return None;
            }
            let lines = match old.remove(&path) {
                Some(Clip { lines: Some(l), .. }) => Some(l),
                _ => text::read(&path),
            };
            let meta = f.metadata().ok()?;
            Some(Clip { name: custom_name(&path), size: meta.len(), modified: meta.modified().ok()?, lines, path })
        })
        .collect();
    clips.sort_by_key(|c| std::cmp::Reverse(c.modified));
    clips
}

/// Dosya adı kayıt anının tarihi değilse kullanıcı vermiştir.
fn custom_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy();
    let p: Vec<&str> = stem.split(['-', '_']).collect();
    let dated = p.len() >= 6 && p[0].len() == 4 && p.iter().all(|x| x.parse::<u32>().is_ok());
    (!dated).then(|| stem.into_owned())
}

fn check_name(name: &str) -> Result<()> {
    ensure!(!name.is_empty(), "{}", tr("Ad boş olamaz", "The name cannot be empty"));
    ensure!(!name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']), "{}", tr("Adda < > : \" / \\ | ? * kullanılamaz", "A name cannot contain < > : \" / \\ | ? *"));
    ensure!(!name.starts_with('.') && !name.ends_with('.'), "{}", tr("Ad noktayla başlayıp bitemez", "A name cannot start or end with a dot"));
    Ok(())
}

fn local(t: SystemTime) -> Option<DateTime> {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    DateTime::from_unix_local(secs as i64).ok()
}

fn day(t: &DateTime, now: &DateTime) -> String {
    let months =
        if en() {
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"]
    } else {
        ["Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık"]
    };
    let (d, m) = (t.day_of_month(), months[t.month() as usize - 1]);
    let date = |t: &DateTime| (t.year(), t.day_of_year());
    if date(t) == date(now) {
        tr("Bugün", "Today").into()
    } else if now.add_days(-1).is_ok_and(|y| date(&y) == date(t)) {
        tr("Dün", "Yesterday").into()
    } else if t.year() == now.year() {
        tf!("{d} {m}", "{m} {d}")
    } else {
        tf!("{d} {m} {}", "{m} {d}, {}", t.year())
    }
}

fn clock(t: &DateTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

fn is_mic(track: &str) -> bool {
    track.starts_with("Microphone:")
}

/// "Output: SteelSeries Sonar - Chat (…)" -> (Chat, SteelSeries Sonar)
/// "Microphone: Kulaklık (2- Arctis Nova 5)" -> (Kulaklık, Arctis Nova 5)
fn track_name(name: &str) -> (&str, &str) {
    let bare = name.split_once(": ").map_or(name, |(_, n)| n);
    let (head, device) = bare.split_once(" (").map_or((bare, ""), |(h, d)| (h, d.trim_end_matches(')')));
    if let Some((product, part)) = head.split_once(" - ") {
        return (part, product);
    }
    // Windows aynı aygıtın ikinci kopyasına "2- " ekler.
    let device = device.split_once("- ").filter(|(n, _)| n.parse::<u32>().is_ok()).map_or(device, |(_, d)| d);
    (head, device)
}

/// Basılan tuşları kısayol yazısına çevirir.
fn hotkey_text(k: &Keystroke) -> Result<String, &'static str> {
    let m = &k.modifiers;
    if matches!(k.key.as_str(), "control" | "ctrl" | "alt" | "shift" | "platform" | "cmd" | "win" | "super" | "fn" | "") {
        return Err("");
    }
    let function = k.key.len() > 1 && k.key.starts_with('f') && k.key[1..].parse::<u32>().is_ok();
    if !function && !m.control && !m.alt && !m.platform {
        return Err(tr("Tek tuş oyunda yanlışlıkla basılır. Ctrl veya Alt ile birlikte dene.", "A single key is easy to hit by accident in a game. Add Ctrl or Alt."));
    }
    let mut text = String::new();
    for (on, name) in [(m.control, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+"), (m.platform, "Super+")] {
        text += if on { name } else { "" };
    }
    text += &(k.key[..1].to_uppercase() + &k.key[1..]);
    text.parse::<global_hotkey::hotkey::HotKey>().map(|_| text).map_err(|_| tr("Bu tuş kısayol olamıyor. Başka bir tuş dene.", "This key cannot be a shortcut. Try another one."))
}

fn render_image(f: player::Frame) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(f.width, f.height, f.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

impl Ui {
    fn new(config: PathBuf, cfg: Config, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Örneğin: ikinci kapı", "For example: second door")));
        let subs = vec![cx.subscribe(&query, |_, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        })];
        // Klasörü, kayıt durumunu ve oynatma konumunu izler.
        cx.spawn_in(window, async move |this, cx| {
            let mut n = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                n += 1;
                let alive = this.update_in(cx, |ui, window, cx| {
                    ui.tick_player(window, cx);
                    // Küçük pano penceresi ayarları istedi.
                    if pano::settings_wanted(&ui.cfg) {
                        if ui.settings.is_none() {
                            ui.open_settings(window, cx);
                        }
                        if let Some(s) = &mut ui.settings {
                            s.tab = PANO_TAB;
                        }
                        cx.notify();
                    }
                    if n.is_multiple_of(10) {
                        ui.refresh(window, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut ui = Self {
            prefs: Prefs::load(&cfg.prefs_path()),
            config,
            cfg,
            clips: vec![],
            covers: HashMap::new(),
            loading_cover: false,
            covers_tidy: false,
            saving: None,
            renaming: None,
            panel: Panel::Speech,
            panel_open: true,
            show_copies: false,
            cinema: false,
            stt: None,
            stopping: None,
            query,
            status: String::new(),
            running: false,
            open: None,
            opening: None,
            broken: None,
            transcribing: HashSet::new(),
            installing: false,
            separate: false,
            export: None,
            settings: None,
            focus,
            _subs: subs,
        };
        ui.refresh(window, cx);
        if let Some(c) = ui.clips.first() {
            let path = c.path.clone();
            ui.open_clip(path, None, window, cx);
        }
        ui
    }

    /// Günlük sekmesi açıkken dosyadaki yenilikleri alır.
    fn load_log(&mut self, cx: &mut Context<Self>) {
        let base = &self.cfg.base;
        if let Some(s) = self.settings.as_mut().filter(|s| s.tab == LOG_TAB) {
            let size = Some(journal::size(base));
            if s.log_size != size {
                (s.log, s.log_size) = (journal::read(base), size);
                cx.notify();
            }
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_log(cx);
        let running = recorder::is_running(&self.cfg);
        let status = match running {
            true => fs::read_to_string(recorder::status_path(&self.cfg)).unwrap_or_default(),
            false => tr("Kayıt kapalı", "Not recording").into(),
        };
        let stt = text::progress(&self.cfg);
        let key = |c: &[Clip]| c.iter().map(|c| (c.path.clone(), c.size, c.lines.is_some())).collect::<Vec<_>>();
        let before = key(&self.clips);
        self.clips = scan(&self.cfg.output_dir, std::mem::take(&mut self.clips));
        if before != key(&self.clips) || status != self.status || running != self.running || stt != self.stt {
            (self.status, self.running, self.stt) = (status, running, stt);
            cx.notify();
        }
        if self.stopping.as_ref().is_some_and(|p| self.stt_of(p).is_none()) {
            self.stopping = None;
            cx.notify();
        }
        // Buradan kaydedilen klip hemen açılır.
        if let Some(at) = self.saving {
            let new = self.clips.first().filter(|c| !before.iter().any(|b| b.0 == c.path)).map(|c| c.path.clone());
            if new.is_some() || at.elapsed() > Duration::from_secs(10) {
                self.saving = None;
                cx.notify();
            }
            if let Some(path) = new {
                self.open_clip(path, None, window, cx);
            }
        }
        self.covers.retain(|p, _| self.clips.iter().any(|c| c.path == *p));
        self.load_cover(cx);
    }

    /// Ad değişince resim yeniden üretilmesin diye dosya, tarih ve boyutla adlandırılır.
    fn saved_cover_path(&self, clip: &Path) -> Option<PathBuf> {
        let c = self.clips.iter().find(|c| c.path == clip)?;
        let ms = c.modified.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis();
        Some(self.cfg.covers_dir().join(format!("{ms}-{}.thumb", c.size)))
    }

    /// Ayar kapalıysa hepsini, açıksa klibi kalmayanları siler.
    fn tidy_covers(&self) {
        let live: HashSet<PathBuf> =
            self.clips.iter().filter(|_| self.cfg.keep_covers).filter_map(|c| self.saved_cover_path(&c.path)).collect();
        for f in fs::read_dir(self.cfg.covers_dir()).into_iter().flatten().flatten().map(|f| f.path()) {
            if f.extension().is_some_and(|e| e == "thumb") && !live.contains(&f) {
                let _ = fs::remove_file(f);
            }
        }
    }

    /// Küçük resimleri sırayla hazırlar.
    fn load_cover(&mut self, cx: &mut Context<Self>) {
        let next = self.clips.iter().find(|c| !self.covers.contains_key(&c.path)).map(|c| c.path.clone());
        if next.is_none() && !self.loading_cover && !self.covers_tidy {
            self.covers_tidy = true;
            self.tidy_covers();
        }
        let Some(path) = next.filter(|_| !self.loading_cover) else { return };
        self.loading_cover = true;
        let job = cx.background_spawn({
            let path = path.clone();
            let saved = self.cfg.keep_covers.then(|| self.saved_cover_path(&path)).flatten();
            async move {
                match saved {
                    Some(saved) => player::saved_cover(&path, &saved),
                    None => player::cover(&path),
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |ui, cx| {
                let cover = result.map_or_else(
                    |_| Cover::default(),
                    |(ms, f)| Cover { ms: Some(ms), image: f.and_then(render_image) },
                );
                ui.covers.insert(path, cover);
                ui.loading_cover = false;
                ui.load_cover(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn tell(&self, n: Notification, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(n, cx);
    }

    fn fail(&self, what: &str, e: impl std::fmt::Display, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("{what}: {e:#}");
        log::error!("{text}");
        self.tell(Notification::error(text), window, cx);
    }

    // --- Oynatıcı ---

    fn open_clip(&mut self, path: PathBuf, at: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.renaming = None;
        self.focus.focus(window, cx);
        if let Some(o) = self.open.as_ref().filter(|o| o.path == path) {
            if let Some(ms) = at {
                o.player.seek(ClockTime::from_mseconds(ms));
            }
            cx.notify();
            return;
        }
        self.close_clip(window);
        self.broken = None;
        self.opening = Some(path.clone());
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let prefs = Prefs::load(&self.cfg.prefs_path());
        let job = cx.background_spawn({
            let path = path.clone();
            async move {
                let notify = move || {
                    let _ = tx.clone().try_send(());
                };
                Player::open(&path, |names| prefs.apply(names), notify)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let opened = this.update_in(cx, |ui, window, cx| {
                // Beklerken başka klip seçildiyse bu bırakılır.
                if ui.opening.as_ref() != Some(&path) {
                    return false;
                }
                ui.opening = None;
                cx.notify();
                match result {
                    Ok((player, mix)) => {
                        if let Some(ms) = at {
                            player.seek(ClockTime::from_mseconds(ms));
                        }
                        ui.open = Some(ui.make_open(path, player, mix, window, cx));
                        ui.new_frame(window, cx);
                        true
                    }
                    Err(e) => {
                        ui.broken = Some((path.clone(), format!("{e:#}")));
                        false
                    }
                }
            });
            if !matches!(opened, Ok(true)) {
                return;
            }
            while rx.next().await.is_some() {
                if this.update_in(cx, |ui, window, cx| ui.new_frame(window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn make_open(&self, path: PathBuf, player: Player, mix: Vec<Mix>, window: &mut Window, cx: &mut Context<Self>) -> Open {
        let secs = player.info.duration.seconds_f32().max(0.1);
        let timeline = cx.new(|_| SliderState::new().min(0.).max(secs).step(0.01));
        let mut subs = vec![cx.subscribe_in(&timeline, window, |ui, _, e: &SliderEvent, _, cx| {
            let Some(o) = &mut ui.open else { return };
            let (v, done) = match e {
                SliderEvent::Change(v) => (v.end(), false),
                SliderEvent::Release(v) => (v.end(), true),
            };
            o.dragging = !done;
            // Her piksel için aramak yerine saniyede ~15 kez.
            if done || o.last_seek.elapsed() > Duration::from_millis(66) {
                o.player.seek(ClockTime::from_seconds_f32(v.max(0.)));
                o.last_seek = Instant::now();
            }
            cx.notify();
        })];
        let volumes: Vec<_> = mix
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let s = cx.new(|_| SliderState::new().min(0.).max(200.).step(5.).default_value(m.volume * 100.));
                subs.push(cx.subscribe_in(&s, window, move |ui, _, e: &SliderEvent, window, cx| {
                    let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
                    let save = matches!(e, SliderEvent::Release(_));
                    let v = v.end() / 100.;
                    ui.change_mix(i, |m| m.volume = v, save, window, cx);
                }));
                s
            })
            .collect();
        Open { path, player, mix, volumes, timeline, dragging: false, last_seek: Instant::now(), image: None, line: None, lines_scroll: ScrollHandle::new(), _subs: subs }
    }

    fn close_clip(&mut self, window: &mut Window) {
        if let Some(img) = self.open.take().and_then(|o| o.image) {
            let _ = window.drop_image(img);
        }
    }

    fn new_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = &mut self.open else { return };
        let Some(f) = o.player.take_frame() else { return };
        let Some(new) = render_image(f) else { return };
        if let Some(old) = o.image.replace(new) {
            let _ = window.drop_image(old);
        }
        cx.notify();
    }

    fn tick_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export.is_some() {
            cx.notify();
        }
        let Some(o) = &mut self.open else { return };
        let was = o.player.playing;
        let error = o.player.poll();
        if !o.dragging {
            let at = o.player.position().seconds_f32();
            if (o.timeline.read(cx).value().end() - at).abs() > 0.02 {
                o.timeline.update(cx, |t, cx| t.set_value(at, window, cx));
                cx.notify();
            }
        }
        let now = o.player.position().mseconds();
        let lines = self.clips.iter().find(|c| c.path == o.path).and_then(|c| c.lines.as_ref());
        let line = lines.and_then(|l| l.iter().rposition(|l| l.ms <= now));
        if line != o.line {
            o.line = line;
            if let (Some(i), true) = (line, o.player.playing) {
                o.lines_scroll.scroll_to_item(i);
            }
            cx.notify();
        }
        if was != o.player.playing {
            cx.notify();
        }
        if let Some(e) = error {
            self.fail(tr("Oynatma durdu", "Playback stopped"), e, window, cx);
        }
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.open {
            let on = !o.player.playing;
            o.player.play(on);
            cx.notify();
        }
    }

    fn skip(&mut self, secs: f32, cx: &mut Context<Self>) {
        if let Some(o) = &self.open {
            o.player.seek(ClockTime::from_seconds_f32((o.player.position().seconds_f32() + secs).max(0.)));
            cx.notify();
        }
    }

    fn change_mix(&mut self, track: usize, f: impl FnOnce(&mut Mix), save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = &mut self.open else { return };
        f(&mut o.mix[track]);
        let mix = o.mix[track];
        o.player.set_mix(track, mix);
        cx.notify();
        if save {
            self.prefs.set(&o.player.info.tracks[track], mix);
            if let Err(e) = self.prefs.save(&self.cfg.prefs_path()) {
                self.fail(tr("Kanal seçimi kaydedilemedi", "Could not save the track choice"), e, window, cx);
            }
        }
    }

    /// Listede yukarı veya aşağı geçer.
    fn step_clip(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.opening.as_ref().or(self.open.as_ref().map(|o| &o.path));
        let i = self.clips.iter().position(|c| Some(&c.path) == current);
        let next = i.map_or(0, |i| i.saturating_add_signed(by));
        if let Some(path) = self.clips.get(next).map(|c| c.path.clone()) {
            self.open_clip(path, None, window, cx);
        }
    }

    fn set_cinema(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on != self.cinema && (self.open.is_some() || !on) {
            self.cinema = on;
            if window.is_fullscreen() != on {
                window.toggle_fullscreen();
            }
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn current(&self) -> Option<&Clip> {
        let path = &self.open.as_ref()?.path;
        self.clips.iter().find(|c| c.path == *path)
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.current().map(|c| c.name.clone().unwrap_or_default()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Klibe bir ad ver", "Name this clip")).default_value(name));
        input.focus_handle(cx).focus(window, cx);
        cx.subscribe_in(&input, window, |ui, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) {
                ui.finish_rename(window, cx);
            }
        })
        .detach();
        self.renaming = Some(input);
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), Some(o)) = (&self.renaming, &self.open) else { return };
        let name = input.read(cx).value().trim().to_string();
        let (old, at) = (o.path.clone(), o.player.position().mseconds());
        let new = old.with_file_name(format!("{name}.mkv"));
        if old == new || (name.is_empty() && custom_name(&old).is_none()) {
            return self.cancel_rename(window, cx);
        }
        let ready = check_name(&name).and_then(|()| {
            ensure!(!new.exists(), "{}", tr("Bu adda bir klip var", "A clip with this name already exists"));
            Ok(())
        });
        if let Err(e) = ready {
            return self.fail(tr("Ad değiştirilemedi", "Could not rename"), e, window, cx);
        }
        // Oynatıcı dosyayı açık tuttuğu sürece Windows adını değiştirmez.
        self.close_clip(window);
        let moved = fs::rename(&old, &new);
        if moved.is_ok() {
            let _ = fs::rename(text::txt_path(&old), text::txt_path(&new));
            if let Some(c) = self.covers.remove(&old) {
                self.covers.insert(new.clone(), c);
            }
            if let Some(c) = self.clips.iter_mut().find(|c| c.path == old) {
                (c.path, c.name) = (new.clone(), Some(name));
            }
        }
        let failed = moved.err();
        self.open_clip(if failed.is_none() { new } else { old }, Some(at), window, cx);
        if let Some(e) = failed {
            self.fail(tr("Ad değiştirilemedi", "Could not rename"), e, window, cx);
        }
    }

    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.clips.iter().find(|c| Some(&c.path) == self.selected()) else { return };
        let (path, title) = (c.path.clone(), tf!("{} silinsin mi?", "Delete {}?", self.title(c)));
        let ui = cx.entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (ui, path) = (ui.clone(), path.clone());
            dialog
                .title(title.clone())
                .description(tr("Klip ve yazıya dökülen metni çöp kutusuna taşınır. Oradan geri alabilirsin.", "The clip and its transcript move to the trash. You can restore them from there."))
                .show_cancel(true)
                .cancel_text(tr("Vazgeç", "Cancel"))
                .ok_text(tr("Klibi sil", "Delete clip"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    ui.update(cx, |ui, cx| ui.delete(&path, window, cx));
                    true
                })
        });
    }

    fn delete(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let i = self.clips.iter().position(|c| c.path == path).unwrap_or(0);
        self.close_clip(window);
        let txt = text::txt_path(path);
        let result = trash::delete(path).and_then(|()| if txt.exists() { trash::delete(&txt) } else { Ok(()) });
        self.refresh(window, cx);
        // Listede yerine gelen klip açılır.
        if let Some(next) = self.clips.get(i.min(self.clips.len().saturating_sub(1))).map(|c| c.path.clone()) {
            self.open_clip(next, None, window, cx);
        }
        match result {
            Ok(()) => self.tell(Notification::success(tr("Klip çöp kutusuna taşındı", "Clip moved to the trash")), window, cx),
            Err(e) => self.fail(tr("Klip silinemedi", "Could not delete the clip"), e, window, cx),
        }
        cx.notify();
    }

    /// Klibin görünen adı: verilen ad ya da kayıt günü ve saati.
    fn title(&self, c: &Clip) -> String {
        if let Some(n) = &c.name {
            return n.clone();
        }
        match (local(c.modified), DateTime::now_local()) {
            (Some(t), Ok(now)) => format!("{} {}", day(&t, &now), clock(&t)),
            _ => c.path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        }
    }

    // --- İşler ---

    fn start_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = &self.open else { return };
        let (src, mix, separate) = (o.path.clone(), o.mix.clone(), self.separate);
        let name = format!("{}.mp4", src.file_stem().unwrap_or_default().to_string_lossy());
        let ask = cx.prompt_for_new_path(&self.cfg.output_dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut out))) = ask.await else { return };
            if out.extension().is_none_or(|e| !e.eq_ignore_ascii_case("mp4")) {
                out.as_mut_os_string().push(".mp4");
            }
            let (progress, cancel) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
            let job = Export { progress: progress.clone(), cancel: cancel.clone() };
            if this.update(cx, |ui, _| ui.export = Some(job)).is_err() {
                return;
            }
            let target = out.clone();
            let work = async move {
                clip::export(&src, &target, &mix, separate, &cancel, |p| progress.store((p * 1000.) as u32, Ordering::Relaxed))
            };
            let result = cx.background_executor().spawn(work).await;
            let _ = this.update_in(cx, |ui, window, cx| {
                ui.export = None;
                match result {
                    Ok(()) => {
                        let note = Notification::success(tf!("MP4 hazır: {}", "MP4 ready: {}", out.file_name().unwrap_or_default().to_string_lossy()));
                        ui.tell(note, window, cx);
                        cx.reveal_path(&out);
                    }
                    Err(e) => ui.fail(tr("MP4 çıkarılamadı", "Could not export the MP4"), e, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Klip yazıya dökülüyorsa yüzdesi; Some(None): sırasını bekliyor.
    fn stt_of(&self, clip: &Path) -> Option<Option<u8>> {
        let percent = self.stt.as_ref().filter(|(p, _)| p == clip).map(|(_, n)| *n);
        (percent.is_some() || self.transcribing.contains(clip)).then_some(percent)
    }

    fn stop_transcribe(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match text::request_stop(&self.cfg, &path) {
            Ok(()) => self.stopping = Some(path),
            Err(e) => self.fail(tr("Durdurulamadı", "Could not stop"), e, window, cx),
        }
        cx.notify();
    }

    fn start_transcribe(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Önceki işten kalmış bir istek yenisini durdurmasın.
        text::take_stop(&self.cfg, &path);
        self.transcribing.insert(path.clone());
        let (config, clip, cfg) = (self.config.clone(), path.clone(), self.cfg.clone());
        let job = cx.background_spawn(async move {
            let exe = std::env::current_exe()?;
            let mut c = std::process::Command::new(exe);
            let out = text::quiet(c.arg("transcribe").arg(config).arg(&clip)).output()?;
            anyhow::ensure!(out.status.success(), "{}", text::failure(&cfg, &clip).unwrap_or_else(|| tr("Ayrıntısı Ayarlar'da, Günlük sekmesinde", "See the Log tab in Settings for details").into()));
            anyhow::Ok(())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |ui, window, cx| {
                ui.transcribing.remove(&path);
                if let Err(e) = result {
                    ui.fail(tr("Yazıya dökülemedi", "Could not transcribe"), e, window, cx);
                }
                // Yeniden döküldüyse eski metin bellekte kalmasın.
                ui.clips.iter_mut().filter(|c| c.path == path).for_each(|c| c.lines = None);
                ui.refresh(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.installing = true;
        let cfg = self.cfg.clone();
        let job = cx.background_spawn(async move { text::install(&cfg) });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |ui, window, cx| {
                ui.installing = false;
                if let Err(e) = result {
                    ui.fail(tr("Kurulamadı", "Could not install"), e, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = if self.running {
            fs::write(recorder::request_path(&self.cfg), "").map_err(Into::into)
        } else {
            recorder::spawn_self(&[self.config.as_os_str()], false)
        };
        match result {
            Ok(()) => self.saving = self.running.then(Instant::now),
            Err(e) => self.fail(if self.running { tr("Kaydedilemedi", "Could not save") } else { tr("Kayıt başlatılamadı", "Could not start recording") }, e, window, cx),
        }
        cx.notify();
    }

    // --- Ayarlar ---

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.open {
            o.player.play(false);
        }
        let draft = match Config::read(&self.config) {
            Ok(c) => c,
            Err(e) => return self.fail(tr("Ayarlar okunamadı", "Could not read settings"), e, window, cx),
        };
        let startup = autostart::enabled(&self.config);
        let minutes = cx.new(|cx| InputState::new(window, cx).default_value(draft.minutes.to_string()));
        let sub = cx.subscribe(&minutes, |ui, _, e: &InputEvent, cx| {
            if let Some(s) = &mut ui.settings {
                match e {
                    InputEvent::Blur => s.minutes_error = s.minutes(cx).is_none(),
                    InputEvent::Change => s.minutes_error = false,
                    _ => {}
                }
                cx.notify();
            }
        });
        let pass = [(); 3].map(|()| cx.new(|cx| InputState::new(window, cx).masked(true)));
        let mut subs = vec![sub];
        for (i, f) in pass.iter().enumerate() {
            subs.push(cx.subscribe_in(f, window, move |ui, _, e: &InputEvent, w, cx| {
                let Some(s) = &mut ui.settings else { return };
                match e {
                    InputEvent::PressEnter { .. } if i < 2 => s.pass[i + 1].focus_handle(cx).focus(w, cx),
                    InputEvent::PressEnter { .. } if s.changing => ui.set_password(w, cx),
                    InputEvent::PressEnter { .. } => ui.save_settings(w, cx),
                    InputEvent::Change => {
                        s.pass_error = None;
                        cx.notify();
                    }
                    _ => {}
                }
            }));
        }
        self.renaming = None;
        self.settings = Some(Settings {
            saved: draft.clone(),
            draft,
            minutes,
            minutes_error: false,
            startup,
            startup_saved: startup,
            capturing: None,
            hotkey_error: None,
            hotkey_focus: [cx.focus_handle(), cx.focus_handle()],
            devices: None,
            tab: RECORDING_TAB,
            log: vec![],
            log_size: None,
            errors_only: false,
            pano_dir: self.cfg.pano_dir(),
            pass,
            pass_error: None,
            changing: false,
            busy: false,
            _subs: subs,
        });
        self.focus.focus(window, cx);
        let job = cx.background_spawn(async { capture::audio_names() });
        cx.spawn_in(window, async move |this, cx| {
            let names = job.await;
            let _ = this.update_in(cx, |ui, window, cx| match (names, &mut ui.settings) {
                (Ok(n), Some(s)) => {
                    s.devices = Some(n);
                    cx.notify();
                }
                (Err(e), _) => ui.fail(tr("Ses cihazları listelenemedi", "Could not list audio devices"), e, window, cx),
                _ => {}
            });
        })
        .detach();
        cx.notify();
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.settings else { return };
        let Some(minutes) = s.minutes(cx) else {
            (s.minutes_error, s.tab) = (true, RECORDING_TAB);
            s.minutes.focus_handle(cx).focus(window, cx);
            return cx.notify();
        };
        // Pano ilk kez açılıyor: önce kasa kurulur, sonra buraya dönülür.
        if s.needs_vault() && (!s.saved.pano.on || s.typed(cx)) {
            s.tab = PANO_TAB;
            return self.set_password(window, cx);
        }
        let mut c = s.draft.clone();
        c.minutes = minutes;
        let startup = (s.startup != s.startup_saved).then_some(s.startup);
        let done = c.save(&self.config).and_then(|()| startup.map_or(Ok(()), |on| autostart::set(&self.config, on)));
        match done.and_then(|()| Config::load(&self.config)) {
            Ok(cfg) => {
                // Pano süreci kapanmayı kendi görür; açmak bizden.
                if cfg.pano.on {
                    recorder::start_pano(&self.config, false);
                }
                if cfg.keep_covers != self.cfg.keep_covers {
                    // Açıldıysa hepsi bir kez yeniden hazırlanıp saklansın, kapandıysa saklananlar silinsin.
                    self.covers_tidy = false;
                    if cfg.keep_covers {
                        self.covers.clear();
                    }
                }
                self.cfg = cfg;
                self.query.update(cx, |f, cx| f.set_placeholder(tr("Örneğin: ikinci kapı", "For example: second door"), window, cx));
                window.set_window_title(TITLES[en() as usize]);
                self.settings = None;
                self.refresh(window, cx);
                self.tell(Notification::success(tr("Ayarlar kaydedildi", "Settings saved")), window, cx);
            }
            Err(e) => self.fail(tr("Kaydedilemedi", "Could not save"), e, window, cx),
        }
        cx.notify();
    }

    /// Kasa yoksa kurup ayarları kaydeder, varsa şifresini değiştirir.
    fn set_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.settings else { return };
        if s.busy {
            return;
        }
        let change = s.changing;
        let [now, new, again] = s.pass.clone().map(|f| f.read(cx).value().to_string());
        s.pass_error = check_passwords(change, &now, &new, &again);
        if let Some((i, _)) = s.pass_error {
            s.pass[i].focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        s.busy = true;
        let cfg = self.cfg.clone();
        // Anahtar türetmek bilerek yavaştır; pencere donmasın.
        let job = cx.background_spawn(async move {
            let dir = cfg.pano_dir();
            if !change {
                return Vault::create(&dir, &new).map(|_| true);
            }
            pano::release(&cfg)?;
            match Vault::open(&dir, &now)? {
                Some(v) => v.change_password(&dir, &now, &new),
                None => Ok(false),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = job.await;
            let _ = this.update_in(cx, |ui, window, cx| {
                // Bu arada ayarlardan çıkılmış olabilir.
                if let Some(s) = &mut ui.settings {
                    s.busy = false;
                    match &done {
                        Ok(true) => s.clear_pass(window, cx),
                        Ok(false) => {
                            s.pass[0].update(cx, |f, cx| f.set_value("", window, cx));
                            s.pass_error = Some((0, tr("Şifre yanlış. Caps Lock açık olabilir.", "Wrong password. Caps Lock may be on.")));
                            s.pass[0].focus_handle(cx).focus(window, cx);
                        }
                        Err(_) => {}
                    }
                }
                match done {
                    Ok(true) if change => ui.tell(Notification::success(tr("Şifre değişti. Pano kilitlendi, yeni şifrenle aç.", "Password changed. The clipboard is locked, open it with the new password.")), window, cx),
                    Ok(true) => ui.save_settings(window, cx),
                    Ok(false) => {}
                    Err(e) => ui.fail(if change { tr("Şifre değiştirilemedi", "Could not change the password") } else { tr("Kasa kurulamadı", "Could not create the vault") }, e, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn ask_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = cx.entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let ui = ui.clone();
            dialog
                .title(tr("Pano kasası silinsin mi?", "Delete the clipboard vault?"))
                .description(tr("Bütün kopyalar, sabitlediklerin de, çöp kutusuna taşınır. Oradan geri alırsan yine eski şifreyle açılır.", "All copies, including pinned ones, move to the trash. If you restore them, the old password still opens them."))
                .show_cancel(true)
                .cancel_text(tr("Vazgeç", "Cancel"))
                .ok_text(tr("Kasayı sil", "Delete vault"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    ui.update(cx, |ui, cx| ui.reset_vault(window, cx));
                    true
                })
        });
    }

    fn reset_vault(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.cfg.clone();
        let job = cx.background_spawn(async move {
            pano::release(&cfg)?;
            let parts = ["vault.db", "public-key", "inbox"].map(|n| cfg.pano_dir().join(n)).into_iter().filter(|f| f.exists());
            anyhow::Ok(trash::delete_all(parts)?)
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = job.await;
            let _ = this.update_in(cx, |ui, window, cx| {
                if let Some(s) = &mut ui.settings {
                    s.clear_pass(window, cx);
                }
                match done {
                    Ok(()) => ui.tell(Notification::success(tr("Kasa çöp kutusuna taşındı", "Vault moved to the trash")), window, cx),
                    Err(e) => ui.fail(tr("Kasa silinemedi", "Could not delete the vault"), e, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn draft(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Config)) {
        if let Some(s) = &mut self.settings {
            f(&mut s.draft);
            cx.notify();
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn capture_hotkey(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.settings else { return };
        let Some(which) = s.capturing else { return };
        let other = if which == Hotkey::Save { &s.draft.pano.hotkey } else { &s.draft.hotkey };
        if k.key == "escape" {
            (s.capturing, s.hotkey_error) = (None, None);
        } else {
            match hotkey_text(k) {
                Ok(text) if text == *other => s.hotkey_error = Some((which, tr("Öteki kısayol bu tuşları kullanıyor. Başka tuşlar dene.", "The other shortcut uses these keys. Try different ones."))),
                Ok(text) => {
                    match which {
                        Hotkey::Save => s.draft.hotkey = text,
                        Hotkey::Pano => s.draft.pano.hotkey = text,
                    }
                    (s.capturing, s.hotkey_error) = (None, None);
                }
                // Henüz yalnızca Ctrl gibi bir tuş basılı.
                Err("") => {}
                Err(e) => s.hotkey_error = Some((which, e)),
            }
        }
        if s.capturing.is_none() {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn names_for_people() {
        assert_eq!(custom_name(Path::new("a/2026-12-29_16-28-57_2.mkv")), None);
        assert_eq!(custom_name(Path::new("2026-12-29 final.mkv")).as_deref(), Some("2026-12-29 final"));
        assert_eq!(track_name("Output: SteelSeries Sonar - Chat (SteelSeries Sonar Virtual Audio Device)"), ("Chat", "SteelSeries Sonar"));
        assert_eq!(track_name("Microphone: Kulaklık (2- SteelSeries Arctis Nova 5)"), ("Kulaklık", "SteelSeries Arctis Nova 5"));
        assert!(check_name("son el: zafer").is_err() && check_name("son el, zafer!").is_ok());
        let at = |m, d| DateTime::from_local(2026, m, d, 9, 5, 0.).unwrap();
        assert_eq!(day(&at(12, 29), &at(12, 29)), "Bugün");
        assert_eq!(day(&at(2, 28), &at(3, 1)), "Dün");
        assert_eq!(day(&at(8, 3), &at(12, 29)), "3 Ağustos");
    }

    #[::core::prelude::v1::test]
    fn passwords_are_checked_before_the_vault_is_touched() {
        let at = |change, now, new, again| check_passwords(change, now, new, again).map(|(i, _)| i);
        assert_eq!(at(true, "", "b", "b"), Some(0));
        assert_eq!(at(false, "", "", ""), Some(1));
        assert_eq!(at(true, "a", "b", "c"), Some(2));
        assert_eq!((at(true, "a", "b", "b"), at(false, "", "b", "b")), (None, None));
    }

    #[::core::prelude::v1::test]
    fn pressed_keys_become_a_hotkey() {
        let text = |k: &'static str| hotkey_text(&Keystroke::parse(k).unwrap());
        assert_eq!(text("ctrl-alt-f10"), Ok("Ctrl+Alt+F10".into()));
        assert_eq!(text("ctrl-shift-k"), Ok("Ctrl+Shift+K".into()));
        assert_eq!(text("f9"), Ok("F9".into()));
        assert!(text("k").is_err() && text("shift-k").is_err());
    }
}
