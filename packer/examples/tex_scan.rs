//! Tool: decode every texture in an objects.bin (level 0) to raw RGBA files texNNN.rgba, print sizes.
fn be(b: &[u8], o: usize) -> usize { u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) as usize }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).unwrap();
    let mut o = 128;
    for i in 0..be(&d, 8) {
        let (alpha, w, h, mips) = (be(&d, o), be(&d, o + 4), be(&d, o + 8), be(&d, o + 12));
        o += 16;
        let size0 = (w / 4) * (h / 4) * if alpha == 1 { 16 } else { 8 };
        let mut px = vec![0u32; w * h];
        if alpha == 1 { texture2ddecoder::decode_bc3(&d[o..o + size0], w, h, &mut px).unwrap() } else { texture2ddecoder::decode_bc1(&d[o..o + size0], w, h, &mut px).unwrap() }
        let rgba: Vec<u8> = px.iter().flat_map(|p| { let b = p.to_le_bytes(); [b[2], b[1], b[0], b[3]] }).collect();
        std::fs::write(format!("{}/tex{:03}.rgba", a[2], i), rgba).unwrap();
        println!("{i} {alpha} {w} {h}");
        for l in 0..mips { o += ((w >> l).max(4) / 4) * ((h >> l).max(4) / 4) * if alpha == 1 { 16 } else { 8 }; }
    }
}
