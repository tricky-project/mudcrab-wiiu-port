//! worldmap.bin: a picture of a whole world seen from above, for the GamePad's map. Drawn from
//! the landscape itself (heights, hill shading, snow on the peaks, water where cells have it).
//!
//! Format (big-endian): "MCWM", version u32 = 1, width u32, height u32, mip count u32, left f32,
//! top f32 (render space x and z of the picture's top-left corner), units per pixel f32, then
//! the BC1 blocks of each mip.

use crate::{decode_vhgt, Layer, SIDE, UNIT_SCALE};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::Path;

/// Pixels per cell side.
const PX: usize = 8;

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Colour for a height (Creation units): low green-brown, rock above, snow on the peaks.
fn ground(h: f32) -> [f32; 3] {
    let low = [0.42, 0.44, 0.33];
    let mid = [0.50, 0.46, 0.39];
    let rock = [0.56, 0.55, 0.53];
    let snow = [0.90, 0.91, 0.93];
    if h < 6000.0 {
        mix(low, mid, h / 6000.0)
    } else if h < 14000.0 {
        mix(mid, rock, (h - 6000.0) / 8000.0)
    } else {
        mix(rock, snow, (h - 14000.0) / 5000.0)
    }
}

pub fn write_map(path: &Path, db: &Connection, world: i64, cache: &HashMap<u32, (Vec<Layer>, Option<f32>)>) -> Result<(usize, usize), String> {
    let mut stmt = db
        .prepare("SELECT c.id, c.grid_x, c.grid_y, l.heightmap FROM cells c JOIN land l ON l.cell_id = c.id WHERE c.worldspace_id = ?1 AND c.grid_x IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([world], |r| Ok((r.get::<_, i64>(0)? as u32, (r.get::<_, i32>(1)?, r.get::<_, i32>(2)?), r.get::<_, Vec<u8>>(3)?)))
        .map_err(|e| e.to_string())?;
    let mut cells: HashMap<(i32, i32), (Vec<f32>, Option<f32>)> = HashMap::new();
    for (id, g, v) in rows.filter_map(Result::ok) {
        if let Some(h) = decode_vhgt(&v) {
            cells.insert(g, (h, cache.get(&id).and_then(|c| c.1)));
        }
    }
    if cells.is_empty() {
        return Err("the world has no landscape".into());
    }
    let minx = cells.keys().map(|g| g.0).min().unwrap();
    let maxx = cells.keys().map(|g| g.0).max().unwrap();
    let miny = cells.keys().map(|g| g.1).min().unwrap();
    let maxy = cells.keys().map(|g| g.1).max().unwrap();
    let w = ((maxx - minx + 1) as usize * PX + 3) / 4 * 4;
    let h = ((maxy - miny + 1) as usize * PX + 3) / 4 * 4;
    // Heights per pixel (NaN: no land there), and water.
    let step = (SIDE - 1) / PX;
    let mut height = vec![f32::NAN; w * h];
    let mut water = vec![f32::NAN; w * h];
    for (&(gx, gy), (hs, wl)) in &cells {
        for j in 0..PX {
            for i in 0..PX {
                let px = (gx - minx) as usize * PX + i;
                let py = (maxy - gy) as usize * PX + (PX - 1 - j);
                // Row 0 of a heightmap is the cell's south edge.
                height[py * w + px] = hs[(j * step) * SIDE + i * step];
                water[py * w + px] = wl.unwrap_or(f32::NAN);
            }
        }
    }
    let at = |x: isize, y: isize| -> f32 {
        let x = x.clamp(0, w as isize - 1) as usize;
        let y = y.clamp(0, h as isize - 1) as usize;
        height[y * w + x]
    };
    let units = (crate::CELL_UNITS / PX as f32) as f32; // Creation units per pixel
    let mut rgba = vec![0u8; w * h * 4];
    let edge = [0.16, 0.17, 0.19];
    for y in 0..h {
        for x in 0..w {
            let hh = height[y * w + x];
            let c = if hh.is_nan() {
                edge
            } else {
                let (xi, yi) = (x as isize, y as isize);
                let get = |dx: isize, dy: isize| {
                    let v = at(xi + dx, yi + dy);
                    if v.is_nan() { hh } else { v }
                };
                // Light from the north-west, as on Skyrim's own map.
                let dx = (get(1, 0) - get(-1, 0)) / (2.0 * units);
                let dy = (get(0, 1) - get(0, -1)) / (2.0 * units);
                let n = [-dx, 1.0, -dy];
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                let l = [-0.6f32, 0.7, -0.4];
                let ll = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
                let shade = ((n[0] * l[0] + n[1] * l[1] + n[2] * l[2]) / (len * ll)).clamp(0.0, 1.0);
                let wl = water[y * w + x];
                if !wl.is_nan() && hh < wl {
                    let depth = ((wl - hh) / 1500.0).clamp(0.0, 1.0);
                    mix([0.33, 0.42, 0.47], [0.20, 0.27, 0.33], depth)
                } else {
                    let g = ground(hh);
                    let s = 0.45 + 0.75 * shade;
                    [g[0] * s, g[1] * s, g[2] * s]
                }
            };
            for k in 0..3 {
                rgba[(y * w + x) * 4 + k] = (c[k] * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            rgba[(y * w + x) * 4 + 3] = 255;
        }
    }
    let format = texpresso::Format::Bc1;
    let params = texpresso::Params { algorithm: texpresso::Algorithm::RangeFit, ..Default::default() };
    let mut levels = Vec::new();
    let (mut lw, mut lh, mut cur) = (w, h, rgba);
    loop {
        let mut block = vec![0u8; format.compressed_size(lw, lh)];
        format.compress(&cur, lw, lh, params, &mut block);
        levels.push(block);
        if lw <= 64 || lh <= 64 || (lw / 2) % 4 != 0 || (lh / 2) % 4 != 0 || levels.len() >= 4 {
            break;
        }
        let (nw, nh) = (lw / 2, lh / 2);
        let mut next = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for k in 0..4 {
                    let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(dx, dy)| cur[((y * 2 + dy) * lw + x * 2 + dx) * 4 + k] as u32).sum();
                    next[(y * nw + x) * 4 + k] = (s / 4) as u8;
                }
            }
        }
        (lw, lh, cur) = (nw, nh, next);
    }
    let mut file = Vec::new();
    file.extend_from_slice(b"MCWM");
    for v in [1u32, w as u32, h as u32, levels.len() as u32] {
        file.extend_from_slice(&v.to_be_bytes());
    }
    let left = minx as f32 * crate::CELL_UNITS / UNIT_SCALE;
    let top = -((maxy + 1) as f32 * crate::CELL_UNITS) / UNIT_SCALE;
    for v in [left, top, units / UNIT_SCALE] {
        file.extend_from_slice(&v.to_be_bytes());
    }
    for l in &levels {
        file.extend_from_slice(l);
    }
    std::fs::write(path, file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((w, h))
}
