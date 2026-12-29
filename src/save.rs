//! Tampondaki paketleri yeniden sıkıştırmadan MKV'ye yazar.
use crate::{
    lang::tr, tf, bail_tr,
    capture::describe,
    ring::{SEC, Snapshot},
};
use anyhow::{Context, Result, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_QUEUED: u64 = 64 << 20;

/// Bir ses kanalı bundan uzun susarsa (cihaz geç açıldı, çıkarıldı) araya sessiz paket yazılır.
/// Yoksa oynatıcılar o kanaldan veri beklerken kilitlenir. clip::QUEUE bundan uzun olmalı.
const GAP: u64 = 2 * SEC;
const SILENCE: [u8; 3] = [0xFC, 0xFF, 0xFE];

pub fn save(snap: Snapshot, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| tf!("{} açılamadı", "Could not open {}", dir.display()))?;
    let stamp = gst::glib::DateTime::now_local()?.format("%Y-%m-%d_%H-%M-%S")?;
    let mut path = dir.join(format!("{stamp}.mkv"));
    for n in 2.. {
        if !path.exists() {
            break;
        }
        path = dir.join(format!("{stamp}_{n}.mkv"));
    }
    let part = path.with_extension("part");
    if let Err(e) = write(snap, &part) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &path)?;
    Ok(path)
}

fn write(snap: Snapshot, path: &Path) -> Result<()> {
    let pipeline = gst::Pipeline::new();
    let mux = gst::ElementFactory::make("matroskamux").property("writing-app", "altf10").build()?;
    let file = gst::ElementFactory::make("filesink")
        .property("location", path.to_str().context(tr("Dosya yolu UTF-8 değil", "The file path is not UTF-8"))?)
        .build()?;
    pipeline.add_many([&mux, &file])?;
    mux.link(&file)?;

    // Hiç paketi olmayan kanal dosyaya eklenmez, yoksa mux onu bekler.
    let mut used = vec![false; snap.tracks.len()];
    for p in snap.chunks.iter().flat_map(|c| &c.packets).filter(|p| p.pts >= snap.start) {
        used[p.track as usize] = true;
    }
    let mut srcs: Vec<Option<AppSrc>> = vec![];
    for (track, &used) in snap.tracks.iter().zip(&used) {
        let (Some(caps), true) = (&track.caps, used) else {
            srcs.push(None);
            continue;
        };
        let src = AppSrc::builder().caps(caps).format(gst::Format::Time).max_bytes(0).build();
        let tags = gst::ElementFactory::make("taginject")
            .property("tags", format!("title=\"{}\"", track.name.replace(['"', '\\'], "'")))
            .property_from_str("scope", "stream")
            .build()?;
        pipeline.add_many([src.upcast_ref(), &tags])?;
        src.link(&tags)?;
        let pad = if caps.structure(0).is_some_and(|s| s.name().starts_with("video/")) { "video_%u" } else { "audio_%u" };
        tags.link_pads(Some("src"), &mux, Some(pad))?;
        srcs.push(Some(src));
    }

    let result = feed(&pipeline, &snap, &srcs);
    let _ = pipeline.set_state(gst::State::Null);
    result
}

