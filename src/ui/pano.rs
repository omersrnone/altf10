//! Pano geçmişi: kopyaları dinleyen, kasanın anahtarını bellekte tutan süreç ve kısayolla açılan pencere.
//! Anahtar bu süreçten dışarı çıkmaz; öteki süreçler yalnızca "open", "lock" ve "quit" diyebilir.
//! Şifre Ayarlar'da belirlenir ve değişir; o sırada bu süreç kasayı bırakır.
use crate::{lang::tr, tf, bail_tr, error_tr};
use super::{
    view::{icon_button, marked, megabytes, message, muted, password_field, theme},
    *,
};
use crate::{
    clipboard,
    vault::{self, Copy, Filter, Item, Kind, Vault},
};
use anyhow::Context as _;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gpui_kit::{
    component::{
        button::*,
        input::{Input, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        tab::TabBar,
    },
    prelude::FluentBuilder as _,
};
use std::{
    fs::File,
    ops::Range,
    sync::{Mutex, MutexGuard},
};

const FILTERS: [(&str, &str, Filter); 6] = [
    ("Hepsi", "All", Filter::All),
    ("Yazı", "Text", Filter::Only(Kind::Text)),
    ("Link", "Links", Filter::Only(Kind::Link)),
    ("Resim", "Images", Filter::Only(Kind::Image)),
    ("Dosya", "Files", Filter::Only(Kind::Files)),
    ("Sabit", "Pinned", Filter::Pinned),
];
const WIDTH: f32 = 360.;
const HEIGHT: f32 = 440.;
const PAGE: usize = 300;
/// Bundan uzun yazının önizlemede yalnızca başı görünür.
const PREVIEW: usize = 100_000;

enum Msg {
    Hotkey,
    Tick,
    /// Bilgisayar kilit ekranında.
    SessionLocked,
    Copy(Copy),
}

fn request_path(cfg: &Config) -> PathBuf {
    cfg.pano_dir().join("request")
}

/// Kısayol başka programdaysa bu dosya durur; ayarlar sayfası uyarır.
pub fn hotkey_taken(cfg: &Config) -> bool {
    cfg.pano_dir().join("hotkey-taken").exists()
}

pub fn running(cfg: &Config) -> bool {
    File::open(cfg.pano_dir().join("lock")).is_ok_and(|f| f.try_lock().is_err())
}

/// Küçük pencere şifre ayarlarını burada istediğini bu dosyayla söyler.
fn settings_request(cfg: &Config) -> PathBuf {
    cfg.pano_dir().join("settings-request")
}

/// Pano ayarları istenmişse bir kez true.
pub fn settings_wanted(cfg: &Config) -> bool {
    fs::remove_file(settings_request(cfg)).is_ok()
}

/// Pano sürecine kasayı kilitletir ve dosyayı bırakmasını bekler.
pub fn release(cfg: &Config) -> Result<()> {
    ask(cfg, "lock")?;
    let start = Instant::now();
    while running(cfg) && request_path(cfg).exists() {
        ensure!(start.elapsed() < Duration::from_secs(5), "{}", tr("Pano yanıt vermiyor. Biraz sonra yeniden dene", "The clipboard is not responding. Try again in a moment"));
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Çalışan pano sürecine "open", "lock" veya "quit" der.
pub fn ask(cfg: &Config, what: &str) -> Result<()> {
    if !running(cfg) {
        return Ok(());
    }
    // Pencereyi öne alma hakkı bu süreçteyse ona da verilir.
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX);
    }
    Ok(fs::write(request_path(cfg), what)?)
}

pub fn run(config: PathBuf, show: bool) -> Result<()> {
    let cfg = Config::load(&config)?;
    if !cfg.pano.on {
        bail_tr!("Pano geçmişi kapalı. Ayarlardan açabilirsin.", "Clipboard history is off. You can turn it on in settings.");
    }
    fs::create_dir_all(cfg.pano_dir())?;
    let lock = File::create(cfg.pano_dir().join("lock"))?;
    if lock.try_lock().is_err() {
        return if show { ask(&cfg, "open") } else { Ok(()) };
    }
    gpui_kit::application().with_assets(assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        theme(cx);
        cx.set_quit_mode(QuitMode::Explicit);
        let (tx, mut rx) = mpsc::unbounded();
        let hot = tx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = hot.unbounded_send(Msg::Hotkey);
            }
        }));
        std::thread::spawn(move || watch(tx));
        let mut k = Keeper {
            seen: fs::metadata(&config).and_then(|m| m.modified()).ok(),
            config,
            cfg,
            manager: GlobalHotKeyManager::new().map_err(|e| error_tr!("Kısayol açılamadı: {e}", "Could not set the shortcut: {e}")).ok(),
            hotkey: None,
            vault: None,
            last_use: Instant::now(),
            cleaned: None,
            window: None,
            opening: false,
            front: 0,
            clip: None,
            _lock: lock,
        };
        k.register();
        let keeper = cx.new(|_| k);
        if show {
            open(&keeper, cx);
        }
        cx.spawn(async move |cx| {
            while let Some(m) = rx.next().await {
                cx.update(|cx| handle(&keeper, m, cx));
            }
        })
        .detach();
    });
    Ok(())
}

