//! Tool: decode every mip of texture N in an objects.bin to raw RGBA files texN_mL.rgba.
fn be(b: &[u8], o: usize) -> usize { u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) as usize }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).unwrap();
    let want: Vec<usize> = a[3..].iter().map(|s| s.parse().unwrap()).collect();
    let mut o = 128;
    for i in 0..be(&d, 8) {
        let (alpha, w, h, mips) = (be(&d, o), be(&d, o + 4), be(&d, o + 8), be(&d, o + 12));
        o += 16;
        for l in 0..mips {
            let (lw, lh) = ((w >> l).max(4), (h >> l).max(4));
            let size = (lw / 4) * (lh / 4) * if alpha == 1 { 16 } else { 8 };
            if want.contains(&i) {
                let mut px = vec![0u32; lw * lh];
                if alpha == 1 { texture2ddecoder::decode_bc3(&d[o..o + size], lw, lh, &mut px).unwrap() } else { texture2ddecoder::decode_bc1(&d[o..o + size], lw, lh, &mut px).unwrap() }
                let rgba: Vec<u8> = px.iter().flat_map(|p| { let b = p.to_le_bytes(); [b[2], b[1], b[0], b[3]] }).collect();
                std::fs::write(format!("{}/tex{:03}_m{}_{}x{}.rgba", a[2], i, l, lw, lh), rgba).unwrap();
            }
            o += size;
        }
    }
}
