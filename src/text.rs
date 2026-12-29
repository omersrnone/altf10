//! Klipteki konuşmaları klibin yanına .txt olarak yazar ve onlarda arar.
use crate::{
    lang::tr, tf, bail_tr,
    capture::describe,
    clip::{self, Mix, Running},
    config::Config,
};
use anyhow::{Context, Result, bail, ensure};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

const MODEL: &str = "ggml-large-v3-turbo-q5_0.bin";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
const MODEL_SHA: &str = "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2";
const BIN_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const BIN_SHA: &str = "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b";

/// Durdurma isteğine ve sıraya bu aralıkla bakılır.
const POLL: Duration = Duration::from_millis(200);

const RATE: usize = 16_000;
/// Bundan sessiz yerde konuşma yoktur (yaklaşık -46 dBFS).
const SILENCE: u16 = 164;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub ms: u64,
    pub track: String,
    pub text: String,
}

pub fn txt_path(clip: &Path) -> PathBuf {
    clip.with_extension("txt")
}

pub fn stamp(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

fn format_line(l: &Line) -> String {
    format!("[{}.{:03}] {} | {}\n", stamp(l.ms), l.ms % 1000, l.track.replace('|', "/"), l.text)
}

fn parse_line(s: &str) -> Option<Line> {
    let (time, rest) = s.strip_prefix('[')?.split_once("] ")?;
    let (track, text) = rest.split_once(" | ")?;
    let (time, milli) = time.split_once('.')?;
    let secs = time.split(':').try_fold(0u64, |a, p| Some(a * 60 + p.parse::<u64>().ok()?))?;
    Some(Line { ms: secs * 1000 + milli.parse::<u64>().ok()?, track: clip::canon(track), text: text.into() })
}

/// None: henüz yazıya dökülmedi. Boş liste: konuşma bulunamadı.
pub fn read(clip: &Path) -> Option<Vec<Line>> {
    Some(fs::read_to_string(txt_path(clip)).ok()?.lines().filter_map(parse_line).collect())
}

/// "Şarkı", "SARKI" ve "sarkı" aynı sayılır.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| {
            Some(match c {
                'ı' | 'î' => 'i',
                'ş' => 's',
                'ğ' => 'g',
                'ü' | 'û' => 'u',
                'ö' => 'o',
                'ç' => 'c',
                'â' => 'a',
                // 'İ' küçülünce ardında kalan ayrı nokta.
                '\u{307}' => return None,
                c => c,
            })
        })
        .collect()
}

/// Bütün kelimeler satırda geçmeli; kelime ortası da eşleşir, ekler sorun olmaz.
pub fn matches(line: &str, folded_query: &str) -> bool {
    let line = fold(line);
    folded_query.split_whitespace().all(|w| line.contains(w))
}

pub fn dir(cfg: &Config) -> PathBuf {
    cfg.base.join("whisper")
}

fn program(cfg: &Config) -> Option<PathBuf> {
    let name = if cfg!(windows) { "whisper-cli.exe" } else { "whisper-cli" };
    let own = dir(cfg).join("bin/Release").join(name);
    if own.exists() {
        return Some(own);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.exists())
}

pub fn ready(cfg: &Config) -> bool {
    program(cfg).is_some() && dir(cfg).join(MODEL).exists()
}

/// Şu an bir klip yazıya dökülüyor mu (kayıt süreci de başlatmış olabilir).
pub fn busy(cfg: &Config) -> bool {
    fs::File::open(dir(cfg).join("lock")).is_ok_and(|f| f.try_lock().is_err())
}

fn progress_path(cfg: &Config) -> PathBuf {
    dir(cfg).join("progress.txt")
}

fn set_progress(cfg: &Config, clip: &Path, percent: u8) {
    let _ = fs::write(progress_path(cfg), format!("{percent}\n{}", clip.display()));
}

/// Şu an yazıya dökülen klip ve yüzdesi; işi hangi süreç başlatmış olursa olsun.
pub fn progress(cfg: &Config) -> Option<(PathBuf, u8)> {
    let text = fs::read_to_string(progress_path(cfg)).ok()?;
    let (percent, clip) = text.split_once('\n')?;
    let percent = percent.parse().ok()?;
    busy(cfg).then(|| (clip.into(), percent))
}

/// İçinde yolu yazan klibin işi durur; işi yapan süreç dosyayı görünce siler.
fn stop_path(cfg: &Config) -> PathBuf {
    dir(cfg).join("stop.txt")
}

