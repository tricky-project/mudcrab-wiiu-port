//! The sky: Skyrim's clear-weather colours and its cloud and sun textures.
//!
//! Format (`sky.bin`, big-endian):
//!   header (64 bytes): magic "MCWS", version u32 = 2, texture_count u32, then 52 reserved bytes
//!   colours: for sunrise, day, sunset and night, 7 x (r, g, b f32, 0..1): sky_upper,
//!            sky_lower, horizon, fog, sunlight, ambient, sun
//!   textures, as in objects.bin: alpha u32, width u32, height u32, mip_count u32, then blocks.
//!            In order: upper clouds, lower clouds, sun, water ripples, stars, Masser, Secunda.

use crate::textures;
use rusqlite::{Connection, OptionalExtension};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const WEATHER: &str = "SkyrimClear";
const COLOURS: [&str; 7] = ["sky_upper", "sky_lower", "horizon", "fog_far", "sunlight", "ambient", "sun"];
const TIMES: [&str; 4] = ["sunrise", "day", "sunset", "night"];
/// Clear-sky fallbacks for each time of day, for databases without weather data.
const DEFAULTS: [[[f32; 3]; 7]; 4] = [
    [[0.30, 0.38, 0.55], [0.75, 0.55, 0.45], [0.95, 0.62, 0.40], [0.80, 0.60, 0.50], [1.00, 0.72, 0.50], [0.38, 0.34, 0.38], [1.00, 0.70, 0.40]],
    [[0.27, 0.43, 0.65], [0.50, 0.63, 0.78], [0.70, 0.76, 0.82], [0.62, 0.70, 0.80], [1.00, 0.95, 0.85], [0.45, 0.48, 0.55], [1.00, 0.92, 0.75]],
    [[0.25, 0.30, 0.50], [0.80, 0.50, 0.38], [0.98, 0.55, 0.30], [0.75, 0.50, 0.40], [1.00, 0.60, 0.35], [0.36, 0.30, 0.34], [1.00, 0.55, 0.30]],
    [[0.02, 0.03, 0.07], [0.04, 0.06, 0.12], [0.06, 0.08, 0.14], [0.05, 0.07, 0.12], [0.30, 0.36, 0.55], [0.10, 0.12, 0.20], [0.80, 0.85, 1.00]],
];
const TEXTURES: [(&str, usize); 7] = [
    ("textures/sky/skyrimcloudsupper02.ktx2", 512),
    ("textures/sky/skyrimcloudslower01.ktx2", 512),
    ("textures/sky/sun.ktx2", 128),
    ("textures/water/defaultwater.ktx2", 256), // Skyrim's water ripple normals
    ("textures/sky/skystars.ktx2", 512),
    ("textures/sky/masser_full.ktx2", 256),
    ("textures/sky/secunda_full.ktx2", 128),
];

pub struct Stats {
    pub weather_found: bool,
    pub missing: Vec<String>,
}

fn weather_colours(db: &Connection) -> Option<[[[f32; 3]; 7]; 4]> {
    let has_tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('weathers', 'weather_colors')",
            [],
            |r| r.get(0),
        )
        .ok()?;
    if has_tables < 2 {
        return None;
    }
    let id: i64 = db
        .query_row("SELECT id FROM weathers WHERE editor_id = ?1 COLLATE NOCASE", [WEATHER], |r| r.get(0))
        .optional()
        .ok()??;
    let mut out = DEFAULTS;
    let mut found = 0;
    for (t, time) in TIMES.iter().enumerate() {
        for (i, name) in COLOURS.iter().enumerate() {
            let row: Option<(i64, i64, i64)> = db
                .query_row(
                    "SELECT r, g, b FROM weather_colors WHERE weather_id = ?1 AND color_type = ?2 AND time_of_day = ?3",
                    rusqlite::params![id, name, time],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()?;
            if let Some((r, g, b)) = row {
                out[t][i] = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
                found += 1;
            }
        }
    }
    (found > 0).then_some(out)
}

pub fn write_sky(path: &Path, root: &Path, db: &Connection) -> Result<Stats, String> {
    let colours = weather_colours(db);
    let mut out = BufWriter::new(File::create(path).map_err(|e| format!("{}: {e}", path.display()))?);
    let w = |out: &mut BufWriter<File>, b: &[u8]| out.write_all(b).map_err(|e| e.to_string());
    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(b"MCWS");
    header.extend_from_slice(&2u32.to_be_bytes());
    header.extend_from_slice(&(TEXTURES.len() as u32).to_be_bytes());
    header.resize(64, 0);
    w(&mut out, &header)?;
    for time in colours.unwrap_or(DEFAULTS) {
        for c in time {
            for v in c {
                w(&mut out, &v.to_be_bytes())?;
            }
        }
    }
    let mut missing = Vec::new();
    for (rel, size) in TEXTURES {
        let tex = textures::load_object_texture(&root.join(rel), size, true).unwrap_or_else(|e| {
            missing.push(e);
            // A transparent stand-in: no clouds / no sun rather than a grey blot.
            let fmt = texpresso::Format::Bc3;
            let mut b = vec![0u8; fmt.compressed_size(4, 4)];
            fmt.compress(&[0u8; 64], 4, 4, texpresso::Params::default(), &mut b);
            textures::ObjectTexture { alpha: true, width: 4, height: 4, levels: vec![b] }
        });
        for v in [1u32, tex.width as u32, tex.height as u32, tex.levels.len() as u32] {
            w(&mut out, &v.to_be_bytes())?;
        }
        for l in &tex.levels {
            w(&mut out, l)?;
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(Stats { weather_found: colours.is_some(), missing })
}