/// Panoyu dinler. Değişiklik sayacı ucuzdur; içerik yalnızca değişince okunur.
fn watch(tx: mpsc::UnboundedSender<Msg>) {
    let mut seen = clipboard::change();
    let mut last: Option<Copy> = None;
    let mut tries = 0;
    let mut asked = Instant::now();
    loop {
        // Sayaç yoksa her seferinde içerik okunur.
        std::thread::sleep(Duration::from_millis(if seen.is_some() { 250 } else { 1000 }));
        if tx.unbounded_send(Msg::Tick).is_err() {
            return;
        }
        if asked.elapsed() >= Duration::from_secs(1) {
            asked = Instant::now();
            // Kilitli kaldıkça yinelenir: o sırada tamamlanan bir şifre girişi kasayı açık bırakmasın.
            if clipboard::session_locked() {
                let _ = tx.unbounded_send(Msg::SessionLocked);
            }
        }
        let now = clipboard::change();
        if now.is_some() && now == seen {
            continue;
        }
        match clipboard::read() {
            Ok(c) => {
                tries = 0;
                let same = |a: &Copy, b: &Copy| (&a.text, &a.image) == (&b.text, &b.image);
                if let Some(c) = c
                    && (now.is_some() || !last.as_ref().is_some_and(|l| same(l, &c)))
                {
                    last = now.is_none().then(|| c.clone());
                    let _ = tx.unbounded_send(Msg::Copy(c));
                }
            }
            // Başka program panoyu tutuyor olabilir; birkaç kez daha denenir.
            Err(_) if tries < 8 => {
                tries += 1;
                continue;
            }
            Err(e) => {
                tries = 0;
                error_tr!("Pano okunamadı: {e:#}", "Could not read the clipboard: {e:#}");
            }
        }
        seen = now;
    }
}

struct Keeper {
    config: PathBuf,
    cfg: Config,
    seen: Option<SystemTime>,
    manager: Option<GlobalHotKeyManager>,
    hotkey: Option<HotKey>,
    /// Kasa açıkken dolu; düşürülünce anahtar da bellekten silinir.
    vault: Option<Arc<Mutex<Vault>>>,
    last_use: Instant,
    cleaned: Option<Instant>,
    window: Option<(AnyWindowHandle, WeakEntity<Pano>)>,
    opening: bool,
    /// Pencere açılmadan önce öndeki program; yapıştırma oraya yapılır.
    front: isize,
    /// Linux'ta pano içeriği bu nesne yaşadıkça durur.
    clip: Option<arboard::Clipboard>,
    _lock: File,
}

impl Keeper {
    fn register(&mut self) {
        let Some(m) = &self.manager else { return };
        if let Some(h) = self.hotkey.take() {
            let _ = m.unregister(h);
        }
        let mark = self.cfg.pano_dir().join("hotkey-taken");
        self.hotkey = self.cfg.pano.hotkey.parse().ok().filter(|h| m.register(*h).is_ok());
        let _ = if self.hotkey.is_some() { fs::remove_file(mark) } else { fs::write(mark, "") };
    }

