//! İşletim sistemine bağlı kısım: ekran ve ses kaynakları, sıkıştırıcı listesi, olay döngüsü.
use crate::tf;
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::any::Any;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod os;
pub use os::*;

/// Yakalama sürdükçe yaşaması gereken nesne (ekran paylaşım oturumu gibi).
pub type Keep = Box<dyn Any>;

pub struct Screen {
    pub src: gst::Element,
    /// Kaynaktan sıkıştırıcının girişine kadar olan parça.
    pub convert: String,
    pub keep: Keep,
}

pub struct Audio {
    pub id: String,
    /// "Output: …" veya "Microphone: …"
    pub name: String,
    pub open: Box<dyn FnOnce() -> Result<(gst::Element, Keep)>>,
}

impl Audio {
    fn device(id: String, output: bool, name: &str, device: gst::Device) -> Self {
        let open = Box::new(move || Ok((device.create_element(None)?, Box::new(()) as Keep)));
        Self { id, name: format!("{}: {name}", if output { "Output" } else { "Microphone" }), open }
    }
}

fn devices(provider: &str) -> Result<Vec<(gst::Device, gst::Structure)>> {
    let p = gst::DeviceProviderFactory::by_name(provider).with_context(|| tf!("{provider} yok", "{provider} is missing"))?;
    p.start().with_context(|| tf!("{provider} cihazları listelenemedi", "Could not list {provider} devices"))?;
    let all = p.devices();
    p.stop();
    Ok(all.into_iter().filter_map(|d| d.properties().map(|p| (d, p))).collect())
}
