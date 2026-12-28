//! Skyrim Special Edition `.nif` meshes (20.2.0.7, Bethesda stream 100): the parts needed to
//! draw skinned characters — BSTriShape geometry (or the skin partition's copy of it), bone
//! weights, the bones' names and bind transforms, the diffuse texture and alpha settings.
//!
//! Mudcrab's converter keeps characters' geometry but not their skinning, so the packer reads
//! the original meshes from the game's archives.

pub type Mat = [[f32; 4]; 4]; // row-major: m[row][col]

pub const IDENTITY: Mat = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

#[derive(Clone)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub weights: [f32; 4],
    pub bones: [u8; 4],
}

#[derive(Clone)]
pub struct Shape {
    pub name: String,
    pub vertices: Vec<Vertex>,
    pub triangles: Vec<[u32; 3]>,
    /// Bone names, indexed by the vertices' bone indices.
    pub bones: Vec<String>,
    /// Per bone: mesh space -> bone space at bind time (Skyrim's NiSkinData bone transforms).
    pub binds: Vec<Mat>,
    pub diffuse: Option<String>,
    pub alpha_test: Option<u8>,
    pub alpha_blend: bool,
    pub double_sided: bool,
    /// Shape space -> file root (its own transform and its parent nodes'), for rigid meshes
    /// such as weapons.
    pub world: Mat,
    /// Body slots its dismemberment partitions belong to (bit n: slot 30 + n), 0 when unknown.
    pub slots: u32,
    /// Skyrim's lighting shader type (4 FaceGen face, 5 skin tint, 6 hair tint, 16 eyes; 0 for
    /// effect shaders) and the tint colour the file stores for skin and hair.
    pub shader_type: u32,
    #[allow(dead_code)]
    pub tint: Option<[f32; 3]>,
    /// Every texture slot of a lighting shader's texture set (0 diffuse, 1 normal, 6 FaceGen tint...).
    #[allow(dead_code)]
    pub texture_slots: Vec<String>,
}

/// Skyrim body-part ids (30..61, or 130.., 230.. for head and section variants) as slot bits.
fn body_part_slot(id: u16) -> u32 {
    let n = if id >= 100 { id % 100 } else { id };
    if (30..62).contains(&n) { 1 << (n - 30) } else { 0 }
}

pub fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [[0.0f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            o[r][c] = (0..4).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    o
}

struct R<'a> {
    d: &'a [u8],
    o: usize,
}

impl R<'_> {
    fn bytes(&mut self, n: usize) -> Result<&[u8], String> {
        let b = self.d.get(self.o..self.o + n).ok_or("nif ends early")?;
        self.o += n;
        Ok(b)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn floats<const N: usize>(&mut self) -> Result<[f32; N], String> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Ok(out)
    }
    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.bytes(n).map(|_| ())
    }
}

fn half(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1F) as i32;
    let m = (h & 0x3FF) as f32;
    if e == 0 {
        s * m * 2f32.powi(-24)
    } else if e == 31 {
        if m == 0.0 { s * f32::INFINITY } else { f32::NAN }
    } else {
        s * (1.0 + m / 1024.0) * 2f32.powi(e - 15)
    }
}

pub struct Nif<'a> {
    d: &'a [u8],
    strings: Vec<String>,
    blocks: Vec<(String, usize, usize)>,
}

