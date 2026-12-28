//! Tool: decode the textures stored in an objects.bin into a contact sheet (raw RGBA, 16 per row).
fn be(b: &[u8], o: usize) -> usize { u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) as usize }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).unwrap();
    let count = be(&d, 8).min(a[3].parse().unwrap());
    let (cell, cols) = (128usize, 16usize);
    let rows = count.div_ceil(cols);
    let mut sheet = vec![0u8; cols * cell * rows * cell * 4];
    let mut o = 128;
    for i in 0..be(&d, 8) {
        let (alpha, w, h, mips) = (be(&d, o), be(&d, o + 4), be(&d, o + 8), be(&d, o + 12));
        o += 16;
        let size0 = (w / 4) * (h / 4) * if alpha == 1 { 16 } else { 8 };
        if i < count {
            let mut px = vec![0u32; w * h];
            if alpha == 1 { texture2ddecoder::decode_bc3(&d[o..o + size0], w, h, &mut px).unwrap() } else { texture2ddecoder::decode_bc1(&d[o..o + size0], w, h, &mut px).unwrap() }
            let (cx, cy) = ((i % cols) * cell, (i / cols) * cell);
            for y in 0..cell { for x in 0..cell {
                let p = px[(y * h / cell) * w + (x * w / cell)].to_le_bytes();
                let k = ((cy + y) * cols * cell + cx + x) * 4;
                sheet[k..k + 4].copy_from_slice(&[p[2], p[1], p[0], 255]);
            }}
        }
        for l in 0..mips { o += ((w >> l).max(4) / 4) * ((h >> l).max(4) / 4) * if alpha == 1 { 16 } else { 8 }; }
    }
    std::fs::write(&a[2], sheet).unwrap();
    println!("{} {}", cols * cell, rows * cell);
}