pub fn request_stop(cfg: &Config, clip: &Path) -> std::io::Result<()> {
    fs::write(stop_path(cfg), clip.display().to_string())
}

/// Bu klip için durdurma istendiyse isteği siler ve true döner.
pub fn take_stop(cfg: &Config, clip: &Path) -> bool {
    fs::read_to_string(stop_path(cfg)).is_ok_and(|p| Path::new(&p) == clip) && fs::remove_file(stop_path(cfg)).is_ok()
}

/// Arka arkaya kaydedilen klipler sırayla işlenir. None: sırası gelmeden durduruldu.
pub fn wait_turn(cfg: &Config, clip: &Path) -> Result<Option<fs::File>> {
    let lock = fs::File::create(dir(cfg).join("lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(fs::TryLockError::WouldBlock) if take_stop(cfg, clip) => return Ok(None),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(POLL),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

fn parse_progress(line: &str) -> Option<u8> {
    line.split_once("progress =")?.1.trim().strip_suffix('%')?.parse().ok()
}

fn failure_path(cfg: &Config) -> PathBuf {
    dir(cfg).join("error.txt")
}

/// Arka planda çalışan yazıya dökmenin sonucunu arayüze bırakır.
/// ponytail: yalnızca son hata tutulur; klip başına gerekirse klibin yanına yazılır.
pub fn remember(cfg: &Config, clip: &Path, result: &Result<Option<usize>>) {
    let _ = match result {
        Err(e) => fs::write(failure_path(cfg), format!("{}\n{e:#}", clip.display())),
        Ok(_) if failure(cfg, clip).is_some() => fs::remove_file(failure_path(cfg)),
        Ok(_) => Ok(()),
    };
}

/// Bu klip son denemede yazıya dökülemediyse nedeni.
pub fn failure(cfg: &Config, clip: &Path) -> Option<String> {
    let text = fs::read_to_string(failure_path(cfg)).ok()?;
    let (path, why) = text.split_once('\n')?;
    (Path::new(path) == clip).then(|| why.to_string())
}

/// whisper, yolunda Türkçe harf olan modeli açamadan çöküyor. Bu yüzden kendi klasöründe çalışır,
/// bütün dosyaları göreli adla alır.
fn whisper(program: &Path, cfg: &Config, work: &str, track: usize) -> Command {
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).max(1));
    let mut c = Command::new(program);
    c.current_dir(dir(cfg))
        .args(["-m", MODEL, "-f", &format!("{work}/{track}.wav"), "-of", &format!("{work}/{track}")])
        .args(["-l", &cfg.language, "-t", &threads.to_string(), "-oj", "-np", "-pp", "-sns"]);
    c
}

/// Program ve modeli resmi adreslerinden indirir, özetini doğrular.
pub fn install(cfg: &Config) -> Result<()> {
    let dir = dir(cfg);
    fs::create_dir_all(&dir)?;
    if program(cfg).is_none() {
        ensure!(cfg!(windows), "{}", tr("whisper-cli bulunamadı: macOS'ta \"brew install whisper-cpp\", Linux'ta dağıtımının whisper.cpp paketini kur", "whisper-cli not found. On macOS run \"brew install whisper-cpp\", on Linux install your distribution's whisper.cpp package"));
        let zip = dir.join("bin.zip");
        download(BIN_URL, BIN_SHA, &zip)?;
        fs::create_dir_all(dir.join("bin"))?;
        let ok = quiet(Command::new("tar").arg("-xf").arg(&zip).arg("-C").arg(dir.join("bin"))).status()?.success();
        fs::remove_file(&zip)?;
        ensure!(ok, "{}", tr("whisper arşivi açılamadı", "Could not unpack whisper"));
    }
    if !dir.join(MODEL).exists() {
        download(MODEL_URL, MODEL_SHA, &dir.join(MODEL))?;
    }
    Ok(())
}

pub fn download(url: &str, sha: &str, to: &Path) -> Result<()> {
    let part = to.with_extension("part");
    let ok = quiet(Command::new("curl").args(["-sSLf", "--retry", "3", "-o"]).arg(&part).arg(url))
        .status()
        .context(tr("curl çalıştırılamadı", "Could not run curl"))?
        .success();
    ensure!(ok, "{}", tf!("İndirilemedi: {url}", "Could not download: {url}"));
    let mut sum = gst::glib::Checksum::new(gst::glib::ChecksumType::Sha256).context(tr("SHA-256 yok", "SHA-256 is not available"))?;
    let mut f = fs::File::open(&part)?;
    let mut buf = vec![0; 1 << 20];
    loop {
        match std::io::Read::read(&mut f, &mut buf)? {
            0 => break,
            n => sum.update(&buf[..n]),
        }
    }
    drop(f);
    if sum.string().as_deref() != Some(sha) {
        let _ = fs::remove_file(&part);
        bail_tr!("İndirilen dosyanın özeti tutmuyor: {url}", "The downloaded file does not match its checksum: {url}");
    }
    Ok(fs::rename(part, to)?)
}

/// Konsol penceresi açmadan çalıştırır.
pub fn quiet(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000);
    c.stdin(Stdio::null())
}

