//! Program simgesi: geri saran ok ve ortasında kayıt noktası. build.rs exe'ye, kayıt süreci tepsiye çizdirir.

/// n x n RGBA. `tile` verilirse işaret yuvarlak köşeli karonun üstündedir, verilmezse alanı doldurur.
pub fn draw(n: u32, tile: Option<[u8; 3]>, mark: [u8; 3]) -> Vec<u8> {
    const S: u32 = 8;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (mut on_mark, mut on_tile) = (0, 0);
            for i in 0..S * S {
                let at = |p: u32, i: u32| (p as f32 + (i as f32 + 0.5) / S as f32) / n as f32 * 2.0 - 1.0;
                let (u, v) = (at(x, i % S), at(y, i / S));
                let k = if tile.is_some() { 1.0 } else { 0.84 };
                on_mark += in_mark(u * k, v * k) as u32;
                on_tile += (tile.is_some() && in_tile(u, v)) as u32;
            }
            let all = on_mark.max(on_tile);
            let back = tile.unwrap_or(mark);
            for c in 0..3 {
                let sum = mark[c] as u32 * on_mark + back[c] as u32 * (all - on_mark);
                px.push(sum.checked_div(all).unwrap_or(0) as u8);
            }
            px.push((all * 255 / (S * S)) as u8);
        }
    }
    px
}

fn in_tile(x: f32, y: f32) -> bool {
    const R: f32 = 0.44;
    let d = |v: f32| (v.abs() - (0.97 - R)).max(0.0);
    d(x).hypot(d(y)) <= R
}

fn in_mark(x: f32, y: f32) -> bool {
    let (r, up) = (x.hypot(y), -y);
    // Saat yönünün tersine döner; ucu tepede sola bakar, önü boştur.
    let angle = up.atan2(x).to_degrees().rem_euclid(360.0);
    let arc = (r - 0.58).abs() <= 0.09 && !(90.0..165.0).contains(&angle);
    let head = (-0.36..=0.02).contains(&x) && (up - 0.58).abs() <= 0.25 * (x + 0.36) / 0.36;
    r <= 0.21 || arc || head
}
