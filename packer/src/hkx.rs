//! Havok 2010.2 packfiles (`.hkx`, 64-bit little-endian, as Skyrim Special Edition ships them):
//! enough to read a character skeleton and spline-compressed animations.
//!
//! The file is a set of sections holding objects laid out as C structs; pointers are stored as
//! "fixups" (where a pointer lives -> what it points at) and each object's class name comes from
//! a "virtual fixup". Arrays are { pointer, size, capacity } triples.

use std::collections::HashMap;

pub struct Packfile<'a> {
    d: &'a [u8],
    /// Absolute file offset of a pointer -> absolute file offset of its target.
    pointers: HashMap<usize, usize>,
    /// Absolute offset of an object -> its class name.
    classes: Vec<(usize, String)>,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn i32_at(d: &[u8], o: usize) -> Option<i32> {
    u32_at(d, o).map(|v| v as i32)
}
fn f32_at(d: &[u8], o: usize) -> Option<f32> {
    u32_at(d, o).map(f32::from_bits)
}
fn cstr(d: &[u8], o: usize) -> Option<String> {
    let end = d.get(o..)?.iter().position(|&b| b == 0)? + o;
    Some(String::from_utf8_lossy(&d[o..end]).into_owned())
}

impl<'a> Packfile<'a> {
    pub fn parse(d: &'a [u8]) -> Result<Self, String> {
        if d.len() < 64 || d[..8] != [0x57, 0xE0, 0xE0, 0x57, 0x10, 0xC0, 0xC0, 0x10] {
            return Err("not a Havok packfile".into());
        }
        let version = i32_at(d, 12).unwrap();
        if d[16] != 8 || d[17] != 1 {
            return Err("only 64-bit little-endian Havok files are supported (Skyrim Special Edition)".into());
        }
        let sections = i32_at(d, 20).unwrap().max(0) as usize;
        let header = if version < 11 { 48 } else { 64 };
        let mut table = Vec::new();
        for i in 0..sections {
            let o = 64 + i * header;
            let v: Vec<u32> = (0..7).map(|k| u32_at(d, o + 20 + k * 4).unwrap_or(0)).collect();
            table.push(v);
        }
        let mut pointers = HashMap::new();
        let mut classes = Vec::new();
        for sec in &table {
            let base = sec[0] as usize;
            let (local, global, virt, exports) = (sec[1] as usize, sec[2] as usize, sec[3] as usize, sec[4] as usize);
            let mut o = local;
            while o + 8 <= global {
                let (src, dst) = (u32_at(d, base + o).unwrap_or(u32::MAX), u32_at(d, base + o + 4).unwrap_or(0));
                if src != u32::MAX {
                    pointers.insert(base + src as usize, base + dst as usize);
                }
                o += 8;
            }
            let mut o = global;
            while o + 12 <= virt && base + o + 12 <= d.len() {
                let (src, sec_i, dst) = (u32_at(d, base + o).unwrap(), u32_at(d, base + o + 4).unwrap() as usize, u32_at(d, base + o + 8).unwrap());
                if src != u32::MAX && sec_i < table.len() {
                    pointers.insert(base + src as usize, table[sec_i][0] as usize + dst as usize);
                }
                o += 12;
            }
            let mut o = virt;
            while o + 12 <= exports && base + o + 12 <= d.len() {
                let (src, sec_i, name) = (u32_at(d, base + o).unwrap(), u32_at(d, base + o + 4).unwrap() as usize, u32_at(d, base + o + 8).unwrap());
                if src != u32::MAX && sec_i < table.len() {
                    if let Some(n) = cstr(d, table[sec_i][0] as usize + name as usize) {
                        classes.push((base + src as usize, n));
                    }
                }
                o += 12;
            }
        }
        classes.sort();
        Ok(Packfile { d, pointers, classes })
    }