impl<'a> Nif<'a> {
    pub fn parse(d: &'a [u8]) -> Result<Self, String> {
        let nl = d.iter().position(|&b| b == b'\n').ok_or("not a nif")?;
        if !d.starts_with(b"Gamebryo File Format") {
            return Err("not a nif".into());
        }
        let mut r = R { d, o: nl + 1 };
        let version = r.u32()?;
        r.u8()?;
        let _user = r.u32()?;
        let blocks = r.u32()? as usize;
        let bs = r.u32()?;
        if version != 0x1402_0007 || bs != 100 {
            return Err(format!("nif version {version:08X}/{bs} is not Skyrim Special Edition's"));
        }
        for _ in 0..3 {
            let n = r.u8()? as usize;
            r.skip(n)?;
        }
        let types: Vec<String> = (0..r.u16()?)
            .map(|_| {
                let n = r.u32()? as usize;
                Ok(String::from_utf8_lossy(r.bytes(n)?).into_owned())
            })
            .collect::<Result<_, String>>()?;
        let index: Vec<u16> = (0..blocks).map(|_| r.u16()).collect::<Result<_, _>>()?;
        let sizes: Vec<u32> = (0..blocks).map(|_| r.u32()).collect::<Result<_, _>>()?;
        let nstr = r.u32()? as usize;
        r.u32()?;
        let strings: Vec<String> = (0..nstr)
            .map(|_| {
                let n = r.u32()? as usize;
                Ok(String::from_utf8_lossy(r.bytes(n)?).into_owned())
            })
            .collect::<Result<_, String>>()?;
        let groups = r.u32()? as usize;
        r.skip(groups * 4)?;
        let mut o = r.o;
        let mut list = Vec::with_capacity(blocks);
        for i in 0..blocks {
            let t = types.get((index[i] & 0x7FFF) as usize).cloned().unwrap_or_default();
            list.push((t, o, sizes[i] as usize));
            o += sizes[i] as usize;
        }
        Ok(Nif { d, strings, blocks: list })
    }

    fn block(&self, i: i32) -> Option<(&str, R<'a>)> {
        let (t, o, _) = self.blocks.get(usize::try_from(i).ok()?)?;
        Some((t.as_str(), R { d: self.d, o: *o }))
    }

    fn string(&self, i: i32) -> String {
        usize::try_from(i).ok().and_then(|i| self.strings.get(i)).cloned().unwrap_or_default()
    }

    /// NiAVObject's fields: name and local transform.
    fn avobject(&self, r: &mut R) -> Result<(String, Mat), String> {
        let name = self.string(r.i32()?);
        let n = r.u32()? as usize;
        r.skip(n * 4)?; // extra data
        r.i32()?; // controller
        r.u32()?; // flags
        let t: [f32; 3] = r.floats()?;
        let m: [f32; 9] = r.floats()?;
        let s = r.f32()?;
        r.i32()?; // collision object
        let mut out = IDENTITY;
        for row in 0..3 {
            for col in 0..3 {
                out[row][col] = m[row * 3 + col] * s;
            }
            out[row][3] = t[row];
        }
        Ok((name, out))
    }

    fn node_name(&self, i: i32) -> String {
        self.block(i).and_then(|(_, mut r)| self.avobject(&mut r).ok()).map(|n| n.0).unwrap_or_default()
    }

    fn textures(&self, i: i32) -> Vec<String> {
        let Some((_, mut r)) = self.block(i) else { return Vec::new() };
        let n = r.i32().unwrap_or(0).max(0);
        (0..n)
            .map_while(|_| {
                let l = r.u32().ok()? as usize;
                Some(String::from_utf8_lossy(r.bytes(l).ok()?).into_owned())
            })
            .collect()
    }

    /// (diffuse texture, double-sided) from a BSLightingShaderProperty or BSEffectShaderProperty.
    fn shader(&self, i: i32) -> (Option<String>, bool) {
        let Some((t, mut r)) = self.block(i) else { return (None, false) };
        let parse = |r: &mut R, lighting: bool| -> Result<(Option<String>, bool), String> {
            if lighting {
                r.u32()?; // shader type
            }
            r.i32()?;
            let n = r.u32()? as usize;
            r.skip(n * 4)?;
            r.i32()?;
            let _f1 = r.u32()?;
            let f2 = r.u32()?;
            r.skip(16)?; // uv offset, scale
            let two_sided = f2 & 0x10 != 0; // SLSF2_Double_Sided
            if lighting {
                let set = r.i32()?;
                Ok((self.textures(set).into_iter().next().filter(|s| !s.is_empty()), two_sided))
            } else {
                let l = r.u32()? as usize;
                let src = String::from_utf8_lossy(r.bytes(l)?).into_owned();
                Ok((Some(src).filter(|s| !s.is_empty()), two_sided))
            }
        };
        match t {
            "BSLightingShaderProperty" => parse(&mut r, true).unwrap_or((None, false)),
            "BSEffectShaderProperty" => parse(&mut r, false).unwrap_or((None, false)),
            _ => (None, false),
        }
    }

