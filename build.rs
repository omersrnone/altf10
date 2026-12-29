//! Windows: GStreamer PATH'te olmasa da program açılsın. Kitaplıklar geç yüklenir, yerini main önce PATH'e ekler.
//! Program simgesi de burada çizilip exe'ye konur.
//! Dağıtılan pakette (package.ps1) DLL'ler programın yanındadır.
#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let pkg = std::env::var("PKG_CONFIG_PATH").expect("dev.ps1 ile derle");
    let bin = std::path::Path::new(&pkg).join("../../bin").canonicalize().expect("GStreamer bin klasörü yok");
    println!("cargo:rustc-env=GSTREAMER_BIN={}", bin.display().to_string().trim_start_matches(r"\\?\"));
    let dlls = std::fs::read_dir(bin).unwrap().flatten().filter_map(|f| f.file_name().into_string().ok());
    for dll in dlls.filter(|n| ["gst", "glib-", "gobject-", "gio-", "gmodule-", "libcrypto"].iter().any(|p| n.starts_with(p)) && n.ends_with(".dll")) {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
    }
    println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    icon_resource();
}

/// Pencere de 1 numaralı simgeyi kullanır.
fn icon_resource() {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let images = sizes.map(|n| {
        let px = icon::draw(n, Some([240, 182, 74]), [36, 26, 5]);
        // BITMAPINFOHEADER; yükseklik, maskeyle birlikte iki kattır. Satırlar alttan üste, BGRA.
        let mut b: Vec<u8> = [40, n, n * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        px.chunks((n * 4) as usize).rev().flat_map(|row| row.chunks(4)).for_each(|p| b.extend([p[2], p[1], p[0], p[3]]));
        b.resize(b.len() + (n.div_ceil(32) * 4 * n) as usize, 0);
        b
    });
    let mut ico = [0u16, 1, sizes.len() as u16].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let mut at = 6 + 16 * sizes.len() as u32;
    for (n, b) in sizes.iter().zip(&images) {
        // 256, tek bayta sığmadığı için 0 yazılır.
        ico.extend([*n as u8, *n as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend([b.len() as u32, at].iter().flat_map(|v| v.to_le_bytes()));
        at += b.len() as u32;
    }
    ico.extend(images.concat());
    let dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(dir.join("altf10.ico"), ico).unwrap();
    std::fs::write(dir.join("altf10.rc"), "1 ICON \"altf10.ico\"\n").unwrap();
    embed_resource::compile(dir.join("altf10.rc"), embed_resource::NONE).manifest_required().unwrap();
}
