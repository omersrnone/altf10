use crate::lang::tr;
use super::{Audio, Screen, devices};
use crate::{capture::set, config::Config};
use anyhow::{Context, Result};

/// Aynı karttakiler bu sırayla denenir; ilk çalışan kullanılır.
const ENCODERS: &[(&str, &str)] = &[
    ("nvd3d11h265enc", "h265"),
    ("amfh265enc", "h265"),
    ("qsvh265enc", "h265"),
    ("nvd3d11h264enc", "h264"),
    ("amfh264enc", "h264"),
    ("qsvh264enc", "h264"),
    ("mfh264enc", "h264"),
];

/// En güçlü kartın sıkıştırıcısı önce gelir. Ekran başka karta bağlıysa kareyi GStreamer taşır.
pub fn encoders() -> Vec<(String, &'static str)> {
    let gpus = gpus();
    let mut all: Vec<_> = ENCODERS
        .iter()
        .flat_map(|&(name, codec)| names(name).map(move |n| (n, codec)))
        .map(|(name, codec)| (rank(&name, luid(&name), &gpus), name, codec))
        .collect();
    all.sort_by_key(|e| e.0);
    all.into_iter().map(|(_, name, codec)| (name, codec)).collect()
}

/// GStreamer aynı markanın ikinci kartını "amfh265device1enc" diye adlandırır.
fn names(first: &str) -> impl Iterator<Item = String> {
    // Media Foundation'ın sonraki aygıtları yazılımsal olabilir, onlar alınmaz.
    let count = if first.starts_with("mf") { 1 } else { 4 };
    let base = first.trim_end_matches("enc").to_owned();
    std::iter::once(first.to_owned()).chain((1..count).map(move |i| format!("{base}device{i}enc")))
}

/// Küçük olan önce denenir. Kartı bilinmeyenler ve son çare olan Media Foundation sona kalır.
fn rank(name: &str, luid: Option<i64>, gpus: &[i64]) -> usize {
    if name.starts_with("mf") {
        return usize::MAX;
    }
    luid.and_then(|l| gpus.iter().position(|g| *g == l)).unwrap_or(gpus.len())
}

/// Sıkıştırıcının bağlı olduğu kartın Windows kimliği.
fn luid(encoder: &str) -> Option<i64> {
    use gstreamer::prelude::*;
    let e = gstreamer::ElementFactory::make(encoder).build().ok()?;
    e.find_property("adapter-luid")?;
    Some(e.property("adapter-luid"))
}

/// Kartların kimlikleri, Windows'un performans sırasıyla (harici, ayrı, tümleşik).
/// Windows 10 1803'ten eskiyse boş döner ve ENCODERS sırası geçerli olur.
fn gpus() -> Vec<i64> {
    use windows::Win32::Graphics::Dxgi::*;
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory6>() else { return vec![] };
        (0..)
            .map_while(|i| {
                factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok()
            })
            .filter_map(|a| a.GetDesc1().ok())
            .map(|d| (i64::from(d.AdapterLuid.HighPart) << 32) | i64::from(d.AdapterLuid.LowPart))
            .collect()
    }
}

pub fn screen(cfg: &Config, _encoder: &str) -> Result<Screen> {
    let screen = devices("d3d11screencapturedeviceprovider")?
        .into_iter()
        .enumerate()
        .find(|(i, (_, p))| match cfg.monitor {
            -1 => p.get::<bool>("device.primary").unwrap_or(false),
            n => *i as i32 == n,
        })
        .map(|(_, (d, _))| d)
        .context(tr("Monitör bulunamadı", "Monitor not found"))?;
    use gstreamer::prelude::*;
    let src = screen.create_element(None)?;
    set(&src, "show-cursor", "true");
    // Oyun çözünürlüğü değiştirse bile kayıt boyutu sabit kalır, tampon bozulmaz.
    let caps = screen.caps().context(tr("Monitör bilgisi yok", "No monitor information"))?;
    let s = caps.structure(0).context(tr("Monitör bilgisi yok", "No monitor information"))?;
    // NV12 çift sayılı boyut ister.
    let (w, h) = (s.get::<i32>("width")? & !1, s.get::<i32>("height")? & !1);
    let convert = format!(
        "capsfilter caps=\"video/x-raw(memory:D3D11Memory),framerate={}/1\" \
         ! queue max-size-buffers=4 max-size-bytes=0 max-size-time=0 leaky=downstream \
         ! d3d11convert add-borders=true \
         ! video/x-raw(memory:D3D11Memory),format=NV12,width={w},height={h},pixel-aspect-ratio=1/1",
        cfg.fps
    );
    Ok(Screen { src, convert, keep: Box::new(()) })
}

/// Bütün çıkışlar (loopback) ve mikrofonlar.
pub fn audio() -> Result<Vec<Audio>> {
    use gstreamer::prelude::*;
    let found = devices("wasapi2deviceprovider")?.into_iter().filter(|(d, _)| d.has_classes("Audio/Source"));
    Ok(found
        .filter_map(|(d, p)| {
            let id = p.get::<String>("device.id").unwrap_or_default();
            let loopback = p.get::<bool>("wasapi2.device.loopback").unwrap_or(false);
            let name = d.display_name();
            // "Default" takma adları gerçek cihazların kopyası.
            id.starts_with("{0.0.").then(|| Audio::device(id, loopback, &name, d))
        })
        .collect())
}

/// Kısayol ve tray olayları bu iş parçacığının mesaj kuyruğuna gelir.
pub fn pump() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Kısayolu işletim sistemi engelliyorsa kullanıcıya ne yapacağını söyler.
pub fn hotkey_blocked() -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_the_stronger_gpu() {
        // Kart 2 güçlü olan, kart 1 tümleşik.
        let sorted = |mut all: Vec<(&'static str, Option<i64>)>| {
            all.sort_by_key(|(name, luid)| rank(name, *luid, &[2, 1]));
            all.into_iter().map(|e| e.0).collect::<Vec<_>>()
        };
        let amd = vec![("amfh265enc", Some(1)), ("amfh265device1enc", Some(2)), ("amfh264device1enc", Some(2))];
        assert_eq!(sorted(amd), ["amfh265device1enc", "amfh264device1enc", "amfh265enc"]);
        // Ayrı kartta sıkıştırıcı yoksa tümleşik olan, Media Foundation'dan önce denenir.
        let weak = vec![("mfh264enc", Some(2)), ("nvd3d11h265enc", None), ("qsvh264enc", Some(1))];
        assert_eq!(sorted(weak), ["qsvh264enc", "nvd3d11h265enc", "mfh264enc"]);
        assert_eq!(names("amfh265enc").nth(1).unwrap(), "amfh265device1enc");
        assert_eq!(names("mfh264enc").count(), 1);
    }
}