    pub fn objects(&self, class: &str) -> Vec<usize> {
        self.classes.iter().filter(|(_, c)| c == class).map(|(o, _)| *o).collect()
    }
    fn ptr(&self, at: usize) -> Option<usize> {
        self.pointers.get(&at).copied()
    }
    fn string(&self, at: usize) -> Option<String> {
        cstr(self.d, self.ptr(at)?)
    }
    /// An hkArray: (data offset, element count).
    fn array(&self, at: usize) -> (Option<usize>, usize) {
        (self.ptr(at), i32_at(self.d, at + 8).unwrap_or(0).max(0) as usize)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Qs {
    pub t: [f32; 3],
    pub r: [f32; 4], // x, y, z, w
    pub s: f32,
}

#[derive(Clone)]
pub struct Skeleton {
    pub name: String,
    pub bones: Vec<String>,
    pub parents: Vec<i16>,
    pub pose: Vec<Qs>,
}

/// The first hkaSkeleton in the file (Skyrim's character skeleton comes before the ragdoll one).
pub fn skeleton(pf: &Packfile) -> Result<Skeleton, String> {
    let o = *pf.objects("hkaSkeleton").first().ok_or("no skeleton in the file")?;
    let d = pf.d;
    let name = pf.string(o + 16).unwrap_or_default();
    let (p, n) = pf.array(o + 24);
    let parents: Vec<i16> = (0..n).map(|i| u16_at(d, p.unwrap() + i * 2).unwrap() as i16).collect();
    let (p, nb) = pf.array(o + 40);
    let bones: Vec<String> = (0..nb).map(|i| pf.string(p.unwrap() + i * 16).unwrap_or_default()).collect();
    let (p, nr) = pf.array(o + 56);
    let mut pose = Vec::with_capacity(nr);
    for i in 0..nr {
        let b = p.unwrap() + i * 48;
        let f = |k: usize| f32_at(d, b + k * 4).unwrap();
        pose.push(Qs { t: [f(0), f(1), f(2)], r: [f(4), f(5), f(6), f(7)], s: f(8) });
    }
    if parents.len() != bones.len() || pose.len() != bones.len() {
        return Err("skeleton tables disagree in length".into());
    }
    Ok(Skeleton { name, bones, parents, pose })
}

// ---------------------------------------------------------------------------------------
// Spline-compressed animation (hkaSplineCompressedAnimation)

#[derive(Clone)]
enum Track<const N: usize> {
    Static([f32; N]),
    Spline { degree: usize, knots: Vec<f32>, points: Vec<[f32; N]> },
}

struct Reader<'a> {
    d: &'a [u8],
    o: usize,
    base: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> Result<u8, String> {
        let v = *self.d.get(self.o).ok_or("animation data ends early")?;
        self.o += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let v = u16_at(self.d, self.o).ok_or("animation data ends early")?;
        self.o += 2;
        Ok(v)
    }
    fn f32(&mut self) -> Result<f32, String> {
        let v = f32_at(self.d, self.o).ok_or("animation data ends early")?;
        self.o += 4;
        Ok(v)
    }
    fn align(&mut self, a: usize) {
        let rel = self.o - self.base;
        self.o += (a - rel % a) % a;
    }
}

const ROT_ALIGN: [usize; 6] = [4, 1, 2, 1, 2, 4];
const ROT_SIZE: [usize; 6] = [4, 5, 6, 3, 8, 16];

fn read_quat(kind: usize, b: &[u8]) -> Result<[f32; 4], String> {
    let place = |t: [f32; 3], shift: usize, invert: bool| {
        let mut w = (1.0 - t[0] * t[0] - t[1] * t[1] - t[2] * t[2]).max(0.0).sqrt();
        if invert {
            w = -w;
        }
        let mut q = [0.0; 4];
        let mut k = 0;
        for (i, slot) in q.iter_mut().enumerate() {
            if i == shift {
                *slot = w;
            } else {
                *slot = t[k];
                k += 1;
            }
        }
        q
    };
    match kind {
        1 => {
            // THREECOMP40: three 12-bit components, the index of the dropped one, its sign.
            let mut v = 0u64;
            for (i, &x) in b[..5].iter().enumerate() {
                v |= (x as u64) << (8 * i);
            }
            let mask = (1u64 << 12) - 1;
            let fr = 0.000345436f32;
            let t = [0, 1, 2].map(|k| (((v >> (12 * k)) & mask) as f32 - (mask >> 1) as f32) * fr);
            Ok(place(t, ((v >> 36) & 3) as usize, (v >> 38) & 1 == 1))
        }
        2 => {
            // THREECOMP48: three 15-bit components; the spare bits say which is dropped.
            let x = u16::from_le_bytes([b[0], b[1]]);
            let y = u16::from_le_bytes([b[2], b[3]]);
            let z = u16::from_le_bytes([b[4], b[5]]);
            let shift = (((y >> 14) & 2) | ((x >> 15) & 1)) as usize;
            let mask = (1u16 << 15) - 1;
            let fr = 0.000043161f32;
            let t = [x, y, z].map(|c| ((c & mask) as f32 - (mask >> 1) as f32) * fr);
            Ok(place(t, shift, (z >> 15) & 1 == 1))
        }
        5 => Ok([0, 1, 2, 3].map(|k| f32::from_le_bytes(b[k * 4..k * 4 + 4].try_into().unwrap()))),
        other => Err(format!("rotation encoding {other} is not supported")),
    }
}

fn read_vector(r: &mut Reader, types: u8, quant: u8, default: [f32; 3]) -> Result<Track<3>, String> {
    let spline = [0, 1, 2].map(|a| (types >> (4 + a)) & 1 == 1);
    let fixed = [0, 1, 2].map(|a| (types >> a) & 1 == 1);
    if spline.iter().any(|&s| s) {
        let n = r.u16()? as usize;
        let degree = r.u8()? as usize;
        let knots: Vec<f32> = (0..n + degree + 2).map(|_| r.u8().map(|k| k as f32)).collect::<Result<_, _>>()?;
        r.align(4);
        let mut base = default;
        let mut ranges = [(0.0f32, 0.0f32); 3];
        for a in 0..3 {
            if spline[a] {
                ranges[a] = (r.f32()?, r.f32()?);
            } else if fixed[a] {
                base[a] = r.f32()?;
            }
        }
        let mut points = Vec::with_capacity(n + 1);
        for _ in 0..=n {
            let mut c = base;
            for a in 0..3 {
                if spline[a] {
                    let q = if quant == 0 { r.u8()? as f32 / 255.0 } else { r.u16()? as f32 / 65535.0 };
                    c[a] = ranges[a].0 + (ranges[a].1 - ranges[a].0) * q;
                }
            }
            points.push(c);
        }
        r.align(4);
        return Ok(Track::Spline { degree, knots, points });
    }
    let mut v = default;
    for a in 0..3 {
        if fixed[a] {
            v[a] = r.f32()?;
        }
    }
    r.align(4);
    Ok(Track::Static(v))
}

fn read_rotation(r: &mut Reader, types: u8, quant: usize) -> Result<Track<4>, String> {
    if quant >= ROT_SIZE.len() {
        return Err(format!("rotation encoding {quant} is not supported"));
    }
    if types & 0xF0 != 0 {
        let n = r.u16()? as usize;
        let degree = r.u8()? as usize;
        let knots: Vec<f32> = (0..n + degree + 2).map(|_| r.u8().map(|k| k as f32)).collect::<Result<_, _>>()?;
        r.align(ROT_ALIGN[quant]);
        let mut points = Vec::with_capacity(n + 1);
        for _ in 0..=n {
            let b = r.d.get(r.o..r.o + ROT_SIZE[quant]).ok_or("animation data ends early")?;
            points.push(read_quat(quant, b)?);
            r.o += ROT_SIZE[quant];
        }
        r.align(4);
        return Ok(Track::Spline { degree, knots, points });
    }
    if types & 0x0F != 0 {
        r.align(ROT_ALIGN[quant]);
        let b = r.d.get(r.o..r.o + ROT_SIZE[quant]).ok_or("animation data ends early")?;
        let q = read_quat(quant, b)?;
        r.o += ROT_SIZE[quant];
        r.align(4);
        return Ok(Track::Static(q));
    }
    r.align(4);
    Ok(Track::Static([0.0, 0.0, 0.0, 1.0]))
}

fn find_span(n: usize, p: usize, u: f32, knots: &[f32]) -> usize {
    if u >= knots[n + 1] {
        return n;
    }
    let (mut lo, mut hi) = (p, n + 1);
    let mut mid = (lo + hi) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            hi = mid;
        } else {
            lo = mid;
        }
        let next = (lo + hi) / 2;
        if next == mid {
            break;
        }
        mid = next;
    }
    mid
}