/// Bitene kadar bekler, yüzdesini bildirir. false: durduruldu.
fn run(mut c: Command, mut report: impl FnMut(u8), stop: impl Fn() -> bool) -> Result<bool> {
    let mut child = quiet(&mut c).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let stderr = child.stderr.take().unwrap();
    let percent = Arc::new(AtomicU8::new(0));
    let seen = percent.clone();
    let reader = std::thread::spawn(move || {
        let mut rest = String::new();
        for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            match parse_progress(&line) {
                Some(p) => seen.store(p.min(100), Ordering::Relaxed),
                None => rest += &line,
            }
        }
        rest
    });
    let mut last = 0;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if stop() {
            let _ = child.kill();
            child.wait()?;
            return Ok(false);
        }
        let now = percent.load(Ordering::Relaxed);
        if now != last {
            report(now);
            last = now;
        }
        std::thread::sleep(POLL);
    };
    let rest = reader.join().unwrap_or_default();
    ensure!(status.success(), "{}", tf!("whisper hata verdi ({status}) {}", "whisper failed ({status}) {}", rest.trim()));
    Ok(true)
}

/// None: kullanıcı durdurdu; varsa eski metin yerinde kalır.
/// Açık kanallardaki konuşmaları yazar. Kanal seçimi oynatıcıdakiyle aynıdır.
pub fn transcribe(clip: &Path, cfg: &Config, mix: impl FnOnce(&[String]) -> Vec<Mix>) -> Result<Option<usize>> {
    set_progress(cfg, clip, 0);
    let program = program(cfg).context(tr("whisper kurulu değil", "whisper is not installed"))?;
    ensure!(dir(cfg).join(MODEL).exists(), "{}", tr("whisper modeli yok", "the whisper model is missing"));
    let info = clip::probe(clip)?;
    let work = format!("work-{}", std::process::id());
    let tmp = dir(cfg).join(&work);
    fs::create_dir_all(&tmp)?;
    let mut lines = vec![];
    let result = (|| {
        let on: Vec<usize> = mix(&info.tracks).iter().enumerate().filter(|(_, m)| m.on).map(|(i, _)| i).collect();
        for (done, &i) in on.iter().enumerate() {
            // ponytail: her kanal eşit pay alır, sessiz kanalda çubuk atlar; süreye göre pay için hepsi önceden çözülmeli.
            let report = |p: u8| set_progress(cfg, clip, ((done * 100 + p as usize) / on.len()) as u8);
            report(0);
            if take_stop(cfg, clip) {
                return Ok(false);
            }
            let pcm = decode(clip, i)?;
            let (pcm, map) = skip_silence(&pcm);
            if pcm.is_empty() {
                continue;
            }
            fs::write(tmp.join(format!("{i}.wav")), wav_bytes(&pcm))?;
            if !run(whisper(&program, cfg, &work, i), report, || take_stop(cfg, clip))? {
                return Ok(false);
            }
            let json = fs::read(tmp.join(format!("{i}.json"))).context(tr("whisper sonuç dosyası bırakmadı", "whisper left no result file"))?;
            let found = segments(&json, &info.tracks[i], &pcm)?;
            lines.extend(found.into_iter().map(|l| Line { ms: original_ms(&map, l.ms), ..l }));
        }
        anyhow::Ok(true)
    })();
    let _ = fs::remove_dir_all(&tmp);
    if !result? {
        return Ok(None);
    }
    lines.sort_by_key(|l| l.ms);
    let part = clip.with_extension("txt.part");
    fs::write(&part, lines.iter().map(format_line).collect::<String>())?;
    fs::rename(part, txt_path(clip))?;
    Ok(Some(lines.len()))
}

