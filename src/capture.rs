//! Ekranı ve her ses cihazını ayrı ayrı sıkıştırıp tampona yazar.
use crate::{
    err_tr, bail_tr, error_tr, info_tr,
    config::{Config, Mode},
    platform::{self, Audio, Keep},
    ring::Ring,
};
use anyhow::{Result, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks};
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_LAG: i64 = 2_000_000_000;
const MAX_LEAD: i64 = 100_000_000;

pub struct Capture {
    pipeline: gst::Pipeline,
    pub bus: gst::Bus,
    keep: Vec<Keep>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Özellik bu elemanda yoksa veya değeri tanımıyorsa dokunmaz.
pub fn set(e: &gst::Element, name: &str, value: &str) {
    let Some(p) = e.find_property(name) else { return };
    if let Ok(v) = gst::glib::Value::deserialize(value, p.value_type()) {
        e.set_property_from_value(name, &v);
    }
}

/// `epoch`: programın ortak zaman sıfırı. Yakalama yeniden başlarsa zaman çizgisi sürer.
pub fn start(cfg: &Config, ring: &Arc<Mutex<Ring>>, epoch: Instant) -> Result<Capture> {
    if cfg.mode == Mode::Audio {
        return try_start(cfg, ring, epoch, None);
    }
    let mut last = err_tr!("Donanım video sıkıştırıcısı bulunamadı", "No hardware video encoder found");
    for (enc, codec) in platform::encoders().iter().filter(|e| gst::ElementFactory::find(&e.0).is_some()) {
        match try_start(cfg, ring, epoch, Some((enc, codec))) {
            Ok(c) => {
                log::info!("Video: {enc}");
                return Ok(c);
            }
            Err(e) => {
                error_tr!("{} çalışmadı: {e:#}", "{} did not work: {e:#}", enc);
                last = e;
            }
        }
    }
    Err(last)
}

fn try_start(
    cfg: &Config,
    ring: &Arc<Mutex<Ring>>,
    epoch: Instant,
    encoder: Option<(&str, &str)>,
) -> Result<Capture> {
    let pipeline = gst::Pipeline::new();
    let bus = pipeline.bus().unwrap();
    let mut cap = Capture { pipeline, bus, keep: vec![] };
    let offset = Arc::new(OnceLock::new());
    let alive = Arc::new(AtomicBool::new(false));

    if let Some((enc, codec)) = encoder {
        let screen = platform::screen(cfg, enc)?;
        cap.keep.push(screen.keep);
        let sink = add_video(&cap.pipeline, cfg, &screen.src, &screen.convert, enc, codec)?;
        let track = ring.lock().unwrap().track("video", "Screen");
        connect(&sink, ring, track, &offset, &alive, epoch);
    }
    for Audio { id, name, open } in audio_devices(cfg)? {
        let (src, keep) = open()?;
        cap.keep.push(keep);
        let sink = add_audio(&cap.pipeline, &src)?;
        let track = ring.lock().unwrap().track(&id, &name);
        connect(&sink, ring, track, &offset, &alive, epoch);
    }

    let _ = cap.pipeline.set_state(gst::State::Playing);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !alive.load(Ordering::Relaxed) {
        platform::pump();
        if let Some(e) = cap.bus.timed_pop_filtered(gst::ClockTime::from_mseconds(50), &[gst::MessageType::Error]) {
            bail!(describe(&e));
        }
        if Instant::now() > deadline {
            bail_tr!("10 saniyede hiç veri gelmedi", "No data arrived in 10 seconds");
        }
    }
    Ok(cap)
}

pub fn describe(msg: &gst::Message) -> String {
    match msg.view() {
        gst::MessageView::Error(e) => {
            let src = e.src().map(|s| s.name().to_string()).unwrap_or_default();
            format!("{src}: {} ({})", e.error(), e.debug().unwrap_or_default())
        }
        _ => String::new(),
    }
}

fn add_video(
    pipeline: &gst::Pipeline,
    cfg: &Config,
    src: &gst::Element,
    convert: &str,
    enc: &str,
    codec: &str,
) -> Result<AppSink> {
    let bin = gst::parse::bin_from_description(
        &format!(
            "{convert} ! {enc} name=enc ! {codec}parse \
             ! video/x-{codec},stream-format={fmt},alignment=au ! appsink name=sink sync=false",
            fmt = if codec == "h265" { "hvc1" } else { "avc" },
        ),
        true,
    )?;
    let e = bin.by_name("enc").unwrap();
    set(&e, "bitrate", &cfg.bitrate_kbps.to_string());
    set(&e, "max-bitrate", &(cfg.bitrate_kbps * 3 / 2).to_string());
    set(&e, "rc-mode", "vbr");
    set(&e, "rate-control", "vbr");
    if enc.starts_with("nv") {
        // Varsayılan ayara göre video çipini yarıdan az yorar.
        set(&e, "preset", "p1");
    }
    if enc == "x264enc" {
        set(&e, "speed-preset", "superfast");
    }
    // Aynı ayarın adı sıkıştırıcıdan sıkıştırıcıya değişiyor.
    for name in ["gop-size", "key-int-max", "max-keyframe-interval"] {
        set(&e, name, &(cfg.fps * 2).to_string());
    }
    for name in ["bframes", "b-frames", "allow-frame-reordering"] {
        set(&e, name, "0");
    }
    set(&e, "realtime", "true");
    finish(pipeline, src, bin)
}

fn add_audio(pipeline: &gst::Pipeline, src: &gst::Element) -> Result<AppSink> {
    set(src, "provide-clock", "false");
    // Cihaz çıkarılırsa kayıt durmaz, o kanal sessiz devam eder.
    set(src, "continue-on-error", "true");
    let bin = gst::parse::bin_from_description(
        "queue ! audioconvert ! audio/x-raw,channels=2 ! audioresample ! audio/x-raw,rate=48000 \
         ! audiorate tolerance=40000000 skip-to-first=true \
         ! opusenc bitrate=128000 bitrate-type=vbr frame-size=60 ! appsink name=sink sync=false",
        true,
    )?;
    finish(pipeline, src, bin)
}

fn finish(pipeline: &gst::Pipeline, src: &gst::Element, bin: gst::Bin) -> Result<AppSink> {
    let sink = bin.by_name("sink").unwrap().downcast::<AppSink>().unwrap();
    pipeline.add(src)?;
    pipeline.add(&bin)?;
    src.link(&bin)?;
    Ok(sink)
}

/// Kanalın zaman düzeltmesi. Kayıt gelecekten gelemez; şu andan ileri veya çok geri kalan
/// damga yanlıştır ve kanal şu ana bağlanır. Sürücü kendini toparlarsa düzeltme kalkar.
fn anchor(end: i64, fix: i64, now: i64) -> i64 {
    let fits = |f: &i64| (-MAX_LEAD..=MAX_LAG).contains(&(now - end - f));
    [0, fix].into_iter().find(fits).unwrap_or(now - end)
}

fn connect(
    sink: &AppSink,
    ring: &Arc<Mutex<Ring>>,
    track: usize,
    offset: &Arc<OnceLock<u64>>,
    alive: &Arc<AtomicBool>,
    epoch: Instant,
) {
    let (ring, offset, alive) = (ring.clone(), offset.clone(), alive.clone());
    let is_first = track == 0;
    let mut last_caps = None;
    let mut fix = 0i64;
    sink.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let (Some(buf), Some(seg)) = (sample.buffer(), sample.segment()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let pts = seg.downcast_ref::<gst::ClockTime>().and_then(|s| s.to_running_time(buf.pts()));
                let (Some(pts), Ok(map)) = (pts, buf.map_readable()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                // Bazı ses sürücüleri açılışta saniyelerce kaymış zaman verir. Düzeltilmezse
                // o kanal ötekileri "eski" gösterip tampondan attırır.
                let Some(now) = sink.current_running_time() else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let (now, raw) = (now.nseconds() as i64, pts.nseconds() as i64);
                let dur = buf.duration().map_or(0, |d| d.nseconds());
                let new_fix = anchor(raw + dur as i64, fix, now);
                if new_fix != fix {
                    info_tr!("Kanal {track}: zaman {:.1} sn düzeltiliyor", "Track {track}: correcting time by {:.1} s", new_fix as f64 / 1e9);
                    fix = new_fix;
                }
                // Bütün kanallar aynı farkı kullanır, birbirine göre kaymaz.
                let offset = *offset.get_or_init(|| (epoch.elapsed().as_nanos() as u64).saturating_sub(now as u64));
                let pts = (raw + fix).max(0) as u64 + offset;
                let key = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
                let mut ring = ring.lock().unwrap();
                let caps = sample.caps_owned();
                if caps != last_caps {
                    ring.set_caps(track, caps.as_ref().unwrap());
                    last_caps = caps;
                }
                ring.push(track, key, pts, dur, &map);
                if is_first {
                    alive.store(true, Ordering::Relaxed);
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
}

/// Ayar ekranı için bütün ses cihazlarının adları.
pub fn audio_names() -> Result<Vec<String>> {
    Ok(platform::audio()?.into_iter().map(|a| a.name).collect())
}

fn audio_devices(cfg: &Config) -> Result<Vec<Audio>> {
    let mut all = platform::audio()?;
    all.retain(|a| {
        let name = a.name.to_lowercase();
        !cfg.exclude.iter().any(|x| !x.is_empty() && name.contains(&x.to_lowercase()))
    });
    if all.is_empty() && cfg.mode == Mode::Audio {
        bail_tr!("Kaydedilecek ses cihazı yok", "No audio device to record");
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_only_wrong_clocks() {
        const S: i64 = 1_000_000_000;
        assert_eq!(anchor(5 * S, 0, 5 * S + S / 10), 0);
        // Bir saat ileri giden kanal şimdiye çekilir ve orada kalır.
        let fix = anchor(3605 * S, 0, 5 * S);
        assert_eq!(fix, -3600 * S);
        assert_eq!(anchor(3606 * S, fix, 6 * S + S / 20), fix);
        // Yarım saniye ileri de yanlıştır; damgalar düzelince düzeltme kalkar.
        let fix = anchor(5 * S + S / 2, 0, 5 * S);
        assert_eq!(fix, -S / 2);
        assert_eq!(anchor(9 * S, fix, 9 * S + S / 20), 0);
    }
}