fn evaluate<const N: usize>(track: &Track<N>, u: f32) -> [f32; N] {
    match track {
        Track::Static(v) => *v,
        Track::Spline { degree, knots, points } => {
            let n = points.len() - 1;
            let p = *degree;
            let span = find_span(n, p, u, knots).max(p).min(n);
            // Cox-de Boor basis functions.
            let mut basis = vec![0.0f32; p + 1];
            basis[0] = 1.0;
            let mut left = vec![0.0f32; p + 1];
            let mut right = vec![0.0f32; p + 1];
            for j in 1..=p {
                left[j] = u - knots[span + 1 - j];
                right[j] = knots[span + j] - u;
                let mut saved = 0.0;
                for r in 0..j {
                    let den = right[r + 1] + left[j - r];
                    let tmp = if den != 0.0 { basis[r] / den } else { 0.0 };
                    basis[r] = saved + right[r + 1] * tmp;
                    saved = left[j - r] * tmp;
                }
                basis[j] = saved;
            }
            let mut out = [0.0; N];
            for (k, b) in basis.iter().enumerate() {
                let c = &points[span - p + k];
                for a in 0..N {
                    out[a] += b * c[a];
                }
            }
            out
        }
    }
}

pub struct Animation {
    pub duration: f32,
    pub frames: usize,
    /// Per block, per track: translation, rotation, scale.
    blocks: Vec<Vec<(Track<3>, Track<4>, Track<3>)>>,
    frames_per_block: usize,
    /// Bone index of each track (identity when the file has no binding table).
    pub track_bones: Vec<usize>,
}

