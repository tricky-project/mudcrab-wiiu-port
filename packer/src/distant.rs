//! distant.bin: the whole of a world's landscape, coarse, for the horizon. The packs only hold
//! the land near the player (a tile and its margin); this fills the view out to the fog with
//! the rest of Skyrim's hills and mountains, so no edge of the land is ever in sight.
//!
//! The land is cut into chunks of 4 x 4 cells with a vertex every 512 Creation units (17 x 17
//! per chunk), each vertex coloured with its land textures' average colour times the LAND
//! vertex colour, water drawn flat where a cell has it. It sits a little below the real land so
//! the detailed terrain covers it wherever both are drawn.
//!
//! Format (big-endian): "MCWD", version u32 = 1, chunk count u32, vertices per side u32 = 17,
//! cells per chunk side u32 = 4, then per chunk: min cell x i32, min cell y i32, bounding sphere
//! (x, y, z, radius f32, render space), then 289 vertices of 20 bytes: x, y, z f32, normal
//! snorm8 x3 + 0, colour rgba8.

use crate::{decode_vhgt, paint_quadrant, Layer, CELL_UNITS, QUAD_SIDE, SIDE, UNIT_SCALE};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const CHUNK: i32 = 4;
const STEP: usize = 8; // land samples between distant vertices
const PER_CELL: i32 = ((SIDE - 1) / STEP) as i32; // 4
const VSIDE: usize = (CHUNK * PER_CELL + 1) as usize; // 17
/// Render units the distant land sits below the real land.
const SINK: f32 = 1.2;

struct LandCell {
    heights: Vec<f32>,
    colours: Option<Vec<u8>>,
    /// Per vertex of the 33 x 33 grid: the land textures' colour there (0..1).
    paint: Vec<[f32; 3]>,
    water: Option<f32>,
}

/// The average colour of each land texture (from the converted files, small).
fn texture_colours(root: &Path, diffuse: &HashMap<u32, String>) -> HashMap<u32, [f32; 3]> {
    let mut out = HashMap::new();
    for (&id, path) in diffuse {
        let twin = path.replace(".ktx2", ".opensky-srgb.ktx2");
        let rgba = crate::textures::load_rgba(&root.join(path), 32).or_else(|_| crate::textures::load_rgba(&root.join(&twin), 32));
        let c = match rgba {
            Ok((px, w, h)) if w * h > 0 => {
                let mut s = [0f32; 3];
                for p in px.chunks_exact(4) {
                    for k in 0..3 {
                        s[k] += p[k] as f32;
                    }
                }
                let n = (w * h) as f32 * 255.0;
                [s[0] / n, s[1] / n, s[2] / n]
            }
            _ => [0.45, 0.42, 0.36],
        };
        out.insert(id, c);
    }
    out
}

