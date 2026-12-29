//! Oturum açılınca başlama. Ayar dosyasında tutulmaz: doğrusu işletim sistemindeki kayıttır, oradan da kapatılabilir.
use anyhow::Result;
use std::path::Path;

const NAME: &str = if cfg!(test) { "altf10-test" } else { "altf10" };

/// Bu program bu ayar dosyasıyla başlayacaksa true.
pub fn enabled(config: &Path) -> bool {
    entry(config).is_ok_and(|e| os::read().as_deref() == Some(&*e))
}

pub fn set(config: &Path, on: bool) -> Result<()> {
    if on { os::write(&entry(config)?) } else { os::remove() }
}

fn entry(config: &Path) -> Result<String> {
    let (exe, config) = (std::env::current_exe()?, std::path::absolute(config)?);
    Ok(os::entry(&exe.to_string_lossy(), &config.to_string_lossy()))
}

#[cfg(windows)]
mod os {
    use super::NAME;
    use anyhow::Result;
    use std::{io::Error, ptr::null_mut};
    use windows_sys::Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    /// Görev Yöneticisi'nden kapatılanlar buraya yazılır; ilk bayt tekse kapalıdır.
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub fn entry(exe: &str, config: &str) -> String {
        format!("\"{exe}\" \"{config}\"")
    }

    fn get(key: &str, flags: u32) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; 4096];
        let mut len = buf.len() as u32;
        let r = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(NAME).as_ptr(), flags, null_mut(), buf.as_mut_ptr().cast(), &mut len)
        };
        buf.truncate(len as usize);
        (r == 0).then_some(buf)
    }

    fn delete(key: &str) -> Result<()> {
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(NAME).as_ptr()) } {
            0 | ERROR_FILE_NOT_FOUND => Ok(()),
            e => Err(Error::from_raw_os_error(e as i32).into()),
        }
    }

    pub fn read() -> Option<String> {
        if get(APPROVED, RRF_RT_REG_BINARY).is_some_and(|b| b.first().is_some_and(|b| b & 1 == 1)) {
            return None;
        }
        let text: Vec<u16> = get(RUN, RRF_RT_REG_SZ)?.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        Some(String::from_utf16_lossy(&text).trim_end_matches('\0').into())
    }

    pub fn write(entry: &str) -> Result<()> {
        let v = wide(entry);
        match unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide(NAME).as_ptr(), REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2) } {
            0 => delete(APPROVED),
            e => Err(Error::from_raw_os_error(e as i32).into()),
        }
    }

    pub fn remove() -> Result<()> {
        delete(RUN)?;
        delete(APPROVED)
    }
}

#[cfg(not(windows))]
mod os {
    use super::NAME;
    use anyhow::Result;
    use std::{fs, io::ErrorKind, path::PathBuf};

    #[cfg(target_os = "macos")]
    pub fn entry(exe: &str, config: &str) -> String {
        let [exe, config] = [exe, config].map(|s| s.replace('&', "&amp;").replace('<', "&lt;"));
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{NAME}</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>{config}</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
        )
    }

    #[cfg(target_os = "linux")]
    pub fn entry(exe: &str, config: &str) -> String {
        // Tırnak içinde \ " ` $ iki kez kaçırılır, % ise ikilenir.
        let quote = |s: &str| {
            let s: String = s.chars().map(|c| match c {
                '\\' => r"\\\\".into(),
                '"' | '`' | '$' => format!(r"\\{c}"),
                '%' => "%%".into(),
                c => c.to_string(),
            }).collect();
            format!("\"{s}\"")
        };
        format!("[Desktop Entry]\nType=Application\nName=altf10\nExec={} {}\n", quote(exe), quote(config))
    }

    fn path() -> PathBuf {
        if cfg!(target_os = "macos") {
            gstreamer::glib::home_dir().join("Library/LaunchAgents").join(format!("{NAME}.plist"))
        } else {
            gstreamer::glib::user_config_dir().join("autostart").join(format!("{NAME}.desktop"))
        }
    }

    pub fn read() -> Option<String> {
        fs::read_to_string(path()).ok()
    }

    pub fn write(entry: &str) -> Result<()> {
        fs::create_dir_all(path().parent().unwrap())?;
        Ok(fs::write(path(), entry)?)
    }

    pub fn remove() -> Result<()> {
        match fs::remove_file(path()) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_on_and_off() {
        let config = Path::new("ayar klasörü/config.toml");
        set(config, true).unwrap();
        assert!(enabled(config) && !enabled(Path::new("other.toml")));
        set(config, false).unwrap();
        set(config, false).unwrap();
        assert!(!enabled(config));
    }
}
