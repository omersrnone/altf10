//! Pano kasası: kopyalanan her şey, tamamı şifreli bir SQLite dosyasında (SQLCipher) durur.
//! Kasa kilitliyken kopyalananlar açık anahtarla mühürlenip kenara konur; yalnızca kasa açılınca okunabilir.
use crate::{lang::tr, err_tr, bail_tr, text};
use anyhow::{Context, Result, ensure};
use crypto_box::{PublicKey, SecretKey, aead::OsRng};
use gstreamer::glib::{ChecksumType, compute_checksum_for_data};
use rusqlite::{Connection, OptionalExtension, params, types::Value};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Text,
    Link,
    Image,
    Files,
}

const KINDS: [Kind; 4] = [Kind::Text, Kind::Link, Kind::Image, Kind::Files];

/// Panodan yeni okunan içerik.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Copy {
    pub kind: Kind,
    pub ms: i64,
    /// Kopyalanan program; bilinmiyorsa boş.
    pub app: String,
    /// Yazı, link, satır satır dosya yolları ya da resmin ölçüsü.
    pub text: String,
    /// Resmin kendisi ve listedeki küçüğü (PNG).
    #[serde(skip)]
    pub image: Vec<u8>,
    #[serde(skip)]
    pub small: Vec<u8>,
}

/// Listede görünen hâli; `text` yalnızca baş tarafıdır.
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub id: i64,
    pub kind: Kind,
    pub ms: i64,
    pub app: String,
    pub text: String,
    pub size: u64,
    pub pinned: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Filter {
    All,
    Pinned,
    Only(Kind),
}

pub struct Vault {
    db: Connection,
    secret: SecretKey,
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("vault.db")
}
fn key_path(dir: &Path) -> PathBuf {
    dir.join("public-key")
}
fn inbox(dir: &Path) -> PathBuf {
    dir.join("inbox")
}

pub fn exists(dir: &Path) -> bool {
    db_path(dir).exists()
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Veritabanı hatası, içinde şifre geçen SQL'i de yazabilir; günlüğe yalnızca kodu gitsin.
fn no_sql(e: rusqlite::Error) -> anyhow::Error {
    err_tr!("Şifre uygulanamadı ({:?})", "Could not apply the password ({:?})", e.sqlite_error_code())
}

fn connect(path: &Path, password: &str) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "key", password).map_err(no_sql)?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

impl Vault {
    pub fn create(dir: &Path, password: &str) -> Result<Self> {
        ensure!(!exists(dir), "{}", tr("Kasa zaten var", "The vault already exists"));
        ensure!(!password.is_empty(), "{}", tr("Şifre boş olamaz", "The password cannot be empty"));
        fs::create_dir_all(inbox(dir))?;
        // Yarım kalırsa kasa sayılmasın diye önce başka adla.
        let part = dir.join("vault.part");
        let _ = fs::remove_file(&part);
        let db = connect(&part, password)?;
        db.execute_batch(
            // Büyük sütunlar sonda: liste okunurken resimlere hiç dokunulmaz. Silinenlerin yeri dosyadan da düşer.
            "PRAGMA auto_vacuum = FULL;
             CREATE TABLE kopya(
                id INTEGER PRIMARY KEY, tur INTEGER NOT NULL, zaman INTEGER NOT NULL, uygulama TEXT NOT NULL,
                ozet TEXT NOT NULL UNIQUE, sabit INTEGER NOT NULL DEFAULT 0, silindi INTEGER NOT NULL DEFAULT 0,
                metin TEXT NOT NULL, sade TEXT NOT NULL, kucuk BLOB NOT NULL, resim BLOB NOT NULL);
             CREATE INDEX kopya_zaman ON kopya(zaman);
             CREATE TABLE ayar(ad TEXT PRIMARY KEY, deger BLOB NOT NULL);",
        )?;
        let secret = SecretKey::generate(&mut OsRng);
        db.execute("INSERT INTO ayar VALUES('gizli', ?1)", [secret.to_bytes().to_vec()])?;
        db.close().map_err(|(_, e)| e)?;
        fs::write(key_path(dir), secret.public_key().to_bytes())?;
        fs::rename(part, db_path(dir))?;
        Self::open(dir, password)?.context(tr("Kasa açılamadı", "Could not open the vault"))
    }

