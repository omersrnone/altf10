//! Eski sürümün Türkçe adlı dosyalarını yeni adlarına taşır. Hiçbir dosyanın içi değişmez.
use crate::tr;
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    path::Path,
    time::{Duration, Instant},
};

/// Yarıda kesilirse sonraki açılış kaldığı yerden sürer.
fn mv(dir: &Path, from: &str, to: &str) -> Result<()> {
    let (from, to) = (dir.join(from), dir.join(to));
    if from.exists() && !to.exists() {
        match fs::rename(&from, to) {
            // Aynı anda açılan öteki süreç taşımış olabilir.
            Err(e) if from.exists() => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

fn rename_all(dir: &Path, from: &str, to: &str) -> Result<()> {
    for f in fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == from)) {
        fs::rename(&f, f.with_extension(to))?;
    }
    Ok(())
}

/// Eski pano süreci kasayı tutuyorsa önce süren yazmayı bitirtir, sonra kapatır.
fn stop_old(dir: &Path) -> Result<()> {
    let running = || File::open(dir.join("lock")).is_ok_and(|f| f.try_lock().is_err());
    let start = Instant::now();
    for word in ["kilitle", "kapan"] {
        if running() {
            fs::write(dir.join("istek"), word)?;
        }
        while running() && (word == "kapan" || dir.join("istek").exists()) {
            ensure!(
                start.elapsed() < Duration::from_secs(8),
                tr("altf10'un eski sürümü hâlâ açık. Sağ alttaki simgesinden kapatıp yeniden aç", "An older altf10 is still running. Quit it from the tray icon and open altf10 again")
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

pub fn run(base: &Path) -> Result<()> {
    for (from, to) in [("gunluk.eski.txt", "log.old.txt"), ("gunluk.txt", "log.txt")] {
        let (old, new) = (base.join(from), base.join(to));
        if old.exists() && new.exists() {
            // Kapanmamış eski süreç yeniden yazmış; satırlar kaybolmasın.
            let mut all = fs::read(&old)?;
            all.extend(fs::read(&new)?);
            fs::write(&new, all)?;
            fs::remove_file(old)?;
        } else {
            mv(base, from, to)?;
        }
    }
    mv(base, "kanallar.toml", "channels.toml")?;
    mv(base, "kucuk-resimler", "thumbnails")?;
    rename_all(&base.join("thumbnails"), "kapak", "thumb")?;

    let whisper = base.join("whisper");
    mv(&whisper, "hata.txt", "error.txt")?;
    for f in ["ilerleme.txt", "dur.txt"] {
        let _ = fs::remove_file(whisper.join(f));
    }

    let old = base.join("pano");
    if !old.join("lock").exists() && !old.join("kasa.db").exists() {
        return Ok(());
    }
    if base.join("clipboard").exists() {
        if old.join("kasa.db").exists() {
            log::error!("{}: {}", tr("İki pano kasası var, eskisi kullanılmıyor", "Found two clipboard vaults, the old one is not used"), old.display());
        }
        return Ok(());
    }
    stop_old(&old)?;
    // Yarım kalmış bir yazmanın günlüğü kasadan önce taşınır, yoksa SQLite onu bulamaz.
    for (from, to) in [("kasa.db-journal", "vault.db-journal"), ("kasa.db", "vault.db"), ("acik-anahtar", "public-key"), ("gelen", "inbox")] {
        mv(&old, from, to)?;
    }
    rename_all(&old.join("inbox"), "kopya", "copy")?;
    for f in ["istek", "ayar-istek", "kisayol-dolu", "kasa.part"] {
        let _ = fs::remove_file(old.join(f));
    }
    mv(base, "pano", "clipboard")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{Copy, Filter, Kind, Vault, seal};

    #[test]
    fn old_vault_opens_after_the_move() {
        let base = std::env::temp_dir().join(format!("altf10-migrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let copy = |t: &str| Copy { kind: Kind::Text, ms: 1, app: "a".into(), text: t.into(), small: vec![], image: vec![] };
        let old = base.join("pano");
        Vault::create(&old, "test").unwrap().add(&copy("eski")).unwrap();
        seal(&old, &copy("kilitliyken")).unwrap();
        for (new, name) in [("vault.db", "kasa.db"), ("public-key", "acik-anahtar"), ("inbox", "gelen")] {
            fs::rename(old.join(new), old.join(name)).unwrap();
        }
        rename_all(&old.join("gelen"), "copy", "kopya").unwrap();
        File::create(old.join("lock")).unwrap();
        fs::write(base.join("gunluk.txt"), "eski\n").unwrap();
        fs::write(base.join("log.txt"), "yeni\n").unwrap();
        run(&base).unwrap();
        run(&base).unwrap();
        assert!(!old.exists() && !base.join("gunluk.txt").exists());
        assert_eq!(fs::read_to_string(base.join("log.txt")).unwrap(), "eski\nyeni\n");
        let v = Vault::open(&base.join("clipboard"), "test").unwrap().unwrap();
        assert_eq!(v.list(Filter::All, "", 10).unwrap().len(), 2);
        drop(v);
        fs::remove_dir_all(base).unwrap();
    }
}
