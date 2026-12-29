//! Kaydedilmiş klibi okur: kanal listesi, varsayılan sessizler ve MP4 dışa aktarma.
use crate::{lang::tr, bail_tr, error_tr, capture::describe};
use anyhow::{Context, Result, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct Info {
    /// Sıra, dosyadaki audio_0, audio_1... sırasıdır.
    pub tracks: Vec<String>,
    pub video: Option<&'static str>,
    pub duration: gst::ClockTime,
}

/// Boru hattı duraklatılmış hale gelene kadar bekler, hatayı okunur verir.
pub fn preroll(pipeline: &gst::Pipeline) -> Result<()> {
    let bus = pipeline.bus().unwrap();
    let _ = pipeline.set_state(gst::State::Paused);
    match bus.timed_pop_filtered(
        gst::ClockTime::from_seconds(15),
        &[gst::MessageType::AsyncDone, gst::MessageType::Error],
    ) {
        Some(m) if m.type_() == gst::MessageType::AsyncDone => Ok(()),
        Some(m) => bail!(describe(&m)),
        None => bail_tr!("Dosya 15 saniyede açılamadı", "The file did not open in 15 seconds"),
    }
}

pub fn set_location(pipeline: &gst::Pipeline, element: &str, path: &Path) -> Result<()> {
    let path = path.to_str().context(tr("Dosya yolu UTF-8 değil", "The file path is not UTF-8"))?;
    pipeline.by_name(element).unwrap().set_property("location", path);
    Ok(())
}

pub fn launch(text: &str) -> Result<gst::Pipeline> {
    gst::parse::launch(text)?.downcast::<gst::Pipeline>().ok().context(tr("boru hattı kurulamadı", "could not build the pipeline"))
}

/// Çıkışta her durumda kapatılan boru hattı.
pub struct Running(pub gst::Pipeline);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

pub fn probe(path: &Path) -> Result<Info> {
    let p = Running(launch("filesrc name=in ! matroskademux name=d")?);
    set_location(&p.0, "in", path)?;
    let pads = Arc::new(Mutex::new(vec![]));
    let (list, weak) = (pads.clone(), p.0.downgrade());
    p.0.by_name("d").unwrap().connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else { return };
        let link = || -> Result<()> {
            let q = gst::parse::bin_from_description(QUEUE, true)?;
            let s = gst::ElementFactory::make("fakesink").build()?;
            pipeline.add(&q)?;
            pipeline.add(&s)?;
            q.link(&s)?;
            q.sync_state_with_parent()?;
            s.sync_state_with_parent()?;
            pad.link(&q.static_pad("sink").unwrap())?;
            Ok(())
        };
        if let Err(e) = link() {
            error_tr!("Kanal açılamadı: {e:#}", "Could not open a track: {e:#}");
        }
        list.lock().unwrap().push(pad.clone());
    });
    preroll(&p.0)?;

    let mut tracks = BTreeMap::new();
    let mut video = None;
    for pad in pads.lock().unwrap().iter() {
        let name = pad.name();
        if let Some(n) = name.strip_prefix("audio_") {
            // Dosyanın ve kanalın etiketleri ayrı olaylarla gelir.
            let mut title = None;
            pad.sticky_events_foreach(|e| {
                if let gst::EventView::Tag(t) = e.view()
                    && let Some(v) = t.tag().get::<gst::tags::Title>() {
                        title = Some(v.get().to_string());
                    }
                std::ops::ControlFlow::Continue(gst::EventForeachAction::Keep)
            });
            let n: usize = n.parse()?;
            tracks.insert(n, title.map(|t| canon(&t)).unwrap_or_else(|| format!("Track {}", n + 1)));
        } else if let Some(caps) = pad.current_caps() {
            video = match caps.structure(0).map(|s| s.name().as_str()) {
                Some("video/x-h265") => Some("h265"),
                Some("video/x-h264") => Some("h264"),
                _ => video,
            };
        }
    }
    let duration = p.0.query_duration::<gst::ClockTime>().unwrap_or(gst::ClockTime::ZERO);
    Ok(Info { tracks: tracks.into_values().collect(), video, duration })
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Mix {
    pub on: bool,
    pub volume: f32,
}

const VIRTUAL: &[&str] = &["sonar", "broadcast", "voicemeeter", "vb-audio", "cable", "wave link", "virtual"];

