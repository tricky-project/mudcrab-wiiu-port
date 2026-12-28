//! Where people can walk: Skyrim's navigation meshes, for followers, quest actors and the
//! cart in the opening.
//!
//! Each cell has one or more navmeshes (NAVM, NVNM data): vertices, triangles with their
//! neighbours, and links to triangles in other navmeshes (the next cell over). They are read
//! from `Skyrim.esm` and joined into one mesh per area.
//!
//! `<area>navmesh.bin`, big-endian:
//!   magic "MCWN", version u32 = 1, vertex_count u32, triangle_count u32
//!   vertices: x, y, z f32 (render units)
//!   triangles (28 bytes): 3 vertex indices u32, 3 neighbour triangles i32 (-1: none; edge k
//!     runs from vertex k to vertex k+1), flags u32 (Skyrim's triangle flags: 0x200 water,
//!     0x400 door)

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::objects::UNIT_SCALE;

fn le16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn lef(d: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

/// Where a navmesh lives.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    Grid { world: u32, x: i16, y: i16 },
    Cell(u32),
}

struct Mesh {
    verts: Vec<[f32; 3]>,
    /// v0, v1, v2, then per edge: neighbour (local index) or external link index, flags.
    tris: Vec<([u16; 3], [i16; 3], u16)>,
    /// External links: navmesh form id, triangle.
    links: Vec<(u32, u16)>,
}

pub struct NavIndex {
    by_place: HashMap<Place, Vec<u32>>,
    meshes: HashMap<u32, Mesh>,
}

fn parse(nv: &[u8]) -> Option<(Place, Mesh)> {
    if nv.len() < 20 {
        return None;
    }
    let world = le32(nv, 8);
    let place = if world != 0 {
        let p = le32(nv, 12);
        Place::Grid { world, x: (p >> 16) as u16 as i16, y: (p & 0xFFFF) as u16 as i16 }
    } else {
        Place::Cell(le32(nv, 12))
    };
    let mut o = 16;
    let need = |o: usize, n: usize| o + n <= nv.len();
    if !need(o, 4) {
        return None;
    }
    let nverts = le32(nv, o) as usize;
    o += 4;
    if !need(o, nverts * 12) {
        return None;
    }
    let verts = (0..nverts).map(|i| [lef(nv, o + i * 12), lef(nv, o + i * 12 + 4), lef(nv, o + i * 12 + 8)]).collect();
    o += nverts * 12;
    if !need(o, 4) {
        return None;
    }
    let ntris = le32(nv, o) as usize;
    o += 4;
    if !need(o, ntris * 16) {
        return None;
    }
    let tris = (0..ntris)
        .map(|i| {
            let b = o + i * 16;
            (
                [le16(nv, b), le16(nv, b + 2), le16(nv, b + 4)],
                [le16(nv, b + 6) as i16, le16(nv, b + 8) as i16, le16(nv, b + 10) as i16],
                le16(nv, b + 12),
            )
        })
        .collect();
    o += ntris * 16;
    let mut links = Vec::new();
    if need(o, 4) {
        let n = le32(nv, o) as usize;
        o += 4;
        if need(o, n * 10) {
            links = (0..n).map(|i| (le32(nv, o + i * 10 + 4), le16(nv, o + i * 10 + 8))).collect();
        }
    }
    Some((place, Mesh { verts, tris, links }))
}

impl NavIndex {
    pub fn scan(esm: &Path) -> Result<NavIndex, String> {
        let d = fs::read(esm).map_err(|e| format!("{}: {e}", esm.display()))?;
        let mut by_place: HashMap<Place, Vec<u32>> = HashMap::new();
        let mut meshes = HashMap::new();
        let mut o = 0usize;
        while o + 24 <= d.len() {
            let typ = &d[o..o + 4];
            let size = le32(&d, o + 4) as usize;
            if typ == b"GRUP" {
                o += 24;
                continue;
            }
            let flags = le32(&d, o + 8);
            let id = le32(&d, o + 12);
            let end = (o + 24 + size).min(d.len());
            if typ == b"NAVM" {
                let raw = &d[o + 24..end];
                let body: Vec<u8> = if flags & 0x0004_0000 != 0 && raw.len() > 4 {
                    miniz_oxide::inflate::decompress_to_vec_zlib(&raw[4..]).unwrap_or_default()
                } else {
                    raw.to_vec()
                };
                let mut q = 0usize;
                let mut big: Option<usize> = None;
                while q + 6 <= body.len() {
                    let mut n = le16(&body, q + 4) as usize;
                    if &body[q..q + 4] == b"XXXX" && q + 10 <= body.len() {
                        big = Some(le32(&body, q + 6) as usize); // the next subrecord is bigger than 64 KB
                        q += 6 + n;
                        continue;
                    }
                    if let Some(b) = big.take() {
                        n = b;
                    }
                    if &body[q..q + 4] == b"NVNM" {
                        if let Some((place, mesh)) = parse(&body[q + 6..(q + 6 + n).min(body.len())]) {
                            by_place.entry(place).or_default().push(id);
                            meshes.insert(id, mesh);
                        }
                    }
                    q += 6 + n;
                }
            }
            o = end;
        }
        Ok(NavIndex { by_place, meshes })
    }

    /// Joins the navmeshes of `places` and writes them; returns the triangle count.
    pub fn write(&self, path: &Path, places: &[Place]) -> Result<usize, String> {
        let mut ids: Vec<u32> = places.iter().filter_map(|p| self.by_place.get(p)).flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let mut base_vert = HashMap::new();
        let mut base_tri = HashMap::new();
        let (mut nv, mut nt) = (0usize, 0usize);
        for id in &ids {
            let m = &self.meshes[id];
            base_vert.insert(*id, nv);
            base_tri.insert(*id, nt);
            nv += m.verts.len();
            nt += m.tris.len();
        }
        let mut out = Vec::with_capacity(16 + nv * 12 + nt * 28);
        out.extend_from_slice(b"MCWN");
        for v in [1u32, nv as u32, nt as u32] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for id in &ids {
            for p in &self.meshes[id].verts {
                for v in shared::coordinates::creation_to_runtime_vector(*p).map(|v| v / UNIT_SCALE) {
                    out.extend_from_slice(&v.to_be_bytes());
                }
            }
        }
        for id in &ids {
            let m = &self.meshes[id];
            let (bv, bt) = (base_vert[id], base_tri[id]);
            for (vs, edges, flags) in &m.tris {
                for v in vs {
                    let v = *v as usize;
                    let index = if v < m.verts.len() { bv + v } else { bv };
                    out.extend_from_slice(&(index as u32).to_be_bytes());
                }
                for (k, e) in edges.iter().enumerate() {
                    let n: i64 = if *e < 0 {
                        -1
                    } else if flags & (1 << k) != 0 {
                        // A link into another navmesh (the next cell, usually).
                        m.links.get(*e as usize).and_then(|(mesh, tri)| {
                            let other = self.meshes.get(mesh)?;
                            let base = *base_tri.get(mesh)?;
                            ((*tri as usize) < other.tris.len()).then(|| (base + *tri as usize) as i64)
                        }).unwrap_or(-1)
                    } else if (*e as usize) < m.tris.len() {
                        (bt + *e as usize) as i64
                    } else {
                        -1
                    };
                    out.extend_from_slice(&(n as i32).to_be_bytes());
                }
                out.extend_from_slice(&(*flags as u32 & !7).to_be_bytes());
            }
        }
        fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(nt)
    }
}