    fn vault(&self) -> Option<MutexGuard<'_, Vault>> {
        self.vault.as_ref().map(|v| v.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn write(&mut self, kind: Kind, text: &str, png: &[u8]) -> Result<()> {
        let clip = match &mut self.clip {
            Some(c) => c,
            none => none.insert(arboard::Clipboard::new()?),
        };
        clipboard::write(clip, kind, text, png)
    }

    /// Saklama süresi dolanları saatte bir siler.
    fn clean(&mut self, cx: &mut Context<Self>) {
        let days = self.cfg.pano.keep_days as i64;
        let due = self.cleaned.is_none_or(|t| t.elapsed() > Duration::from_secs(3600));
        let Some(v) = self.vault.clone().filter(|_| due && days > 0) else { return };
        self.cleaned = Some(Instant::now());
        cx.background_spawn(async move {
            let before = vault::now_ms() - days * 86_400_000;
            if let Err(e) = v.lock().unwrap_or_else(|e| e.into_inner()).clear(before) {
                error_tr!("Eski kopyalar silinemedi: {e:#}", "Could not delete old copies: {e:#}");
            }
        })
        .detach();
    }
}

/// Pencere açıksa üzerinde çalışır.
fn with_window(keeper: &Entity<Keeper>, cx: &mut App, f: impl FnOnce(&mut Pano, &mut Window, &mut Context<Pano>)) {
    if let Some((h, view)) = keeper.read(cx).window.clone() {
        let _ = h.update(cx, |_, window, cx| view.update(cx, |p, cx| f(p, window, cx)));
    }
}

fn lock_now(keeper: &Entity<Keeper>, cx: &mut App) {
    keeper.update(cx, |k, _| k.vault = None);
    with_window(keeper, cx, |p, w, cx| p.show(Screen::Unlock, w, cx));
}

fn handle(keeper: &Entity<Keeper>, m: Msg, cx: &mut App) {
    match m {
        Msg::Hotkey => {
            if keeper.read(cx).window.is_some() {
                with_window(keeper, cx, |p, w, cx| p.close(w, cx));
            } else {
                open(keeper, cx);
            }
        }
        Msg::Copy(c) => {
            let k = keeper.read(cx);
            let (dir, vault) = (k.cfg.pano_dir(), k.vault.clone());
            if !vault::exists(&dir) {
                return;
            }
            let job = cx.background_spawn(async move {
                match vault {
                    Some(v) => v.lock().unwrap_or_else(|e| e.into_inner()).add(&c),
                    None => vault::seal(&dir, &c),
                }
            });
            let keeper = keeper.clone();
            cx.spawn(async move |cx| {
                let done = job.await;
                cx.update(|cx| {
                    with_window(&keeper, cx, |p, w, cx| match done {
                        Ok(()) => p.reload(w, cx),
                        Err(e) => p.error = Some(tf!("Son kopya saklanamadı: {e:#}", "Could not store the last copy: {e:#}")),
                    })
                });
            })
            .detach();
        }
        Msg::SessionLocked => {
            if keeper.read(cx).vault.is_some() {
                lock_now(keeper, cx);
            }
        }
        Msg::Tick => {
            let k = keeper.read(cx);
            let request = request_path(&k.cfg);
            let wanted = request.exists().then(|| fs::read_to_string(&request).unwrap_or_default());
            if let Some(what) = wanted {
                if what == "lock" {
                    // Süren bir yazma varsa bitince; istek dosyası ancak kasa bırakılınca silinir.
                    if k.vault.as_ref().is_some_and(|v| Arc::strong_count(v) > 1) {
                        return;
                    }
                    lock_now(keeper, cx);
                    with_window(keeper, cx, |p, w, cx| p.close(w, cx));
                }
                let _ = fs::remove_file(request);
                match what.as_str() {
                    "lock" => {}
                    "quit" => return cx.quit(),
                    _ if keeper.read(cx).window.is_some() => with_window(keeper, cx, |_, w, _| w.activate_window()),
                    _ => open(keeper, cx),
                }
            }
            let k = keeper.read(cx);
            let changed = fs::metadata(&k.config).and_then(|m| m.modified()).ok();
            if changed != k.seen {
                let new = Config::load(&k.config);
                keeper.update(cx, |k, _| {
                    k.seen = changed;
                    if let Ok(new) = new {
                        let hotkey = new.pano.hotkey != k.cfg.pano.hotkey;
                        k.cfg = new;
                        k.cleaned = None;
                        if hotkey {
                            k.register();
                        }
                    }
                });
                if !keeper.read(cx).cfg.pano.on {
                    return cx.quit();
                }
            }
            let k = keeper.read(cx);
            let idle = Duration::from_secs(k.cfg.pano.lock_minutes * 60);
            if k.vault.is_some() && !idle.is_zero() && k.last_use.elapsed() >= idle {
                lock_now(keeper, cx);
            }
            keeper.update(cx, |k, cx| k.clean(cx));
        }
    }
}

fn open(keeper: &Entity<Keeper>, cx: &mut App) {
    if keeper.read(cx).opening {
        return;
    }
    keeper.update(cx, |k, _| {
        k.opening = true;
        k.front = clipboard::front();
        k.last_use = Instant::now();
    });
    let mut bounds = WindowBounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let mut display_id = None;
    if let Some(a) = clipboard::anchor() {
        let (x, y) = a.place(WIDTH, HEIGHT);
        let corner = point(px(a.screen[0]), px(a.screen[1]));
        if let Some(d) = cx.displays().into_iter().find(|d| (d.bounds().origin - corner).magnitude() < 2.) {
            display_id = Some(d.id());
            bounds = WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(WIDTH), px(HEIGHT))));
        }
    }
    let options = WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let k = keeper.clone();
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(tr("altf10 pano", "altf10 clipboard"));
        cx.new(|cx| Pano::new(k, window, cx))
    });
    let keeper = keeper.clone();
    cx.spawn(async move |cx| {
        let opened = task.await;
        cx.update(|cx| {
            keeper.update(cx, |k, _| {
                k.opening = false;
                match opened {
                    Ok((h, view)) => k.window = Some((h, view.downgrade())),
                    Err(e) => error_tr!("Pano penceresi açılamadı: {e:#}", "Could not open the clipboard window: {e:#}"),
                }
            });
            with_window(&keeper, cx, |_, w, _| w.activate_window());
        });
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    /// Kasa yok; şifre Ayarlar'da belirlenir.
    Setup,
    Unlock,
    List,
}

struct Pano {
    keeper: Entity<Keeper>,
    screen: Screen,
    pass: Entity<InputState>,
    pass_error: Option<&'static str>,
    busy: bool,
    search: Entity<InputState>,
    filter: usize,
    limit: usize,
    items: Vec<Item>,
    selected: Option<i64>,
    /// Seçili kopya listenin yerinde açık; bir kısmı buradan seçilir.
    detail: bool,
    preview: Entity<TextareaState>,
    /// Önizlemedeki yazı kesildi.
    cut: bool,
    letters: usize,
    image: Option<Arc<RenderImage>>,
    smalls: HashMap<i64, Option<Arc<RenderImage>>>,
    scroll: UniformListScrollHandle,
    undo: Option<i64>,
    note: Option<&'static str>,
    error: Option<String>,
    /// Pencere bir kez öne geldi; bundan sonra arkada kalırsa kapanır.
    was_active: bool,
    _subs: Vec<Subscription>,
}

fn decode(png: &[u8]) -> Option<Arc<RenderImage>> {
    let mut i = clipboard::unpng(png).ok()?;
    i.pixels_mut().for_each(|p| p.0.swap(0, 2));
    render_image(player::Frame { width: i.width(), height: i.height(), data: i.into_raw() })
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let chunks: Vec<&str> = s.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    chunks.join(tr(".", ","))
}

fn when(ms: i64) -> String {
    let t = local(SystemTime::UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64));
    t.zip(DateTime::now_local().ok()).map_or(String::new(), |(t, now)| match day(&t, &now) {
        d if d == tr("Bugün", "Today") => clock(&t),
        d => format!("{d} {}", clock(&t)),
    })
}

impl Pano {
    fn new(keeper: Entity<Keeper>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pass = cx.new(|cx| InputState::new(window, cx).masked(true));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Kopyalarda ara", "Search copies")));
        let preview = cx.new(|cx| TextareaState::new(window, cx));
        let mut subs = vec![
            cx.subscribe_in(&search, window, |p, _, e: &InputEvent, w, cx| {
                if matches!(e, InputEvent::Change) {
                    p.fresh(w, cx);
                }
            }),
            cx.observe(&preview, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |p, w, cx| {
                if w.is_window_active() {
                    p.was_active = true;
                } else if p.was_active && p.screen == Screen::List {
                    // Şifre ekranı açık kalır: şifre yöneticisine geçmek gerekebilir.
                    p.close(w, cx);
                }
            }),
        ];
        subs.push(cx.subscribe_in(&pass, window, |p, _, e: &InputEvent, w, cx| match e {
            InputEvent::PressEnter { .. } => p.submit(w, cx),
            InputEvent::Change => {
                p.pass_error = None;
                cx.notify();
            }
            _ => {}
        }));
        let (view, me) = (cx.weak_entity(), window.window_handle());
        subs.push(cx.intercept_keystrokes(move |e, w, cx| {
            if w.window_handle() == me {
                let used = view.update(cx, |p, cx| p.on_key(&e.keystroke, w, cx)).unwrap_or(false);
                if used {
                    cx.stop_propagation();
                }
            }
        }));
        let k = keeper.read(cx);
        let screen = match (&k.vault, vault::exists(&k.cfg.pano_dir())) {
            (Some(_), _) => Screen::List,
            (None, true) => Screen::Unlock,
            (None, false) => Screen::Setup,
        };
        let mut p = Self {
            keeper,
            screen,
            pass,
            pass_error: None,
            busy: false,
            search,
            filter: 0,
            limit: PAGE,
            items: vec![],
            selected: None,
            detail: false,
            preview,
            cut: false,
            letters: 0,
            image: None,
            smalls: HashMap::new(),
            scroll: UniformListScrollHandle::new(),
            undo: None,
            note: None,
            error: None,
            was_active: false,
            _subs: subs,
        };
        p.show(screen, window, cx);
        p
    }

