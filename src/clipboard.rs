//! İşletim sisteminin panosu: değişikliği fark eder, okur, geri yazar.
use crate::lang::tr;
use crate::vault::{Copy, Kind, now_ms};
use anyhow::{Context, Result, ensure};
use arboard::{Clipboard, ImageData};
use image::{ImageFormat, RgbaImage, codecs::png};
use std::{borrow::Cow, io::Cursor, path::PathBuf};

pub fn png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = vec![];
    img.write_with_encoder(png::PngEncoder::new_with_quality(&mut out, png::CompressionType::Fast, png::FilterType::Adaptive))?;
    Ok(out)
}

pub fn unpng(data: &[u8]) -> Result<RgbaImage> {
    Ok(image::load(Cursor::new(data), ImageFormat::Png)?.into_rgba8())
}

/// Tek parça web adresi mi?
fn is_link(s: &str) -> bool {
    let s = s.trim();
    let low = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    !s.contains(char::is_whitespace) && s.contains('.') && ["http://", "https://", "www."].iter().any(|p| low.starts_with(p) && s.len() > p.len())
}

/// "Bu türde içerik yok" hata değildir.
fn known<T>(r: Result<T, arboard::Error>) -> Result<Option<T>, arboard::Error> {
    match r {
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        r => r.map(Some),
    }
}

/// Panoda tanıdık bir şey yoksa None.
pub fn read() -> Result<Option<Copy>> {
    let app = os::source();
    let mut c = Clipboard::new()?;
    let copy = |kind, text: String| Copy { kind, ms: now_ms(), app: app.clone(), text, image: vec![], small: vec![] };
    if let Some(files) = known(c.get().file_list())?.filter(|f| !f.is_empty()) {
        let lines: Vec<_> = files.iter().map(|f| f.to_string_lossy()).collect();
        return Ok(Some(copy(Kind::Files, lines.join("\n"))));
    }
    if let Some(text) = known(c.get_text())?.filter(|t| !t.trim().is_empty()) {
        return Ok(Some(copy(if is_link(&text) { Kind::Link } else { Kind::Text }, text)));
    }
    let Some(i) = known(c.get_image())? else { return Ok(None) };
    let (w, h) = (i.width as u32, i.height as u32);
    let img = RgbaImage::from_raw(w, h, i.bytes.into_owned()).context(tr("Resim okunamadı", "Could not read the image"))?;
    let small = if w > 160 || h > 96 {
        image::DynamicImage::ImageRgba8(img.clone()).thumbnail(160, 96).into_rgba8()
    } else {
        img.clone()
    };
    Ok(Some(Copy { image: png(&img)?, small: png(&small)?, ..copy(Kind::Image, format!("{w} x {h}")) }))
}

pub fn write(c: &mut Clipboard, kind: Kind, text: &str, png: &[u8]) -> Result<()> {
    match kind {
        Kind::Text | Kind::Link => c.set_text(text)?,
        Kind::Files => {
            let files: Vec<PathBuf> = text.lines().map(PathBuf::from).filter(|p| p.exists()).collect();
            ensure!(!files.is_empty(), "{}", tr("Dosyalar artık yerinde değil", "The files are no longer there"));
            c.set().file_list(&files)?
        }
        Kind::Image => {
            let i = unpng(png)?;
            c.set_image(ImageData { width: i.width() as usize, height: i.height() as usize, bytes: Cow::Owned(i.into_raw()) })?
        }
    }
    Ok(())
}

/// Pencerenin açılacağı yer. Ölçüler ekranın ölçeğine bölünmüştür.
pub struct Anchor {
    /// Yazı imlecinin (yoksa farenin) sol, üst ve alt kenarı.
    pub at: [f32; 3],
    /// Ekranın görev çubuğu dışındaki alanı: sol, üst, sağ, alt.
    pub work: [f32; 4],
    /// Ekranın sol üst köşesi.
    pub screen: [f32; 2],
}

impl Anchor {
    /// İmlecin altına, sığmazsa üstüne; hep ekranın içinde.
    pub fn place(&self, w: f32, h: f32) -> (f32, f32) {
        const GAP: f32 = 8.;
        let ([x, top, bottom], [left, up, right, down]) = (self.at, self.work);
        let y = if bottom + GAP + h <= down { bottom + GAP } else { top - GAP - h };
        (x.min(right - w - GAP).max(left + GAP), y.min(down - h - GAP).max(up + GAP))
    }
}

pub use os::{anchor, change, front, paste, session_locked};