/// Aynı sesi ikinci kez taşıyan kanallar kapalı başlar: sanal kanallar varken onların
/// karışımını çalan gerçek çıkış, işlenmiş mikrofon varken ham mikrofon.
pub fn default_mix(names: &[String]) -> Vec<Mix> {
    let is_mic = |n: &str| n.starts_with("Microphone:");
    let low: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let is_virtual = |n: &str| VIRTUAL.iter().any(|v| n.contains(v));
    // Sanal mikrofonun hoparlör ucu, mikrofonun kendisiyle aynı sestir.
    let mic_tail = |i: usize| !is_mic(&names[i]) && is_virtual(&low[i]) && low[i].contains("microphone");
    // Broadcast ucu yalnızca birisi onu seçerse çalar, gerçek çıkışı susturmaya yetmez.
    let has_virtual_out = (0..names.len()).any(|i| !is_mic(&names[i]) && !mic_tail(i) && is_virtual(&low[i]) && !low[i].contains("broadcast"));
    let best_mic = (0..names.len()).filter(|&i| is_mic(&names[i])).min_by_key(|&i| {
        // Zincirin sonundaki en temiz olan önce.
        if low[i].contains("broadcast") { 0 } else if is_virtual(&low[i]) { 1 } else { 2 }
    });
    let any_virtual_mic = (0..names.len()).any(|i| is_mic(&names[i]) && is_virtual(&low[i]));
    (0..names.len())
        .map(|i| {
            let on = if is_mic(&names[i]) {
                !any_virtual_mic || Some(i) == best_mic
            } else {
                !mic_tail(i) && (is_virtual(&low[i]) || !has_virtual_out)
            };
            Mix { on, volume: 1.0 }
        })
        .collect()
}

/// Kullanıcının kanal seçimleri, kanal adına göre hatırlanır.
#[derive(Default, Serialize, Deserialize)]
pub struct Prefs(BTreeMap<String, Mix>);

/// Kanal adları dosyalarda dile göre değişmez; eski sürüm Türkçe önek yazıyordu.
pub fn canon(name: &str) -> String {
    match (name.strip_prefix("Mikrofon: "), name.strip_prefix("Çıkış: ")) {
        (Some(n), _) => format!("Microphone: {n}"),
        (_, Some(n)) => format!("Output: {n}"),
        _ => name.into(),
    }
}

impl Prefs {
    pub fn load(path: &Path) -> Self {
        let p: Self = std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        Self(p.0.into_iter().map(|(n, m)| (canon(&n), m)).collect())
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        Ok(std::fs::write(path, toml::to_string(self)?)?)
    }
    pub fn set(&mut self, name: &str, mix: Mix) {
        self.0.insert(name.into(), mix);
    }
    pub fn apply(&self, names: &[String]) -> Vec<Mix> {
        default_mix(names).into_iter().zip(names).map(|(d, n)| self.0.get(n).copied().unwrap_or(d)).collect()
    }
}

fn aac() -> Result<&'static str> {
    ["fdkaacenc", "avenc_aac", "mfaacenc", "atenc", "voaacenc"]
        .into_iter()
        .find(|e| gst::ElementFactory::find(e).is_some())
        .context(tr("AAC sıkıştırıcısı bulunamadı", "No AAC encoder found"))
}

/// Kuyruklar dosyadaki kanallar arası farkı karşılayacak kadar uzun.
pub const QUEUE: &str = "queue max-size-buffers=0 max-size-bytes=0 max-size-time=3000000000";

