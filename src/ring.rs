//! Sıkıştırılmış paketlerin son N dakikasını parçalar halinde tutar.
use crate::{error_tr, info_tr};
use gstreamer::Caps;
use std::{borrow::Cow, collections::VecDeque, io, path::PathBuf, sync::Arc};

pub const SEC: u64 = 1_000_000_000;

#[derive(Clone, Copy)]
pub struct Packet {
    pub pts: u64,
    pub dur: u64,
    off: u32,
    len: u32,
    pub track: u16,
    pub key: bool,
}

enum Data {
    Ram(Vec<u8>),
    Disk(PathBuf),
}

pub struct Chunk {
    pub packets: Vec<Packet>,
    data: Data,
}

impl Chunk {
    pub fn read(&self) -> io::Result<Cow<'_, [u8]>> {
        Ok(match &self.data {
            Data::Ram(v) => Cow::Borrowed(v),
            Data::Disk(p) => Cow::Owned(std::fs::read(p)?),
        })
    }
    fn start(&self) -> u64 {
        self.packets[0].pts
    }
}

impl Packet {
    pub fn bytes<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        &data[self.off as usize..][..self.len as usize]
    }
}

// Dosya, parçayı kullanan son kişi (tampon veya süren bir kayıt) bırakınca silinir.
impl Drop for Chunk {
    fn drop(&mut self) {
        if let Data::Disk(p) = &self.data {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[derive(Clone)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub caps: Option<Caps>,
}

pub struct Ring {
    pub tracks: Vec<Track>,
    /// true ise 0. kanal videodur ve kayıtlar onun anahtar karesinden başlar.
    video: bool,
    keep: u64,
    dir: Option<PathBuf>,
    seq: u64,
    newest: u64,
    packets: Vec<Packet>,
    data: Vec<u8>,
    chunks: VecDeque<Arc<Chunk>>,
}

pub struct Snapshot {
    pub tracks: Vec<Track>,
    pub chunks: Vec<Arc<Chunk>>,
    pub start: u64,
}

impl Ring {
    pub fn new(video: bool, keep: u64, dir: Option<PathBuf>) -> Self {
        Self {
            tracks: vec![],
            video,
            keep,
            dir,
            seq: 0,
            newest: 0,
            packets: vec![],
            data: vec![],
            chunks: VecDeque::new(),
        }
    }

    /// Yakalama yeniden başlasa da aynı cihaz aynı kanala yazar.
    pub fn track(&mut self, id: &str, name: &str) -> usize {
        self.tracks.iter().position(|t| t.id == id).unwrap_or_else(|| {
            self.tracks.push(Track { id: id.into(), name: name.into(), caps: None });
            self.tracks.len() - 1
        })
    }

    pub fn set_caps(&mut self, track: usize, caps: &Caps) {
        let old = &mut self.tracks[track].caps;
        if old.as_ref() == Some(caps) {
            return;
        }
        let changed = old.replace(caps.clone()).is_some();
        if changed && self.video && track == 0 {
            // Eski kareler yeni başlıkla çözülemez.
            info_tr!("Video biçimi değişti, tampon sıfırlandı", "Video format changed, buffer cleared");
            self.packets.clear();
            self.data.clear();
            self.chunks.clear();
        }
    }

    pub fn push(&mut self, track: usize, key: bool, pts: u64, dur: u64, bytes: &[u8]) {
        if let Some(first) = self.packets.first() {
            let span = pts.saturating_sub(first.pts);
            let cut = if self.video { track == 0 && key && span >= SEC } else { span >= 2 * SEC };
            // Video durursa (kilit ekranı gibi) sesler yine de parçalanıp eskisin.
            if cut || span >= 10 * SEC {
                self.seal();
            }
        }
        self.packets.push(Packet {
            pts,
            dur,
            off: self.data.len() as u32,
            len: bytes.len() as u32,
            track: track as u16,
            key,
        });
        self.data.extend_from_slice(bytes);
        self.newest = self.newest.max(pts + dur);
    }

    fn seal(&mut self) {
        if self.packets.is_empty() {
            return;
        }
        let mut packets = std::mem::take(&mut self.packets);
        packets.shrink_to_fit();
        // Sonraki parça da benzer boyda olur, baştan yer ayırmak kopyalamayı önler.
        let next = Vec::with_capacity(self.data.len());
        let mut bytes = std::mem::replace(&mut self.data, next);
        let data = match &self.dir {
            None => {
                bytes.shrink_to_fit();
                Data::Ram(bytes)
            }
            Some(dir) => {
                let path = dir.join(format!("{:08}.chunk", self.seq));
                self.seq += 1;
                if let Err(e) = std::fs::write(&path, &bytes) {
                    error_tr!("Tampon diske yazılamadı, bu parça kayboldu: {e}", "Could not write the buffer to disk, this part is lost: {e}");
                    let _ = std::fs::remove_file(&path);
                    return;
                }
                Data::Disk(path)
            }
        };
        self.chunks.push_back(Arc::new(Chunk { packets, data }));
        let limit = self.newest.saturating_sub(self.keep);
        while self.chunks.get(1).is_some_and(|c| c.start() <= limit) {
            self.chunks.pop_front();
        }
    }

    /// Yakalamayı bekletmez: sadece parçaların referanslarını alır.
    pub fn snapshot(&mut self) -> Option<Snapshot> {
        self.seal();
        let chunks: Vec<_> = self.chunks.iter().cloned().collect();
        let target = self.newest.saturating_sub(self.keep);
        let all = || chunks.iter().flat_map(|c| &c.packets);
        let start = if self.video {
            let keys = || all().filter(|p| p.track == 0 && p.key).map(|p| p.pts);
            keys().filter(|&p| p <= target).max().or_else(|| keys().min())?
        } else {
            all().map(|p| p.pts).filter(|&p| p >= target).min()?
        };
        Some(Snapshot { tracks: self.tracks.clone(), chunks, start })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0. kanal: 2 saniyede bir anahtar kareli video, 1. kanal: ses.
    fn fill(ring: &mut Ring, secs: u64) {
        ring.track("v", "v");
        ring.track("a", "a");
        for i in 0..secs * 10 {
            let pts = i * SEC / 10;
            ring.push(0, i % 20 == 0, pts, SEC / 10, &i.to_le_bytes());
            ring.push(1, true, pts, SEC / 10, &[7; 3]);
        }
    }

    #[test]
    fn keeps_last_window_and_starts_on_keyframe() {
        let mut r = Ring::new(true, 10 * SEC, None);
        fill(&mut r, 61);
        let s = r.snapshot().unwrap();
        assert_eq!(s.start, 50 * SEC);
        assert!(s.chunks.len() <= 7, "eski parçalar atılmalı: {}", s.chunks.len());
        let chunk = s.chunks.iter().find(|c| c.packets.iter().any(|p| p.pts == s.start)).unwrap();
        let p = chunk.packets.iter().find(|p| p.pts == s.start && p.track == 0).unwrap();
        assert!(p.key);
        assert_eq!(p.bytes(&chunk.read().unwrap()), 500u64.to_le_bytes());
    }

    #[test]
    fn short_buffer_and_audio_only() {
        let mut r = Ring::new(true, 300 * SEC, None);
        assert!(r.snapshot().is_none());
        fill(&mut r, 5);
        assert_eq!(r.snapshot().unwrap().start, 0);

        let mut r = Ring::new(false, 10 * SEC, None);
        fill(&mut r, 61);
        assert_eq!(r.snapshot().unwrap().start, 51 * SEC);
    }

    #[test]
    fn disk_files_live_as_long_as_a_snapshot_needs_them() {
        let dir = std::env::temp_dir().join(format!("altf10-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let count = || std::fs::read_dir(&dir).unwrap().count();
        let mut r = Ring::new(true, 4 * SEC, Some(dir.clone()));
        fill(&mut r, 20);
        let s = r.snapshot().unwrap();
        let held = s.chunks.len();
        assert_eq!(count(), held);
        drop(r);
        assert_eq!(count(), held);
        assert!(s.chunks.iter().all(|c| !c.read().unwrap().is_empty()));
        drop(s);
        assert_eq!(count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