    /// A lighting shader's type, tint colour (skin and hair tint types) and texture slots.
    fn lighting(&self, i: i32) -> (u32, Option<[f32; 3]>, Vec<String>) {
        let Some((t, mut r)) = self.block(i) else { return (0, None, Vec::new()) };
        if t != "BSLightingShaderProperty" {
            return (0, None, Vec::new());
        }
        let mut f = || -> Result<(u32, Option<[f32; 3]>, Vec<String>), String> {
            let kind = r.u32()?;
            r.i32()?; // name
            let n = r.u32()? as usize;
            r.skip(n * 4)?;
            r.i32()?; // controller
            r.skip(8)?; // flags
            r.skip(16)?; // uv offset, scale
            let set = r.i32()?;
            r.skip(12 + 4)?; // emissive colour, multiple
            r.skip(4)?; // clamp mode
            r.skip(4 * 3)?; // alpha, refraction, glossiness
            r.skip(12 + 4)?; // specular colour, strength
            r.skip(8)?; // lighting effects
            let tint = if kind == 5 || kind == 6 { Some(r.floats::<3>()?) } else { None };
            Ok((kind, tint, self.textures(set)))
        };
        f().unwrap_or((0, None, Vec::new()))
    }

    fn alpha(&self, i: i32) -> (Option<u8>, bool) {
        let Some((_, mut r)) = self.block(i) else { return (None, false) };
        let mut f = || -> Result<(Option<u8>, bool), String> {
            r.i32()?;
            let n = r.u32()? as usize;
            r.skip(n * 4)?;
            r.i32()?;
            let flags = r.u16()?;
            let threshold = r.u8()?;
            Ok(((flags & 0x200 != 0).then_some(threshold), flags & 1 != 0))
        };
        f().unwrap_or((None, false))
    }

