//! Land textures: Mudcrab's KTX2 files in, Wii U-ready BC1 mip chains out.
//!
//! Skyrim's land diffuses are BC1/BC3 (sometimes BC7). The Wii U GPU samples BC1, BC2 and BC3
//! but not BC7, and one texture array needs one format, so every layer becomes BC1:
//!   - BC1 blocks are copied unchanged,
//!   - BC2/BC3 keep their colour half, reordered so BC1 reads it in four-colour mode,
//!   - anything else is decoded and re-encoded.

use std::fs;
use std::path::Path;

/// Texels per side of every packed layer.
pub const LAYER_SIZE: usize = 512;
/// 512, 256, ... 4: block-compressed mips stop at one block.
pub const LAYER_MIPS: usize = 8;

/// One packed layer: BC1 blocks for each mip, largest first, tightly packed.
pub struct Layer {
    pub levels: Vec<Vec<u8>>,
}

pub fn level_size(level: usize) -> usize {
    let side = (LAYER_SIZE >> level).max(4);
    side / 4 * (side / 4) * 8
}

struct Ktx2 {
    vk_format: u32,
    width: usize,
    height: usize,
    supercompression: u32,
    color_model: u8,
    levels: Vec<(usize, usize)>, // byte offset, byte length
    bytes: Vec<u8>,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

fn read_ktx2(path: &Path) -> Result<Ktx2, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    const MAGIC: [u8; 12] = [0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n'];
    if bytes.len() < 80 || bytes[..12] != MAGIC {
        return Err(format!("{} is not a KTX2 file", path.display()));
    }
    let bad = || format!("{} has a truncated header", path.display());
    let vk_format = u32_at(&bytes, 12).ok_or_else(bad)?;
    let width = u32_at(&bytes, 20).ok_or_else(bad)? as usize;
    let height = u32_at(&bytes, 24).ok_or_else(bad)? as usize;
    let level_count = (u32_at(&bytes, 40).ok_or_else(bad)?).max(1) as usize;
    let supercompression = u32_at(&bytes, 44).ok_or_else(bad)?;
    let mut levels = Vec::with_capacity(level_count);
    for i in 0..level_count {
        let base = 80 + i * 24;
        let offset = u64_at(&bytes, base).ok_or_else(bad)? as usize;
        let length = u64_at(&bytes, base + 8).ok_or_else(bad)? as usize;
        if offset.checked_add(length).is_none_or(|end| end > bytes.len()) {
            return Err(format!("{} level {i} runs past the end of the file", path.display()));
        }
        levels.push((offset, length));
    }
    // The data format descriptor's colour model tells Basis UASTC (166) from other vkFormat 0 data.
    let dfd = u32_at(&bytes, 48).ok_or_else(bad)? as usize;
    let color_model = bytes.get(dfd + 12).copied().unwrap_or(0);
    Ok(Ktx2 { vk_format, width, height, supercompression, color_model, levels, bytes })
}

impl Ktx2 {
    fn level(&self, index: usize) -> Result<Vec<u8>, String> {
        let (offset, length) = self.levels[index];
        let raw = &self.bytes[offset..offset + length];
        match self.supercompression {
            0 => Ok(raw.to_vec()),
            2 => zstd::decode_all(raw).map_err(|e| format!("zstd: {e}")),
            other => Err(format!("unsupported KTX2 supercompression {other}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc7,
    Rgba8,
    Bgra8,
    Uastc,
}

fn kind(vk_format: u32) -> Option<Kind> {
    match vk_format {
        131..=134 => Some(Kind::Bc1),
        135 | 136 => Some(Kind::Bc2),
        137 | 138 => Some(Kind::Bc3),
        139 | 140 => Some(Kind::Bc4),
        141 | 142 => Some(Kind::Bc5),
        145 | 146 => Some(Kind::Bc7),
        37 | 43 => Some(Kind::Rgba8),
        44 | 50 => Some(Kind::Bgra8),
        _ => None,
    }
}

fn ktx_kind(ktx: &Ktx2) -> Option<Kind> {
    if ktx.vk_format == 0 && ktx.color_model == 166 {
        return Some(Kind::Uastc);
    }
    kind(ktx.vk_format)
}

/// Basis UASTC blocks (what Mudcrab's GPU encoder writes) to RGBA8.
fn decode_uastc(data: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    use basis_universal::{DecodeFlags, LowLevelUastcTranscoder, SliceParametersUastc, TranscoderBlockFormat};
    let transcoder = LowLevelUastcTranscoder::new();
    let params = SliceParametersUastc {
        num_blocks_x: w.div_ceil(4) as u32,
        num_blocks_y: h.div_ceil(4) as u32,
        has_alpha: true,
        original_width: w as u32,
        original_height: h as u32,
    };
    let out = transcoder.transcode_slice(data, params, DecodeFlags::HIGH_QUALITY, TranscoderBlockFormat::RGBA32).ok()?;
    (out.len() >= w * h * 4).then(|| out[..w * h * 4].to_vec())
}

/// A BC2/BC3 colour block is always four-colour; BC1 reads c0 <= c1 as three-colour plus
/// transparent black. Swap the endpoints (and flip each index's low bit) so BC1 agrees.
fn colour_block_as_bc1(block: &[u8]) -> [u8; 8] {
    let mut out: [u8; 8] = block[..8].try_into().unwrap();
    let c0 = u16::from_le_bytes([out[0], out[1]]);
    let c1 = u16::from_le_bytes([out[2], out[3]]);
    if c0 < c1 {
        out[0..2].copy_from_slice(&c1.to_le_bytes());
        out[2..4].copy_from_slice(&c0.to_le_bytes());
        for b in &mut out[4..8] {
            *b ^= 0x55; // 0<->1, 2<->3 for all four 2-bit indices
        }
    } else if c0 == c1 {
        out[4..8].fill(0); // one colour: avoid index 3 (transparent in BC1)
    }
    out
}

/// Land is opaque, but some of Skyrim's BC1 land textures use three-colour blocks whose index 3
/// is transparent black: drawn as is, roads and dirt get black speckles. Use the block's
/// midpoint colour (index 2) for those texels instead.
fn opaque_bc1_block(block: &[u8]) -> [u8; 8] {
    let mut out: [u8; 8] = block.try_into().unwrap();
    let c0 = u16::from_le_bytes([out[0], out[1]]);
    let c1 = u16::from_le_bytes([out[2], out[3]]);
    if c0 <= c1 {
        for b in &mut out[4..8] {
            for k in 0..4 {
                if (*b >> (k * 2)) & 3 == 3 {
                    *b &= !(1 << (k * 2)); // 3 -> 2
                }
            }
        }
    }
    out
}

fn to_bc1(kind: Kind, data: &[u8], side: usize) -> Option<Vec<u8>> {
    let blocks = (side / 4) * (side / 4);
    match kind {
        Kind::Bc1 if data.len() >= blocks * 8 => Some(data[..blocks * 8].chunks_exact(8).flat_map(opaque_bc1_block).collect()),
        Kind::Bc2 | Kind::Bc3 if data.len() >= blocks * 16 => {
            let mut out = Vec::with_capacity(blocks * 8);
            for block in data[..blocks * 16].chunks_exact(16) {
                out.extend_from_slice(&colour_block_as_bc1(&block[8..]));
            }
            Some(out)
        }
        _ => None,
    }
}

fn decode_rgba(kind: Kind, data: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let mut px = vec![0u32; w * h];
    let ok = match kind {
        // BC1 keeps its 1-bit alpha: Skyrim cut-out textures (road edges, moss, decals) rely on it.
        Kind::Bc1 => texture2ddecoder::decode_bc1a(data, w, h, &mut px).is_ok(),
        Kind::Bc2 => texture2ddecoder::decode_bc2(data, w, h, &mut px).is_ok(),
        Kind::Bc3 => texture2ddecoder::decode_bc3(data, w, h, &mut px).is_ok(),
        Kind::Bc4 => texture2ddecoder::decode_bc4(data, w, h, &mut px).is_ok(),
        Kind::Bc5 => texture2ddecoder::decode_bc5(data, w, h, &mut px).is_ok(),
        Kind::Bc7 => texture2ddecoder::decode_bc7(data, w, h, &mut px).is_ok(),
        Kind::Uastc => return decode_uastc(data, w, h),
        Kind::Rgba8 | Kind::Bgra8 => {
            if data.len() < w * h * 4 {
                return None;
            }
            let mut out = data[..w * h * 4].to_vec();
            if kind == Kind::Bgra8 {
                for p in out.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
            }
            return Some(out);
        }
    };
    if !ok {
        return None;
    }
    // texture2ddecoder packs pixels as little-endian BGRA.
    let mut out = Vec::with_capacity(w * h * 4);
    for p in px {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend_from_slice(&[r, g, b, a]);
    }
    Some(out)
}

/// Box filter to exactly `side` x `side` (sources are powers of two at least as large).
fn resample(rgba: &[u8], w: usize, h: usize, side: usize) -> Vec<u8> {
    let (sx, sy) = ((w / side).max(1), (h / side).max(1));
    let mut out = vec![0u8; side * side * 4];
    for y in 0..side {
        for x in 0..side {
            let mut acc = [0u32; 4];
            for dy in 0..sy {
                for dx in 0..sx {
                    let px = ((x * sx + dx) % w, (y * sy + dy) % h);
                    let i = (px.1 * w + px.0) * 4;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u32;
                    }
                }
            }
            let n = (sx * sy) as u32;
            for c in 0..4 {
                out[(y * side + x) * 4 + c] = (acc[c] / n) as u8;
            }
        }
    }
    out
}

fn encode_bc1(rgba: &[u8], side: usize) -> Vec<u8> {
    // Land layers are opaque: drop alpha so the encoder never emits transparent (black) texels.
    let opaque: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let rgba = &opaque[..];
    let format = texpresso::Format::Bc1;
    let mut out = vec![0u8; format.compressed_size(side, side)];
    let params = texpresso::Params { algorithm: texpresso::Algorithm::ClusterFit, ..Default::default() };
    format.compress(rgba, side, side, params, &mut out);
    out
}

/// A flat grey layer for textures that are missing or in a format we cannot read.
pub fn placeholder() -> Layer {
    let levels = (0..LAYER_MIPS)
        .map(|level| {
            let side = (LAYER_SIZE >> level).max(4);
            encode_bc1(&[128, 120, 110, 255].repeat(side * side), side)
        })
        .collect();
    Layer { levels }
}

// ---------------------------------------------------------------------------------------
// A cache of converted textures on disk (the whole map packs thousands of areas that share
// their textures; each is encoded once, then read back).

static CACHE_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_cache_dir(dir: &Path) {
    if fs::create_dir_all(dir).is_ok() {
        let _ = CACHE_DIR.set(dir.to_path_buf());
    }
}

/// FNV-1a: the same key in every run (unlike Rust's hasher).
fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Where a texture converted with these settings is cached (None: no cache).
fn cache_path(path: &Path, settings: &str) -> Option<std::path::PathBuf> {
    let dir = CACHE_DIR.get()?;
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let mut h = fnv(path.to_string_lossy().as_bytes(), 0xcbf2_9ce4_8422_2325);
    h = fnv(settings.as_bytes(), h);
    h = fnv(&meta.len().to_le_bytes(), h);
    h = fnv(&modified.to_le_bytes(), h);
    Some(dir.join(format!("{:02x}/{h:016x}.bin", h & 0xff)))
}

fn cache_read(file: &Path) -> Option<(u32, u32, u32, Vec<Vec<u8>>)> {
    let d = fs::read(file).ok()?;
    if d.len() < 20 || &d[..4] != b"MCTC" {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let (a, w, h, n) = (u(4), u(8), u(12), u(16) as usize);
    let mut o = 20;
    let mut levels = Vec::with_capacity(n);
    for _ in 0..n {
        if o + 4 > d.len() {
            return None;
        }
        let len = u(o) as usize;
        o += 4;
        if o + len > d.len() {
            return None;
        }
        levels.push(d[o..o + len].to_vec());
        o += len;
    }
    Some((a, w, h, levels))
}

fn cache_write(file: &Path, a: u32, w: u32, h: u32, levels: &[Vec<u8>]) {
    let mut d = Vec::new();
    d.extend_from_slice(b"MCTC");
    for v in [a, w, h, levels.len() as u32] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for l in levels {
        d.extend_from_slice(&(l.len() as u32).to_le_bytes());
        d.extend_from_slice(l);
    }
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = file.with_extension("tmp");
    if fs::write(&tmp, d).is_ok() {
        let _ = fs::rename(&tmp, file);
    }
}

pub fn load_layer(path: &Path) -> Result<Layer, String> {
    let cached = cache_path(path, &format!("layer{LAYER_SIZE}/{LAYER_MIPS}"));
    if let Some(levels) = cached.as_ref().and_then(|c| cache_read(c)).map(|c| c.3) {
        if levels.len() == LAYER_MIPS {
            return Ok(Layer { levels });
        }
    }
    let layer = load_layer_uncached(path)?;
    if let Some(c) = cached {
        cache_write(&c, 0, LAYER_SIZE as u32, LAYER_SIZE as u32, &layer.levels);
    }
    Ok(layer)
}

fn load_layer_uncached(path: &Path) -> Result<Layer, String> {
    let ktx = read_ktx2(path)?;
    let kind = ktx_kind(&ktx)
        .ok_or_else(|| format!("{} uses texture format {} (not supported yet)", path.display(), ktx.vk_format))?;
    if ktx.width != ktx.height || !ktx.width.is_power_of_two() || ktx.width < 4 {
        return Err(format!("{} is {}x{}, expected a square power of two", path.display(), ktx.width, ktx.height));
    }

    let mut levels = Vec::with_capacity(LAYER_MIPS);
    let mut rgba_prev: Option<(Vec<u8>, usize)> = None;
    for level in 0..LAYER_MIPS {
        let side = (LAYER_SIZE >> level).max(4);
        // Use the file's own mip of this size when it has one and its blocks convert as-is.
        let source_level = (ktx.width >= side)
            .then(|| (ktx.width / side).trailing_zeros() as usize)
            .filter(|&l| l < ktx.levels.len());
        if let Some(l) = source_level {
            let data = ktx.level(l)?;
            if let Some(bc1) = to_bc1(kind, &data, side) {
                levels.push(bc1);
                rgba_prev = None;
                continue;
            }
            if let Some(rgba) = decode_rgba(kind, &data, side, side) {
                levels.push(encode_bc1(&rgba, side));
                rgba_prev = Some((rgba, side));
                continue;
            }
        }
        // Otherwise derive it: from the previous level if decoded, else from the largest level.
        let (rgba, from) = match rgba_prev.take() {
            Some(prev) => prev,
            None => {
                let data = ktx.level(0)?;
                let rgba = decode_rgba(kind, &data, ktx.width, ktx.height)
                    .ok_or_else(|| format!("{} could not be decoded", path.display()))?;
                (rgba, ktx.width)
            }
        };
        let small = resample(&rgba, from, from, side);
        levels.push(encode_bc1(&small, side));
        rgba_prev = Some((small, side));
    }
    Ok(Layer { levels })
}

/// An object texture: BC1 when opaque, BC3 when alpha matters (leaves, grass, fences).
pub struct ObjectTexture {
    pub alpha: bool,
    pub width: usize,
    pub height: usize,
    pub levels: Vec<Vec<u8>>,
}

/// Box filter to any smaller size.
fn resize(rgba: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Vec<u8> {
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut acc = [0u32; 4];
            for sy in y0..y1.min(h) {
                for sx in x0..x1.min(w) {
                    let i = (sy * w + sx) * 4;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u32;
                    }
                }
            }
            let n = ((y1.min(h) - y0) * (x1.min(w) - x0)).max(1) as u32;
            for c in 0..4 {
                out[(y * nw + x) * 4 + c] = (acc[c] / n) as u8;
            }
        }
    }
    out
}

pub fn object_level_dims(width: usize, height: usize, level: usize) -> (usize, usize) {
    ((width >> level).max(4), (height >> level).max(4))
}

pub fn object_level_bytes(alpha: bool, width: usize, height: usize, level: usize) -> usize {
    let (w, h) = object_level_dims(width, height, level);
    (w / 4) * (h / 4) * if alpha { 16 } else { 8 }
}

/// How an object texture is prepared.
#[derive(Clone, Copy, PartialEq)]
pub enum Prep {
    Plain,
    /// A greyscale effect texture (Skyrim's palette textures): white, the grey as alpha.
    Grey,
    /// A cut-out (grass, leaves, the boards of a roof or walkway): mips keep the share of texels
    /// that pass the alpha test, at the material's own cut-off (0..255).
    Cut(u8),
}

/// The texture's file and how to prepare it, from a texture key (path plus a suffix).
pub fn split_key(key: &str) -> (&str, Prep) {
    if let Some(p) = key.strip_suffix("#grey") {
        (p, Prep::Grey)
    } else if let Some(i) = key.rfind("#cut") {
        // "#cut" then the cut-off as three digits ("#cut200"); bare "#cut": Skyrim's usual half.
        let cut = key[i + 4..].parse::<u8>().unwrap_or(128);
        (&key[..i], Prep::Cut(cut))
    } else {
        (key, Prep::Plain)
    }
}

/// Share of texels at or above `threshold` alpha, with the alpha scaled by `scale`.
fn coverage(rgba: &[u8], threshold: f32, scale: f32) -> f32 {
    let n = rgba.len() / 4;
    let pass = rgba.chunks_exact(4).filter(|p| p[3] as f32 * scale >= threshold).count();
    pass as f32 / n.max(1) as f32
}

/// Scales a smaller mip's alpha so as many texels pass the alpha test as in the full size
/// (a box-filtered mip's alpha shrinks blades to nothing, or swells them into blobs).
fn keep_coverage(rgba: &mut [u8], target: f32, threshold: f32) {
    let (mut lo, mut hi) = (0.25f32, 8.0f32);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if coverage(rgba, threshold, mid) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let scale = (lo + hi) * 0.5;
    for p in rgba.chunks_exact_mut(4) {
        p[3] = (p[3] as f32 * scale).round().clamp(0.0, 255.0) as u8;
    }
}

/// Loads a model's diffuse at no more than `max` texels on its longer side, with full mips.
pub fn load_object_texture(path: &Path, max: usize, alpha: bool) -> Result<ObjectTexture, String> {
    load_object_texture_prepared(path, max, alpha, Prep::Plain)
}

pub fn load_object_texture_prepared(path: &Path, max: usize, alpha: bool, prep: Prep) -> Result<ObjectTexture, String> {
    let tag = match prep {
        Prep::Plain => "plain".to_string(),
        Prep::Grey => "grey".to_string(),
        Prep::Cut(c) => format!("cut{c}"),
    };
    let cached = cache_path(path, &format!("object/{max}/{alpha}/{tag}/3"));
    if let Some((a, w, h, levels)) = cached.as_ref().and_then(|c| cache_read(c)) {
        if (a != 0) == alpha && !levels.is_empty() {
            return Ok(ObjectTexture { alpha, width: w as usize, height: h as usize, levels });
        }
    }
    let tex = load_object_texture_uncached(path, max, alpha, prep)?;
    if let Some(c) = cached {
        cache_write(&c, tex.alpha as u32, tex.width as u32, tex.height as u32, &tex.levels);
    }
    Ok(tex)
}

fn load_object_texture_uncached(path: &Path, max: usize, alpha: bool, prep: Prep) -> Result<ObjectTexture, String> {
    let ktx = read_ktx2(path)?;
    let kind = ktx_kind(&ktx)
        .ok_or_else(|| format!("{} uses texture format {} (not supported yet)", path.display(), ktx.vk_format))?;
    if ktx.width < 1 || ktx.height < 1 {
        return Err(format!("{} has no size", path.display()));
    }
    // The first stored mip that fits, decoded; otherwise the top level, resized.
    let mut level = 0;
    while level + 1 < ktx.levels.len() && (ktx.width >> level).max(ktx.height >> level) > max {
        level += 1;
    }
    let (sw, sh) = ((ktx.width >> level).max(1), (ktx.height >> level).max(1));
    let data = ktx.level(level)?;
    let mut rgba = decode_rgba(kind, &data, sw, sh).ok_or_else(|| format!("{} could not be decoded", path.display()))?;
    // Fit within `max` and round up to whole 4x4 blocks.
    let scale = (sw.max(sh) as f32 / max as f32).max(1.0);
    let fit = |d: usize| (((d as f32 / scale).round() as usize).max(4)).next_power_of_two();
    let (width, height) = (fit(sw), fit(sh));
    if (width, height) != (sw, sh) {
        rgba = resize(&rgba, sw, sh, width, height);
    }
    if prep == Prep::Grey {
        // The grey is in alpha when the alpha says anything; otherwise in the colour.
        let alpha_varies = rgba.chunks_exact(4).any(|p| p[3] < 200);
        for p in rgba.chunks_exact_mut(4) {
            let g = if alpha_varies { p[3] } else { ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8 };
            p[0] = 255;
            p[1] = 255;
            p[2] = 255;
            p[3] = g;
        }
    }
    if !alpha {
        // Opaque surfaces: Skyrim keeps height or specular masks in alpha, and a BC1 encoder
        // reads low alpha as "transparent" (drawn black). Throw it away.
        for p in rgba.chunks_exact_mut(4) {
            p[3] = 255;
        }
    }
    // The test the shader makes (alpha below the material's cut-off is not drawn): each mip keeps
    // as many texels passing it as the full size has. Tested at a lower cut-off, the boards of a
    // roof or walkway (Skyrim cuts those at 200 of 255) fade out of the smaller mips and vanish
    // at a distance.
    let cut_threshold = match prep {
        Prep::Cut(c) => (c as f32).max(8.0),
        _ => 0.0,
    };
    let target = if matches!(prep, Prep::Cut(_)) && alpha { Some(coverage(&rgba, cut_threshold, 1.0)) } else { None };
    let format = if alpha { texpresso::Format::Bc3 } else { texpresso::Format::Bc1 };
    let params = texpresso::Params { algorithm: texpresso::Algorithm::RangeFit, ..Default::default() };
    let mut levels = Vec::new();
    let (mut cw, mut ch, mut current) = (width, height, rgba);
    loop {
        let mut out = vec![0u8; format.compressed_size(cw, ch)];
        format.compress(&current, cw, ch, params, &mut out);
        levels.push(out);
        if cw <= 4 && ch <= 4 {
            break;
        }
        let (nw, nh) = ((cw / 2).max(4), (ch / 2).max(4));
        current = resize(&current, cw, ch, nw, nh);
        if let Some(t) = target {
            keep_coverage(&mut current, t, cut_threshold);
        }
        (cw, ch) = (nw, nh);
    }
    Ok(ObjectTexture { alpha, width, height, levels })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC2/BC3 colour per the spec: always four colours, whatever the endpoint order.
    fn four_colour(block: &[u8]) -> Vec<[i32; 3]> {
        let rgb = |c: u16| [((c >> 11) & 31) as i32 * 255 / 31, ((c >> 5) & 63) as i32 * 255 / 63, (c & 31) as i32 * 255 / 31];
        let (a, b) = (rgb(u16::from_le_bytes([block[0], block[1]])), rgb(u16::from_le_bytes([block[2], block[3]])));
        let mix = |p: i32, q: i32| [(a[0] * p + b[0] * q) / 3, (a[1] * p + b[1] * q) / 3, (a[2] * p + b[2] * q) / 3];
        let palette = [a, b, mix(2, 1), mix(1, 2)];
        let bits = u32::from_le_bytes(block[4..8].try_into().unwrap());
        (0..16).map(|i| palette[((bits >> (2 * i)) & 3) as usize]).collect()
    }

    #[test]
    fn three_colour_land_blocks_lose_their_transparent_texels() {
        // c0 < c1: three-colour mode; every index 3 (transparent black) must become 2.
        let block = [0x00, 0x10, 0x00, 0x20, 0xFF, 0xE4, 0x1B, 0x33];
        let out = opaque_bc1_block(&block);
        assert_eq!(&out[..4], &block[..4]);
        for b in &out[4..8] {
            for k in 0..4 {
                assert_ne!((b >> (k * 2)) & 3, 3);
            }
        }
        assert_eq!(out[5], 0xA4); // 3,2,1,0 -> 2,2,1,0
        // Four-colour blocks are untouched.
        let four = [0x00, 0x20, 0x00, 0x10, 0xFF, 0xE4, 0x1B, 0x33];
        assert_eq!(opaque_bc1_block(&four), four);
    }

    #[test]
    fn bc3_colour_blocks_become_equivalent_bc1() {
        for (c0, c1) in [(0x1234u16, 0xF81Fu16), (0xF81F, 0x1234), (0x7777, 0x7777)] {
            let mut colour = [0u8; 8];
            colour[0..2].copy_from_slice(&c0.to_le_bytes());
            colour[2..4].copy_from_slice(&c1.to_le_bytes());
            colour[4..8].copy_from_slice(&[0b11_10_01_00, 0b00_01_10_11, 0xAA, 0x55]);
            let expected = four_colour(&colour);
            let mut got = vec![0u32; 16];
            texture2ddecoder::decode_bc1(&colour_block_as_bc1(&colour), 4, 4, &mut got).unwrap();
            for (e, g) in expected.iter().zip(&got) {
                let [b, gr, r, _] = g.to_le_bytes();
                for (x, y) in e.iter().zip([r, gr, b]) {
                    assert!((x - y as i32).abs() <= 2, "{c0:04X}/{c1:04X}: {e:?} vs {:?}", [r, gr, b]);
                }
            }
        }
    }
}

#[cfg(test)]
mod real_files {
    use super::*;

    /// Set MCWU_TEXTURE_DIR to a folder of converted KTX2 files to check real data; writes PPMs.
    #[test]
    fn decodes_real_land_textures() {
        let Ok(dir) = std::env::var("MCWU_TEXTURE_DIR") else { return };
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "ktx2") {
                continue;
            }
            let layer = load_layer(&path).unwrap();
            assert_eq!(layer.levels.len(), LAYER_MIPS);
            for (i, l) in layer.levels.iter().enumerate() {
                assert_eq!(l.len(), level_size(i), "{} level {i}", path.display());
            }
            let mut px = vec![0u32; LAYER_SIZE * LAYER_SIZE];
            texture2ddecoder::decode_bc1(&layer.levels[0], LAYER_SIZE, LAYER_SIZE, &mut px).unwrap();
            let mut ppm = format!("P6 {LAYER_SIZE} {LAYER_SIZE} 255\n").into_bytes();
            for p in px {
                let [b, g, r, _] = p.to_le_bytes();
                ppm.extend_from_slice(&[r, g, b]);
            }
            fs::write(path.with_extension("ppm"), ppm).unwrap();
        }
    }
}

/// A converted texture decoded to RGBA (at most `max` texels on its longer side): (pixels,
/// width, height).
pub fn load_rgba(path: &Path, max: usize) -> Result<(Vec<u8>, usize, usize), String> {
    let ktx = read_ktx2(path)?;
    let kind = ktx_kind(&ktx).ok_or_else(|| format!("{} uses texture format {} (not supported yet)", path.display(), ktx.vk_format))?;
    let mut level = 0;
    while level + 1 < ktx.levels.len() && (ktx.width >> level).max(ktx.height >> level) > max {
        level += 1;
    }
    let (w, h) = ((ktx.width >> level).max(1), (ktx.height >> level).max(1));
    let data = ktx.level(level)?;
    let rgba = decode_rgba(kind, &data, w, h).ok_or_else(|| format!("{} could not be decoded", path.display()))?;
    Ok((rgba, w, h))
}

// ---------------------------------------------------------------------------------------
// The shared texture store: every texture any pack uses, written once. Packs name a texture by
// its number in the store instead of carrying a copy, so the same rock, roof or face drawn in a
// hundred places takes its space on the SD card once.
//
// tex<N>.pak: the BC blocks of each texture's mips, one after another (a new file every 1 GB,
// well under FAT32's 4 GB limit). texstore.bin (big-endian): "MCTS", version u32 = 1, count
// u32, then per texture: pak file u32, offset u32, content hash u64.

const PAK_LIMIT: u64 = 1 << 30;

struct Store {
    dir: std::path::PathBuf,
    by_hash: std::collections::HashMap<u64, u32>,
    entries: Vec<(u32, u32, u64)>,
    file: u32,
    len: u64,
}

static STORE: std::sync::Mutex<Option<Store>> = std::sync::Mutex::new(None);

fn texture_hash(t: &ObjectTexture) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: u8| h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    for v in [t.alpha as u32, t.width as u32, t.height as u32, t.levels.len() as u32] {
        for b in v.to_le_bytes() {
            eat(b);
        }
    }
    for l in &t.levels {
        for &b in l {
            eat(b);
        }
    }
    h
}