/// Sesli yerleri yarım saniye payla birleştirir. Dönen liste: (kısa kayıttaki, asıl kayıttaki) örnek sırası.
fn skip_silence(pcm: &[i16]) -> (Vec<i16>, Vec<(usize, usize)>) {
    const STEP: usize = RATE / 10;
    const PAD: usize = 5;
    let loud: Vec<bool> = pcm.chunks(STEP).map(|c| c.iter().any(|s| s.unsigned_abs() >= SILENCE)).collect();
    let (mut out, mut map, mut inside) = (vec![], vec![], false);
    for (i, chunk) in pcm.chunks(STEP).enumerate() {
        let keep = loud[i.saturating_sub(PAD)..(i + PAD + 1).min(loud.len())].contains(&true);
        if keep && !inside {
            map.push((out.len(), i * STEP));
        }
        if keep {
            out.extend_from_slice(chunk);
        }
        inside = keep;
    }
    (out, map)
}

fn original_ms(map: &[(usize, usize)], ms: u64) -> u64 {
    let at = ms as usize * RATE / 1000;
    let (short, full) = map.iter().rev().find(|(short, _)| *short <= at).copied().unwrap_or((0, 0));
    ((full + at - short) * 1000 / RATE) as u64
}

fn segments(json: &[u8], track: &str, pcm: &[i16]) -> Result<Vec<Line>> {
    // whisper kelimeyi bayt ortasından bölebilir, bozuk karakter dosyayı düşürmesin.
    let json: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(json))?;
    let mut out: Vec<Line> = vec![];
    for s in json["transcription"].as_array().context(tr("whisper çıktısı anlaşılamadı", "could not read whisper's output"))? {
        let (from, to) = (s["offsets"]["from"].as_u64().unwrap_or(0), s["offsets"]["to"].as_u64().unwrap_or(0));
        let text = s["text"].as_str().unwrap_or("").trim();
        // Model sessizlikte olmayan cümleler uydurur, o aralıkta gerçekten ses var mı bakılır.
        let at = |ms: u64| (ms as usize * RATE / 1000).min(pcm.len());
        let loud = pcm[at(from)..at(to).max(at(from))].iter().any(|s| s.unsigned_abs() >= SILENCE);
        // Eğitim verisinden kalma, müzik ve gürültüde en sık uydurduğu satır.
        let invented = fold(text).starts_with("altyazi m.k");
        // Takılıp aynı cümleyi tekrarlarsa bir kez yazılır.
        if text.is_empty() || invented || !loud || out.last().is_some_and(|l| l.text == text) {
            continue;
        }
        out.push(Line { ms: from, track: track.into(), text: text.into() });
    }
    Ok(out)
}

/// ponytail: kanalın tamamı bellekte (3 saat = 350 MB); uzarsa parça parça işle.
fn decode(clip: &Path, track: usize) -> Result<Vec<i16>> {
    let p = Running(clip::launch(&format!(
        "filesrc name=in ! matroskademux name=d d.audio_{track} ! queue ! opusdec ! audioconvert ! audioresample \
         ! audio/x-raw,format=S16LE,rate={RATE},channels=1 ! appsink name=out sync=false"
    ))?);
    clip::set_location(&p.0, "in", clip)?;
    let sink = p.0.by_name("out").unwrap().downcast::<gstreamer_app::AppSink>().unwrap();
    let _ = p.0.set_state(gst::State::Playing);
    let mut pcm = vec![];
    while let Ok(s) = sink.pull_sample() {
        let Some(buf) = s.buffer() else { continue };
        // Kanal klipten geç başladıysa zamanlar kaymasın.
        if pcm.is_empty() {
            let start = buf.pts().map_or(0, |t| t.mseconds() as usize) * RATE / 1000;
            pcm.resize(start, 0);
        }
        pcm.extend(buf.map_readable()?.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]])));
    }
    if let Some(e) = p.0.bus().unwrap().pop_filtered(&[gst::MessageType::Error]) {
        bail!(describe(&e));
    }
    Ok(pcm)
}

