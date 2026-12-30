use crate::{lang::tr, bail_tr};
use super::{Audio, Screen, devices};
use crate::{capture::set, config::Config};
use anyhow::{Context, Result};
use ashpd::desktop::{
    PersistMode, Session,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use async_io::block_on;
use gstreamer as gst;
use gstreamer::prelude::*;
use std::{
    fs,
    os::fd::{AsRawFd, OwnedFd},
    sync::atomic::{AtomicBool, Ordering},
};

/// Sırayla denenir; ilk çalışan kullanılır. Sondaki işlemciyi kullanır, son çaredir.
const ENCODERS: &[(&str, &str)] = &[
    ("nvh265enc", "h265"),
    ("vah265enc", "h265"),
    ("vah265lpenc", "h265"),
    ("nvh264enc", "h264"),
    ("vah264enc", "h264"),
    ("vah264lpenc", "h264"),
    ("x264enc", "h264"),
];

pub fn encoders() -> Vec<(String, &'static str)> {
    ENCODERS.iter().map(|&(name, codec)| (name.into(), codec)).collect()
}

fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

pub fn screen(cfg: &Config, encoder: &str) -> Result<Screen> {
    // ponytail: kare bir kez RAM'den geçer; işlemci yükü göze batarsa DMABuf yolu eklenir.
    let convert = if encoder.starts_with("va") { "vapostproc" } else { "videoconvert n-threads=2" };
    let convert = format!(
        "queue max-size-buffers=4 max-size-bytes=0 max-size-time=0 leaky=downstream \
         ! videorate ! video/x-raw,framerate={}/1 ! {convert} ! capsfilter caps=\"{},format=NV12\"",
        cfg.fps,
        if encoder.starts_with("va") { "video/x-raw(memory:VAMemory)" } else { "video/x-raw" },
    );
    if wayland() {
        let shared = share(cfg)?;
        let src = gst::ElementFactory::make("pipewiresrc").build().context(tr("GStreamer pipewire eklentisi kurulu değil", "The GStreamer pipewire plugin is not installed"))?;
        set(&src, "fd", &shared.fd.as_raw_fd().to_string());
        set(&src, "path", &shared.node.to_string());
        set(&src, "do-timestamp", "true");
        // Ekran değişmese de kare gelsin, yoksa duran görüntüde kayıt ilerlemez.
        set(&src, "keepalive-time", &(1000 / cfg.fps).to_string());
        return Ok(Screen { src, convert, keep: Box::new(shared) });
    }
    let (x, y, w, h) = monitor(cfg.monitor)?;
    let src = gst::ElementFactory::make("ximagesrc").build().context(tr("GStreamer ximagesrc eklentisi kurulu değil", "The GStreamer ximagesrc plugin is not installed"))?;
    set(&src, "use-damage", "false");
    for (name, value) in [("startx", x), ("starty", y), ("endx", x + w - 1), ("endy", y + h - 1)] {
        set(&src, name, &value.to_string());
    }
    Ok(Screen { src, convert, keep: Box::new(()) })
}

/// X11'de seçilen monitörün yeri ve boyutu.
fn monitor(index: i32) -> Result<(i32, i32, i32, i32)> {
    use x11rb::{connection::Connection, protocol::randr::ConnectionExt};
    let (conn, screen) = x11rb::connect(None).context(tr("X11 bağlantısı kurulamadı", "Could not connect to X11"))?;
    let all = conn.randr_get_monitors(conn.setup().roots[screen].root, true)?.reply()?.monitors;
    let found = match index {
        -1 => all.iter().find(|m| m.primary).or(all.first()),
        n => all.get(n as usize),
    };
    let m = found.context(tr("Monitör bulunamadı", "Monitor not found"))?;
    Ok((m.x.into(), m.y.into(), i32::from(m.width & !1), i32::from(m.height & !1)))
}

/// Wayland'da ekranı masaüstünün kendi izin penceresi verir.
struct Shared {
    fd: OwnedFd,
    node: u32,
    session: Session<Screencast>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = block_on(self.session.close());
    }
}

fn share(cfg: &Config) -> Result<Shared> {
    // Kullanıcı reddettiyse birkaç saniyede bir yeniden sormayalım.
    static DENIED: AtomicBool = AtomicBool::new(false);
    if DENIED.load(Ordering::Relaxed) {
        bail_tr!("Ekran paylaşımına izin verilmedi. Yeniden sorması için programı kapatıp aç", "Screen sharing was not allowed. Restart altf10 to be asked again");
    }
    let token_path = cfg.buffer_dir.join("screen-permission");
    let token = fs::read_to_string(&token_path).ok();
    block_on(async {
        let proxy = Screencast::new().await.context(tr("Masaüstü ekran paylaşımını desteklemiyor (xdg-desktop-portal)", "The desktop does not support screen sharing (xdg-desktop-portal)"))?;
        let session = proxy.create_session(Default::default()).await?;
        let options = SelectSourcesOptions::default()
            .set_cursor_mode(CursorMode::EMBEDDED)
            .set_sources(SourceType::MONITOR)
            .set_multiple(false)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token.as_deref());
        proxy.select_sources(&session, options).await?;
        let streams = match proxy.start(&session, None, Default::default()).await?.response() {
            Ok(s) => s,
            Err(e) => {
                DENIED.store(true, Ordering::Relaxed);
                return Err(e).context(tr("Ekran paylaşımına izin verilmedi", "Screen sharing was not allowed"));
            }
        };
        if let Some(t) = streams.restore_token() {
            let _ = fs::write(&token_path, t);
        }
        let node = streams.streams().first().context(tr("Paylaşılan ekran yok", "No shared screen"))?.pipe_wire_node_id();
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await?;
        Ok(Shared { fd, node, session })
    })
}

/// Her çıkışın "monitor" kaynağı ve mikrofonlar (PulseAudio ve PipeWire).
pub fn audio() -> Result<Vec<Audio>> {
    let found = devices("pulsedeviceprovider")?.into_iter().filter(|(d, _)| d.has_classes("Audio/Source"));
    Ok(found
        .filter_map(|(d, p)| {
            let id = d.create_element(None).ok()?.property::<Option<String>>("device")?;
            let output = p.get::<String>("device.class").is_ok_and(|c| c == "monitor") || id.ends_with(".monitor");
            let name = d.display_name();
            Some(Audio::device(id, output, name.trim_start_matches("Monitor of "), d))
        })
        .collect())
}

/// Tray ve kısayol kendi iş parçacıklarında çalışır.
pub fn pump() {}

/// Kısayolu işletim sistemi engelliyorsa kullanıcıya ne yapacağını söyler.
pub fn hotkey_blocked() -> Option<&'static str> {
    wayland().then_some(tr("Wayland'da sistem ayarlarından bir kısayola \"altf10 save\" komutunu ver", "On Wayland, bind the command \"altf10 save\" to a shortcut in system settings"))
}