/// Starts the store in `dir` (the SD card folder). `resume`: keep what is there and add to it.
pub fn open_store(dir: &Path, resume: bool) -> Result<usize, String> {
    let index = dir.join("texstore.bin");
    let mut s = Store { dir: dir.to_path_buf(), by_hash: Default::default(), entries: Vec::new(), file: 0, len: 0 };
    if resume {
        if let Ok(d) = fs::read(&index) {
            if d.len() >= 12 && &d[0..4] == b"MCTS" {
                let n = u32::from_be_bytes(d[8..12].try_into().unwrap()) as usize;
                for i in 0..n {
                    let o = 12 + i * 16;
                    if o + 16 > d.len() {
                        break;
                    }
                    let file = u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
                    let off = u32::from_be_bytes(d[o + 4..o + 8].try_into().unwrap());
                    let hash = u64::from_be_bytes(d[o + 8..o + 16].try_into().unwrap());
                    s.by_hash.insert(hash, s.entries.len() as u32);
                    s.entries.push((file, off, hash));
                }
            }
        }
        s.file = s.entries.last().map_or(0, |e| e.0);
        s.len = fs::metadata(dir.join(format!("tex{}.pak", s.file))).map(|m| m.len()).unwrap_or(0);
    } else {
        let _ = fs::remove_file(&index);
        for n in 0..64 {
            let _ = fs::remove_file(dir.join(format!("tex{n}.pak")));
        }
    }
    let count = s.entries.len();
    *STORE.lock().unwrap() = Some(s);
    Ok(count)
}