pub fn animation(pf: &Packfile) -> Result<Animation, String> {
    let o = *pf.objects("hkaSplineCompressedAnimation").first().ok_or("no spline-compressed animation in the file")?;
    let d = pf.d;
    let tracks = i32_at(d, o + 24).unwrap_or(0).max(0) as usize;
    let frames = i32_at(d, o + 56).unwrap_or(0).max(0) as usize;
    let blocks = i32_at(d, o + 60).unwrap_or(0).max(0) as usize;
    let per_block = i32_at(d, o + 64).unwrap_or(1).max(2) as usize;
    let mask_size = i32_at(d, o + 68).unwrap_or(0).max(0) as usize;
    let (bo, nb) = pf.array(o + 88);
    let (dp, dn) = pf.array(o + 152);
    let (bo, dp) = (bo.ok_or("animation has no block table")?, dp.ok_or("animation has no data")?);
    let data = d.get(dp..dp + dn).ok_or("animation data ends early")?;
    let mut out = Vec::with_capacity(blocks);
    for b in 0..blocks.min(nb) {
        let start = u32_at(d, bo + b * 4).unwrap() as usize;
        let mut r = Reader { d: data, o: start + mask_size, base: start };
        r.align(4);
        let mut list = Vec::with_capacity(tracks);
        for t in 0..tracks {
            let m = data.get(start + t * 4..start + t * 4 + 4).ok_or("animation masks end early")?;
            let (q, pt, rt, st) = (m[0], m[1], m[2], m[3]);
            let pos = read_vector(&mut r, pt, q & 3, [0.0; 3])?;
            let rot = read_rotation(&mut r, rt, ((q >> 2) & 0xF) as usize)?;
            let sc = read_vector(&mut r, st, (q >> 6) & 3, [1.0; 3])?;
            list.push((pos, rot, sc));
        }
        out.push(list);
    }
    // The binding maps tracks to bones; an empty table means track i is bone i.
    let mut track_bones: Vec<usize> = (0..tracks).collect();
    if let Some(&binding) = pf.objects("hkaAnimationBinding").first() {
        let (p, n) = pf.array(binding + 32);
        if let (Some(p), true) = (p, n == tracks) {
            track_bones = (0..n).map(|i| u16_at(d, p + i * 2).unwrap() as i16 as usize).collect();
        }
    }
    Ok(Animation { duration: f32_at(d, o + 20).unwrap_or(0.0), frames, blocks: out, frames_per_block: per_block, track_bones })
}

impl Animation {
    /// Each track's local transform at a (fractional) frame.
    pub fn sample(&self, frame: f32) -> Vec<Qs> {
        let span = (self.frames_per_block - 1) as f32;
        let b = ((frame / span) as usize).min(self.blocks.len().saturating_sub(1));
        let u = frame - b as f32 * span;
        self.blocks[b]
            .iter()
            .map(|(p, r, s)| {
                let q = evaluate(r, u);
                let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt().max(1e-6);
                Qs { t: evaluate(p, u), r: q.map(|v| v / l), s: evaluate(s, u)[0] }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threecomp40_reconstructs_unit_quaternions() {
        // Components at the midpoint decode to zero: the dropped one becomes +-1.
        let mid = 2047u64;
        let v = mid | (mid << 12) | (mid << 24) | (3u64 << 36);
        let b = v.to_le_bytes();
        let q = read_quat(1, &b[..5]).unwrap();
        assert!((q[3] - 1.0).abs() < 1e-3 && q[0].abs() < 1e-3);
        let v = v | (1u64 << 38);
        let q = read_quat(1, &v.to_le_bytes()[..5]).unwrap();
        assert!((q[3] + 1.0).abs() < 1e-3);
    }

    #[test]
    fn a_linear_spline_interpolates_between_its_points() {
        let t = Track::<3>::Spline { degree: 1, knots: vec![0.0, 0.0, 10.0, 10.0], points: vec![[0.0; 3], [10.0, 20.0, 30.0]] };
        let v = evaluate(&t, 5.0);
        assert!((v[0] - 5.0).abs() < 1e-4 && (v[2] - 15.0).abs() < 1e-4);
    }
}