pub fn write_distant(path: &Path, root: &Path, db: &Connection, world: i64, cache: &HashMap<u32, (Vec<Layer>, Option<f32>)>) -> Result<usize, String> {
    let diffuse = crate::diffuse_paths(db)?;
    let tex = texture_colours(root, &diffuse);
    let tex_of = |t: u32| tex.get(&t).copied().unwrap_or([0.45, 0.42, 0.36]);
    let mut stmt = db
        .prepare("SELECT c.id, c.grid_x, c.grid_y, l.heightmap, l.vclr FROM cells c JOIN land l ON l.cell_id = c.id WHERE c.worldspace_id = ?1 AND c.grid_x IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([world], |r| {
            Ok((r.get::<_, i64>(0)? as u32, (r.get::<_, i32>(1)?, r.get::<_, i32>(2)?), r.get::<_, Vec<u8>>(3)?, r.get::<_, Option<Vec<u8>>>(4)?))
        })
        .map_err(|e| e.to_string())?;
    let origins = [(0usize, 0usize), (16, 0), (0, 16), (16, 16)];
    let mut cells: HashMap<(i32, i32), LandCell> = HashMap::new();
    for (id, g, v, vclr) in rows.filter_map(Result::ok) {
        let Some(heights) = decode_vhgt(&v) else { continue };
        let (layers, water) = cache.get(&id).map(|(l, w)| (l.as_slice(), *w)).unwrap_or((&[], None));
        let mut paint = vec![[0.45f32, 0.42, 0.36]; SIDE * SIDE];
        for (q, &(ox, oy)) in origins.iter().enumerate() {
            let p = paint_quadrant(&layers.iter().filter(|l| l.quadrant == q as u8).collect::<Vec<_>>());
            let cols = p.textures.map(tex_of);
            for qy in 0..QUAD_SIDE {
                for qx in 0..QUAD_SIDE {
                    let w = p.weights[qy * QUAD_SIDE + qx];
                    let mut c = [0f32; 3];
                    for i in 0..4 {
                        for k in 0..3 {
                            c[k] += cols[i][k] * w[i] as f32 / 255.0;
                        }
                    }
                    paint[(oy + qy) * SIDE + ox + qx] = c;
                }
            }
        }
        cells.insert(g, LandCell { heights, colours: vclr.filter(|c| c.len() >= SIDE * SIDE * 3), paint, water });
    }
    if cells.is_empty() {
        return Err("the world has no landscape".into());
    }
    // A land sample by global sample index (32 per cell), from whichever cell holds it.
    let sample = |sx: i64, sy: i64| -> Option<(&LandCell, usize)> {
        let span = (SIDE - 1) as i64;
        let (cx, cy) = (sx.div_euclid(span), sy.div_euclid(span));
        let (lx, ly) = (sx.rem_euclid(span) as usize, sy.rem_euclid(span) as usize);
        if let Some(c) = cells.get(&(cx as i32, cy as i32)) {
            return Some((c, ly * SIDE + lx));
        }
        // The last row or column of the neighbour to the south or west.
        if lx == 0 {
            if let Some(c) = cells.get(&(cx as i32 - 1, cy as i32)) {
                return Some((c, ly * SIDE + SIDE - 1));
            }
        }
        if ly == 0 {
            if let Some(c) = cells.get(&(cx as i32, cy as i32 - 1)) {
                return Some((c, (SIDE - 1) * SIDE + lx));
            }
        }
        None
    };
    // The height drawn (water's surface over a lake or the sea) and colour of a sample.
    let water_colour = [0.24f32, 0.31, 0.35];
    let point = |sx: i64, sy: i64| -> Option<(f32, [f32; 3])> {
        let (c, i) = sample(sx, sy)?;
        let h = c.heights[i];
        if let Some(w) = c.water {
            if h < w {
                return Some((w, water_colour));
            }
        }
        let vc = c.colours.as_ref().map_or([1.0; 3], |v| [v[i * 3] as f32 / 255.0, v[i * 3 + 1] as f32 / 255.0, v[i * 3 + 2] as f32 / 255.0]);
        let p = c.paint[i];
        Some((h, [p[0] * vc[0], p[1] * vc[1], p[2] * vc[2]]))
    };
    let mut chunks: BTreeMap<(i32, i32), ()> = BTreeMap::new();
    for &(x, y) in cells.keys() {
        chunks.insert((x.div_euclid(CHUNK), y.div_euclid(CHUNK)), ());
    }
    let mut body = Vec::new();
    let mut count = 0usize;
    let spacing = (STEP as f32) * crate::VERTEX_SPACING; // Creation units between vertices
    for &(tx, ty) in chunks.keys() {
        let (cx0, cy0) = (tx * CHUNK, ty * CHUNK);
        let s0x = cx0 as i64 * (SIDE - 1) as i64;
        let s0y = cy0 as i64 * (SIDE - 1) as i64;
        let mut verts: Vec<(f32, [f32; 3], [f32; 3])> = Vec::with_capacity(VSIDE * VSIDE);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for j in 0..VSIDE {
            for i in 0..VSIDE {
                let sx = s0x + (i * STEP) as i64;
                let sy = s0y + (j * STEP) as i64;
                let (mut h, c) = point(sx, sy).unwrap_or((-3000.0, [0.12, 0.13, 0.15]));
                // Under the real land everywhere around the vertex (not just at it), so where the
                // two overlap the coarse land never shows through a hollow.
                let r = (STEP / 2) as i64;
                for oy in -r..=r {
                    for ox in -r..=r {
                        if let Some(p) = point(sx + ox, sy + oy) {
                            h = h.min(p.0);
                        }
                    }
                }
                let hx0 = point(sx - STEP as i64, sy).map_or(h, |p| p.0);
                let hx1 = point(sx + STEP as i64, sy).map_or(h, |p| p.0);
                let hy0 = point(sx, sy - STEP as i64).map_or(h, |p| p.0);
                let hy1 = point(sx, sy + STEP as i64).map_or(h, |p| p.0);
                let dx = (hx1 - hx0) / (2.0 * spacing);
                let dy = (hy1 - hy0) / (2.0 * spacing);
                let len = (dx * dx + dy * dy + 1.0).sqrt();
                lo = lo.min(h);
                hi = hi.max(h);
                verts.push((h, [-dx / len, 1.0 / len, dy / len], c));
            }
        }
        let half = CHUNK as f32 * CELL_UNITS / UNIT_SCALE * 0.5;
        let centre = [
            cx0 as f32 * CELL_UNITS / UNIT_SCALE + half,
            (lo + hi) * 0.5 / UNIT_SCALE,
            -(cy0 as f32 * CELL_UNITS / UNIT_SCALE + half),
        ];
        let hh = (hi - lo) * 0.5 / UNIT_SCALE;
        let radius = (2.0 * half * half + hh * hh).sqrt();
        body.extend_from_slice(&cx0.to_be_bytes());
        body.extend_from_slice(&cy0.to_be_bytes());
        for v in [centre[0], centre[1], centre[2], radius] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        for (k, (h, n, c)) in verts.iter().enumerate() {
            let (i, j) = (k % VSIDE, k / VSIDE);
            let x = cx0 as f32 * CELL_UNITS + i as f32 * spacing;
            let y = cy0 as f32 * CELL_UNITS + j as f32 * spacing;
            for v in [x / UNIT_SCALE, h / UNIT_SCALE - SINK, -y / UNIT_SCALE] {
                body.extend_from_slice(&v.to_be_bytes());
            }
            for v in n {
                body.push((v * 127.0).round().clamp(-127.0, 127.0) as i8 as u8);
            }
            body.push(0);
            for v in c {
                body.push((v * 255.0).round().clamp(0.0, 255.0) as u8);
            }
            body.push(255);
        }
        count += 1;
    }
    let mut file = Vec::with_capacity(20 + body.len());
    file.extend_from_slice(b"MCWD");
    for v in [1u32, count as u32, VSIDE as u32, CHUNK as u32] {
        file.extend_from_slice(&v.to_be_bytes());
    }
    file.extend_from_slice(&body);
    std::fs::write(path, file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distant_land_and_world_map_cover_every_cell() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER, grid_y INTEGER, interior_name TEXT);
             CREATE TABLE land (cell_id INTEGER, heightmap BLOB, vclr BLOB);
             CREATE TABLE landscape_textures (id INTEGER PRIMARY KEY, texture_set_id INTEGER);
             CREATE TABLE texture_sets (id INTEGER PRIMARY KEY, diffuse_path TEXT);",
        )
        .unwrap();
        let mut id = 1;
        for x in -3..3 {
            for y in -2..3 {
                // A slope rising to the north: each row 4 units (x8) above the last.
                let mut blob = (100.0f32 * y as f32).to_le_bytes().to_vec();
                for row in 0..SIDE {
                    for col in 0..SIDE {
                        blob.push(if col == 0 { 4 } else { 0 });
                        let _ = row;
                    }
                }
                db.execute("INSERT INTO cells VALUES (?1, 60, ?2, ?3, NULL)", rusqlite::params![id, x, y]).unwrap();
                db.execute("INSERT INTO land VALUES (?1, ?2, NULL)", rusqlite::params![id, blob]).unwrap();
                id += 1;
            }
        }
        let dir = std::env::temp_dir().join("wiiu-pack-distant-test");
        let _ = std::fs::create_dir_all(&dir);
        let cache = HashMap::new();
        let n = write_distant(&dir.join("distant.bin"), &dir, &db, 60, &cache).unwrap();
        // x -3..2 is chunks -1 and 0; y -2..2 is chunks -1 and 0.
        assert_eq!(n, 4);
        let d = std::fs::read(dir.join("distant.bin")).unwrap();
        assert_eq!(&d[0..4], b"MCWD");
        assert_eq!(d.len(), 20 + n * (24 + VSIDE * VSIDE * 20));
        let (w, h) = crate::worldmap::write_map(&dir.join("worldmap.bin"), &db, 60, &cache).unwrap();
        assert_eq!((w, h), (6 * 8, 5 * 8 + 0));
        let m = std::fs::read(dir.join("worldmap.bin")).unwrap();
        assert_eq!(&m[0..4], b"MCWM");
        assert!(m.len() > 32 + (w / 4) * (h / 4) * 8 - 1);
    }
}
