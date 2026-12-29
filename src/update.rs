//! Yeni sürümü GitHub'dan indirir, doğrular, "update" klasöründe bekletir; program açılırken yerine koyar.
//! Bellekteki dakikalar silinmesin diye çalışırken kendiliğinden yeniden başlamaz.
//! Yalnızca dağıtılan Windows paketinde çalışır; öteki sistemlerde hazır paket yok.
//! ponytail: özet de paketle aynı yerden gelir, bozuk indirmeyi yakalar ama ele geçirilmiş hesabı yakalamaz. Gerekirse paketi imzala.
use crate::{config::Config, info_tr, err_tr, recorder, text, tr, ui::pano};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

const API: &str = "https://api.github.com/repos/omersrnone/altf10/releases/latest";
const FILES: &str = "https://github.com/omersrnone/altf10/releases/download";
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

static READY: Mutex<Option<String>> = Mutex::new(None);
/// Kayıt kapanınca program yeniden açılsın.
pub static RESTART: AtomicBool = AtomicBool::new(false);

type Version = [u64; 3];

fn parse(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    text.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<_>>>()?.try_into().ok()
}

fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION")).unwrap()
}

/// Programın klasörü; güncellenebilen bir paket değilse None.
pub fn home() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    (cfg!(windows) && exe.file_name()? == "altf10.exe" && dir.join("gstreamer-1.0-0.dll").exists()).then(|| dir.into())
}

/// İndirilmiş, kurulmayı bekleyen sürüm.
pub fn ready() -> Option<String> {
    READY.lock().unwrap().clone()
}

fn staged(update: &Path) -> Option<Version> {
    parse(fs::read_to_string(update.join("version")).ok()?.trim())
}

/// Arka planda düzenli olarak bakar.
pub fn watch(config: &Path) {
    let Some(home) = home() else { return };
    let config = config.to_path_buf();
    std::thread::spawn(move || loop {
        if Config::read(&config).is_ok_and(|c| c.auto_update) {
            match prepare(&home.join("update"), current(), &source("API", API), &source("FILES", FILES)) {
                Ok(Some(v)) => {
                    let v = v.map(|n| n.to_string()).join(".");
                    if ready().as_ref() != Some(&v) {
                        info_tr!("Sürüm {v} indirildi, program yeniden açılınca kurulacak", "Version {v} downloaded, it will be installed at the next start");
                    }
                    *READY.lock().unwrap() = Some(v);
                }
                Ok(None) => {}
                Err(e) => info_tr!("Güncelleme alınamadı, sonra yeniden denenecek: {e:#}", "Could not get the update, will try again later: {e:#}"),
            }
        }
        std::thread::sleep(EVERY);
    });
}

/// Deneme derlemesinde adres değiştirilebilir, dağıtılan programda değiştirilemez.
fn source(name: &str, url: &str) -> String {
    if cfg!(debug_assertions) { std::env::var(format!("ALTF10_UPDATE_{name}")).unwrap_or(url.into()) } else { url.into() }
}

fn prepare(update: &Path, current: Version, api: &str, files: &str) -> Result<Option<Version>> {
    let out = text::quiet(Command::new("curl").args(["-sSLf", "-m", "30", "-H", "User-Agent: altf10", api])).output()?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    let release: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let latest = release["tag_name"].as_str().and_then(parse).context(tr("sürüm numarası anlaşılamadı", "could not read the version number"))?;
    if latest <= current {
        return Ok(None);
    }
    if staged(update) == Some(latest) {
        return Ok(Some(latest));
    }
    if update.exists() {
        fs::remove_dir_all(update)?;
    }
    let new = update.join("new");
    fs::create_dir_all(&new)?;

    let tag = format!("v{}.{}.{}", latest[0], latest[1], latest[2]);
    let url = format!("{files}/{tag}/altf10-{tag}-windows-x64.zip");
    let out = text::quiet(Command::new("curl").args(["-sSLf", "-m", "30", &format!("{url}.sha256")])).output()?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    let sums = String::from_utf8(out.stdout)?;
    let zip = update.join("altf10.zip");
    text::download(&url, sums.split_whitespace().next().unwrap_or_default(), &zip)?;
    let ok = text::quiet(Command::new("tar").arg("-xf").arg(&zip).arg("-C").arg(&new).args(["--strip-components", "1"])).status()?.success();
    ensure!(ok, "{}", tr("paket açılamadı", "could not unpack the package"));
    fs::remove_file(&zip)?;

    // Bu bilgisayarda açılmayan sürüm çalışanın yerine geçmesin.
    let out = text::quiet(Command::new(new.join("altf10.exe")).arg("check").env("GST_REGISTRY", update.join("registry.bin"))).output()?;
    let says = String::from_utf8_lossy(&out.stdout);
    ensure!(out.status.success() && parse(says.trim()) == Some(latest), "{}", tr("yeni sürüm bu bilgisayarda açılmadı", "the new version did not start on this computer"));
    // En son yazılır: bu dosya varsa klasör eksiksizdir.
    fs::write(update.join("version"), &tag)?;
    Ok(Some(latest))
}