    /// Ekranı değiştirir; öncekinden kalan her içerik silinir.
    fn show(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = screen;
        (self.busy, self.pass_error, self.error, self.note) = (false, None, None, None);
        self.pass.update(cx, |f, cx| f.set_value("", window, cx));
        self.leave(window, cx);
        if screen == Screen::List {
            self.reload(window, cx);
        } else {
            self.items.clear();
            self.smalls.clear();
            self.selected = None;
            self.undo = None;
            self.search.update(cx, |f, cx| f.set_value("", window, cx));
            self.pass.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keeper.update(cx, |k, _| {
            k.window = None;
            // Silinenler artık geri alınamaz.
            if let Some(Err(e)) = k.vault().map(|v| v.purge()) {
                error_tr!("Silinenler temizlenemedi: {e:#}", "Could not clear deleted copies: {e:#}");
            }
        });
        window.remove_window();
    }

    fn touch(&self, cx: &mut Context<Self>) {
        self.keeper.update(cx, |k, _| k.last_use = Instant::now());
    }

    // --- Şifre ---

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.screen != Screen::Unlock {
            return;
        }
        let password = self.pass.read(cx).value().to_string();
        if password.is_empty() {
            self.pass_error = Some(tr("Şifreni yaz.", "Type your password."));
            self.pass.focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        (self.busy, self.error) = (true, None);
        let dir = self.keeper.read(cx).cfg.pano_dir();
        // Anahtar türetmek bilerek yavaştır; pencere donmasın.
        let job = cx.background_spawn(async move { Vault::open(&dir, &password) });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |p, window, cx| {
                p.busy = false;
                match result {
                    Ok(Some(v)) => {
                        p.keeper.update(cx, |k, _| {
                            (k.vault, k.last_use, k.cleaned) = (Some(Arc::new(Mutex::new(v))), Instant::now(), None);
                        });
                        p.show(Screen::List, window, cx);
                    }
                    Ok(None) => {
                        p.pass.update(cx, |f, cx| f.set_value("", window, cx));
                        p.pass_error = Some(tr("Şifre yanlış. Caps Lock açık olabilir.", "Wrong password. Caps Lock may be on."));
                        p.pass.focus_handle(cx).focus(window, cx);
                    }
                    Err(e) => p.error = Some(tf!("Kasa açılamadı: {e:#}", "Could not open the vault: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// altf10 penceresini Ayarlar'ın pano sekmesinde açar.
    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let k = self.keeper.read(cx);
        let done = fs::write(settings_request(&k.cfg), "")
            .map_err(Into::into)
            .and_then(|()| recorder::spawn_self(&["ui".as_ref(), k.config.as_os_str()], false));
        match done {
            Ok(()) => self.close(window, cx),
            Err(e) => {
                self.error = Some(tf!("Ayarlar açılamadı: {e:#}", "Could not open settings: {e:#}"));
                cx.notify();
            }
        }
    }

    // --- Liste ---

    /// Arama ya da filtre değişti: baştan listele, ilkini seç.
    fn fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx);
        self.limit = PAGE;
        self.selected = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.reload(window, cx);
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != Screen::List {
            return;
        }
        let query = self.search.read(cx).value().to_string();
        match self.keeper.read(cx).vault().map(|v| v.list(FILTERS[self.filter].2, &query, self.limit)) {
            Some(Ok(items)) => self.items = items,
            Some(Err(e)) => self.error = Some(tf!("Kopyalar okunamadı: {e:#}", "Could not read copies: {e:#}")),
            None => return self.show(Screen::Unlock, window, cx),
        }
        if !self.items.iter().any(|i| Some(i.id) == self.selected) {
            self.selected = self.items.first().map(|i| i.id);
            if self.detail {
                self.leave(window, cx);
            }
        }
        cx.notify();
    }

    /// Ok tuşları ve Enter arama kutusundayken listeyi yönetir.
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let f = if self.detail { self.preview.focus_handle(cx) } else { self.search.focus_handle(cx) };
        f.focus(window, cx);
    }

    /// Kopyayı listenin yerinde açar.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_some() {
            (self.detail, self.note) = (true, None);
            self.load_preview(window, cx);
            self.refocus(window, cx);
            cx.notify();
        }
    }

    fn drop_image(&mut self, window: &mut Window) {
        if let Some(old) = self.image.take() {
            let _ = window.drop_image(old);
        }
    }