fn feed(pipeline: &gst::Pipeline, snap: &Snapshot, srcs: &[Option<AppSrc>]) -> Result<()> {
    let bus = pipeline.bus().unwrap();
    pipeline.set_state(gst::State::Playing)?;
    let push = |src: &AppSrc, data: Vec<u8>, pts: u64, dur: u64, key: bool| {
        let mut buf = gst::Buffer::from_slice(data);
        let b = buf.get_mut().unwrap();
        b.set_pts(gst::ClockTime::from_nseconds(pts));
        b.set_duration(gst::ClockTime::from_nseconds(dur));
        if !key {
            b.set_flags(gst::BufferFlags::DELTA_UNIT);
        }
        // Hata varsa asıl nedeni aşağıda bus'tan okunur.
        let _ = src.push_buffer(buf);
    };
    // Kanalın nereye kadar yazıldığı; video için boşluk doldurulmaz.
    let is_audio = |s: &AppSrc| s.caps().is_some_and(|c| c.structure(0).is_some_and(|s| s.name().starts_with("audio/")));
    let mut audio: Vec<_> = srcs.iter().map(|s| s.as_ref().filter(|s| is_audio(s)).map(|s| (s, 0u64))).collect();
    for chunk in &snap.chunks {
        let data = chunk.read().context(tr("Tampon parçası okunamadı", "Could not read part of the buffer"))?;
        for p in chunk.packets.iter().filter(|p| p.pts >= snap.start) {
            let i = p.track as usize;
            let Some(src) = &srcs[i] else { continue };
            let pts = p.pts - snap.start;
            for (src, end) in audio.iter_mut().flatten() {
                while *end + GAP <= pts {
                    push(src, SILENCE.to_vec(), *end, SEC / 50, true);
                    *end += GAP;
                }
            }
            push(src, p.bytes(&data).to_vec(), pts, p.dur, p.key);
            if let Some((_, end)) = &mut audio[i] {
                *end = (*end).max(pts + p.dur);
            }
        }
        // Uzun disk kayıtları RAM'e yığılmasın. Mux ilerlemek için daha çok veri
        // isteyebilir, o yüzden en fazla 1 saniye beklenir.
        let wait = Instant::now();
        while srcs.iter().flatten().map(|s| s.current_level_bytes()).sum::<u64>() > MAX_QUEUED
            && wait.elapsed() < Duration::from_secs(1)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(e) = bus.pop_filtered(&[gst::MessageType::Error]) {
            bail!(describe(&e));
        }
    }
    for src in srcs.iter().flatten() {
        let _ = src.end_of_stream();
    }
    match bus.timed_pop_filtered(gst::ClockTime::from_seconds(120), &[gst::MessageType::Eos, gst::MessageType::Error]) {
        Some(m) if m.type_() == gst::MessageType::Eos => Ok(()),
        Some(m) => bail!(describe(&m)),
        None => bail_tr!("Dosya 2 dakikada tamamlanamadı", "The file was not finished in 2 minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::Ring;

    /// Geç açılan ve erken susan kanal klibi kilitlememeli.
    #[test]
    fn clip_with_silent_gaps_still_opens() {
        gst::init().unwrap();
        let caps = "audio/x-opus,rate=48000,channels=2,channel-mapping-family=0,stream-count=1,coupled-count=1";
        let caps: gst::Caps = caps.parse().unwrap();
        let dir = std::env::temp_dir().join(format!("altf10-gap-{}", std::process::id()));
        // İkinci kanalın sesi yalnızca bu saniyede var.
        for at in [1.4, 2.5, 8.0] {
            let at = (at * SEC as f64) as u64;
            let mut ring = Ring::new(false, 60 * SEC, None);
            for t in 0..2 {
                ring.track(&t.to_string(), &format!("Output: {t}"));
                ring.set_caps(t, &caps);
            }
            for i in 0..1000u64 {
                let pts = i * SEC / 50;
                ring.push(0, true, pts, SEC / 50, &SILENCE);
                if (at..at + SEC).contains(&pts) {
                    ring.push(1, true, pts, SEC / 50, &SILENCE);
                }
            }
            let path = save(ring.snapshot().unwrap(), &dir).unwrap();
            let (mut player, _) = crate::player::Player::open(&path, crate::clip::default_mix, || {}).unwrap();
            assert_eq!(player.info.tracks.len(), 2);
            // İkinci kanal sustuktan sonra da oynatma ilerlemeli.
            player.seek(gst::ClockTime::from_seconds(14));
            player.play(true);
            std::thread::sleep(Duration::from_millis(1500));
            assert!(player.position() > gst::ClockTime::from_seconds(15), "{}", player.position());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Her kayıtta bütün kanalların bütün paketleri dosyada olmalı.
    #[test]
    fn every_track_and_packet_is_written() {
        gst::init().unwrap();
        let caps = "audio/x-opus,rate=48000,channels=2,channel-mapping-family=0,stream-count=1,coupled-count=1";
        let caps: gst::Caps = caps.parse().unwrap();
        let dir = std::env::temp_dir().join(format!("altf10-save-{}", std::process::id()));
        let mut ring = Ring::new(false, 60 * SEC, None);
        const TRACKS: usize = 10;
        const PACKETS: usize = 200;
        for t in 0..TRACKS {
            ring.track(&t.to_string(), &format!("Output {t}"));
            ring.set_caps(t, &caps);
        }
        for i in 0..PACKETS {
            for t in 0..TRACKS {
                let mark = format!("paket-{t}:{i}");
                ring.push(t, true, i as u64 * SEC * 6 / 100, SEC * 6 / 100, mark.as_bytes());
            }
        }
        for round in 0..150 {
            let path = save(ring.snapshot().unwrap(), &dir).unwrap();
            let file = std::fs::read(&path).unwrap();
            let count = |needle: &[u8]| file.windows(needle.len()).filter(|w| *w == needle).count();
            assert_eq!(count(b"A_OPUS"), TRACKS, "tur {round}: eksik kanal");
            assert_eq!(count(b"paket-"), TRACKS * PACKETS, "tur {round}: eksik paket");
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
