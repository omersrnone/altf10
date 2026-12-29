//! Program simgesini PNG olarak yazar (package.sh kullanır): cargo run --example icon -- simge.png
#[path = "../src/icon.rs"]
mod icon;

fn main() {
    const N: u32 = 1024;
    let to = std::env::args().nth(1).expect("dosya adı eksik");
    image::save_buffer(to, &icon::draw(N, Some([240, 182, 74]), [36, 26, 5]), N, N, image::ColorType::Rgba8).unwrap();
}