    /// Listeye döner; açık kopyanın içeriği bellekten düşer.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.detail = false;
        self.drop_image(window);
        self.preview.update(cx, |f, cx| f.set_value("", window, cx));
        self.refocus(window, cx);
        cx.notify();
    }

    fn item(&self) -> Option<&Item> {
        self.items.iter().find(|i| Some(i.id) == self.selected)
    }

    fn select(&mut self, id: i64, cx: &mut Context<Self>) {
        (self.selected, self.note) = (Some(id), None);
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.items.iter().position(|i| Some(i.id) == self.selected).unwrap_or(0);
        let next = now.saturating_add_signed(by).min(self.items.len().saturating_sub(1));
        // Kopya açıkken liste çizilmez, devamını kendisi istemez.
        if next + 30 > self.items.len() && self.items.len() == self.limit {
            self.limit += PAGE;
            self.reload(window, cx);
        }
        let Some(id) = self.items.get(next).map(|i| i.id) else { return };
        let moved = self.selected != Some(id);
        self.select(id, cx);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        if self.detail && moved {
            self.drop_image(window);
            self.load_preview(window, cx);
            // Resim ile yazı ayrı öğelerdir, odak yenisine geçsin.
            self.refocus(window, cx);
        }
    }

    fn load_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (id, kind) = self.item().map_or((0, Kind::Text), |i| (i.id, i.kind));
        let (text, png) = match self.keeper.read(cx).vault().map(|v| v.full(id)) {
            Some(Ok(Some(full))) => full,
            Some(Err(e)) => {
                self.error = Some(tf!("Kopya okunamadı: {e:#}", "Could not read the copy: {e:#}"));
                Default::default()
            }
            _ => Default::default(),
        };
        self.letters = text.chars().count();
        let end = text.char_indices().nth(PREVIEW).map_or(text.len(), |(i, _)| i);
        self.cut = end < text.len();
        let shown = if kind == Kind::Image { "" } else { &text[..end] }.to_string();
        self.preview.update(cx, |f, cx| f.set_value(shown, window, cx));
        if kind == Kind::Image {
            let job = cx.background_spawn(async move { decode(&png) });
            cx.spawn(async move |this, cx| {
                let image = job.await;
                let _ = this.update(cx, |p, cx| {
                    if p.detail && p.selected == Some(id) {
                        p.image = image;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Listede görünen resim; ilk göründüğünde çözülür.
    fn small(&mut self, id: i64, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        if let Some(i) = self.smalls.get(&id) {
            return i.clone();
        }
        let image = self.keeper.read(cx).vault().and_then(|v| v.small(id).ok()).and_then(|b| decode(&b));
        self.smalls.insert(id, image.clone());
        image
    }

    /// Önizlemede seçilen kısım.
    fn part(&self, cx: &App) -> Option<String> {
        Some(self.preview.read(cx).selected_value().to_string()).filter(|s| self.detail && !s.is_empty())
    }

    /// Seçili kısmı, yoksa kopyanın tamamını panoya yazar.
    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((id, kind)) = self.item().map(|i| (i.id, i.kind)) else { return false };
        let part = self.part(cx);
        let partial = part.is_some();
        let done = self.keeper.update(cx, |k, _| match part {
            Some(t) => k.write(Kind::Text, &t, &[]),
            None => {
                let full = k.vault().context(tr("Pano kilitli", "Clipboard locked"))?.full(id)?;
                let (text, png) = full.context(tr("Bu kopya silinmiş", "This copy was deleted"))?;
                k.write(kind, &text, &png)
            }
        });
        self.note = Some(if partial { tr("Seçilen kısım kopyalandı", "Selection copied") } else { tr("Kopyalandı", "Copied") });
        if let Err(e) = &done {
            self.note = None;
            self.error = Some(tf!("Kopyalanamadı: {e:#}", "Could not copy: {e:#}"));
        }
        cx.notify();
        done.is_ok()
    }

    /// Kopyalar, pencereyi kapatır ve önceki programa yapıştırır.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copy(cx) {
            clipboard::paste(self.keeper.read(cx).front);
            self.close(window, cx);
        }
    }

    fn vault_do(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&Vault) -> Result<()>) {
        if let Some(Err(e)) = self.keeper.read(cx).vault().map(|v| f(&v)) {
            self.error = Some(tf!("Yapılamadı: {e:#}", "That did not work: {e:#}"));
        }
        self.reload(window, cx);
    }

    fn pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, on)) = self.item().map(|i| (i.id, !i.pinned)) else { return };
        self.vault_do(window, cx, |v| v.pin(id, on));
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.items.iter().position(|i| Some(i.id) == self.selected) else { return };
        let id = self.items[at].id;
        // Seçim listede yerinde kalsın.
        let next = self.items.get(at + 1).or(at.checked_sub(1).and_then(|i| self.items.get(i))).map(|i| i.id);
        self.leave(window, cx);
        self.selected = next;
        (self.undo, self.note) = (Some(id), None);
        self.vault_do(window, cx, |v| v.delete(id, true));
    }

    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.undo.take() else { return };
        self.selected = Some(id);
        self.vault_do(window, cx, |v| v.delete(id, false));
        self.refocus(window, cx);
    }

    fn ask_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = cx.entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let p = p.clone();
            dialog
                .width(px(WIDTH - 32.))
                .title(tr("Sabitlenmeyen bütün kopyalar silinsin mi?", "Delete all unpinned copies?"))
                .description(tr("Sabitlediklerin kalır. Silinenler geri getirilemez.", "Pinned copies stay. Deleted copies cannot be restored."))
                .show_cancel(true)
                .cancel_text(tr("Vazgeç", "Cancel"))
                .ok_text(tr("Kopyaları sil", "Delete copies"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    p.update(cx, |p, cx| {
                        p.undo = None;
                        p.vault_do(window, cx, |v| v.clear(i64::MAX));
                    });
                    true
                })
        });
    }

    fn open_link(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.item().filter(|i| i.kind == Kind::Link).map(|i| i.id) else { return };
        if let Some(Ok(Some((url, _)))) = self.keeper.read(cx).vault().map(|v| v.full(id)) {
            let url = url.trim();
            cx.open_url(&if url.to_ascii_lowercase().starts_with("www.") { format!("https://{url}") } else { url.to_string() });
        }
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        let first = self.preview.read(cx).value().lines().next().map(PathBuf::from);
        match first.filter(|p| p.exists()) {
            Some(p) => cx.reveal_path(&p),
            None => self.error = Some(tr("Dosya artık yerinde değil.", "The file is no longer there.").into()),
        }
        cx.notify();
    }

    /// Tuş burada kullanıldıysa true.
    fn on_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.touch(cx);
        if window.has_active_dialog(cx) {
            return false;
        }
        let typing = self.search.focus_handle(cx).is_focused(window);
        let reading = self.preview.focus_handle(cx).is_focused(window);
        let ctrl = k.modifiers.secondary(cx) && !k.modifiers.alt && !k.modifiers.shift;
        let plain = !k.modifiers.modified();
        if self.screen != Screen::List {
            if k.key == "escape" && plain {
                self.close(window, cx);
                return true;
            }
            return false;
        }
        match k.key.as_str() {
            "escape" if plain && (typing || reading) => {
                if reading {
                    self.leave(window, cx);
                } else if !self.search.read(cx).value().is_empty() {
                    self.search.update(cx, |f, cx| f.set_value("", window, cx));
                } else {
                    self.close(window, cx);
                }
            }
            "enter" if plain && (typing || reading) => self.paste(window, cx),
            "up" if plain && (typing || reading) => self.step(-1, window, cx),
            "down" if plain && (typing || reading) => self.step(1, window, cx),
            "pageup" if plain && typing => self.step(-7, window, cx),
            "pagedown" if plain && typing => self.step(7, window, cx),
            // Arama yazısının içinde sağ ok imleci ilerletir, sonunda kopyayı açar.
            "right" if plain && typing && self.search.read(cx).cursor() == self.search.read(cx).value().len() => self.enter(window, cx),
            // Sağ okun tersi: imleç yazının başındaysa listeye döner.
            "left" if plain && reading && self.preview.read(cx).cursor() == 0 && self.part(cx).is_none() => self.leave(window, cx),
            "delete" if plain && typing && self.search.read(cx).value().is_empty() => self.delete(window, cx),
            // Arama kutusunda seçili yazı varsa Ctrl+C onundur.
            "c" if ctrl && (reading || typing && self.search.read(cx).selected_value().is_empty()) => {
                self.copy(cx);
            }
            "z" if ctrl && typing && self.undo.is_some() => self.restore(window, cx),
            "p" if ctrl => self.pin(window, cx),
            "f" if ctrl => self.leave(window, cx),
            n if ctrl && n.parse::<usize>().is_ok_and(|n| (1..=FILTERS.len()).contains(&n)) => {
                self.filter = n.parse::<usize>().unwrap_or(1) - 1;
                self.fresh(window, cx);
            }
            _ => return false,
        }
        true
    }

    fn lock(&mut self, cx: &mut Context<Self>) {
        let keeper = self.keeper.clone();
        cx.defer(move |cx| lock_now(&keeper, cx));
    }

    // --- Çizim ---


    fn password_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let setup = self.screen == Screen::Setup;
        let waiting = if setup { 0 } else { vault::waiting(&self.keeper.read(cx).cfg.pano_dir()) };
        let (title, body) = match waiting {
            _ if setup => (tr("Önce şifre belirle", "Set a password first"), tr("Kopyaladıkların şifrelenerek saklanır. Şifreyi altf10 ayarlarında belirlersin.", "Your copies are stored encrypted. Set the password in altf10 settings.").to_string()),
            0 => (tr("Pano kilitli", "Clipboard locked"), tr("Kopyaladıkların şifreli duruyor.", "Your copies are encrypted.").into()),
            n => (tr("Pano kilitli", "Clipboard locked"), tf!("Kilitliyken kopyaladığın {n} şey de açınca listeye eklenir.", "Copies made while locked: {n}. They join the list when you unlock.")),
        };
        v_flex().size_full().justify_center().px_6().pb_4().child(
            v_flex()
                .w_full()
                .gap_3()
                .child(Icon::new(assets::IconName::LockKeyhole).large().text_color(cx.theme().primary))
                .child(v_flex().gap_1().child(div().text_lg().font_weight(FontWeight::MEDIUM).child(title)).child(muted(body, cx).text_sm()))
                .map(|d| match setup {
                    true => d.child(h_flex().child(Button::new("go").primary().label(tr("Ayarları aç", "Open settings")).on_click(cx.listener(|p, _, w, cx| p.settings(w, cx))))),
                    false => d.child(password_field(&self.pass, tr("Şifre", "Password"), self.pass_error, self.busy, cx)).child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("go").primary().label(tr("Kilidi aç", "Unlock")).loading(self.busy).on_click(cx.listener(|p, _, w, cx| p.submit(w, cx))))
                            .child(Button::new("forgot").ghost().label(tr("Şifremi unuttum", "Forgot password")).on_click(cx.listener(|p, _, w, cx| p.settings(w, cx)))),
                    ),
                }),
        )
    }

    fn row(&mut self, at: usize, query: &str, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let i = self.items.get(at)?.clone();
        let picture = if i.kind == Kind::Image { self.small(i.id, cx) } else { None };
        let t = cx.theme();
        let icon = match i.kind {
            Kind::Text => assets::IconName::Type,
            Kind::Link => assets::IconName::Link,
            Kind::Image => assets::IconName::Image,
            Kind::Files => assets::IconName::Files,
        };
        let on = self.selected == Some(i.id);
        let title = match i.kind {
            Kind::Image => tf!("Resim, {}", "Image, {}", i.text),
            Kind::Files => {
                let names: Vec<&str> = i.text.lines().map(|l| l.rsplit(['/', '\\']).next().unwrap_or(l)).collect();
                names.join(", ")
            }
            _ => i.text.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let meta = [i.app.clone(), when(i.ms)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let id = i.id;
        Some(
            h_flex()
                .id(("copy", id as u64))
                .w_full()
                .h(px(46.))
                .px_2()
                .gap_2()
                .border_1()
                .rounded(t.radius)
                .border_color(if on { t.input } else { t.transparent })
                .when(on, |d| d.bg(t.accent))
                .when(!on, |d| d.hover(|d| d.bg(t.list_hover)))
                .cursor_pointer()
                .child(
                    h_flex().flex_none().size(px(32.)).justify_center().rounded(t.radius).overflow_hidden().bg(t.muted).text_color(t.muted_foreground).child(
                        match picture {
                            Some(p) => img(p).size_full().object_fit(ObjectFit::Cover).into_any_element(),
                            None => Icon::new(icon).small().into_any_element(),
                        },
                    ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().w_full().truncate().text_sm().child(marked(&title, query, t)))
                        .child(muted(meta, cx).w_full().truncate().text_xs()),
                )
                .when(i.pinned, |d| d.child(Icon::new(assets::IconName::Pin).xsmall().text_color(t.primary)))
                .child(
                    Button::new(("open", id as u64))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronRight)
                        .accessibility_label(tr("Kopyayı aç", "Open copy"))
                        .tooltip(tr("Aç, bir kısmını seç (Sağ ok)", "Open and select a part (Right arrow)"))
                        .on_click(cx.listener(move |p, _, w, cx| {
                            cx.stop_propagation();
                            p.select(id, cx);
                            p.enter(w, cx);
                        })),
                )
                .on_click(cx.listener(move |p, _, w, cx| {
                    p.select(id, cx);
                    p.paste(w, cx);
                })),
        )
    }

    fn list_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let query = text::fold(self.search.read(cx).value().trim());
        let count = self.items.len();
        let body = if count == 0 {
            let filtered = self.filter != 0;
            let (title, why) = match (query.is_empty(), filtered) {
                (false, true) => (tr("Bu filtrede eşleşen kopya yok", "No matching copies in this filter"), tr("Filtreyi Hepsi yap ya da başka bir kelime dene.", "Set the filter to All or try another word.")),
                (false, false) => (tr("Eşleşen kopya yok", "No matching copies"), tr("Daha kısa ya da başka bir kelime dene.", "Try a shorter or different word.")),
                (true, true) if FILTERS[self.filter].2 == Filter::Pinned => (tr("Sabitlediğin kopya yok", "No pinned copies"), tr("Bir kopyayı seçip Ctrl+P ile sabitle; süresi dolsa da silinmez.", "Select a copy and press Ctrl+P to pin it. Pinned copies never expire.")),
                (true, true) => (tr("Bu filtrede kopya yok", "No copies in this filter"), tr("Hepsi sekmesinde öteki kopyaların durur.", "Your other copies are under All.")),
                _ => (tr("Henüz kopya yok", "No copies yet"), tr("Bir şey kopyala, burada görünsün.", "Copy something and it shows up here.")),
            };
            message(title, why, cx).into_any_element()
        } else {
            uniform_list(
                "copies",
                count,
                cx.processor(move |p: &mut Self, range: Range<usize>, window, cx| {
                    // Sona yaklaşınca devamı gelir.
                    if range.end + 30 > p.items.len() && p.items.len() == p.limit {
                        p.limit += PAGE;
                        let me = cx.entity();
                        window.defer(cx, move |w, cx| me.update(cx, |p, cx| p.reload(w, cx)));
                    }
                    range.filter_map(|i| p.row(i, &query, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        let hint = if cfg!(windows) { tr("Tıkla ya da Enter ile yapıştır, sağ okla aç", "Click or Enter to paste, right arrow to open") } else { tr("Tıkla ya da Enter ile kopyala, sağ okla aç", "Click or Enter to copy, right arrow to open") };
        v_flex().size_full().child(div().flex_1().min_h_0().px_2().child(body)).when(count > 0 || self.undo.is_some(), |d| {
            d.child(
                h_flex()
                    .flex_none()
                    .h(px(34.))
                    .px_3()
                    .border_t_1()
                    .border_color(t.border)
                    .text_xs()
                    .map(|d| match (self.note, self.undo) {
                        (Some(n), _) => d.child(n),
                        (_, Some(_)) => d.child(div().flex_1().child(tr("Kopya silindi", "Copy deleted"))).child(
                            Button::new("undo").xsmall().label(tr("Geri al", "Undo")).tooltip(tr("Geri al (Ctrl+Z)", "Undo (Ctrl+Z)")).on_click(cx.listener(|p, _, w, cx| p.restore(w, cx))),
                        ),
                        _ => d.child(muted(hint, cx)),
                    }),
            )
        })
    }

    fn preview_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let Some(i) = self.item() else { return div().flex_1().into_any_element() };
        let part = self.part(cx).map(|s| s.chars().count());
        let size = match i.kind {
            Kind::Image => format!("{}, {}", i.text, megabytes(i.size)),
            Kind::Files => tf!("{} dosya", "Files: {}", self.preview.read(cx).value().lines().count()),
            _ => tf!("{} karakter", "Characters: {}", thousands(self.letters)),
        };
        let meta = [i.app.clone(), when(i.ms), size].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let content = match (i.kind, &self.image) {
            (Kind::Image, Some(image)) => div().size_full().p_2().track_focus(&self.preview.focus_handle(cx)).child(img(image.clone()).size_full().object_fit(ObjectFit::ScaleDown)).into_any_element(),
            (Kind::Image, None) => div().size_full().track_focus(&self.preview.focus_handle(cx)).into_any_element(),
            _ => div()
                .size_full()
                .child(Textarea::new(&self.preview).appearance(false).readonly(true).h(relative(1.)).aria_label(tr("Kopyanın tamamı", "Full copy")))
                .into_any_element(),
        };
        let paste = if cfg!(windows) { tr("Yapıştır", "Paste") } else { tr("Kopyala ve kapat", "Copy and close") };
        let info = match (&self.note, part) {
            (Some(n), _) => n.to_string(),
            (_, Some(n)) => tf!("{} karakter seçili", "Selected: {}", thousands(n)),
            _ if self.cut => tr("Yalnız başı görünüyor, tamamı kopyalanır", "Preview is cut, the whole text is copied").into(),
            _ if i.kind == Kind::Image => String::new(),
            _ => tr("Bir kısmı için yazıyı seç", "Select text to use a part").into(),
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .p_2()
                    .child(icon_button("back", IconName::ArrowLeft, tr("Listeye dön", "Back to list"), tr("Sol ok", "Left arrow")).on_click(cx.listener(|p, _, w, cx| p.leave(w, cx))))
                    .child(muted(meta, cx).flex_1().min_w_0().px_1().truncate().text_xs())
                    .when(i.kind == Kind::Link, |d| {
                        d.child(icon_button("browse", assets::IconName::ExternalLink, tr("Linki tarayıcıda aç", "Open link in browser"), "").on_click(cx.listener(|p, _, _, cx| p.open_link(cx))))
                    })
                    .when(i.kind == Kind::Files, |d| {
                        d.child(icon_button("reveal", IconName::FolderOpen, tr("Klasörde göster", "Show in folder"), "").on_click(cx.listener(|p, _, _, cx| p.reveal(cx))))
                    })
                    .child(
                        icon_button("pin", if i.pinned { assets::IconName::PinOff } else { assets::IconName::Pin }, if i.pinned { tr("Sabitlemeyi kaldır", "Unpin") } else { tr("Sabitle", "Pin") }, "Ctrl+P")
                            .on_click(cx.listener(|p, _, w, cx| {
                                p.pin(w, cx);
                                p.refocus(w, cx);
                            })),
                    )
                    .child(icon_button("delete", assets::IconName::Trash, tr("Kopyayı sil", "Delete copy"), "Delete").on_click(cx.listener(|p, _, w, cx| p.delete(w, cx)))),
            )
            .child(div().flex_1().min_h_0().mx_2().rounded(t.radius).border_1().border_color(t.border).bg(t.sidebar).overflow_hidden().child(content))
            .child(
                h_flex()
                    .flex_none()
                    .p_2()
                    .gap_2()
                    .child(muted(info, cx).flex_1().min_w_0().text_xs())
                    .child(
                        Button::new("copy-it")
                            .label(tr("Kopyala", "Copy"))
                            .tooltip(tr("Kopyala (Ctrl+C)", "Copy (Ctrl+C)"))
                            .on_click(cx.listener(|p, _, w, cx| {
                                p.copy(cx);
                                p.refocus(w, cx);
                            })),
                    )
                    .child(Button::new("paste").primary().label(paste).tooltip(format!("{paste} (Enter)")).on_click(cx.listener(|p, _, w, cx| p.paste(w, cx)))),
            )
            .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = self.screen == Screen::List;
        let me = cx.entity();
        let act = move |f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let me = me.clone();
            move |_: &ClickEvent, w: &mut Window, cx: &mut App| me.update(cx, |p, cx| f(p, w, cx))
        };
        h_flex()
            .flex_none()
            .p_2()
            .gap_1()
            .map(|d| match list {
                true => d.child(div().flex_1().min_w_0().child(
                    Input::new(&self.search).cleanable(true).aria_label(tr("Kopyalarda ara", "Search copies")).prefix(Icon::new(IconName::Search).small()),
                )),
                false => d.child(div().flex_1().px_2().child(tr("Pano", "Clipboard"))),
            })
            .when(list, |d| {
                d.child(
                    icon_button("more", IconName::Ellipsis, tr("Diğer işlemler", "More actions"), "").dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        menu.item(PopupMenuItem::new(tr("Şimdi kilitle", "Lock now")).icon(assets::IconName::Lock).on_click(act(|p, _, cx| p.lock(cx))))
                            .item(PopupMenuItem::new(tr("Ayarlar", "Settings")).icon(IconName::Settings).on_click(act(|p, w, cx| p.settings(w, cx))))
                            .separator()
                            .item(PopupMenuItem::new(tr("Sabitlenmeyenleri sil", "Delete unpinned")).icon(assets::IconName::Trash).danger().on_click(act(|p, w, cx| p.ask_clear(w, cx))))
                    }),
                )
            })
            .when(!list, |d| d.child(icon_button("close", IconName::Close, tr("Kapat", "Close"), "Esc").on_click(cx.listener(|p, _, w, cx| p.close(w, cx)))))
    }
}

impl Render for Pano {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let detail = self.screen == Screen::List && self.detail;
        let body = if detail {
            div().flex_1().min_h_0().child(self.preview_view(cx)).into_any_element()
        } else if self.screen == Screen::List {
            let tabs = TabBar::new("filters")
                .segmented()
                .small()
                .children(FILTERS.map(|(t, e, _)| tr(t, e)))
                .selected_index(self.filter)
                .on_click(cx.listener(|p, i: &usize, w, cx| {
                    p.filter = *i;
                    p.fresh(w, cx);
                }));
            v_flex()
                .flex_1()
                .min_h_0()
                .child(h_flex().flex_none().px_2().pb_2().child(tabs.flex_none()))
                .child(div().flex_1().min_h_0().child(self.list_view(cx)))
                .into_any_element()
        } else {
            div().flex_1().min_h_0().child(self.password_view(cx)).into_any_element()
        };
        v_flex()
            .size_full()
            .bg(t.background)
            .text_color(t.foreground)
            .border_1()
            .border_color(t.window_border)
            .on_mouse_move(cx.listener(|p, _, _, cx| p.touch(cx)))
            .when(!detail, |d| d.child(self.header(cx)))
            .child(body)
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    h_flex()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .gap_2()
                        .border_t_1()
                        .border_color(t.border)
                        .child(div().flex_1().min_w_0().text_sm().text_color(t.red).child(e))
                        .child(Button::new("hide-error").small().ghost().label(tr("Gizle", "Hide")).on_click(cx.listener(|p, _, _, cx| {
                            p.error = None;
                            cx.notify();
                        }))),
                )
            })
    }
}
