use crate::{lang::tr, err_tr};
use super::{Audio, Keep, Screen, devices};
use crate::{capture::set, config::Config};
use anyhow::{Context, Result};
use block2::RcBlock;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSDefaultRunLoopMode, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput, SCStreamOutputType,
};
use std::{cell::Cell, ptr::NonNull, sync::mpsc, time::Duration};

/// Sırayla denenir; ilk çalışan kullanılır.
const ENCODERS: &[(&str, &str)] =
    &[("vtenc_h265_hw", "h265"), ("vtenc_h264_hw", "h264"), ("vtenc_h264", "h264")];

pub fn encoders() -> Vec<(String, &'static str)> {
    ENCODERS.iter().map(|&(name, codec)| (name.into(), codec)).collect()
}

fn permission() -> &'static str {
    tr("Sistem Ayarları > Gizlilik ve Güvenlik > Ekran Kaydı bölümünden izin ver ve programı yeniden aç", "Allow it in System Settings > Privacy & Security > Screen Recording, then open the app again")
}

pub fn screen(cfg: &Config, _encoder: &str) -> Result<Screen> {
    let src = gst::ElementFactory::make("avfvideosrc").build().context(tr("GStreamer applemedia eklentisi yok", "The GStreamer applemedia plugin is missing"))?;
    set(&src, "capture-screen", "true");
    set(&src, "capture-screen-cursor", "true");
    set(&src, "device-index", &cfg.monitor.to_string());
    let convert = format!(
        "queue max-size-buffers=4 max-size-bytes=0 max-size-time=0 leaky=downstream \
         ! videorate ! video/x-raw,framerate={}/1 ! videoconvert ! video/x-raw,format=NV12",
        cfg.fps
    );
    Ok(Screen { src, convert, keep: Box::new(()) })
}

/// Mikrofonlar ayrı ayrı. macOS çıkışları cihaz cihaz vermez, hepsi tek "Sistem sesi" kanalıdır.
pub fn audio() -> Result<Vec<Audio>> {
    let mut all = vec![Audio { id: "system".into(), name: "Output: System audio".into(), open: Box::new(system_audio) }];
    for (d, p) in devices("osxaudiodeviceprovider")?.into_iter().filter(|(d, _)| d.has_classes("Audio/Source")) {
        let name = d.display_name();
        let id = p.get::<String>("unique-id").unwrap_or_else(|_| name.to_string());
        all.push(Audio::device(id, false, &name, d));
    }
    Ok(all)
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = AppSrc]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Audio {
                return;
            }
            let Some(block) = (unsafe { sample.data_buffer() }) else { return };
            let mut planar = vec![0u8; unsafe { block.data_length() }];
            let Some(to) = NonNull::new(planar.as_mut_ptr()) else { return };
            if planar.is_empty() || unsafe { block.copy_data_bytes(0, planar.len(), to.cast()) } != 0 {
                return;
            }
            let _ = self.ivars().push_buffer(gst::Buffer::from_mut_slice(interleave(&planar)));
        }
    }
);

/// Önce bütün sol, sonra bütün sağ örnekler gelir; GStreamer sırayla ister.
fn interleave(planar: &[u8]) -> Vec<u8> {
    let (left, right) = planar.split_at(planar.len() / 8 * 4);
    left.as_chunks::<4>().0.iter().zip(right.as_chunks::<4>().0).flat_map(|(l, r)| [*l, *r].concat()).collect()
}

struct SystemAudio {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
}

impl Drop for SystemAudio {
    fn drop(&mut self) {
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

fn wait<T>(rx: mpsc::Receiver<Result<T, String>>) -> Result<T> {
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r.map_err(|e| err_tr!("Sistem sesi alınamadı: {e}. {}", "Could not get system audio: {e}. {}", permission())),
        Err(_) => Err(err_tr!("Sistem sesi 10 saniyede açılmadı. {}", "System audio did not start in 10 seconds. {}", permission())),
    }
}

fn message(e: *mut NSError) -> Option<String> {
    unsafe { e.as_ref() }.map(|e| e.localizedDescription().to_string())
}

fn system_audio() -> Result<(gst::Element, Keep)> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut SCShareableContent, e: *mut NSError| {
        let content = unsafe { Retained::retain(content) };
        let _ = tx.send(content.ok_or_else(|| message(e).unwrap_or_default()));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    let content = wait(rx)?;
    let display = unsafe { content.displays() }.firstObject().context(tr("Ekran bulunamadı", "No display found"))?;

    let caps = gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("layout", "interleaved")
        .field("channels", 2i32)
        .field("rate", 48_000i32)
        .build();
    let src = AppSrc::builder().caps(&caps).format(gst::Format::Time).is_live(true).do_timestamp(true).build();
    let output = Output::alloc().set_ivars(src.clone());
    let output: Retained<Output> = unsafe { msg_send![super(output), init] };

    let stream = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &NSArray::new());
        let config = SCStreamConfiguration::new();
        config.setCapturesAudio(true);
        config.setSampleRate(48_000);
        config.setChannelCount(2);
        // Görüntü buradan alınmıyor; en küçük ve en seyrek ayar.
        config.setWidth(2);
        config.setHeight(2);
        config.setMinimumFrameInterval(CMTime::new(1, 1));
        let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None);
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*output), SCStreamOutputType::Audio, None)
            .map_err(|e| err_tr!("Sistem sesi açılamadı: {}", "Could not open system audio: {}", e.localizedDescription()))?;
        stream
    };
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |e: *mut NSError| {
        let _ = tx.send(message(e).map_or(Ok(()), Err));
    });
    unsafe { stream.startCaptureWithCompletionHandler(Some(&done)) };
    wait(rx)?;
    Ok((src.upcast(), Box::new(SystemAudio { stream, _output: output })))
}

/// Kısayol, menü çubuğu ikonu ve izin pencereleri ana iş parçacığının olay döngüsünü ister.
pub fn pump() {
    thread_local!(static STARTED: Cell<bool> = const { Cell::new(false) });
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    if !STARTED.replace(true) {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
    }
    while let Some(e) =
        app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, None, unsafe { NSDefaultRunLoopMode }, true)
    {
        app.sendEvent(&e);
    }
}

/// Kısayolu işletim sistemi engelliyorsa kullanıcıya ne yapacağını söyler.
pub fn hotkey_blocked() -> Option<&'static str> {
    None
}