    /// Şifre yanlışsa None.
    pub fn open(dir: &Path, password: &str) -> Result<Option<Self>> {
        ensure!(exists(dir), "{}", tr("Kasa dosyası bulunamadı", "Vault file not found"));
        let db = connect(&db_path(dir), password)?;
        let secret: Vec<u8> = match db.query_row("SELECT deger FROM ayar WHERE ad = 'gizli'", [], |r| r.get(0)) {
            Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::NotADatabase) => return Ok(None),
            r => r?,
        };
        let v = Self { db, secret: SecretKey::from_slice(&secret).context(tr("Kasa anahtarı bozuk", "The vault key is damaged"))? };
        // Kaybolmuş ya da değiştirilmişse doğrusu yazılır; kilitliyken gelenler hep bu anahtarla mühürlenir.
        fs::write(key_path(dir), v.secret.public_key().to_bytes())?;
        fs::create_dir_all(inbox(dir))?;
        v.purge()?;
        v.import(dir)?;
        Ok(Some(v))
    }

    pub fn change_password(&self, dir: &Path, old: &str, new: &str) -> Result<bool> {
        ensure!(!new.is_empty(), "{}", tr("Şifre boş olamaz", "The password cannot be empty"));
        if Self::open(dir, old)?.is_none() {
            return Ok(false);
        }
        self.db.pragma_update(None, "rekey", new).map_err(no_sql)?;
        Ok(true)
    }

    /// Aynı içerik yeniden kopyalanırsa ikinci kez yazılmaz, başa geçer.
    pub fn add(&self, c: &Copy) -> Result<()> {
        let body = if c.kind == Kind::Image { &c.image[..] } else { c.text.as_bytes() };
        let hash = compute_checksum_for_data(ChecksumType::Sha256, body).context(tr("Özet alınamadı", "Could not compute the checksum"))?;
        self.db.execute(
            "INSERT INTO kopya(tur, zaman, uygulama, metin, sade, resim, kucuk, ozet) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(ozet) DO UPDATE SET zaman = max(zaman, excluded.zaman), silindi = 0",
            params![c.kind as i64, c.ms, c.app, c.text, text::fold(&format!("{} {}", c.text, c.app)), c.image, c.small, hash.as_str()],
        )?;
        Ok(())
    }

    pub fn list(&self, filter: Filter, query: &str, limit: usize) -> Result<Vec<Item>> {
        let query = text::fold(query);
        let first = query.split_whitespace().next().unwrap_or("").to_string();
        // Aranan kelime uzun yazının ortasındaysa liste orayı gösterir.
        let mut sql = "SELECT id, tur, zaman, uygulama,
                       CASE WHEN yer > 60 AND yer <= length(metin) THEN '…' || substr(metin, yer - 25, 400) ELSE substr(metin, 1, 400) END,
                       octet_length(metin) + octet_length(resim), sabit
                       FROM (SELECT *, instr(sade, ?) AS yer FROM kopya) WHERE silindi = 0"
            .to_string();
        if first.is_empty() {
            // Arama yokken büyük metinler okunmasın.
            sql = sql.replace("instr(sade, ?)", "0");
        }
        let mut args: Vec<Value> = if first.is_empty() { vec![] } else { vec![first.into()] };
        match filter {
            Filter::All => {}
            Filter::Pinned => sql += " AND sabit = 1",
            Filter::Only(k) => sql += &format!(" AND tur = {}", k as i64),
        }
        for w in query.split_whitespace() {
            sql += " AND instr(sade, ?) > 0";
            args.push(w.to_string().into());
        }
        sql += &format!(" ORDER BY zaman DESC, id DESC LIMIT {limit}");
        let mut q = self.db.prepare_cached(&sql)?;
        let rows = q.query_map(rusqlite::params_from_iter(args), |r| {
            Ok(Item {
                id: r.get(0)?,
                kind: KINDS[r.get::<_, usize>(1)?.min(3)],
                ms: r.get(2)?,
                app: r.get(3)?,
                text: r.get(4)?,
                size: r.get(5)?,
                pinned: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Kesilmemiş yazı ve resim.
    pub fn full(&self, id: i64) -> Result<Option<(String, Vec<u8>)>> {
        Ok(self.db.query_row("SELECT metin, resim FROM kopya WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn small(&self, id: i64) -> Result<Vec<u8>> {
        Ok(self.db.query_row("SELECT kucuk FROM kopya WHERE id = ?1", [id], |r| r.get(0))?)
    }

    pub fn pin(&self, id: i64, on: bool) -> Result<()> {
        self.db.execute("UPDATE kopya SET sabit = ?2 WHERE id = ?1", params![id, on])?;
        Ok(())
    }

    /// `purge` çağrılana kadar geri alınabilir.
    pub fn delete(&self, id: i64, gone: bool) -> Result<()> {
        self.db.execute("UPDATE kopya SET silindi = ?2 WHERE id = ?1", params![id, gone])?;
        Ok(())
    }

    pub fn purge(&self) -> Result<()> {
        self.db.execute("DELETE FROM kopya WHERE silindi = 1", [])?;
        Ok(())
    }

    /// Sabitlenmemiş ve `before` anından eski olanları siler.
    pub fn clear(&self, before: i64) -> Result<()> {
        self.db.execute("DELETE FROM kopya WHERE sabit = 0 AND zaman < ?1", [before])?;
        Ok(())
    }

    /// Kilitliyken biriken kopyaları içeri alır.
    fn import(&self, dir: &Path) -> Result<()> {
        for f in fs::read_dir(inbox(dir))?.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "copy")) {
            // Çözülemeyen dosya silinmez, ötekileri de durdurmaz.
            let Some(c) = self.secret.unseal(&fs::read(f.path())?).ok().and_then(|b| unpack(&b)) else { continue };
            self.add(&c)?;
            fs::remove_file(f.path())?;
        }
        Ok(())
    }
}

/// Başlık (JSON) + iki resmin uzunluğu + resimler.
fn pack(c: &Copy) -> Result<Vec<u8>> {
    let head = serde_json::to_vec(c)?;
    let mut out = vec![];
    for part in [&head, &c.small, &c.image] {
        out.extend((part.len() as u64).to_le_bytes());
        out.extend(part);
    }
    Ok(out)
}

fn unpack(mut b: &[u8]) -> Option<Copy> {
    let mut next = || {
        let (n, rest) = b.split_first_chunk::<8>()?;
        let (part, rest) = rest.split_at_checked(u64::from_le_bytes(*n) as usize)?;
        b = rest;
        Some(part)
    };
    let mut c: Copy = serde_json::from_slice(next()?).ok()?;
    c.small = next()?.to_vec();
    c.image = next()?.to_vec();
    Some(c)
}

/// Kasa kilitliyken: mühürleyip kenara koyar. Bu işlem için şifre gerekmez.
pub fn seal(dir: &Path, c: &Copy) -> Result<()> {
    static N: AtomicU32 = AtomicU32::new(0);
    let Ok(key) = fs::read(key_path(dir)) else { bail_tr!("Pano kasası henüz oluşturulmadı", "The clipboard vault has not been created yet") };
    let key = PublicKey::from_slice(&key).context(tr("Açık anahtar bozuk", "The public key is damaged"))?;
    let sealed = key.seal(&mut OsRng, &pack(c)?).map_err(|_| err_tr!("Kopya şifrelenemedi", "Could not encrypt the copy"))?;
    let path = inbox(dir).join(format!("{}-{}.part", c.ms, N.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(inbox(dir))?;
    // Elektrik giderse yarım dosya kalmasın: önce diske iner, sonra adını alır.
    let mut f = fs::File::create(&path)?;
    f.write_all(&sealed)?;
    f.sync_all()?;
    drop(f);
    Ok(fs::rename(&path, path.with_extension("copy"))?)
}

pub fn waiting(dir: &Path) -> usize {
    fs::read_dir(inbox(dir)).into_iter().flatten().flatten().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(kind: Kind, ms: i64, text: &str) -> Copy {
        let image = if kind == Kind::Image { b"PNG-gizli-resim".to_vec() } else { vec![] };
        Copy { kind, ms, app: "Chrome".into(), text: text.into(), small: image.clone(), image }
    }

    fn texts(v: &Vault, f: Filter, q: &str) -> Vec<String> {
        v.list(f, q, 100).unwrap().into_iter().map(|i| i.text).collect()
    }

    fn contains(dir: &Path, needle: &[u8]) -> bool {
        fs::read_dir(dir).unwrap().flatten().any(|f| {
            let p = f.path();
            if p.is_dir() { contains(&p, needle) } else { fs::read(p).unwrap().windows(needle.len()).any(|w| w == needle) }
        })
    }

    #[test]
    fn vault_keeps_finds_and_hides_copies() {
        let dir = std::env::temp_dir().join(format!("altf10-vault-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(seal(&dir, &copy(Kind::Text, 1, "kasa yokken")).is_err());
        let v = Vault::create(&dir, "doğru 'şifre").unwrap();
        v.add(&copy(Kind::Text, 1, "Işıklı kapı şifresi")).unwrap();
        v.add(&copy(Kind::Link, 2, "https://ornek.com")).unwrap();
        v.add(&copy(Kind::Image, 3, "10 x 10")).unwrap();
        v.add(&copy(Kind::Text, 4, "Işıklı kapı şifresi")).unwrap();
        assert_eq!(texts(&v, Filter::All, ""), ["Işıklı kapı şifresi", "10 x 10", "https://ornek.com"]);
        assert_eq!(texts(&v, Filter::All, "KAPI isikli"), ["Işıklı kapı şifresi"]);
        assert_eq!(texts(&v, Filter::Only(Kind::Link), "chrome"), ["https://ornek.com"]);
        assert!(texts(&v, Filter::All, "%").is_empty());
        let long = format!("{} aranan yer burada", "dolgu ".repeat(200));
        v.add(&copy(Kind::Text, 0, &long)).unwrap();
        assert!(texts(&v, Filter::All, "aranan")[0].starts_with('…') && texts(&v, Filter::All, "aranan")[0].contains("aranan yer"));
        let id = v.list(Filter::All, "aranan", 1).unwrap()[0].id;
        assert_eq!(v.full(id).unwrap().unwrap().0, long);
        v.delete(id, true).unwrap();
        v.purge().unwrap();
        assert!(v.full(id).unwrap().is_none());

        let link = v.list(Filter::Only(Kind::Link), "", 1).unwrap()[0].id;
        v.pin(link, true).unwrap();
        v.delete(link, true).unwrap();
        assert!(texts(&v, Filter::Pinned, "").is_empty());
        v.delete(link, false).unwrap();
        assert_eq!(texts(&v, Filter::Pinned, ""), ["https://ornek.com"]);

        // Kilitli: şifresiz eklenir, dosyalarda okunur hiçbir şey kalmaz.
        drop(v);
        let mut late = copy(Kind::Image, 9, "sonradan gelen");
        late.image = b"PNG-ikinci".to_vec();
        seal(&dir, &late).unwrap();
        assert_eq!(waiting(&dir), 1);
        for secret in ["kapı", "ornek.com", "PNG-", "sonradan", "SQLite format"] {
            assert!(!contains(&dir, secret.as_bytes()), "{secret} açıkta");
        }
        assert!(Vault::open(&dir, "yanlış").unwrap().is_none());

        let v = Vault::open(&dir, "doğru 'şifre").unwrap().unwrap();
        assert_eq!(waiting(&dir), 0);
        let first = &v.list(Filter::All, "", 1).unwrap()[0];
        assert_eq!((first.text.as_str(), v.full(first.id).unwrap().unwrap().1), ("sonradan gelen", late.image));
        assert!(!v.change_password(&dir, "yanlış", "yeni").unwrap());
        assert!(v.change_password(&dir, "doğru 'şifre", "yeni").unwrap());
        // Sabitlenen, süresi dolsa da kalır.
        v.clear(i64::MAX).unwrap();
        drop(v);
        assert!(Vault::open(&dir, "doğru 'şifre").unwrap().is_none());
        assert_eq!(texts(&Vault::open(&dir, "yeni").unwrap().unwrap(), Filter::All, ""), ["https://ornek.com"]);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Mavi ekranın bıraktığı hâl: yazma sürerken dosyaların o anki kopyası.
    #[test]
    fn crash_in_the_middle_of_a_write_loses_only_that_write() {
        let dir = std::env::temp_dir().join(format!("altf10-crash-{}", std::process::id()));
        let after = dir.join("after");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&after).unwrap();
        let v = Vault::create(&dir, "x").unwrap();
        for i in 0..50 {
            v.add(&copy(Kind::Text, i, &format!("eski {i} {}", "dolgu ".repeat(300)))).unwrap();
        }
        // 2 = FULL: her yazma, bitti denmeden diske iner.
        assert_eq!(v.db.pragma_query_value(None, "synchronous", |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(v.db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0)).unwrap(), "delete");
        // Önbelleğe sığmayan iş, yarım hâliyle dosyaya taşar.
        v.db.execute_batch("BEGIN; UPDATE kopya SET metin = 'yarım' || metin, resim = randomblob(400000); DELETE FROM kopya WHERE id < 20;").unwrap();
        let before = fs::read(db_path(&dir)).unwrap();
        assert!(dir.join("vault.db-journal").metadata().unwrap().len() > 0);
        fs::write(db_path(&after), &before).unwrap();
        fs::copy(dir.join("vault.db-journal"), after.join("vault.db-journal")).unwrap();
        v.db.execute_batch("ROLLBACK").unwrap();
        assert!(before != fs::read(db_path(&dir)).unwrap(), "yarım iş dosyaya hiç inmemiş, test bir şey denemiyor");

        let crashed = Vault::open(&after, "x").unwrap().unwrap();
        assert_eq!(crashed.db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
        let all = texts(&crashed, Filter::All, "");
        assert!(all.len() == 50 && all.iter().all(|t| t.starts_with("eski")));
        drop((v, crashed));
        fs::remove_dir_all(dir).unwrap();
    }
}
