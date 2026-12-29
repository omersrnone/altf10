//! Klibi oynatır: bütün ses kanalları aynı anda çözülür, her biri anında açılıp kapanır.
use crate::{
    lang::tr, error_tr,
    clip::{self, Info, Mix, QUEUE, Running},
    clipboard,
};
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

/// BGRA kare.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct Player {
    pipeline: Running,
    pub info: Info,
    frame: Arc<Mutex<Option<Frame>>>,
    pub playing: bool,
}

impl Player {
    /// `on_frame` her yeni karede, GStreamer iş parçacığından çağrılır.
    pub fn open(
        path: &Path,
        mix: impl FnOnce(&[String]) -> Vec<Mix>,
        on_frame: impl Fn() + Clone + Send + Sync + 'static,
    ) -> Result<(Self, Vec<Mix>)> {
        let info = clip::probe(path)?;
        let mix = mix(&info.tracks);
        let mut text = String::from("filesrc name=in ! matroskademux name=d ");
        if info.video.is_some() {
            let convert = to_bgra("");
            text += &format!(
                "d.video_0 ! {QUEUE} ! decodebin ! {convert} ! queue max-size-buffers=2 ! appsink name=video max-buffers=1 drop=true "
            );
        }
        for (i, m) in mix.iter().enumerate() {
            text += &format!(
                "d.audio_{i} ! {QUEUE} ! opusdec ! audioconvert ! volume name=vol{i} volume={} mute={} ! mix. ",
                m.volume, !m.on
            );
        }
        if !mix.is_empty() {
            text += "audiomixer name=mix ! audioconvert ! audioresample ! autoaudiosink";
        }
        let pipeline = Running(clip::launch(&text)?);
        clip::set_location(&pipeline.0, "in", path)?;

        let frame = Arc::new(Mutex::new(None));
        if let Some(v) = pipeline.0.by_name("video") {
            let (a, b) = (frame.clone(), frame.clone());
            let on_preroll = on_frame.clone();
            v.downcast::<AppSink>().unwrap().set_callbacks(
                AppSinkCallbacks::builder()
                    .new_preroll(move |s| {
                        let r = store(&a, s.pull_preroll());
                        on_preroll();
                        r
                    })
                    .new_sample(move |s| {
                        let r = store(&b, s.pull_sample());
                        on_frame();
                        r
                    })
                    .build(),
            );
        }
        clip::preroll(&pipeline.0)?;
        Ok((Self { pipeline, info, frame, playing: false }, mix))
    }

    pub fn set_mix(&self, track: usize, mix: Mix) {
        if let Some(v) = self.pipeline.0.by_name(&format!("vol{track}")) {
            v.set_property("mute", !mix.on);
            v.set_property("volume", mix.volume as f64);
        }
    }

    pub fn play(&mut self, on: bool) {
        if on && self.position() + gst::ClockTime::from_mseconds(100) >= self.info.duration {
            self.seek(gst::ClockTime::ZERO);
        }
        self.playing = on;
        let _ = self.pipeline.0.set_state(if on { gst::State::Playing } else { gst::State::Paused });
    }

    pub fn seek(&self, to: gst::ClockTime) {
        let _ = self.pipeline.0.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, to.min(self.info.duration));
    }

    pub fn position(&self) -> gst::ClockTime {
        self.pipeline.0.query_position().unwrap_or(gst::ClockTime::ZERO)
    }

    /// Son çağrıdan beri yeni kare geldiyse onu verir.
    pub fn take_frame(&self) -> Option<Frame> {
        self.frame.lock().unwrap().take()
    }

    /// Klip bittiyse duraklatır, oynatma hatası varsa döndürür.
    pub fn poll(&mut self) -> Option<String> {
        let bus = self.pipeline.0.bus().unwrap();
        while let Some(m) = bus.pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error]) {
            self.play(false);
            if m.type_() == gst::MessageType::Error {
                return Some(crate::capture::describe(&m));
            }
        }
        None
    }
}