/// Açık kanalları MP4'e yazar; video yeniden sıkıştırılmaz. `separate`: her kanal ayrı ses izi.
pub fn export(
    path: &Path,
    out: &Path,
    mix: &[Mix],
    separate: bool,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<()> {
    let info = probe(path)?;
    let aac = aac()?;
    let on: Vec<usize> = (0..info.tracks.len()).filter(|&i| mix.get(i).is_some_and(|m| m.on)).collect();
    if on.is_empty() && info.video.is_none() {
        bail_tr!("Açık ses kanalı yok", "No audio track is on");
    }
    let mut text = String::from("filesrc name=in ! matroskademux name=d mp4mux name=mux faststart=true ! filesink name=out ");
    if let Some(codec) = info.video {
        text += &format!("d.video_0 ! {QUEUE} ! {codec}parse ! mux. ");
    }
    let enc = format!("audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=2 ! {aac} bitrate=192000 ! aacparse ! {QUEUE} ! mux. ");
    for &i in &on {
        text += &format!("d.audio_{i} ! {QUEUE} ! opusdec ! audioconvert ! volume volume={} ! ", mix[i].volume);
        text += if separate { &enc } else { "mix. " };
    }
    if !separate && !on.is_empty() {
        text += &format!("audiomixer name=mix ! {enc}");
    }

    let part = out.with_extension("part");
    let result = (|| {
        let p = Running(launch(&text)?);
        set_location(&p.0, "in", path)?;
        set_location(&p.0, "out", &part)?;
        let bus = p.0.bus().unwrap();
        let _ = p.0.set_state(gst::State::Playing);
        loop {
            if let Some(m) = bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(100),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            ) {
                if m.type_() == gst::MessageType::Eos {
                    return Ok(());
                }
                bail!(describe(&m));
            }
            if cancel.load(Ordering::Relaxed) {
                bail_tr!("İptal edildi", "Canceled");
            }
            if let Some(pos) = p.0.query_position::<gst::ClockTime>() {
                progress((pos.nseconds() as f32 / info.duration.nseconds().max(1) as f32).min(1.0));
            }
        }
    })();
    match result {
        Ok(()) => Ok(std::fs::rename(&part, out)?),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn run(text: &str, files: &[(&str, &Path)]) -> Vec<f64> {
        let p = Running(launch(text).unwrap());
        for (n, f) in files {
            set_location(&p.0, n, f).unwrap();
        }
        p.0.set_state(gst::State::Playing).unwrap();
        let mut peaks = vec![];
        for m in p.0.bus().unwrap().iter_timed(gst::ClockTime::from_seconds(20)) {
            match m.view() {
                gst::MessageView::Eos(_) => return peaks,
                gst::MessageView::Error(_) => panic!("{}", describe(&m)),
                gst::MessageView::Element(e) => {
                    if let Some(s) = e.structure().filter(|s| s.name() == "level") {
                        peaks.push(s.get::<gst::glib::ValueArray>("rms").unwrap()[0].get::<f64>().unwrap());
                    }
                }
                _ => {}
            }
        }
        panic!("bitmedi");
    }

    /// Video + üç ses: -14 dB, -34 dB ve -20 dB.
    pub fn sample(path: &Path) {
        let mut t = String::from(
            "matroskamux name=m ! filesink name=out \
             videotestsrc num-buffers=60 ! video/x-raw,width=320,height=240,framerate=30/1 ! openh264enc ! h264parse ! m.video_0 ",
        );
        for (i, v) in [0.28, 0.028, 0.14].iter().enumerate() {
            t += &format!(
                "audiotestsrc num-buffers=94 samplesperbuffer=1024 freq={} volume={v} ! audio/x-raw,rate=48000,channels=2 \
                 ! opusenc ! taginject tags=\"title=\\\"Output: {i}\\\"\" scope=stream ! m.audio_{i} ",
                400 * (i + 1)
            );
        }
        run(&t, &[("out", path)]);
    }

    #[test]
    fn export_keeps_only_open_tracks_at_their_volume() {
        gst::init().unwrap();
        let dir = std::env::temp_dir().join(format!("altf10-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, out) = (dir.join("a.mkv"), dir.join("b.mp4"));
        sample(&src);
        let info = probe(&src).unwrap();
        assert_eq!((canon("Mikrofon: A"), canon("Çıkış: A"), canon("Output: A")), ("Microphone: A".into(), "Output: A".into(), "Output: A".to_string()));
        assert_eq!(info.tracks, ["Output: 0", "Output: 1", "Output: 2"]);
        assert_eq!(info.video, Some("h264"));
        assert!((1.9..2.2).contains(&info.duration.seconds_f32()));

        let measure = |track: usize| {
            let v = run(
                &format!("filesrc name=in ! qtdemux name=d d.audio_{track} ! queue ! avdec_aac ! audioconvert ! level interval=200000000 ! fakesink"),
                &[("in", &out)],
            );
            v[v.len() / 2]
        };
        let count = || std::fs::read(&out).unwrap().windows(4).filter(|w| w == b"mp4a").count();
        let m = |on, volume| Mix { on, volume };
        let go = AtomicBool::new(false);

        // Yalnız kısık kanal açık: yüksek sesli olanlar sızmamalı.
        export(&src, &out, &[m(false, 1.0), m(true, 1.0), m(false, 1.0)], false, &go, |_| {}).unwrap();
        assert!((measure(0) + 34.0).abs() < 1.5, "{}", measure(0));
        assert_eq!(count(), 1);
        // Yarı ses 6 dB düşürür; ayrı izlerde her kanal kendi yerinde.
        export(&src, &out, &[m(true, 0.5), m(false, 1.0), m(true, 1.0)], true, &go, |_| {}).unwrap();
        assert!((measure(0) + 20.0).abs() < 1.5 && (measure(1) + 20.0).abs() < 1.5);
        assert_eq!(count(), 2);
        // Hepsi kapalıysa sessiz video çıkar.
        export(&src, &out, &[m(false, 1.0); 3], false, &go, |_| {}).unwrap();
        assert_eq!(count(), 0);
        go.store(true, Ordering::Relaxed);
        assert!(!dir.join("b.part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn duplicates_start_muted() {
        let names: Vec<String> = [
            ("Output: SteelSeries Sonar - Gaming", true),
            ("Output: LS24AG32x (NVIDIA High Definition Audio)", false),
            ("Output: Speakers (NVIDIA Broadcast)", true),
            ("Output: Kulaklıklar (2- SteelSeries Arctis Nova 5)", false),
            ("Output: SteelSeries Sonar - Chat", true),
            ("Output: SteelSeries Sonar - Microphone", false),
            ("Microphone: SteelSeries Sonar - Microphone", false),
            ("Microphone: Kulaklık (2- SteelSeries Arctis Nova 5)", false),
            ("Microphone: Mikrofon (NVIDIA Broadcast)", true),
        ]
        .iter()
        .map(|(n, on)| format!("{n}{}", if *on { "\u{0}" } else { "" }))
        .collect();
        for (n, m) in names.iter().zip(default_mix(&names)) {
            assert_eq!(m.on, n.ends_with('\u{0}'), "{n}");
        }
        // Sanal aygıtı olmayan bilgisayarda hiçbir şey kapanmaz.
        let plain = ["Output: Hoparlör".to_string(), "Microphone: Webcam".into(), "Microphone: USB".into()];
        assert!(default_mix(&plain).iter().all(|m| m.on));
    }
}
