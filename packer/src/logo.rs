//! The title screen's logo: Skyrim's own dragon emblem (meshes/loadscreenart/loadscreenlogo.nif,
//! the model the game shows on its menu and loading screens), drawn here once into a picture
//! with its textures and lit like brushed silver.
//!
//! Output: `logo.bin`: "MCWL", version u32 = 1, width u32, height u32, mip count u32, then BC3
//! mips largest first.

use crate::actors::Game;
use crate::nif;
use std::path::Path;

const WIDTH: usize = 384;
const HEIGHT: usize = 720;
const SUPER: usize = 2; // samples per pixel each way, for smooth edges

fn sample(tex: &(Vec<u8>, usize, usize), u: f32, v: f32) -> [f32; 4] {
    let (pix, w, h) = tex;
    let x = ((u.rem_euclid(1.0)) * *w as f32) as usize % w;
    let y = ((v.rem_euclid(1.0)) * *h as f32) as usize % h;
    let p = &pix[(y * w + x) * 4..];
    [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0, p[3] as f32 / 255.0]
}

pub fn write_logo(game: &Game, converted: &Path, out: &Path) -> Result<(), String> {
    let data = game.read("meshes/loadscreenart/loadscreenlogo.nif").ok_or("the logo model (loadscreenlogo.nif) is not in the game's archives")?;
    let shapes = nif::Nif::parse(&data)?.shapes()?;
    let diffuse = textures_of(converted, "textures/interface/objects/logo02_d");
    let normals = textures_of(converted, "textures/interface/objects/logo02_n");

    // The emblem stands in x (across) and z (up); it faces along y. Look at whichever side
    // most of it faces.
    let mut verts: Vec<([f32; 3], [f32; 3], [f32; 2])> = Vec::new();
    let mut tris: Vec<[usize; 3]> = Vec::new();
    for s in &shapes {
        let base = verts.len();
        let m = &s.world;
        for v in &s.vertices {
            let p = [0, 1, 2].map(|r| m[r][0] * v.pos[0] + m[r][1] * v.pos[1] + m[r][2] * v.pos[2] + m[r][3]);
            let n = [0, 1, 2].map(|r| m[r][0] * v.normal[0] + m[r][1] * v.normal[1] + m[r][2] * v.normal[2]);
            verts.push((p, n, v.uv));
        }
        tris.extend(s.triangles.iter().map(|t| [base + t[0] as usize, base + t[1] as usize, base + t[2] as usize]));
    }
    if tris.is_empty() {
        return Err("the logo model has no triangles".into());
    }
    let facing: f32 = verts.iter().map(|v| v.1[1]).sum();
    let toward = if facing < 0.0 { -1.0 } else { 1.0 }; // the side the emblem faces (its y)
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in &verts {
        for k in 0..3 {
            lo[k] = lo[k].min(v.0[k]);
            hi[k] = hi[k].max(v.0[k]);
        }
    }
    let (sw, sh) = (WIDTH * SUPER, HEIGHT * SUPER);
    let scale = ((sw as f32 * 0.96) / (hi[0] - lo[0])).min((sh as f32 * 0.96) / (hi[2] - lo[2]));
    let cx = (lo[0] + hi[0]) * 0.5;
    let cz = (lo[2] + hi[2]) * 0.5;
    // Seen from the front: x to the right (mirrored when looking from -y), z up.
    let to_screen = |p: [f32; 3]| -> (f32, f32, f32) {
        let x = (p[0] - cx) * scale * -toward + sw as f32 * 0.5;
        let y = sh as f32 * 0.5 - (p[2] - cz) * scale;
        (x, y, p[1] * toward) // larger: nearer the viewer
    };
    let mut depth = vec![f32::MIN; sw * sh];
    let mut colour = vec![[0.0f32; 4]; sw * sh];
    let light = {
        let l = [-0.45f32, 0.75 * toward, 0.55]; // from the upper left, in front
        let n = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        l.map(|v| v / n)
    };
    for t in &tris {
        let (a, b, c) = (verts[t[0]], verts[t[1]], verts[t[2]]);
        let (pa, pb, pc) = (to_screen(a.0), to_screen(b.0), to_screen(c.0));
        let area = (pb.0 - pa.0) * (pc.1 - pa.1) - (pb.1 - pa.1) * (pc.0 - pa.0);
        if area.abs() < 1e-6 {
            continue;
        }
        let minx = pa.0.min(pb.0).min(pc.0).floor().max(0.0) as usize;
        let maxx = (pa.0.max(pb.0).max(pc.0).ceil() as usize).min(sw - 1);
        let miny = pa.1.min(pb.1).min(pc.1).floor().max(0.0) as usize;
        let maxy = (pa.1.max(pb.1).max(pc.1).ceil() as usize).min(sh - 1);
        for y in miny..=maxy {
            for x in minx..=maxx {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = ((pb.0 - px) * (pc.1 - py) - (pb.1 - py) * (pc.0 - px)) / area;
                let w1 = ((pc.0 - px) * (pa.1 - py) - (pc.1 - py) * (pa.0 - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = pa.2 * w0 + pb.2 * w1 + pc.2 * w2;
                let i = y * sw + x;
                if z <= depth[i] {
                    continue;
                }
                depth[i] = z;
                let uv = [a.2[0] * w0 + b.2[0] * w1 + c.2[0] * w2, a.2[1] * w0 + b.2[1] * w1 + c.2[1] * w2];
                let mut n = [0, 1, 2].map(|k| a.1[k] * w0 + b.1[k] * w1 + c.1[k] * w2);
                // The normal map's fine detail (engraving), roughly: its x and y tilt the normal.
                if let Some(nm) = &normals {
                    let s = sample(nm, uv[0], uv[1]);
                    n[0] += (s[0] * 2.0 - 1.0) * 0.6;
                    n[2] += (s[1] * 2.0 - 1.0) * 0.6;
                }
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
                let n = n.map(|v| v / len);
                let lambert = (n[0] * light[0] + n[1] * light[1] + n[2] * light[2]).abs();
                // A bright sheen where the surface turns towards the light and the viewer.
                let half = {
                    let h = [light[0], light[1] + toward, light[2]];
                    let l = (h[0] * h[0] + h[1] * h[1] + h[2] * h[2]).sqrt();
                    h.map(|v| v / l)
                };
                let spec = (n[0] * half[0] + n[1] * half[1] + n[2] * half[2]).abs().powf(24.0);
                let base = diffuse.as_ref().map(|d| sample(d, uv[0], uv[1])).unwrap_or([0.72, 0.72, 0.74, 1.0]);
                let grey = base[0] * 0.3 + base[1] * 0.59 + base[2] * 0.11;
                let shade = (0.12 + 0.68 * lambert * lambert) * (0.5 + 0.55 * grey) + spec * 0.6;
                // Skyrim's silver: a touch warm in the light, cool in the shadow.
                colour[i] = [(shade * 0.98).min(1.0), (shade * 0.97).min(1.0), shade.min(1.0), 1.0];
            }
        }
    }
    // Down to the final size (averaging the samples), as RGBA8.
    let mut rgba = vec![0u8; WIDTH * HEIGHT * 4];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let mut sum = [0.0f32; 4];
            for sy in 0..SUPER {
                for sx in 0..SUPER {
                    let c = colour[(y * SUPER + sy) * sw + x * SUPER + sx];
                    for k in 0..4 {
                        sum[k] += c[k];
                    }
                }
            }
            let n = (SUPER * SUPER) as f32;
            let a = sum[3] / n;
            for k in 0..3 {
                // Colours premultiplied by coverage in the sum: undo for straight alpha.
                rgba[(y * WIDTH + x) * 4 + k] = if a > 0.0 { ((sum[k] / n / a) * 255.0).round().clamp(0.0, 255.0) as u8 } else { 0 };
            }
            rgba[(y * WIDTH + x) * 4 + 3] = (a * 255.0).round() as u8;
        }
    }
    // BC3 with mips.
    let format = texpresso::Format::Bc3;
    let params = texpresso::Params { algorithm: texpresso::Algorithm::ClusterFit, ..Default::default() };
    let mut file = Vec::new();
    file.extend_from_slice(b"MCWL");
    let mut levels = Vec::new();
    let (mut w, mut h, mut cur) = (WIDTH, HEIGHT, rgba);
    loop {
        let mut block = vec![0u8; format.compressed_size(w, h)];
        format.compress(&cur, w, h, params, &mut block);
        levels.push(block);
        if w <= 8 || h <= 8 {
            break;
        }
        let (nw, nh) = (w / 2, h / 2);
        let mut next = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for k in 0..4 {
                    let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(dx, dy)| cur[((y * 2 + dy) * w + x * 2 + dx) * 4 + k] as u32).sum();
                    next[(y * nw + x) * 4 + k] = (s / 4) as u8;
                }
            }
        }
        (w, h, cur) = (nw, nh, next);
        if w % 4 != 0 || h % 4 != 0 {
            break;
        }
    }
    for v in [1u32, WIDTH as u32, HEIGHT as u32, levels.len() as u32] {
        file.extend_from_slice(&v.to_be_bytes());
    }
    for l in &levels {
        file.extend_from_slice(l);
    }
    std::fs::write(out.join("logo.bin"), file).map_err(|e| e.to_string())
}

fn textures_of(converted: &Path, stem: &str) -> Option<(Vec<u8>, usize, usize)> {
    for name in [format!("{stem}.ktx2"), format!("{stem}.opensky-srgb.ktx2")] {
        if let Ok(t) = crate::textures::load_rgba(&converted.join(&name), 1024) {
            return Some(t);
        }
    }
    None
}