/// Çözülmüş kareyi BGRA'ya çevirir; Windows'ta bunu ekran kartı yapar. `size`: ",width=…,height=…" veya boş.
fn to_bgra(size: &str) -> String {
    if gst::ElementFactory::find("d3d11convert").is_some() {
        format!("d3d11upload ! d3d11convert ! video/x-raw(memory:D3D11Memory),format=BGRA{size} ! d3d11download")
    } else {
        format!("videoconvertscale ! video/x-raw,format=BGRA{size}")
    }
}

/// `cover` ile aynı; sonucu `saved` dosyasında saklar, varsa oradan okur: süre (8 bayt) + kare (PNG, BGRA sırasında).
pub fn saved_cover(path: &Path, saved: &Path) -> Result<(u64, Option<Frame>)> {
    if let Some((ms, png)) = std::fs::read(saved).ok().as_deref().and_then(|b| b.split_first_chunk::<8>()) {
        let ms = u64::from_le_bytes(*ms);
        if png.is_empty() {
            return Ok((ms, None));
        }
        if let Ok(i) = clipboard::unpng(png) {
            return Ok((ms, Some(Frame { width: i.width(), height: i.height(), data: i.into_raw() })));
        }
    }
    let (ms, frame) = cover(path)?;
    let mut out = ms.to_le_bytes().to_vec();
    if let Some(f) = &frame {
        out.extend(clipboard::png(&image::RgbaImage::from_raw(f.width, f.height, f.data.clone()).context(tr("Kare bozuk", "Broken frame"))?)?);
    }
    // Saklanamazsa da liste resmi gösterir.
    if let Err(e) = saved.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(saved, out)) {
        error_tr!("Küçük resim saklanamadı: {e}", "Could not store the thumbnail: {e}");
    }
    Ok((ms, frame))
}

/// Listede görünen küçük resim ve süre (ms). Sadece ses klibinde resim yoktur.
pub fn cover(path: &Path) -> Result<(u64, Option<Frame>)> {
    let info = clip::probe(path)?;
    let ms = info.duration.mseconds();
    if info.video.is_none() {
        return Ok((ms, None));
    }
    let p = Running(clip::launch(&format!(
        "filesrc name=in ! matroskademux name=d d.video_0 ! {QUEUE} ! decodebin ! {} ! appsink name=video sync=false",
        to_bgra(",width=192,height=108,pixel-aspect-ratio=1/1")
    ))?);
    clip::set_location(&p.0, "in", path)?;
    clip::preroll(&p.0)?;
    // Kaydet tuşuna olayın hemen ardından basılır; sona yakın kare klibi en iyi anlatır.
    p.0.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, info.duration * 4 / 5)?;
    let sink = p.0.by_name("video").unwrap().downcast::<AppSink>().unwrap();
    Ok((ms, sink.try_pull_preroll(gst::ClockTime::from_seconds(5)).as_ref().and_then(frame)))
}

fn store(slot: &Mutex<Option<Frame>>, sample: Result<gst::Sample, gst::glib::BoolError>) -> Result<gst::FlowSuccess, gst::FlowError> {
    if let Some(f) = frame(&sample.map_err(|_| gst::FlowError::Eos)?) {
        *slot.lock().unwrap() = Some(f);
    }
    Ok(gst::FlowSuccess::Ok)
}

fn frame(sample: &gst::Sample) -> Option<Frame> {
    let s = sample.caps()?.structure(0)?;
    let (w, h) = (s.get::<i32>("width").ok()? as usize, s.get::<i32>("height").ok()? as usize);
    let map = sample.buffer()?.map_readable().ok()?;
    // Ekran kartından inen satırların sonunda boşluk olabilir.
    let stride = sample
        .buffer()
        .and_then(|b| b.meta::<gstreamer_video::VideoMeta>())
        .map_or(map.len() / h, |m| m.stride()[0] as usize);
    let data = if stride == w * 4 {
        map[..w * h * 4].to_vec()
    } else {
        map.chunks(stride).take(h).flat_map(|row| &row[..w * 4]).copied().collect()
    };
    Some(Frame { width: w as u32, height: h as u32, data })
}