/// "altf10 check": paket eksiksiz mi, sürümü ne.
pub fn check() -> Result<()> {
    gstreamer::init()?;
    let os: &[&str] = if cfg!(target_os = "macos") {
        &["avfvideosrc", "osxaudiosrc"]
    } else if cfg!(target_os = "linux") {
        &["ximagesrc", "pulsesrc"]
    } else {
        &[]
    };
    for name in ["matroskamux", "opusenc", "audiorate", "taginject", "decodebin", "mp4mux", "appsink"].iter().chain(os) {
        gstreamer::ElementFactory::find(name).with_context(|| name.to_string())?;
    }
    println!("{}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

/// Bekleyen sürümü yerine koyar. true: yeni program açılmalı, bu süreç kapanmalı.
pub fn apply(config: &Path) -> Result<bool> {
    let Some(home) = home() else { return Ok(false) };
    let update = home.join("update");
    let Some(version) = staged(&update) else { return Ok(false) };
    if version <= current() {
        // Eski dosyaları hâlâ kullanan bir pencere olabilir; o zaman sonraki açılışta silinir.
        let _ = fs::remove_dir_all(&update);
        return Ok(false);
    }
    let cfg = Config::load(config)?;
    if !cfg.auto_update || recorder::is_running(&cfg) {
        return Ok(false);
    }
    pano::ask(&cfg, "quit")?;
    let start = Instant::now();
    while pano::running(&cfg) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    swap(&update.join("new"), &update.join("old"), &home).map_err(|e| err_tr!("Güncelleme kurulamadı: {e:#}", "Could not install the update: {e:#}"))?;
    info_tr!("Sürüm {} kuruldu", "Version {} installed", version.map(|n| n.to_string()).join("."));
    Ok(true)
}

fn list(dir: &Path, into: &mut Vec<PathBuf>) -> Result<()> {
    for f in fs::read_dir(dir)? {
        let f = f?;
        if f.file_type()?.is_dir() { list(&f.path(), into)? } else { into.push(f.path()) }
    }
    Ok(())
}

fn mv(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().unwrap())?;
    fs::rename(from, to).with_context(|| to.display().to_string())
}

/// Windows açık programın dosyasını sildirmez ama taşıtır. Yarıda hata olursa hepsi geri alınır,
/// elektrik kesilirse sonraki açılış kalanları taşır. Pakette olmayan dosyalara dokunulmaz.
fn swap(new: &Path, old: &Path, home: &Path) -> Result<()> {
    let mut files = vec![];
    list(new, &mut files)?;
    // Program en son: o değişene kadar eskisi açılıp işi bitirebilir.
    files.sort_by_key(|f| f.file_name().is_some_and(|n| n == "altf10.exe"));
    let mut done: Vec<(PathBuf, PathBuf)> = vec![];
    for f in &files {
        let name = f.strip_prefix(new)?;
        let (to, kept) = (home.join(name), old.join(name));
        let moved = (|| {
            if to.exists() {
                mv(&to, &kept)?;
                done.push((to.clone(), kept));
            }
            mv(f, &to)?;
            done.push((f.clone(), to));
            Ok(())
        })();
        if let Err(e) = moved {
            for (was, now) in done.iter().rev() {
                let _ = fs::rename(now, was);
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Kapanış bittikten sonra çağrılır.
pub fn restart(config: &Path) -> Result<()> {
    if RESTART.load(Ordering::Relaxed) { recorder::spawn_self(&[config.as_os_str()], false) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse("v0.10.0") > parse("0.9.9"));
        for bad in ["", "v1", "1.2.3.4", "1.2.x", "v1.2.3/../x"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn swap_keeps_user_files_and_undoes_a_failure() {
        let dir = std::env::temp_dir().join(format!("altf10-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (home, new, old) = (dir.join("home"), dir.join("new"), dir.join("old"));
        let put = |p: PathBuf, t: &str| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        };
        let read = |n: &str| fs::read_to_string(home.join(n)).unwrap();
        put(home.join("altf10.exe"), "1");
        put(home.join("lib/a.dll"), "1");
        put(home.join("config.toml"), "ayar");
        put(new.join("altf10.exe"), "2");
        put(new.join("lib/a.dll"), "2");
        put(new.join("lib/b.dll"), "2");

        // Programın yedeği yazılamasın: yerinde dolu bir klasör var.
        put(old.join("altf10.exe/x"), "");
        assert!(swap(&new, &old, &home).is_err());
        assert_eq!((read("altf10.exe"), read("lib/a.dll")), ("1".into(), "1".into()));
        assert!(!home.join("lib/b.dll").exists() && new.join("lib/b.dll").exists());

        fs::remove_dir_all(&old).unwrap();
        swap(&new, &old, &home).unwrap();
        assert_eq!((read("altf10.exe"), read("lib/a.dll"), read("lib/b.dll"), read("config.toml")), ("2".into(), "2".into(), "2".into(), "ayar".into()));
        fs::remove_dir_all(&dir).unwrap();
    }
}
