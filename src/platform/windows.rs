use crate::lang::tr;
use super::{Audio, Screen, devices};
use crate::{capture::set, config::Config};
use anyhow::{Context, Result};

/// Sırayla denenir; ilk çalışan kullanılır.
pub const ENCODERS: &[(&str, &str)] = &[
    ("nvd3d11h265enc", "h265"),
    ("amfh265enc", "h265"),
    ("qsvh265enc", "h265"),
    ("nvd3d11h264enc", "h264"),
    ("amfh264enc", "h264"),
    ("qsvh264enc", "h264"),
    ("mfh264enc", "h264"),
];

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