fn wav_bytes(pcm: &[i16]) -> Vec<u8> {
    let len = pcm.len() as u32 * 2;
    let mut w = Vec::with_capacity(44 + len as usize);
    w.extend(b"RIFF");
    w.extend((36 + len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(len.to_le_bytes());
    w.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_survive_the_file() {
        for ms in [0, 59_999, 3_723_004] {
            let l = Line { ms, track: "Microphone: A [B] (C)".into(), text: "saat 10 | sonra] gel".into() };
            assert_eq!(parse_line(format_line(&l).trim_end()), Some(l));
        }
        assert_eq!(parse_line("elle yazılmış not"), None);
    }

    #[test]
    fn whisper_never_sees_the_folder_name() {
        let cfg = Config { base: std::env::temp_dir().join("geçici yazılımlar"), ..Default::default() };
        let c = whisper(Path::new("whisper-cli"), &cfg, "work-1", 0);
        assert!(c.get_args().all(|a| a.to_str().is_some_and(|a| a.is_ascii())));
        assert_eq!(c.get_current_dir(), Some(dir(&cfg).as_path()));
    }

    #[test]
    fn progress_and_stop_reach_the_other_process() {
        assert_eq!(parse_progress("whisper_print_progress_callback: progress =  35%\r"), Some(35));
        assert_eq!(parse_progress("error: progress"), None);
        let cfg = Config { base: std::env::temp_dir().join(format!("altf10-stop-{}", std::process::id())), ..Default::default() };
        fs::create_dir_all(dir(&cfg)).unwrap();
        let (a, b) = (Path::new("a.mkv"), Path::new("b.mkv"));
        let turn = wait_turn(&cfg, a).unwrap().unwrap();
        set_progress(&cfg, a, 40);
        assert_eq!(progress(&cfg), Some((a.into(), 40)));
        // Sıradaki klip durdurulunca çalışana dokunulmaz.
        request_stop(&cfg, b).unwrap();
        assert!(!take_stop(&cfg, a));
        assert!(wait_turn(&cfg, b).unwrap().is_none());
        assert!(!take_stop(&cfg, b));
        drop(turn);
        assert_eq!(progress(&cfg), None);
        fs::remove_dir_all(&cfg.base).unwrap();
    }

    #[test]
    fn failure_is_kept_until_the_clip_works() {
        let cfg = Config { base: std::env::temp_dir().join(format!("altf10-error-{}", std::process::id())), ..Default::default() };
        fs::create_dir_all(dir(&cfg)).unwrap();
        let (a, b) = (Path::new("a.mkv"), Path::new("b.mkv"));
        remember(&cfg, a, &Err(anyhow::anyhow!("çöktü")));
        remember(&cfg, b, &Ok(Some(3)));
        assert_eq!((failure(&cfg, a).as_deref(), failure(&cfg, b)), (Some("çöktü"), None));
        remember(&cfg, a, &Ok(Some(0)));
        assert_eq!(failure(&cfg, a), None);
        fs::remove_dir_all(&cfg.base).unwrap();
    }

    #[test]
    fn search_ignores_turkish_letters_and_suffixes() {
        let line = "İstanbul'daki ŞARKIYI ışıkta dinledik";
        for q in ["istanbul", "İSTANBUL", "sarki", "Şarkı", "ISIK", "ışık dinle", "dinledik şarkıyı"] {
            assert!(matches(line, &fold(q)), "{q}");
        }
        assert!(!matches(line, &fold("ankara")) && !matches(line, &fold("şarkı ankara")));
    }

    #[test]
    fn skipped_silence_keeps_real_times() {
        // 10. ve 60. saniyede birer saniyelik ses.
        let mut pcm = vec![0i16; RATE * 90];
        pcm[RATE * 10..RATE * 11].fill(3000);
        pcm[RATE * 60..RATE * 61].fill(-3000);
        let (short, map) = skip_silence(&pcm);
        assert_eq!(short.len(), RATE * 4);
        assert_eq!(original_ms(&map, 500), 10_000);
        assert_eq!(original_ms(&map, 2500), 60_000);
        assert!(skip_silence(&vec![10; RATE]).0.is_empty());
    }

    #[test]
    fn invented_text_in_silence_is_dropped() {
        let mut pcm = vec![0i16; RATE * 4];
        pcm[RATE..RATE * 2].fill(3000);
        let seg = |a: u64, b: u64, t: &str| serde_json::json!({"offsets": {"from": a, "to": b}, "text": t});
        let json = serde_json::json!({"transcription": [
            seg(1000, 2000, " Merhaba "), seg(1500, 2000, "Merhaba"), seg(1600, 2000, "ALTYAZI M.K."), seg(2100, 9000, "Altyazı M.K.")
        ]});
        let l = segments(json.to_string().as_bytes(), "k", &pcm).unwrap();
        assert_eq!(l, [Line { ms: 1000, track: "k".into(), text: "Merhaba".into() }]);
    }
}