#[cfg(windows)]
mod os {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND, POINT},
        Graphics::Gdi::*,
        System::{DataExchange::*, RemoteDesktop::*, Threading::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    };

    /// Pano her değiştiğinde değişen sayı.
    pub fn change() -> Option<u64> {
        Some(unsafe { GetClipboardSequenceNumber() } as u64)
    }

    /// Windows kilit ekranında mı?
    pub fn session_locked() -> bool {
        unsafe {
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut p, &mut len) == 0 {
                return false;
            }
            let info = p as *const WTSINFOEXW;
            let locked = len as usize >= size_of::<WTSINFOEXW>()
                && (*info).Level == 1
                && (*info).Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
            WTSFreeMemory(p.cast());
            locked
        }
    }

    /// Panoya yazan programın adı.
    pub fn source() -> String {
        unsafe {
            let (mut pid, mut buf, mut len) = (0, [0u16; 1024], 1024);
            GetWindowThreadProcessId(GetClipboardOwner(), &mut pid);
            if pid == 0 || pid == std::process::id() {
                return String::new();
            }
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return String::new();
            }
            let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(p);
            let path = String::from_utf16_lossy(&buf[..if ok != 0 { len as usize } else { 0 }]);
            let name = std::path::Path::new(&path).file_stem().unwrap_or_default().to_string_lossy();
            // "chrome" -> "Chrome"
            name.chars().take(1).flat_map(char::to_uppercase).chain(name.chars().skip(1)).collect()
        }
    }

    /// Şu an önde olan pencere.
    pub fn front() -> isize {
        unsafe { GetForegroundWindow() as isize }
    }

    /// Yazı imleci bilinmiyorsa (tarayıcılar çoğu zaman söylemez) farenin yeri.
    pub fn anchor() -> Option<super::Anchor> {
        unsafe {
            let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..std::mem::zeroed() };
            let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
            let caret = thread != 0 && GetGUIThreadInfo(thread, &mut g) != 0 && !g.hwndCaret.is_null() && g.rcCaret.bottom > g.rcCaret.top;
            let mut p = POINT { x: g.rcCaret.left, y: g.rcCaret.top };
            let ok = if caret { ClientToScreen(g.hwndCaret, &mut p) } else { GetCursorPos(&mut p) };
            let height = if caret { g.rcCaret.bottom - g.rcCaret.top } else { 0 };
            let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
            let (mut dpi, mut same) = (96, 96);
            if ok == 0 || GetMonitorInfoW(monitor, &mut m) == 0 || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same) != 0 {
                return None;
            }
            let l = |v: i32| v as f32 * 96. / dpi as f32;
            Some(super::Anchor {
                at: [l(p.x), l(p.y), l(p.y + height)],
                work: [l(m.rcWork.left), l(m.rcWork.top), l(m.rcWork.right), l(m.rcWork.bottom)],
                screen: [l(m.rcMonitor.left), l(m.rcMonitor.top)],
            })
        }
    }

    /// O pencereyi öne alıp Ctrl+V'ye basar.
    pub fn paste(window: isize) {
        if window == 0 {
            return;
        }
        unsafe { SetForegroundWindow(window as HWND) };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            // Pencere öne gelemediyse başka yere yazılmasın.
            if front() != window {
                return;
            }
            let key = |vk, flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
            let keys = [key(VK_CONTROL, 0), key(VK_V, 0), key(VK_V, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
            unsafe { SendInput(4, keys.as_ptr(), size_of::<INPUT>() as i32) };
        });
    }
}

/// ponytail: macOS'ta yalnızca kopyalar, yapıştırmayı kullanıcı yapar (erişilebilirlik izni gerekir).
#[cfg(target_os = "macos")]
mod os {
    use objc2_app_kit::{NSPasteboard, NSWorkspace};

    pub fn change() -> Option<u64> {
        Some(NSPasteboard::generalPasteboard().changeCount() as u64)
    }
    pub fn source() -> String {
        NSWorkspace::sharedWorkspace().frontmostApplication().and_then(|a| a.localizedName()).map(|n| n.to_string()).unwrap_or_default()
    }
    /// ponytail: ekran kilidi burada izlenmiyor; süreyle ve elle kilit çalışır.
    pub fn session_locked() -> bool {
        false
    }
    pub fn front() -> isize {
        0
    }
    /// Bilinmiyor; pencere ortada açılır.
    pub fn anchor() -> Option<super::Anchor> {
        None
    }
    pub fn paste(_: isize) {}
}

/// ponytail: Linux'ta değişiklik sayacı ve kaynak bilgisi yok; içerik saniyede bir okunup karşılaştırılır.
#[cfg(target_os = "linux")]
mod os {
    pub fn change() -> Option<u64> {
        None
    }
    pub fn source() -> String {
        String::new()
    }
    /// ponytail: ekran kilidi burada izlenmiyor; süreyle ve elle kilit çalışır.
    pub fn session_locked() -> bool {
        false
    }
    pub fn front() -> isize {
        0
    }
    /// Bilinmiyor; pencere ortada açılır.
    pub fn anchor() -> Option<super::Anchor> {
        None
    }
    pub fn paste(_: isize) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_addresses_are_links() {
        assert!(is_link(" https://ornek.com/a?b=1 ") && is_link("www.ornek.com") && is_link("HTTP://A.B"));
        assert!(!is_link("https://") && !is_link("bak: https://ornek.com") && !is_link("ışığı.") && !is_link("https://a.com b"));
    }

    #[test]
    fn window_opens_by_the_caret_and_stays_on_screen() {
        let place = |x, top, bottom| Anchor { at: [x, top, bottom], work: [0., 0., 1920., 1040.], screen: [0., 0.] }.place(360., 440.);
        assert_eq!(place(500., 200., 220.), (500., 228.));
        assert_eq!(place(500., 900., 920.), (500., 452.));
        assert_eq!(place(1900., 500., 510.), (1552., 518.));
        // Ne altına ne üstüne sığıyor.
        let (_, y) = Anchor { at: [0., 300., 310.], work: [0., 0., 800., 500.], screen: [0., 0.] }.place(360., 440.);
        assert_eq!(y, 8.);
    }

    #[test]
    fn image_survives_png() {
        let i = RgbaImage::from_fn(7, 5, |x, y| image::Rgba([x as u8 * 30, y as u8 * 40, 9, 255]));
        assert_eq!(unpng(&png(&i).unwrap()).unwrap(), i);
    }
}