/// The texture's number in the store (adding it if it is new), or None without a store.
pub fn store_texture(t: &ObjectTexture) -> Option<u32> {
    let mut guard = STORE.lock().unwrap();
    let s = guard.as_mut()?;
    let hash = texture_hash(t);
    if let Some(&id) = s.by_hash.get(&hash) {
        return Some(id);
    }
    let bytes: usize = t.levels.iter().map(|l| l.len()).sum();
    if s.len > 0 && s.len + bytes as u64 > PAK_LIMIT {
        s.file += 1;
        s.len = 0;
    }
    let path = s.dir.join(format!("tex{}.pak", s.file));
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    use std::io::Write;
    for l in &t.levels {
        f.write_all(l).ok()?;
    }
    let id = s.entries.len() as u32;
    s.entries.push((s.file, s.len as u32, hash));
    s.by_hash.insert(hash, id);
    s.len += bytes as u64;
    Some(id)
}

/// Writes the store's index (after each pack, so a run cut short can be picked up again).
pub fn flush_store() -> Result<(usize, u64), String> {
    let guard = STORE.lock().unwrap();
    let Some(s) = guard.as_ref() else { return Ok((0, 0)) };
    let mut out = Vec::with_capacity(12 + s.entries.len() * 16);
    out.extend_from_slice(b"MCTS");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&(s.entries.len() as u32).to_be_bytes());
    for (file, off, hash) in &s.entries {
        out.extend_from_slice(&file.to_be_bytes());
        out.extend_from_slice(&off.to_be_bytes());
        out.extend_from_slice(&hash.to_be_bytes());
    }
    let path = s.dir.join("texstore.bin");
    let tmp = s.dir.join("texstore.tmp");
    fs::write(&tmp, out).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((s.entries.len(), s.file as u64 * PAK_LIMIT + s.len))
}