    /// Parent of every block that a node lists as a child.
    fn parents(&self) -> Vec<Option<usize>> {
        let mut parent = vec![None; self.blocks.len()];
        for (i, (t, o, _)) in self.blocks.iter().enumerate() {
            if !(t.ends_with("Node") || t == "NiSwitchNode" || t == "BSOrderedNode" || t == "BSValueNode") {
                continue;
            }
            let mut r = R { d: self.d, o: *o };
            if self.avobject(&mut r).is_err() {
                continue;
            }
            let Ok(n) = r.u32() else { continue };
            for _ in 0..n.min(4096) {
                match r.i32() {
                    Ok(c) if c >= 0 && (c as usize) < parent.len() => parent[c as usize] = Some(i),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        parent
    }

    fn local(&self, i: usize) -> Mat {
        let (_, o, _) = &self.blocks[i];
        let mut r = R { d: self.d, o: *o };
        self.avobject(&mut r).map(|(_, m)| m).unwrap_or(IDENTITY)
    }

    /// Furniture markers (where an actor sits or lies): offset and heading, in file space.
    pub fn furniture_markers(&self) -> Vec<([f32; 3], f32)> {
        let mut out = Vec::new();
        for (t, o, _) in &self.blocks {
            if t != "BSFurnitureMarkerNode" && t != "BSFurnitureMarker" {
                continue;
            }
            let mut r = R { d: self.d, o: *o };
            let mut read = || -> Result<(), String> {
                r.i32()?; // name
                let n = r.u32()? as usize;
                for _ in 0..n.min(16) {
                    let off: [f32; 3] = r.floats()?;
                    let heading = r.f32()?;
                    let _kind = r.u16()?;
                    let _entry = r.u16()?;
                    out.push((off, heading));
                }
                Ok(())
            };
            let _ = read();
        }
        out
    }

    /// Every triangle shape in the file.
    pub fn shapes(&self) -> Result<Vec<Shape>, String> {
        let mut out = Vec::new();
        let parents = self.parents();
        for (i, (t, o, _)) in self.blocks.iter().enumerate() {
            if !matches!(t.as_str(), "BSTriShape" | "BSDynamicTriShape" | "BSSubIndexTriShape") {
                continue;
            }
            let mut r = R { d: self.d, o: *o };
            let (name, local) = self.avobject(&mut r)?;
            // The file's root node is where the mesh is attached, so its own transform is left out.
            let mut world = local;
            let mut at = parents[i];
            while let Some(p) = at {
                if parents[p].is_none() {
                    break;
                }
                world = mul(&self.local(p), &world);
                at = parents[p];
            }
            r.skip(16)?; // bounding sphere
            let (skin, shader, alpha) = (r.i32()?, r.i32()?, r.i32()?);
            let desc = r.u64()?;
            let ntri = r.u16()? as usize;
            let nvert = r.u16()? as usize;
            let dsize = r.u32()? as usize;
            let mut vertices = Vec::new();
            let mut triangles = Vec::new();
            if dsize > 0 {
                let stride = ((desc & 0xF) * 4) as usize;
                vertices = read_vertices(desc, r.bytes(stride * nvert)?, nvert)?;
                for _ in 0..ntri {
                    triangles.push([r.u16()? as u32, r.u16()? as u32, r.u16()? as u32]);
                }
            }
            r.u32()?; // particle data size
            let mut bones = Vec::new();
            let mut binds = Vec::new();
            let mut slots = 0u32;
            if let Some((skin_type, mut sr)) = self.block(skin) {
                let dismember = skin_type == "BSDismemberSkinInstance";
                let (data, partition, _root) = (sr.i32()?, sr.i32()?, sr.i32()?);
                let n = sr.u32()? as usize;
                let refs: Vec<i32> = (0..n).map(|_| sr.i32()).collect::<Result<_, _>>()?;
                bones = refs.iter().map(|&b| self.node_name(b)).collect();
                if dismember {
                    let parts = sr.u32().unwrap_or(0).min(64);
                    for _ in 0..parts {
                        let _flags = sr.u16().unwrap_or(0);
                        slots |= body_part_slot(sr.u16().unwrap_or(0));
                    }
                }
                if let Some((_, mut dr)) = self.block(data) {
                    dr.skip(52)?; // skin transform
                    let nb = dr.u32()? as usize;
                    let has_weights = dr.u8()? != 0;
                    for _ in 0..nb {
                        let m: [f32; 9] = dr.floats()?;
                        let t: [f32; 3] = dr.floats()?;
                        let s = dr.f32()?;
                        dr.skip(16)?;
                        let count = dr.u16()? as usize;
                        if has_weights {
                            dr.skip(count * 6)?;
                        }
                        let mut b = IDENTITY;
                        for row in 0..3 {
                            for col in 0..3 {
                                b[row][col] = m[row * 3 + col] * s;
                            }
                            b[row][3] = t[row];
                        }
                        binds.push(b);
                    }
                }
                // Skinned SE meshes usually keep their vertices in the skin partition.
                if vertices.is_empty() {
                    if let Some((_, mut pr)) = self.block(partition) {
                        let parts = pr.u32()? as usize;
                        let total = pr.u32()? as usize;
                        let stride = pr.u32()? as usize;
                        let vdesc = pr.u64()?;
                        let count = if stride > 0 { total / stride } else { 0 };
                        vertices = read_vertices(vdesc, pr.bytes(total)?, count)?;
                        for _ in 0..parts {
                            let pnv = pr.u16()? as usize;
                            let pnt = pr.u16()? as usize;
                            let pnb = pr.u16()? as usize;
                            let pns = pr.u16()? as usize;
                            let pnw = pr.u16()? as usize;
                            pr.skip(pnb * 2)?;
                            if pr.u8()? != 0 {
                                pr.skip(pnv * 2)?;
                            }
                            if pr.u8()? != 0 {
                                pr.skip(pnv * pnw * 4)?;
                            }
                            let strips: Vec<usize> = (0..pns).map(|_| pr.u16().map(|v| v as usize)).collect::<Result<_, _>>()?;
                            if pr.u8()? != 0 {
                                if pns > 0 {
                                    pr.skip(strips.iter().sum::<usize>() * 2)?;
                                } else {
                                    pr.skip(pnt * 6)?;
                                }
                            }
                            if pr.u8()? != 0 {
                                pr.skip(pnv * pnw)?;
                            }
                            pr.u8()?; // LOD level
                            pr.u8()?; // global vertex buffer
                            pr.u64()?; // vertex desc
                            for _ in 0..pnt {
                                triangles.push([pr.u16()? as u32, pr.u16()? as u32, pr.u16()? as u32]);
                            }
                        }
                    }
                }
            }
            if t == "BSDynamicTriShape" {
                // FaceGen heads: positions in a float4 array after the shape's own data.
                let mut r2 = R { d: self.d, o: *o };
                self.avobject(&mut r2)?;
                r2.skip(16 + 12)?;
                let d2 = r2.u64()?;
                let nt = r2.u16()? as usize;
                let nv = r2.u16()? as usize;
                let ds = r2.u32()? as usize;
                if ds > 0 {
                    r2.skip(((d2 & 0xF) * 4) as usize * nv + 6 * nt)?;
                }
                r2.u32()?;
                let dynamic = r2.u32()? as usize / 16;
                if dynamic == vertices.len() {
                    for v in vertices.iter_mut() {
                        let p: [f32; 4] = r2.floats()?;
                        v.pos = [p[0], p[1], p[2]];
                    }
                }
            }
            if vertices.is_empty() || triangles.is_empty() {
                continue;
            }
            if triangles.iter().flatten().any(|&v| v as usize >= vertices.len()) {
                return Err(format!("shape {name} has triangles outside its vertices"));
            }
            let (diffuse, double_sided) = self.shader(shader);
            let (shader_type, tint, texture_slots) = self.lighting(shader);
            let (alpha_test, alpha_blend) = self.alpha(alpha);
            out.push(Shape { name, vertices, triangles, bones, binds, diffuse, alpha_test, alpha_blend, double_sided, world, slots, shader_type, tint, texture_slots });
        }
        Ok(out)
    }
}

/// SSE vertex records: offsets come from the vertex descriptor (in 4-byte units).
fn read_vertices(desc: u64, data: &[u8], count: usize) -> Result<Vec<Vertex>, String> {
    let stride = ((desc & 0xF) * 4) as usize;
    let flags = desc >> 44;
    let off = |k: u32| (((desc >> (4 * k)) & 0xF) * 4) as usize;
    if stride == 0 || data.len() < stride * count {
        return Err("vertex data is shorter than its description".into());
    }
    let le16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let le32 = |b: &[u8], o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let v = &data[i * stride..(i + 1) * stride];
        let pos = if flags & 0x001 != 0 { [le32(v, 0), le32(v, 4), le32(v, 8)] } else { [0.0; 3] };
        let uv = if flags & 0x002 != 0 {
            let o = off(2);
            [half(le16(v, o)), half(le16(v, o + 2))]
        } else {
            [0.0; 2]
        };
        let normal = if flags & 0x008 != 0 {
            let o = off(4);
            [0, 1, 2].map(|k| v[o + k] as f32 / 127.5 - 1.0)
        } else {
            [0.0, 0.0, 1.0]
        };
        let (weights, bones) = if flags & 0x040 != 0 {
            let o = off(7);
            ([0, 1, 2, 3].map(|k| half(le16(v, o + k * 2))), [v[o + 8], v[o + 9], v[o + 10], v[o + 11]])
        } else {
            ([1.0, 0.0, 0.0, 0.0], [0; 4])
        };
        out.push(Vertex { pos, normal, uv, weights, bones });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_decode() {
        assert_eq!(half(0x3C00), 1.0);
        assert_eq!(half(0xC000), -2.0);
        assert!((half(0x3555) - 0.333).abs() < 1e-3);
    }
}