/// Writes a texture entry of a pack: its header, then its number in the store (alpha with the
/// top bit set) or, without a store, its blocks.
pub fn write_texture_entry(out: &mut dyn std::io::Write, t: &ObjectTexture) -> std::io::Result<usize> {
    match store_texture(t) {
        Some(id) => {
            for v in [t.alpha as u32 | 0x8000_0000, t.width as u32, t.height as u32, t.levels.len() as u32, id] {
                out.write_all(&v.to_be_bytes())?;
            }
            Ok(0)
        }
        None => {
            for v in [t.alpha as u32, t.width as u32, t.height as u32, t.levels.len() as u32] {
                out.write_all(&v.to_be_bytes())?;
            }
            let mut n = 0;
            for l in &t.levels {
                out.write_all(l)?;
                n += l.len();
            }
            Ok(n)
        }
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[test]
    fn the_store_keeps_one_copy_and_resumes() {
        let dir = std::env::temp_dir().join("wiiu-pack-store-test");
        let _ = fs::create_dir_all(&dir);
        open_store(&dir, false).unwrap();
        let a = ObjectTexture { alpha: false, width: 4, height: 4, levels: vec![vec![1u8; 8]] };
        let b = ObjectTexture { alpha: true, width: 4, height: 4, levels: vec![vec![2u8; 16]] };
        assert_eq!(store_texture(&a), Some(0));
        assert_eq!(store_texture(&b), Some(1));
        assert_eq!(store_texture(&a), Some(0));
        flush_store().unwrap();
        open_store(&dir, true).unwrap();
        assert_eq!(store_texture(&b), Some(1));
        let c = ObjectTexture { alpha: false, width: 4, height: 4, levels: vec![vec![3u8; 8]] };
        assert_eq!(store_texture(&c), Some(2));
        let (n, bytes) = flush_store().unwrap();
        assert_eq!((n, bytes), (3, 32));
        let pak = fs::read(dir.join("tex0.pak")).unwrap();
        assert_eq!(&pak[24..32], &[3u8; 8]);
        *STORE.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod cut_tests {
    use super::*;

    #[test]
    fn boards_cut_at_200_stay_solid_in_small_mips() {
        // Boards with one-texel gaps between them: alpha 255, a gap of 0 every fourth column.
        let (w, h) = (16, 16);
        let mut rgba = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[120, 90, 60, if x % 4 == 3 { 0 } else { 255 }]);
            }
        }
        let target = coverage(&rgba, 200.0, 1.0);
        let mut small = resize(&rgba, w, h, 4, 4);
        // Box-filtered, every texel is 191: below the cut-off, the whole roof would vanish.
        assert_eq!(coverage(&small, 200.0, 1.0), 0.0);
        keep_coverage(&mut small, target, 200.0);
        assert!(coverage(&small, 200.0, 1.0) >= 0.7);
        assert_eq!(split_key("a.ktx2#cut200").1 == Prep::Cut(200), true);
    }
}
