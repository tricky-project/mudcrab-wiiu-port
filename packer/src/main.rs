//! wiiu-pack: builds a Wii U asset pack from Mudcrab's converted Skyrim output.
//!
//! Packs a square of Tamriel exterior cells around Whiterun: terrain geometry with Skyrim's
//! texture paint layers, and the land textures themselves as one BC1 texture array.
//!
//! Usage: wiiu-pack <converted dir> <output dir> [--radius N] [--center X,Y]
//!
//! Pack format (`terrain.bin`, all values big-endian, the Wii U's native byte order):
//!   header (64 bytes):
//!     0  magic "MCWT"           4  version u32 = 3      8  cell_count u32
//!     12 verts_per_cell u32 = 1156 (4 unwelded 17x17 quadrants)
//!     16 center_x i32           20 center_y i32 (cell grid)
//!     24 spawn x, y, z f32 (render space)
//!     36 min_height f32         40 max_height f32 (render space)
//!     44 layer_count u32        48 layer_size u32 = 512   52 layer_mips u32 = 8
//!     56 cell_size f32 (render units per cell)    60 spawn_yaw f32 (radians, clockwise from north)
//!   cell_count cells: grid_x i32, grid_y i32, water_height f32 (render units, NaN = none),
//!   then 1156 vertices of 28 bytes:
//!     0  x, y, z f32            12 nx, ny, nz, 0 i8
//!     16 r, g, b, 255 u8 (LAND vertex colour)
//!     20 w0..w3 u8 (texture weights, sum 255)   24 l0..l3 u8 (texture array layers)
//!   layer_count layers, each the BC1 blocks of mips 0..7 (512 down to 4), tightly packed.
//!
//! Render space is right-handed, Y up; Skyrim (x east, y north, z up) maps to
//! (x, z, -y) / UNIT_SCALE.

mod actors;
mod bsa;
mod dialogue;
mod distant;
mod fullmap;
mod hkx;
mod items;
mod nif;
mod records;
mod music;
mod navmesh;
mod objects;
mod patrols;
mod quests;
mod sounds;
mod logo;
mod schedules;
mod sky;
mod textures;
mod worldmap;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const SIDE: usize = 33;
const QUAD_SIDE: usize = 17;
const QUAD_VERTS: usize = QUAD_SIDE * QUAD_SIDE;
const CELL_VERTS: usize = 4 * QUAD_VERTS;
const VERTEX_BYTES: usize = 28;
const CELL_UNITS: f32 = 4096.0;
const VERTEX_SPACING: f32 = 128.0;
const UNIT_SCALE: f32 = 64.0;
const TAMRIEL_EDITOR_ID: &str = "Tamriel";
/// Fallback only, used when no Whiterun cells are named in the data.
const FALLBACK_CENTER: (i32, i32) = (5, -2);
/// Quadrant origins in cell vertices (x east, y north): SW, SE, NW, NE.
const QUADRANT_ORIGINS: [(usize, usize); 4] = [(0, 0), (16, 0), (0, 16), (16, 16)];
/// The texture Skyrim draws where a quadrant names none.
const DEFAULT_TEXTURE: u32 = 0;
const DEFAULT_DIFFUSE: &str = "textures/landscape/dirt02.ktx2";

struct Args {
    converted: PathBuf,
    output: PathBuf,
    radius: i32,
    center: Option<(i32, i32)>,
    objects: bool,
    object_texture_size: usize,
    music: bool,
    city: bool,
    npcs: bool,
    dialogue: bool,
    regions: bool,
    /// Only the Whiterun area and its neighbours (the quick, small pack of earlier versions).
    small: bool,
    /// Leave packs already written alone (a long full-map run picked up again).
    resume: bool,
    /// Write every area's objects again (and nothing else), keeping the rest of a finished pack.
    objects_only: bool,
    /// Leave out Solstheim (a smaller, quicker pack).
    solstheim: bool,
    skyrim_data: PathBuf,
}

const DEFAULT_SKYRIM_DATA: &str = r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data";

const USAGE: &str = "usage: wiiu-pack <converted dir> <output dir> [--radius N] [--center X,Y] [--no-objects] [--object-texture-size N] [--no-music] [--no-city] [--no-npcs] [--no-dialogue] [--no-regions] [--small] [--resume] [--objects-only] [--no-solstheim] [--skyrim-data DIR]";

fn parse_args() -> Result<Args, String> {
    let mut positional = Vec::new();
    let mut radius = 8;
    let mut objects = true;
    let mut object_texture_size = 512;
    let mut music = true;
    let mut city = true;
    let mut npcs = true;
    let mut dialogue = true;
    let mut regions = true;
    let mut small = false;
    let mut resume = false;
    let mut objects_only = false;
    let mut solstheim = true;
    let mut skyrim_data = PathBuf::from(DEFAULT_SKYRIM_DATA);
    let mut center = None;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--no-objects" => objects = false,
            "--no-music" => music = false,
            "--no-city" => city = false,
            "--no-npcs" => npcs = false,
            "--no-dialogue" => dialogue = false,
            "--no-regions" => regions = false,
            "--small" => small = true,
            "--resume" => resume = true,
            "--no-solstheim" => solstheim = false,
            "--objects-only" => {
                objects_only = true;
                resume = true; // the textures and items already numbered stay as they are
            }
            "--skyrim-data" => skyrim_data = PathBuf::from(it.next().ok_or("--skyrim-data needs a folder")?),
            "--object-texture-size" => {
                let value = it.next().ok_or("--object-texture-size needs a number")?;
                object_texture_size = value.parse().map_err(|_| format!("bad --object-texture-size {value}"))?;
                if !(16..=1024).contains(&object_texture_size) {
                    return Err("--object-texture-size must be 16..=1024".into());
                }
            }
            "--radius" => {
                let value = it.next().ok_or("--radius needs a number")?;
                radius = value.parse().map_err(|_| format!("bad --radius {value}"))?;
                if !(1..=24).contains(&radius) {
                    return Err("--radius must be 1..=24".into());
                }
            }
            "--center" => {
                let value = it.next().ok_or("--center needs X,Y")?;
                let (x, y) = value.split_once(',').ok_or("--center must be X,Y")?;
                center = Some((
                    x.trim().parse().map_err(|_| "bad --center X")?,
                    y.trim().parse().map_err(|_| "bad --center Y")?,
                ));
            }
            "--help" | "-h" => return Err(String::new()),
            _ => positional.push(PathBuf::from(arg)),
        }
    }
    if positional.len() != 2 {
        return Err("expected <converted dir> <output dir>".into());
    }
    let output = positional.pop().unwrap();
    let converted = positional.pop().unwrap();
    Ok(Args { converted, output, radius, center, objects, object_texture_size, music, city, skyrim_data, npcs, dialogue, regions, small, resume, objects_only, solstheim })
}

/// The converter writes everything at the output root; accept an `assets` folder too.
fn find_root(converted: &Path) -> Result<PathBuf, String> {
    for candidate in [converted.to_path_buf(), converted.join("assets")] {
        if candidate.join("skyrim_world.db").is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "no skyrim_world.db in {} (or its assets folder); point this at the converter's output",
        converted.display()
    ))
}

/// VHGT: f32 offset, then 33x33 signed byte deltas; units of 8 Creation units.
/// Row 0 is the cell's south edge; each row starts from the previous row's first sample.
fn decode_vhgt(bytes: &[u8]) -> Option<Vec<f32>> {
    let count = SIDE * SIDE;
    if bytes.len() < 4 + count {
        return None;
    }
    let mut row_origin = f32::from_le_bytes(bytes[..4].try_into().ok()?) * 8.0;
    if !row_origin.is_finite() {
        return None;
    }
    let deltas = &bytes[4..4 + count];
    let mut heights = vec![0.0; count];
    for row in 0..SIDE {
        row_origin += deltas[row * SIDE] as i8 as f32 * 8.0;
        let mut h = row_origin;
        heights[row * SIDE] = h;
        for col in 1..SIDE {
            h += deltas[row * SIDE + col] as i8 as f32 * 8.0;
            heights[row * SIDE + col] = h;
        }
    }
    Some(heights)
}

/// Per-vertex texture blend for one quadrant: up to four textures and their weights.
struct QuadrantPaint {
    textures: [u32; 4],
    weights: Vec<[u8; 4]>, // QUAD_VERTS entries
}

struct Cell {
    id: u32,
    grid: (i32, i32),
    heights: Vec<f32>,
    colors: Option<Vec<u8>>,
    paint: Vec<QuadrantPaint>, // 4 quadrants
    water: Option<f32>,        // water surface height, Creation units
}

fn tamriel_id(db: &Connection) -> Result<i64, String> {
    db.query_row("SELECT id FROM worldspaces WHERE editor_id = ?1 COLLATE NOCASE", [TAMRIEL_EDITOR_ID], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no Tamriel worldspace in the database".to_string())
}

/// Whiterun's exterior cells carry Whiterun editor IDs; their average grid is the center.
fn whiterun_center(db: &Connection, world: i64) -> Result<Option<(i32, i32)>, String> {
    named_center(db, world, "Whiterun%")
}

/// The average grid of a world's cells whose editor IDs match `pattern` (a LIKE pattern).
fn named_center(db: &Connection, world: i64, pattern: &str) -> Result<Option<(i32, i32)>, String> {
    let mut stmt = db
        .prepare(
            "SELECT grid_x, grid_y FROM cells WHERE worldspace_id = ?1 AND grid_x IS NOT NULL \
             AND interior_name LIKE ?2",
        )
        .map_err(|e| e.to_string())?;
    let grids: Vec<(i32, i32)> = stmt
        .query_map(rusqlite::params![world, pattern], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    if grids.is_empty() {
        return Ok(None);
    }
    let n = grids.len() as f32;
    let x = grids.iter().map(|g| g.0 as f32).sum::<f32>() / n;
    let y = grids.iter().map(|g| g.1 as f32).sum::<f32>() / n;
    Ok(Some((x.round() as i32, y.round() as i32)))
}

fn load_cells(db: &Connection, world: i64, center: (i32, i32), radius: i32) -> Result<Vec<Cell>, String> {
    let mut stmt = db
        .prepare(
            "SELECT c.id, c.grid_x, c.grid_y, l.heightmap, l.vclr FROM cells c JOIN land l ON l.cell_id = c.id \
             WHERE c.worldspace_id = ?1 AND c.grid_x BETWEEN ?2 AND ?3 AND c.grid_y BETWEEN ?4 AND ?5",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            rusqlite::params![world, center.0 - radius, center.0 + radius, center.1 - radius, center.1 + radius],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u32,
                    (r.get::<_, i32>(1)?, r.get::<_, i32>(2)?),
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    let mut by_grid: HashMap<(i32, i32), Cell> = HashMap::new();
    let mut skipped = 0;
    for row in rows {
        let (id, grid, vhgt, vclr) = row.map_err(|e| e.to_string())?;
        match decode_vhgt(&vhgt) {
            Some(heights) => {
                let colors = vclr.filter(|c| c.len() >= SIDE * SIDE * 3);
                by_grid.insert(grid, Cell { id, grid, heights, colors, paint: Vec::new(), water: None });
            }
            None => skipped += 1,
        }
    }
    if skipped > 0 {
        eprintln!("note: skipped {skipped} cells with unreadable heightmaps");
    }
    let mut cells: Vec<Cell> = by_grid.into_values().collect();
    cells.sort_by_key(|c| (c.grid.1, c.grid.0));
    Ok(cells)
}

/// Ids of the cells with landscape in a rectangle of a world.
fn cell_ids(db: &Connection, world: i64, min: (i32, i32), max: (i32, i32)) -> Result<Vec<u32>, String> {
    let mut stmt = db
        .prepare_cached(
            "SELECT c.id FROM cells c JOIN land l ON l.cell_id = c.id \
             WHERE c.worldspace_id = ?1 AND c.grid_x BETWEEN ?2 AND ?3 AND c.grid_y BETWEEN ?4 AND ?5",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![world, min.0, max.0, min.1, max.1], |r| Ok(r.get::<_, i64>(0)? as u32))
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// The cells an open-world pack draws (a city's own, then the surrounding landscape's where it
/// has none). Empty for an interior.
fn plan_cells(db: &Connection, plan: &WorldPlan) -> Result<Vec<Cell>, String> {
    if plan.interior.is_some() {
        return Ok(Vec::new());
    }
    let half = ((plan.max.0 - plan.min.0) / 2).max((plan.max.1 - plan.min.1) / 2) + 1;
    let mut cells = load_cells(db, plan.land_world, plan.center, half)?;
    if let Some(parent) = plan.parent_land {
        let own: std::collections::HashSet<(i32, i32)> = cells.iter().map(|c| c.grid).collect();
        let borrowed: Vec<Cell> = load_cells(db, parent, plan.center, half)?.into_iter().filter(|c| !own.contains(&c.grid)).collect();
        if !borrowed.is_empty() {
            println!("{}: {} cells of its own ground, {} from the surrounding landscape", plan.name, own.len(), borrowed.len());
        }
        cells.extend(borrowed);
        cells.sort_by_key(|c| (c.grid.1, c.grid.0));
    }
    cells.retain(|c| c.grid.0 >= plan.min.0 && c.grid.0 <= plan.max.0 && c.grid.1 >= plan.min.1 && c.grid.1 <= plan.max.1);
    if cells.is_empty() {
        return Err("no terrain".into());
    }
    Ok(cells)
}

/// One LAND layer as the cell cache stores it, copied out of the archive.
struct Layer {
    texture: u32,
    quadrant: u8,
    order: u16,
    is_base: bool,
    weights: Vec<(u16, f32)>,
}

/// Reads Skyrim's texture paint layers for the given cells from Mudcrab's `cell_cache.rkyv`.
/// Paint layers and water height per cell, read once from Mudcrab's `cell_cache.rkyv`.
fn load_layers(root: &Path, wanted: &[u32]) -> Result<HashMap<u32, (Vec<Layer>, Option<f32>)>, String> {
    let path = root.join("cell_cache.rkyv");
    let mut file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    let mut bytes = rkyv::util::AlignedVec::<16>::with_capacity(len);
    bytes.extend_from_reader(&mut file).map_err(|e| format!("{}: {e}", path.display()))?;
    let archive = rkyv::access::<shared::ArchivedCellCache, rkyv::rancor::Error>(&bytes)
        .map_err(|e| format!("{} is not a cell cache Mudcrab wrote: {e}", path.display()))?;
    if archive.version.to_native() != shared::CELL_CACHE_VERSION {
        return Err(format!(
            "cell cache version {} but this packer reads {}; rebuild the packer against your Mudcrab clone",
            archive.version.to_native(),
            shared::CELL_CACHE_VERSION
        ));
    }
    let wanted: std::collections::HashSet<u32> = wanted.iter().copied().collect();
    let mut out = HashMap::new();
    for cell in archive.cells.iter() {
        let id = cell.cell_id.to_native();
        if !wanted.contains(&id) {
            continue;
        }
        let layers = cell
            .layers
            .iter()
            .map(|l| Layer {
                texture: l.texture_form_id.to_native(),
                quadrant: l.quadrant,
                order: l.layer.to_native(),
                is_base: l.is_base,
                weights: l.weights.iter().map(|w| (w.vertex.to_native(), w.opacity.to_native())).collect(),
            })
            .collect();
        let water = cell.water_height.as_ref().map(|h| h.to_native()).filter(|h| h.is_finite());
        out.insert(id, (layers, water));
    }
    Ok(out)
}

/// Skyrim composites a quadrant's base texture, then each alpha layer over it in order.
/// Keeps the four textures that cover the most of the quadrant and renormalises.
fn paint_quadrant(layers: &[&Layer]) -> QuadrantPaint {
    let base = layers.iter().find(|l| l.is_base).map_or(DEFAULT_TEXTURE, |l| l.texture);
    let mut overlays: Vec<&&Layer> = layers.iter().filter(|l| !l.is_base && l.texture != 0).collect();
    overlays.sort_by_key(|l| l.order);

    // Texture list in compositing order (base first); repeated textures share a slot.
    let mut slots: Vec<u32> = vec![base];
    for l in &overlays {
        if !slots.contains(&l.texture) {
            slots.push(l.texture);
        }
    }
    let mut per_vertex = vec![vec![0f32; slots.len()]; QUAD_VERTS];
    for v in per_vertex.iter_mut() {
        v[0] = 1.0;
    }
    for l in &overlays {
        let slot = slots.iter().position(|&t| t == l.texture).unwrap();
        for &(vertex, opacity) in &l.weights {
            let w = &mut per_vertex[vertex as usize];
            let a = opacity.clamp(0.0, 1.0);
            for x in w.iter_mut() {
                *x *= 1.0 - a;
            }
            w[slot] += a;
        }
    }
    // Choose the four slots with the most total weight.
    let mut totals: Vec<(usize, f32)> =
        (0..slots.len()).map(|s| (s, per_vertex.iter().map(|w| w[s]).sum())).collect();
    totals.sort_by(|a, b| b.1.total_cmp(&a.1));
    let chosen: Vec<usize> = totals.iter().take(4).map(|t| t.0).collect();

    let mut textures = [slots[chosen[0]]; 4];
    for (i, &s) in chosen.iter().enumerate() {
        textures[i] = slots[s];
    }
    let weights = per_vertex
        .iter()
        .map(|w| {
            let mut picked = [0f32; 4];
            for (i, &s) in chosen.iter().enumerate() {
                picked[i] = w[s];
            }
            let sum: f32 = picked.iter().sum();
            if sum <= 1e-6 {
                return [255, 0, 0, 0];
            }
            // Quantise so the four bytes add up to exactly 255.
            let mut q = [0u8; 4];
            let mut used = 0u32;
            for i in 0..4 {
                q[i] = ((picked[i] / sum) * 255.0).floor() as u8;
                used += q[i] as u32;
            }
            let biggest = (0..4).max_by(|&a, &b| picked[a].total_cmp(&picked[b])).unwrap();
            q[biggest] = (q[biggest] as u32 + 255 - used) as u8;
            q
        })
        .collect();
    QuadrantPaint { textures, weights }
}

/// Maps LAND texture FormIDs to converted diffuse files, like Mudcrab's own terrain baker.
fn diffuse_paths(db: &Connection) -> Result<HashMap<u32, String>, String> {
    let mut stmt = db
        .prepare(
            "SELECT l.id, t.diffuse_path FROM landscape_textures l JOIN texture_sets t ON t.id = l.texture_set_id \
             WHERE t.diffuse_path IS NOT NULL AND t.diffuse_path <> ''",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, path) = row.map_err(|e| e.to_string())?;
        out.insert(id, converted_texture_path(&path));
    }
    out.insert(DEFAULT_TEXTURE, DEFAULT_DIFFUSE.to_string());
    Ok(out)
}

/// `Landscape\Tundra01.dds` -> `textures/landscape/tundra01.ktx2`, as the converter names it.
fn converted_texture_path(raw: &str) -> String {
    let lower = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let start = parts.iter().rposition(|p| *p == "textures").map_or(0, |i| i + 1);
    let mut rel = parts[start..].join("/");
    if let Some(stem) = rel.strip_suffix(".dds") {
        rel = stem.to_string();
    }
    format!("textures/{rel}.ktx2")
}

/// World height at a global vertex coordinate, used for normals across cell borders.
struct HeightField<'a> {
    cells: HashMap<(i32, i32), &'a Vec<f32>>,
}

impl HeightField<'_> {
    fn get(&self, gx: i64, gy: i64) -> Option<f32> {
        let span = (SIDE - 1) as i64;
        let (cx, cy) = (gx.div_euclid(span) as i32, gy.div_euclid(span) as i32);
        let (lx, ly) = (gx.rem_euclid(span) as usize, gy.rem_euclid(span) as usize);
        self.cells.get(&(cx, cy)).map(|h| h[ly * SIDE + lx])
    }
}

fn to_render(x: f32, y: f32, z: f32) -> [f32; 3] {
    [x / UNIT_SCALE, z / UNIT_SCALE, -y / UNIT_SCALE]
}

struct PackStats {
    min_h: f32,
    max_h: f32,
    spawn: [f32; 3],
    layers: usize,
    layer_textures: Vec<u32>,
    water_cells: usize,
    missing: Vec<String>,
}

/// Where Skyrim puts the player on leaving Whiterun through a door: the arrival frame of a load
/// door inside WhiterunWorld that leads out to Tamriel. The main gate is preferred.
fn gate_arrival(db: &Connection, world: i64) -> Result<Option<([f32; 3], f32)>, String> {
    let has_table: bool = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'door_links'", [], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        > 0;
    if !has_table {
        return Ok(None);
    }
    let mut stmt = db
        .prepare(
            "SELECT d.pos_x, d.pos_y, d.pos_z, d.rot_z, COALESCE(s.model_path, '') FROM door_links d \
             JOIN \"references\" r ON r.id = d.ref_id JOIN worldspaces w ON w.id = r.worldspace_id \
             LEFT JOIN \"references\" dest ON dest.id = d.destination_ref_id LEFT JOIN statics s ON s.id = dest.base_form_id \
             WHERE w.editor_id = 'WhiterunWorld' COLLATE NOCASE AND d.destination_worldspace_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<([f32; 3], f32, String)> = stmt
        .query_map([world], |r| {
            Ok(([r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32], r.get::<_, f64>(3)? as f32, r.get::<_, String>(4)?))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter(|(p, yaw, _)| p.iter().all(|v| v.is_finite()) && yaw.is_finite())
        .collect();
    let best = rows
        .iter()
        .find(|(_, _, model)| model.to_ascii_lowercase().contains("gate"))
        .or_else(|| rows.first());
    Ok(best.map(|(p, yaw, _)| (*p, *yaw)))
}

/// Where Skyrim puts the player on entering Whiterun from outside: the arrival frame of a door
/// in Tamriel that leads into WhiterunWorld (the main gate preferred).
fn city_arrival(db: &Connection, tamriel: i64, city: i64) -> Result<Option<([f32; 3], f32)>, String> {
    let has_table: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'door_links'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if has_table == 0 {
        return Ok(None);
    }
    let mut stmt = db
        .prepare(
            "SELECT d.pos_x, d.pos_y, d.pos_z, d.rot_z, COALESCE(s.model_path, '') FROM door_links d \
             JOIN \"references\" r ON r.id = d.ref_id LEFT JOIN statics s ON s.id = r.base_form_id \
             WHERE r.worldspace_id = ?1 AND d.destination_worldspace_id = ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<([f32; 3], f32, String)> = stmt
        .query_map([tamriel, city], |r| {
            Ok(([r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32], r.get::<_, f64>(3)? as f32, r.get::<_, String>(4)?))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let best = rows.iter().find(|(_, _, m)| m.to_ascii_lowercase().contains("gate")).or_else(|| rows.first());
    Ok(best.map(|(p, y, _)| (*p, *y)))
}

fn write_pack(path: &Path, root: &Path, cells: &[Cell], center: (i32, i32), diffuse: &HashMap<u32, String>, arrival: Option<([f32; 3], f32)>) -> Result<PackStats, String> {
    let field = HeightField { cells: cells.iter().map(|c| (c.grid, &c.heights)).collect() };
    let span = (SIDE - 1) as i64;
    let (mut min_h, mut max_h) = (f32::MAX, f32::MIN);
    for c in cells {
        for &h in &c.heights {
            min_h = min_h.min(h);
            max_h = max_h.max(h);
        }
    }

    // Texture array layers, in first-use order.
    let mut layer_of: BTreeMap<u32, u8> = BTreeMap::new();
    let mut layer_list: Vec<u32> = Vec::new();
    for c in cells {
        for q in &c.paint {
            for &t in &q.textures {
                if !layer_of.contains_key(&t) {
                    if layer_list.len() == 255 {
                        return Err("more than 255 land textures in range; use a smaller --radius".into());
                    }
                    layer_of.insert(t, layer_list.len() as u8);
                    layer_list.push(t);
                }
            }
        }
    }

    // Skyrim's own arrival point outside the city gate when there is one; otherwise drop the
    // player from above the middle of the area.
    let (spawn_skyrim, spawn_yaw) = match arrival {
        Some((p, yaw)) => (p, yaw),
        None => {
            let spawn_h = field.cells.get(&center).map_or(max_h, |h| h[16 * SIDE + 16]) + 600.0;
            ([center.0 as f32 * CELL_UNITS + CELL_UNITS / 2.0, center.1 as f32 * CELL_UNITS + CELL_UNITS / 2.0, spawn_h], 0.0)
        }
    };
    let spawn = to_render(spawn_skyrim[0], spawn_skyrim[1], spawn_skyrim[2]);

    let mut out = BufWriter::new(File::create(path).map_err(|e| format!("{}: {e}", path.display()))?);
    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(b"MCWT");
    for v in [3u32, cells.len() as u32, CELL_VERTS as u32] {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(&center.0.to_be_bytes());
    header.extend_from_slice(&center.1.to_be_bytes());
    for v in spawn {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(&(min_h / UNIT_SCALE).to_be_bytes());
    header.extend_from_slice(&(max_h / UNIT_SCALE).to_be_bytes());
    for v in [layer_list.len() as u32, textures::LAYER_SIZE as u32, textures::LAYER_MIPS as u32] {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(&(CELL_UNITS / UNIT_SCALE).to_be_bytes());
    header.extend_from_slice(&spawn_yaw.to_be_bytes()); // 60: heading, radians clockwise from north
    header.resize(64, 0);
    out.write_all(&header).map_err(|e| e.to_string())?;

    for cell in cells {
        out.write_all(&cell.grid.0.to_be_bytes()).map_err(|e| e.to_string())?;
        out.write_all(&cell.grid.1.to_be_bytes()).map_err(|e| e.to_string())?;
        // Water surface in render units, NaN when the cell has none.
        let water = cell.water.map_or(f32::NAN, |h| h / UNIT_SCALE);
        out.write_all(&water.to_be_bytes()).map_err(|e| e.to_string())?;
        let mut buf = Vec::with_capacity(CELL_VERTS * VERTEX_BYTES);
        for (q, &(ox, oy)) in QUADRANT_ORIGINS.iter().enumerate() {
            let paint = &cell.paint[q];
            let layers = paint.textures.map(|t| layer_of[&t]);
            for qy in 0..QUAD_SIDE {
                for qx in 0..QUAD_SIDE {
                    let (col, row) = (ox + qx, oy + qy);
                    let i = row * SIDE + col;
                    let h = cell.heights[i];
                    let gx = cell.grid.0 as i64 * span + col as i64;
                    let gy = cell.grid.1 as i64 * span + row as i64;
                    // Central differences, falling back to this sample at the edge of the map.
                    let hx0 = field.get(gx - 1, gy).unwrap_or(h);
                    let hx1 = field.get(gx + 1, gy).unwrap_or(h);
                    let hy0 = field.get(gx, gy - 1).unwrap_or(h);
                    let hy1 = field.get(gx, gy + 1).unwrap_or(h);
                    let dx = (hx1 - hx0) / (2.0 * VERTEX_SPACING);
                    let dy = (hy1 - hy0) / (2.0 * VERTEX_SPACING);
                    let len = (dx * dx + dy * dy + 1.0).sqrt();
                    let n = [-dx / len, 1.0 / len, dy / len];

                    let x = cell.grid.0 as f32 * CELL_UNITS + col as f32 * VERTEX_SPACING;
                    let y = cell.grid.1 as f32 * CELL_UNITS + row as f32 * VERTEX_SPACING;
                    for v in to_render(x, y, h) {
                        buf.extend_from_slice(&v.to_be_bytes());
                    }
                    for v in n {
                        buf.push((v * 127.0).round().clamp(-127.0, 127.0) as i8 as u8);
                    }
                    buf.push(0);
                    match &cell.colors {
                        Some(c) => buf.extend_from_slice(&c[i * 3..i * 3 + 3]),
                        None => buf.extend_from_slice(&[255, 255, 255]),
                    }
                    buf.push(255);
                    buf.extend_from_slice(&paint.weights[qy * QUAD_SIDE + qx]);
                    buf.extend_from_slice(&layers);
                }
            }
        }
        out.write_all(&buf).map_err(|e| e.to_string())?;
    }

    let mut missing = Vec::new();
    for (n, texture) in layer_list.iter().enumerate() {
        let rel = diffuse.get(texture).cloned().unwrap_or_else(|| format!("(no texture set for LTEX {texture:08X})"));
        let layer = match textures::load_layer(&root.join(&rel)) {
            Ok(layer) => layer,
            Err(e) => {
                missing.push(e);
                textures::placeholder()
            }
        };
        for (level, data) in layer.levels.iter().enumerate() {
            debug_assert_eq!(data.len(), textures::level_size(level));
            out.write_all(data).map_err(|e| e.to_string())?;
        }
        print!("\rpacking land textures: {}/{}", n + 1, layer_list.len());
        std::io::stdout().flush().ok();
    }
    println!();
    out.flush().map_err(|e| e.to_string())?;
    let water_cells = cells.iter().filter(|c| c.water.is_some()).count();
    Ok(PackStats { min_h, max_h, spawn: spawn_skyrim, layers: layer_list.len(), layer_textures: layer_list, water_cells, missing })
}

/// One world to pack: which cells, which file names, and where the player arrives.
/// What the packer read from Skyrim.esm for every area.
struct Extras {
    links: Option<patrols::Links>,
    nav: Option<navmesh::NavIndex>,
    quests: quests::Compiled,
    /// Doors that open in place, from Skyrim.esm (shared by every area's objects).
    doors: std::sync::Arc<HashMap<u32, (u8, u32)>>,
    /// Townsfolk's days in each area (by prefix), from their AI packages.
    town: HashMap<String, schedules::Townsfolk>,
}

struct WorldPlan {
    name: String,
    prefix: String,
    /// What plays there: "explore", "town" or "inn".
    music: &'static str,
    world: i64,
    /// The world whose LAND to draw.
    land_world: i64,
    /// Where `land_world` has no LAND for a cell, the parent world's (Whiterun's city is its own
    /// worldspace drawn on Tamriel's landscape, with only a few cells of its own).
    parent_land: Option<i64>,
    min: (i32, i32),
    max: (i32, i32),
    center: (i32, i32),
    arrival: Option<([f32; 3], f32)>,
    /// An interior cell (Dragonsreach): no landscape, its own references only.
    interior: Option<i64>,
    /// A tile of the full map: the cells it owns (doors and the map go by these; the rest of
    /// the pack overlaps its neighbours).
    core: Option<((i32, i32), (i32, i32))>,
}

impl WorldPlan {
    fn scope(&self) -> objects::Scope {
        match self.interior {
            Some(cell) => objects::Scope::Cell(cell),
            None => objects::Scope::World {
                world: self.world,
                min: [self.min.0 as f32 * CELL_UNITS, self.min.1 as f32 * CELL_UNITS],
                max: [(self.max.0 + 1) as f32 * CELL_UNITS, (self.max.1 + 1) as f32 * CELL_UNITS],
            },
        }
    }
    /// Extent in Creation units: min x, min y, max x, max y.
    fn world_bounds(&self) -> [f32; 4] {
        [self.min.0 as f32 * CELL_UNITS, self.min.1 as f32 * CELL_UNITS, (self.max.0 + 1) as f32 * CELL_UNITS, (self.max.1 + 1) as f32 * CELL_UNITS]
    }
    /// Where a door into this area must arrive for it to be the one the door opens onto: a
    /// tile's core, an exterior's whole extent, anywhere in an interior.
    fn target_bounds(&self) -> Option<[f32; 4]> {
        match (self.interior, self.core) {
            (Some(_), _) => None,
            (None, Some(core)) => Some(fullmap::core_bounds(core)),
            (None, None) => Some(self.world_bounds()),
        }
    }
    fn destination(&self) -> Destination {
        match self.interior {
            Some(cell) => Destination::Cell(cell),
            None => Destination::World(self.world),
        }
    }
}

/// Where a load door leads: another worldspace, or an interior cell.
#[derive(Clone, Copy, PartialEq)]
enum Destination {
    World(i64),
    Cell(i64),
}

/// The cell grid a world actually uses.
fn world_bounds(db: &Connection, world: i64) -> Result<Option<((i32, i32), (i32, i32))>, String> {
    db.query_row(
        "SELECT min(grid_x), min(grid_y), max(grid_x), max(grid_y) FROM cells WHERE worldspace_id = ?1 AND grid_x IS NOT NULL",
        [world],
        |r| Ok((r.get::<_, Option<i32>>(0)?, r.get::<_, Option<i32>>(1)?, r.get::<_, Option<i32>>(2)?, r.get::<_, Option<i32>>(3)?)),
    )
    .map(|(a, b, c, d)| match (a, b, c, d) {
        (Some(a), Some(b), Some(c), Some(d)) => Some(((a, b), (c, d))),
        _ => None,
    })
    .map_err(|e| e.to_string())
}

fn world_id(db: &Connection, editor_id: &str) -> Result<Option<i64>, String> {
    db.query_row("SELECT id FROM worldspaces WHERE editor_id = ?1 COLLATE NOCASE", [editor_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())
}

/// Load doors in a pack's scope that lead to one of the packed areas, with Skyrim's arrival frames.
/// A packed area a door can lead to: where it is, and (for open-world regions) its extent in
/// Creation units, so a door into Tamriel picks the region it opens onto.
struct Target {
    dest: Destination,
    bounds: Option<[f32; 4]>,
    index: u32,
}

fn load_doors(db: &Connection, scope: &objects::Scope, targets: &[Target]) -> Result<Vec<objects::Door>, String> {
    let has_table: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'door_links'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if has_table == 0 {
        return Ok(Vec::new());
    }
    let (cond, params) = scope.condition();
    let sql = format!(
        "SELECT r.pos_x, r.pos_y, r.pos_z, d.pos_x, d.pos_y, d.pos_z, d.rot_z, d.destination_worldspace_id, \
         d.destination_cell_id FROM door_links d JOIN \"references\" r ON r.id = d.ref_id WHERE {cond}"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                [r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32],
                [r.get::<_, f64>(3)? as f32, r.get::<_, f64>(4)? as f32, r.get::<_, f64>(5)? as f32],
                r.get::<_, f64>(6)? as f32,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut doors = Vec::new();
    for row in rows {
        let (at, arrive, yaw, world, cell) = row.map_err(|e| e.to_string())?;
        let dest = match world {
            Some(w) => Destination::World(w),
            None => Destination::Cell(cell),
        };
        // The region that holds the arrival point (the first one listed when several do).
        let inside = |b: &Option<[f32; 4]>| b.map_or(true, |b| arrive[0] >= b[0] && arrive[0] <= b[2] && arrive[1] >= b[1] && arrive[1] <= b[3]);
        let hit = targets.iter().find(|t| t.dest == dest && inside(&t.bounds)).or_else(|| {
            // Just off every tile's core (a tile with no land of its own left out): the nearest.
            let d = |b: &[f32; 4]| {
                let cx = arrive[0].clamp(b[0], b[2]) - arrive[0];
                let cy = arrive[1].clamp(b[1], b[3]) - arrive[1];
                cx * cx + cy * cy
            };
            targets
                .iter()
                .filter(|t| t.dest == dest && t.bounds.is_some())
                .min_by(|a, b| d(&a.bounds.unwrap()).total_cmp(&d(&b.bounds.unwrap())))
                .filter(|t| d(&t.bounds.unwrap()) < (2.0 * CELL_UNITS) * (2.0 * CELL_UNITS))
        });
        if let Some(t) = hit {
            doors.push(objects::Door { position: at, arrival: arrive, yaw, target: t.index });
        }
    }
    Ok(doors)
}

fn pack_world(
    plan: &WorldPlan,
    args: &Args,
    root: &Path,
    db: &Connection,
    cache: &HashMap<u32, (Vec<Layer>, Option<f32>)>,
    cells: Vec<Cell>,
    targets: &[Target],
    game: Option<&actors::Game>,
    talk: &mut Option<dialogue::Shared>,
    table: &mut items::ItemTable,
    extras: &Extras,
) -> Result<(), String> {
    let links = extras.links.as_ref();
    println!("== {} ==", plan.name);
    // Where people can walk.
    if let (Some(nav), false) = (&extras.nav, args.objects_only) {
        let places: Vec<navmesh::Place> = match plan.interior {
            Some(cell) => vec![navmesh::Place::Cell(cell as u32)],
            None => (plan.min.1..=plan.max.1)
                .flat_map(|y| (plan.min.0..=plan.max.0).map(move |x| (x, y)))
                .map(|(x, y)| navmesh::Place::Grid { world: plan.world as u32, x: x as i16, y: y as i16 })
                .collect(),
        };
        let npath = area_path(&args.output, &plan.prefix, "navmesh.bin");
        match nav.write(&npath, &places) {
            Ok(n) => println!("  navmesh: {n} triangles"),
            Err(e) => println!("warning: no navmesh packed for {}: {e}", plan.name),
        }
    }
    let mut cells = cells;
    let mut unpainted = 0;
    for cell in &mut cells {
        let (cell_layers, water) = cache.get(&cell.id).map(|(l, w)| (l.as_slice(), *w)).unwrap_or((&[], None));
        if cell_layers.is_empty() {
            unpainted += 1;
        }
        cell.water = water;
        cell.paint = (0..4u8)
            .map(|q| paint_quadrant(&cell_layers.iter().filter(|l| l.quadrant == q).collect::<Vec<_>>()))
            .collect();
    }
    if unpainted > 0 {
        println!("note: {unpainted} cells have no paint layers and use the default ground texture");
    }
    let diffuse = diffuse_paths(db)?;
    let pack = area_path(&args.output, &plan.prefix, "terrain.bin");
    match &plan.arrival {
        Some((p, _)) => println!("spawn: Skyrim's door arrival point at {:.0}, {:.0}, {:.0}", p[0], p[1], p[2]),
        None => println!("spawn: no door arrival found; dropping in above the middle of the area"),
    }
    let stats = if plan.interior.is_some() {
        write_interior_pack(&pack, plan.arrival)?
    } else {
        write_pack(&pack, root, &cells, plan.center, &diffuse, plan.arrival)?
    };
    let size = fs::metadata(&pack).map(|m| m.len()).unwrap_or(0);
    println!(
        "packed {} cells ({} with water) with {} land textures",
        cells.len(),
        stats.water_cells,
        stats.layers
    );
    println!(
        "heights {:.0} to {:.0}; spawn at {:.0}, {:.0}, {:.0}",
        stats.min_h, stats.max_h, stats.spawn[0], stats.spawn[1], stats.spawn[2]
    );
    for m in &stats.missing {
        println!("warning: {m} (drawn plain grey)");
    }
    println!("wrote {} ({:.1} MB)", pack.display(), size as f64 / 1_048_576.0);

    if args.objects {
        let path = area_path(&args.output, &plan.prefix, "objects.bin");
        let settings = objects::Settings { texture_size: args.object_texture_size };
        let scope = plan.scope();
        let doors = load_doors(db, &scope, targets)?;
        let mut switches = extras.quests.areas.get(&plan.prefix).map(|a| objects::Switches { markers: a.switches.markers.clone(), named: a.switches.named.clone(), doors: extras.doors.clone(), extra: Vec::new(), removed: Vec::new() }).unwrap_or_default();
        switches.doors = extras.doors.clone();
        switches.removed = extras.quests.removed.clone(); // in every area (tiles overlap)
        // What the quests name but the converter's tables lack (the carts): straight from Skyrim.esm.
        if let Some(links) = &extras.links {
            for id in &switches.named {
                if let Some(r) = links.refs.get(id) {
                    if let Some(m) = links.base_model.get(&r.base) {
                        switches.extra.push((*id, m.clone(), r.pos, r.rot, r.scale));
                    }
                }
            }
        }
        // Chests to search and things lying about to pick up: the runtime finds them by reference.
        let (cond, params) = scope.condition();
        let loot = items::find_loot(db, &cond, &params).unwrap_or_else(|e| {
            println!("warning: no loot for {}: {e}", plan.name);
            Vec::new()
        });
        for (id, _, _) in &loot {
            if !switches.named.contains(id) {
                switches.named.push(*id);
            }
        }
        // Levers and pull chains, and the gates they work (Skyrim's activate parents).
        let mut levers: Vec<(u32, Vec<u32>)> = Vec::new();
        if let Some(l) = &extras.links {
            let here: std::collections::HashSet<u32> = items::scope_refs(db, &cond, &params).unwrap_or_default().into_iter().collect();
            let model_of = |id: u32| l.refs.get(&id).and_then(|r| l.base_model.get(&r.base)).map(|m| m.to_ascii_lowercase()).unwrap_or_default();
            for (child, parent) in &l.activate_parents {
                if !here.contains(parent) || !here.contains(child) {
                    continue;
                }
                let pm = model_of(*parent);
                let cm = model_of(*child);
                if !(pm.contains("lever") || pm.contains("pullchain") || pm.contains("chain")) || cm.contains("bridge") || cm.is_empty() {
                    continue;
                }
                match levers.iter_mut().find(|(p, _)| p == parent) {
                    Some(e) => e.1.push(*child),
                    None => levers.push((*parent, vec![*child])),
                }
                for id in [*parent, *child] {
                    if !switches.named.contains(&id) {
                        switches.named.push(id);
                    }
                }
            }
        }
        let o = objects::write_objects(&path, root, db, &scope, &settings, &stats.layer_textures, &doors, &switches)?;
        let lpath = area_path(&args.output, &plan.prefix, "loot.bin");
        match items::write_loot(&lpath, db, &loot, &levers, table, &record_name) {
            Ok(l) => println!("  loot: {} containers to search, {} things to pick up, {} levers", l.containers, l.items, levers.len()),
            Err(e) => println!("warning: no loot packed for {}: {e}", plan.name),
        }
        println!(
            "packed {} placed objects ({} start disabled and were left out) using {} models and {} textures",
            o.instances, o.disabled, o.models, o.textures
        );
        println!("  geometry {:.1} MB, textures {:.1} MB", o.vertex_mb, o.texture_mb);
        println!("  collision: {} triangles, {} capsules", o.collision_triangles, o.collision_capsules);
        println!("  grass: {} kinds on {} ground textures; doors to other areas: {}", o.grass_models, o.grass_layers, doors.len());
        println!("  {} fires, {} lights, {} stream water triangles, {} simplified models for distance", o.fires, o.lights, o.water_triangles, o.lod_models);
        for m in o.missing_models.iter().take(10) {
            println!("warning: {m}");
        }
        if o.missing_models.len() > 10 {
            println!("warning: ...and {} more models could not be loaded", o.missing_models.len() - 10);
        }
        for t in o.texture_errors.iter().take(10) {
            println!("warning: {t} (drawn plain grey)");
        }
        if o.texture_errors.len() > 10 {
            println!("warning: ...and {} more textures could not be read", o.texture_errors.len() - 10);
        }
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!("wrote {} ({:.1} MB)", path.display(), size as f64 / 1_048_576.0);
    }

    if args.objects_only {
        return Ok(()); // the people, their talk and shops as they were
    }
    // People.
    let path = area_path(&args.output, &plan.prefix, "actors.bin");
    if let (true, Some(game)) = (args.npcs, game) {
        let area = match plan.scope() {
            objects::Scope::World { world, min, max } => actors::Area::World { world, min, max },
            objects::Scope::Cell(c) => actors::Area::Cell(c),
        };
        let no_town = schedules::Townsfolk::default();
        let town = extras.town.get(&plan.prefix).unwrap_or(&no_town);
        match actors::write_actors(&path, root, db, game, &area, extras.quests.areas.get(&plan.prefix).map(|a| &a.actors).unwrap_or(&actors::QuestNeeds::default()), town) {
            Ok(a) => {
                println!(
                    "  people: {} NPCs ({} creatures or unresolved left out, {} armed), {} mesh parts, {} textures",
                    a.actors, a.skipped, a.fighters, a.parts, a.textures
                );
                let spath = area_path(&args.output, &plan.prefix, "shops.bin");
                match items::write_shops(&spath, db, &a.people, table, &record_name) {
                    Ok(st) if st.shops > 0 => println!("  shops: {} merchants with {} kinds of goods", st.shops, st.stocked),
                    Ok(_) => {}
                    Err(e) => println!("warning: no shops packed for {}: {e}", plan.name),
                }
                let ppath = area_path(&args.output, &plan.prefix, "patrols.bin");
                match links.map(|l| patrols::write_patrols(&ppath, l, &a.people)) {
                    Some(Ok((routes, posts))) => println!("  walking: {routes} on patrol routes, {posts} with a post to keep"),
                    Some(Err(e)) => println!("warning: no patrol routes packed for {}: {e}", plan.name),
                    None => {
                        let _ = fs::remove_file(&ppath);
                    }
                }
                let dpath = area_path(&args.output, &plan.prefix, "dialogue.bin");
                match talk.as_mut() {
                    Some(shared) => match dialogue::write_dialogue(&dpath, shared, db, &a.people) {
                        Ok(d) => {
                            println!(
                                "  dialogue: {} lines, {} things to ask; voices: {} converted, {} already done, {} not found",
                                d.lines, d.topics, d.voices_converted, d.voices_reused, d.voices_missing
                            );
                            for w in d.warnings.iter().take(5) {
                                println!("warning: {w}");
                            }
                        }
                        Err(e) => {
                            let _ = fs::remove_file(&dpath);
                            println!("warning: no dialogue packed for {}: {e}", plan.name);
                        }
                    },
                    None => {
                        let _ = fs::remove_file(&dpath);
                    }
                }
                for w in a.warnings.iter().take(6) {
                    println!("warning: {w}");
                }
                if a.warnings.len() > 6 {
                    println!("warning: ...and {} more", a.warnings.len() - 6);
                }
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                println!("wrote {} ({:.1} MB)", path.display(), size as f64 / 1_048_576.0);
            }
            Err(e) => {
                let _ = fs::remove_file(&path);
                println!("warning: no NPCs packed for {}: {e}", plan.name);
            }
        }
    } else {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

/// An interior has no landscape: an empty terrain pack carrying where the player arrives.
fn write_interior_pack(path: &Path, arrival: Option<([f32; 3], f32)>) -> Result<PackStats, String> {
    let (spawn, yaw) = arrival.unwrap_or(([0.0; 3], 0.0));
    let at = to_render(spawn[0], spawn[1], spawn[2]);
    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(b"MCWT");
    for v in [3u32, 0, CELL_VERTS as u32] {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(&0i32.to_be_bytes());
    header.extend_from_slice(&0i32.to_be_bytes());
    for v in at {
        header.extend_from_slice(&v.to_be_bytes());
    }
    // Height range: room for the hall's floors and ceilings around the arrival point.
    header.extend_from_slice(&(at[1] - 40.0).to_be_bytes());
    header.extend_from_slice(&(at[1] + 60.0).to_be_bytes());
    for v in [0u32, textures::LAYER_SIZE as u32, textures::LAYER_MIPS as u32] {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(&(CELL_UNITS / UNIT_SCALE).to_be_bytes());
    header.extend_from_slice(&yaw.to_be_bytes());
    header.resize(64, 0);
    fs::write(path, &header).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(PackStats { min_h: spawn[2] - 2560.0, max_h: spawn[2] + 3840.0, spawn, layers: 0, layer_textures: Vec::new(), water_cells: 0, missing: Vec::new() })
}

/// Where Skyrim puts the player going through a door into an interior cell (from `from_world`).
fn interior_arrival(db: &Connection, cell: i64, from_world: i64) -> Result<Option<([f32; 3], f32)>, String> {
    let has_table: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'door_links'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if has_table == 0 {
        return Ok(None);
    }
    db.query_row(
        "SELECT d.pos_x, d.pos_y, d.pos_z, d.rot_z FROM door_links d JOIN \"references\" r ON r.id = d.ref_id \
         WHERE d.destination_cell_id = ?1 AND d.destination_worldspace_id IS NULL ORDER BY (r.worldspace_id = ?2) DESC LIMIT 1",
        rusqlite::params![cell, from_world],
        |r| Ok(([r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32], r.get::<_, f64>(3)? as f32)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// An interior's name as the game shows it.
fn cell_name(db: &Connection, cell: i64) -> Option<String> {
    let mut recs = records::Records::new(db).ok()?;
    let r = recs.get(cell as u32)?;
    let d = r.first(b"FULL")?;
    if d.len() == 4 {
        return STRINGS.with(|s| s.borrow().as_ref().map(|t| t.get(Some(d), false))).filter(|n| !n.is_empty());
    }
    r.zstring(b"FULL")
}

thread_local! {
    /// Skyrim's string tables, when the game data is at hand (names of places and things).
    static STRINGS: std::cell::RefCell<Option<dialogue::Strings>> = const { std::cell::RefCell::new(None) };
}

fn interior_cell(db: &Connection, editor_id: &str) -> Result<Option<i64>, String> {
    db.query_row(
        "SELECT id FROM cells WHERE worldspace_id IS NULL AND interior_name = ?1 COLLATE NOCASE LIMIT 1",
        [editor_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// A name from Skyrim's string tables (or the record itself when it is not localized).
fn record_name(r: &records::Record) -> String {
    match r.first(b"FULL") {
        Some(d) if d.len() == 4 => STRINGS.with(|s| s.borrow().as_ref().map(|t| t.get(Some(d), false))).unwrap_or_default(),
        Some(_) => r.zstring(b"FULL").unwrap_or_default(),
        // For the test fixture, whose records have no names, the editor ID stands in.
        None if std::env::var_os("MUDCRAB_EDID_NAMES").is_some() => r.zstring(b"EDID").unwrap_or_default(),
        None => String::new(),
    }
}

/// An interior's lighting (ambient and directional colours, 0..1) from its cell record or its
/// lighting template.
fn interior_lighting(recs: &mut records::Records, cell: u32) -> Option<([f32; 3], [f32; 3])> {
    let c = recs.get(cell)?;
    let from = |d: &[u8]| -> Option<([f32; 3], [f32; 3])> {
        (d.len() >= 8).then(|| ([d[0], d[1], d[2]].map(|v| v as f32 / 255.0), [d[4], d[5], d[6]].map(|v| v as f32 / 255.0)))
    };
    if let Some(l) = c.first(b"XCLL").and_then(from) {
        if l.0.iter().sum::<f32>() > 0.01 || l.1.iter().sum::<f32>() > 0.01 {
            return Some(l);
        }
    }
    let t = c.form(b"LTMP")?;
    let tr = recs.get(t)?;
    tr.first(b"DATA").and_then(from)
}

/// areas.txt: what the console needs to know about each pack (names, music, where the
/// open-world regions are so walking out of one loads the next, interior lighting, and the
/// places to show on the map).
fn write_manifest(path: &Path, db: &Connection, plans: &[WorldPlan], markers: &[patrols::MapMarker]) -> Result<(), String> {
    let mut recs = records::Records::new(db).ok();
    let mut out = String::from("# Mudcrab Wii U areas (written by wiiu-pack)\n");
    for (i, plan) in plans.iter().enumerate() {
        let kind = if plan.interior.is_some() { "interior" } else if plan.parent_land.is_some() { "city" } else { "world" };
        let b = plan.world_bounds();
        let (x0, z0, x1, z1) = if plan.interior.is_some() { (0.0, 0.0, 0.0, 0.0) } else { (b[0] / UNIT_SCALE, -b[3] / UNIT_SCALE, b[2] / UNIT_SCALE, -b[1] / UNIT_SCALE) };
        let (amb, dir) = match (plan.interior, recs.as_mut()) {
            (Some(c), Some(r)) => interior_lighting(r, c as u32).unwrap_or(([0.3, 0.27, 0.24], [0.2, 0.18, 0.15])),
            _ => ([0.0; 3], [0.0; 3]),
        };
        out.push_str(&format!(
            "area\t{i}\t{}\t{}\t{kind}\t{}\t{}\t{x0:.1} {z0:.1} {x1:.1} {z1:.1}\t{:.3} {:.3} {:.3}\t{:.3} {:.3} {:.3}\n",
            plan.prefix, plan.name, plan.music, plan.world, amb[0], amb[1], amb[2], dir[0], dir[1], dir[2]
        ));
        if let Some(core) = plan.core {
            let c = fullmap::core_bounds(core);
            out.push_str(&format!("core\t{i}\t{:.1} {:.1} {:.1} {:.1}\n", c[0] / UNIT_SCALE, -c[3] / UNIT_SCALE, c[2] / UNIT_SCALE, -c[1] / UNIT_SCALE));
        }
    }
    // Named places: Skyrim's own map markers, each on the area whose core (or extent) holds it.
    let mut placed = 0;
    if !markers.is_empty() {
        let mut world_of: HashMap<u32, Option<i64>> = HashMap::new();
        let mut list: Vec<(usize, String, u8, f32, f32, f32)> = Vec::new();
        for m in markers {
            let world = *world_of.entry(m.cell).or_insert_with(|| {
                db.query_row("SELECT worldspace_id FROM cells WHERE id = ?1", [m.cell as i64], |r| r.get::<_, Option<i64>>(0)).ok().flatten()
            });
            let Some(world) = world else { continue };
            let name = if m.name.len() == 4 {
                STRINGS.with(|s| s.borrow().as_ref().map(|t| t.get(Some(&m.name), false))).unwrap_or_default()
            } else {
                String::from_utf8_lossy(&m.name).trim_end_matches('\0').to_string()
            };
            if name.is_empty() {
                continue;
            }
            let inside = |b: [f32; 4]| m.pos[0] >= b[0] && m.pos[0] <= b[2] && m.pos[1] >= b[1] && m.pos[1] <= b[3];
            let area = plans.iter().position(|p| p.interior.is_none() && p.world == world && p.core.is_some_and(|c| inside(fullmap::core_bounds(c))))
                .or_else(|| plans.iter().position(|p| p.interior.is_none() && p.world == world && inside(p.world_bounds())));
            if let Some(i) = area {
                list.push((i, name.replace('\t', " "), m.kind, m.pos[0] / UNIT_SCALE, -m.pos[1] / UNIT_SCALE, m.pos[2] / UNIT_SCALE));
            }
        }
        list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for (i, name, kind, x, z, y) in list {
            out.push_str(&format!("poi\t{i}\t{name}\t{x:.1}\t{z:.1}\t{kind}\t{y:.1}\n"));
            placed += 1;
        }
    }
    // Without the plugin's markers: the middle of the cells each location covers.
    if let (0, Some(recs)) = (placed, recs.as_mut()) {
        for (i, plan) in plans.iter().enumerate() {
            if plan.interior.is_some() || plan.parent_land.is_some() {
                continue;
            }
            let (a, b) = plan.core.unwrap_or((plan.min, plan.max));
            let cells: Vec<(u32, (i32, i32))> = db
                .prepare_cached("SELECT id, grid_x, grid_y FROM cells WHERE worldspace_id = ?1 AND grid_x BETWEEN ?2 AND ?3 AND grid_y BETWEEN ?4 AND ?5")
                .and_then(|mut st| {
                    st.query_map(rusqlite::params![plan.world, a.0, b.0, a.1, b.1], |r| Ok((r.get::<_, i64>(0)? as u32, (r.get(1)?, r.get(2)?))))
                        .map(|rows| rows.filter_map(Result::ok).collect())
                })
                .unwrap_or_default();
            let mut places: HashMap<u32, (f32, f32, u32)> = HashMap::new();
            for &(id, grid) in &cells {
                let Some(loc) = recs.get(id).and_then(|c| c.form(b"XLCN")) else { continue };
                let e = places.entry(loc).or_insert((0.0, 0.0, 0));
                e.0 += (grid.0 as f32 + 0.5) * CELL_UNITS;
                e.1 += (grid.1 as f32 + 0.5) * CELL_UNITS;
                e.2 += 1;
            }
            let mut list: Vec<(String, f32, f32)> = Vec::new();
            for (loc, (x, y, n)) in places {
                let Some(l) = recs.get(loc) else { continue };
                let name = record_name(&l);
                if name.is_empty() || n > 30 || name.contains("Hold") {
                    continue; // a hold or region covers everything: not a place on the map
                }
                list.push((name, x / n as f32 / UNIT_SCALE, -(y / n as f32) / UNIT_SCALE));
            }
            list.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, x, z) in list {
                out.push_str(&format!("poi\t{i}\t{name}\t{x:.1}\t{z:.1}\t0\n"));
            }
        }
    }
    fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

/// The files of one area live in a folder of their own (areas/<name>/): the full map has
/// thousands of areas, and a folder of tens of thousands of files is slow to open anything in on
/// the Wii U's SD card.
const AREA_FILES: [&str; 10] = ["terrain.bin", "objects.bin", "objects.txt", "actors.bin", "dialogue.bin", "shops.bin", "patrols.bin", "loot.bin", "navmesh.bin", "actors.txt"];

fn area_dir(prefix: &str) -> String {
    let p = prefix.trim_end_matches('_');
    if p.is_empty() { "_".to_string() } else { p.to_string() }
}

fn area_path(out: &Path, prefix: &str, what: &str) -> PathBuf {
    let dir = out.join("areas").join(area_dir(prefix));
    let _ = fs::create_dir_all(&dir);
    dir.join(what)
}

/// Moves every file under `from` into the same place under `to` (keeping any already there).
fn merge_dir(from: &Path, to: &Path) -> usize {
    let mut moved = 0;
    let Ok(entries) = fs::read_dir(from) else { return 0 };
    let _ = fs::create_dir_all(to);
    for e in entries.flatten() {
        let src = e.path();
        let dst = to.join(e.file_name());
        if src.is_dir() {
            moved += merge_dir(&src, &dst);
        } else if dst.exists() {
            let _ = fs::remove_file(&src);
        } else if fs::rename(&src, &dst).is_ok() {
            moved += 1;
        }
    }
    moved
}

/// Packs written by an earlier version all sat in the one folder: moved into their own.
fn move_into_area_folders(out: &Path, plans: &[WorldPlan]) -> usize {
    let mut moved = 0;
    // Voices an earlier version wrote into each area's folder: back to the shared voice folder.
    if let Ok(areas) = fs::read_dir(out.join("areas")) {
        for area in areas.flatten() {
            let voice = area.path().join("voice");
            if voice.is_dir() {
                moved += merge_dir(&voice, &out.join("voice"));
                let _ = fs::remove_dir_all(&voice);
            }
        }
    }
    for plan in plans {
        for what in AREA_FILES {
            let old = out.join(format!("{}{what}", plan.prefix));
            if old.is_file() {
                let new = area_path(out, &plan.prefix, what);
                if fs::rename(&old, &new).is_ok() {
                    moved += 1;
                }
            }
        }
    }
    moved
}

fn run() -> Result<(), String> {
    let args = parse_args().map_err(|e| if e.is_empty() { USAGE.to_string() } else { format!("{e}\n{USAGE}") })?;
    let root = find_root(&args.converted)?;
    let db_path = root.join("skyrim_world.db");
    let db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("{}: {e}", db_path.display()))?;
    fs::create_dir_all(&args.output).map_err(|e| format!("{}: {e}", args.output.display()))?;
    let tamriel = tamriel_id(&db)?;
    let whiterun = world_id(&db, "WhiterunWorld")?;

    let center = match args.center {
        Some(c) => c,
        None => match whiterun_center(&db, tamriel)? {
            Some(c) => {
                println!("Whiterun found at cell {},{}", c.0, c.1);
                c
            }
            None => {
                println!("no Whiterun-named cells; using fallback center {},{}", FALLBACK_CENTER.0, FALLBACK_CENTER.1);
                FALLBACK_CENTER
            }
        },
    };
    // Names of places and things come from Skyrim's string tables.
    if let Ok(s) = dialogue::Strings::load(&args.skyrim_data) {
        STRINGS.with(|t| *t.borrow_mut() = Some(s));
    }
    let r = args.radius;
    let full = !args.small && args.regions;
    let mut plans = if full {
        Vec::new()
    } else {
        vec![WorldPlan {
        name: "Whiterun Hold".into(),
        prefix: String::new(),
        music: "explore",
        world: tamriel,
        land_world: tamriel,
        parent_land: None,
        min: (center.0 - r, center.1 - r),
        max: (center.0 + r, center.1 + r),
        center,
        arrival: gate_arrival(&db, tamriel)?,
        interior: None,
        core: None,
    }]
    };
    // More of the open world: Riverwood and Bleak Falls Barrow to the south-west, and Helgen
    // further south. Each is its own pack; walking across from one to the next loads it.
    if args.regions && !full {
        // Neighbouring regions overlap by four cells or more: the console reads the next one in
        // the background while the player crosses the overlap, and takes it over seamlessly.
        for (name, prefix, pattern, fallback, radius) in [
            ("Riverwood", "riverwood_", "Riverwood%", (3, -10), 6),
            ("Helgen", "helgen_", "HelgenExterior%", (3, -19), 6),
            ("Whiterun Plains", "plains_", "", (5, -1), 7),
        ] {
            let c = if pattern.is_empty() { fallback } else { named_center(&db, tamriel, pattern)?.unwrap_or(fallback) };
            println!("{name} found at cell {},{}", c.0, c.1);
            plans.push(WorldPlan {
                name: name.into(),
                prefix: prefix.into(),
                music: "explore",
                world: tamriel,
                land_world: tamriel,
                parent_land: None,
                min: (c.0 - radius, c.1 - radius),
                max: (c.0 + radius, c.1 + radius),
                center: c,
                arrival: None,
                interior: None,
                core: None,
            });
        }
    }
    // The city: its own world in Skyrim, entered through the gate. Packed whole.
    if let (Some(wr), true, false) = (whiterun, args.city, full) {
        if let Some((min, max)) = world_bounds(&db, wr)? {
            plans.push(WorldPlan {
                name: "Whiterun".into(),
                prefix: "whiterun_".into(),
                music: "town",
                world: wr,
                land_world: wr,
                parent_land: Some(tamriel),
                min,
                max,
                center: ((min.0 + max.0) / 2, (min.1 + max.1) / 2),
                arrival: city_arrival(&db, tamriel, wr)?,
                interior: None,
                core: None,
            });
        }
    }
    // Interiors: Dragonsreach, the shops, inns and halls, each its own pack.
    let mut interiors: Vec<(&str, &str, &str, Option<i64>)> = Vec::new();
    if args.city && !full {
        for (edid, prefix, music) in [
            ("WhiterunDragonsreach", "dragonsreach_", "town"),
            ("WhiterunBanneredMare", "banneredmare_", "inn"),
            ("WhiterunBelethorsGeneralGoods", "belethor_", "town"),
            ("WhiterunWarmaidens", "warmaidens_", "town"),
            ("WhiterunArcadiasCauldron", "arcadia_", "town"),
            ("WhiterunDrunkenHuntsman", "huntsman_", "town"),
            ("WhiterunBreezehome", "breezehome_", "town"),
            ("WhiterunJorrvaskr", "jorrvaskr_", "inn"),
            ("WhiterunTempleofKynareth", "kynareth_", "town"),
        ] {
            interiors.push((edid, prefix, music, whiterun));
        }
    }
    if args.regions && !full {
        for (edid, prefix, music) in [
            ("RiverwoodSleepingGiantInn", "sleepinggiant_", "inn"),
            ("RiverwoodRiverwoodTrader", "riverwoodtrader_", "town"),
            ("RiverwoodAlvorsHouse", "alvor_", "town"),
            ("HelgenKeep01", "helgenkeep_", "explore"),
            // Bleak Falls Barrow, up the mountain from Riverwood: the temple, the barrow, the sanctum.
            ("BleakFallsBarrow01", "bleakfalls1_", "explore"),
            ("BleakFallsBarrow02", "bleakfalls2_", "explore"),
            ("BleakFallsSanctum01", "bleakfalls3_", "explore"),
        ] {
            interiors.push((edid, prefix, music, Some(tamriel)));
        }
    }
    for (edid, prefix, music, outside) in interiors {
        let Some(outside) = outside else { continue };
        match interior_cell(&db, edid)? {
            Some(cell) => {
                let name = cell_name(&db, cell).unwrap_or_else(|| edid.to_string());
                plans.push(WorldPlan {
                    name,
                    prefix: prefix.into(),
                    music,
                    world: outside,
                    land_world: outside,
                    parent_land: None,
                    min: (0, 0),
                    max: (0, 0),
                    center: (0, 0),
                    arrival: interior_arrival(&db, cell, outside)?,
                    interior: Some(cell),
                    core: None,
                });
            }
            None => println!("note: no {edid} cell in the database; packed without it"),
        }
    }

    if full {
        let helgen = named_center(&db, tamriel, "HelgenExterior%")?.unwrap_or((3, -19));
        let riverwood = named_center(&db, tamriel, "Riverwood%")?.unwrap_or((3, -10));
        plans = fullmap::plans(&db, tamriel, center, helgen, riverwood, if args.solstheim { &["DLC2SolstheimWorld"] } else { &[] })?;
    }
    // Which packs have land to stand on (an open-world area with none is left out), then one
    // read of the cell cache for every cell any of them draws. The cells themselves are read
    // pack by pack.
    let mut kept = Vec::new();
    let mut land_ids: Vec<u32> = Vec::new();
    for plan in plans {
        if plan.interior.is_some() {
            kept.push(plan);
            continue;
        }
        let mut ids = cell_ids(&db, plan.land_world, plan.min, plan.max)?;
        if let Some(parent) = plan.parent_land {
            ids.extend(cell_ids(&db, parent, plan.min, plan.max)?);
        }
        if ids.is_empty() {
            if kept.is_empty() && !full {
                return Err(format!("no terrain found for {}", plan.name));
            }
            println!("note: no terrain found for {}; it is left out", plan.name);
            continue;
        }
        land_ids.extend(ids);
        kept.push(plan);
    }
    let plans = kept;
    if plans.is_empty() {
        return Err("no terrain found".into());
    }
    land_ids.sort_unstable();
    land_ids.dedup();
    println!("{} areas to pack; reading texture layers and water for {} cells from the cell cache...", plans.len(), land_ids.len());
    let cache = load_layers(&root, &land_ids)?;
    drop(land_ids);
    textures::set_cache_dir(&root.join("wiiu-pack-cache"));
    let stored = textures::open_store(&args.output, args.resume)?;
    if args.resume {
        println!("resume: {stored} textures already in the shared store");
    }
    let targets: Vec<Target> = plans
        .iter()
        .enumerate()
        .map(|(i, p)| Target { dest: p.destination(), bounds: p.target_bounds(), index: i as u32 })
        .collect();
    let game = if args.npcs {
        match actors::Game::open(&args.skyrim_data) {
            Ok(g) => Some(g),
            Err(e) => {
                println!("warning: no NPCs will be packed: {e} (pass --skyrim-data <your Skyrim Data folder>)");
                None
            }
        }
    } else {
        None
    };
    // Where people walk: the patrol markers' links and the navmeshes, read from Skyrim.esm.
    let esm_path = args.skyrim_data.join("Skyrim.esm");
    let nav = if esm_path.is_file() {
        match navmesh::NavIndex::scan(&esm_path) {
            Ok(n) => Some(n),
            Err(e) => {
                println!("warning: no navmeshes: {e}");
                None
            }
        }
    } else {
        None
    };
    let links = if game.is_some() {
        match patrols::Links::scan(&args.skyrim_data.join("Skyrim.esm")) {
            Ok(l) => Some(l),
            Err(e) => {
                println!("warning: NPCs will only stroll near where they stand: {e}");
                None
            }
        }
    } else {
        None
    };
    let doors: HashMap<u32, (u8, u32)> = links
        .as_ref()
        .map(|l| {
            l.refs
                .iter()
                .filter(|(_, r)| !r.teleport && l.base_type.get(&r.base) == Some(b"DOOR"))
                .map(|(id, r)| (*id, r.lock.map_or((0, 0), |(lv, key)| (if lv == 0 { 1 } else { lv }, key))))
                .collect()
        })
        .unwrap_or_default();
    // Townsfolk's days: who is where at each hour (Skyrim keeps its residents indoors until
    // their packages send them out).
    let town = match (&links, esm_path.is_file()) {
        (Some(l), true) => match schedules::Plugin::read(&esm_path, &[b"NPC_", b"PACK", b"CELL"]) {
            Ok(p) => {
                let keys: Vec<schedules::AreaKey> = plans
                    .iter()
                    .map(|pl| {
                        let b = pl.world_bounds();
                        schedules::AreaKey { prefix: pl.prefix.clone(), world: pl.interior.is_none().then_some(pl.world as u32), cell: pl.interior.map(|c| c as u32), bounds: b }
                    })
                    .collect();
                let t = schedules::townsfolk(&p, l, &keys);
                let total: usize = t.values().map(|a| a.days.len()).sum();
                println!("townsfolk: {total} days across {} areas (from Skyrim's AI packages)", t.len());
                t
            }
            Err(e) => {
                println!("warning: townsfolk will stay at home: {e}");
                HashMap::new()
            }
        },
        _ => HashMap::new(),
    };
    let mut extras = Extras { links, nav, quests: quests::Compiled::default(), doors: std::sync::Arc::new(doors), town };
    let mut talk = if args.dialogue && game.is_some() {
        println!("reading Skyrim's dialogue...");
        match dialogue::open(&args.skyrim_data) {
            Ok(d) => Some(d),
            Err(e) => {
                println!("warning: no dialogue will be packed: {e}");
                None
            }
        }
    } else {
        None
    };
    // Items: what the player starts with first, then whatever the shops and people have.
    let mut table = items::ItemTable::default();
    if let Ok(mut recs) = records::Records::new(&db) {
        // Picking up a long run: the items the packs already written number, in their order.
        if args.resume {
            let forms = items::read_forms(&args.output.join("items.bin"));
            println!("resume: {} items already numbered", forms.len());
            for form in forms {
                table.add(&mut recs, form, &record_name);
            }
        }
        for (form, _) in items::STARTING_KIT {
            table.add(&mut recs, form, &record_name);
        }
    }
    // The quests: their people, places and lines, resolved before the areas are packed.
    if let Some(l) = extras.links.as_ref() {
        if let Ok(mut recs) = records::Records::new(&db) {
            let compiled = quests::compile(l, &mut talk, &mut recs, &args.output);
            println!("quests: {} lines; {} areas staged", compiled.lines, compiled.areas.len());
            for w in compiled.warnings.iter().take(40) {
                println!("warning: {w}");
            }
            for f in &compiled.items {
                table.add(&mut recs, *f, &record_name);
            }
            if let Some(t) = talk.as_mut() {
                match t.convert_wanted(&args.output) {
                    Ok(s) => println!("quest voices: {} converted, {} already done", s.voices_converted, s.voices_reused),
                    Err(e) => println!("warning: quest voices: {e}"),
                }
            }
            extras.quests = compiled;
            // The race menu (in Helgen): Skyrim's preset faces, three per race and sex, dressed as
            // a prisoner.
            if let Some(helgen) = extras.quests.areas.get_mut("helgen_") {
                match schedules::Plugin::read(&esm_path, &[b"NPC_", b"HDPT"]) {
                    Ok(p) => {
                        helgen.actors.chargen = schedules::presets(&p, 3);
                        helgen.actors.chargen_worn = vec![0x0003_C9FE, 0x0003_CA00];
                        println!("race menu: {} preset characters", helgen.actors.chargen.len());
                    }
                    Err(e) => println!("warning: no race menu presets: {e}"),
                }
            }
        }
    }
    let moved = move_into_area_folders(&args.output, &plans);
    if moved > 0 {
        println!("moved {moved} files of earlier packs into their areas' own folders");
    }
    // A long run picked up again: what was packed is listed in packed.txt.
    let done_path = args.output.join("packed.txt");
    let done: std::collections::HashSet<String> = if args.objects_only {
        Default::default() // every area again
    } else if args.resume {
        fs::read_to_string(&done_path).unwrap_or_default().lines().map(|l| l.to_string()).collect()
    } else {
        let _ = fs::remove_file(&done_path);
        Default::default()
    };
    let mut failed = Vec::new();
    let total = plans.len();
    for (i, plan) in plans.iter().enumerate() {
        let key = format!("{}|{}", i, plan.prefix);
        if done.contains(&key) {
            continue;
        }
        println!("[{}/{total}]", i + 1);
        let cells = match plan_cells(&db, plan) {
            Ok(c) => c,
            Err(e) => {
                println!("warning: {} left out: {e}", plan.name);
                failed.push(plan.name.clone());
                continue;
            }
        };
        match pack_world(plan, &args, &root, &db, &cache, cells, &targets, game.as_ref(), &mut talk, &mut table, &extras) {
            Ok(()) => {
                if let Err(e) = textures::flush_store() {
                    println!("warning: texture store: {e}");
                }
                // Written as each finishes, with the items so far (a later --resume numbers on from them).
                if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&done_path) {
                    let _ = writeln!(f, "{key}");
                }
                if full && i % 16 == 15 && table.len() > 0 {
                    let _ = table.write(&args.output.join("items.bin"));
                }
            }
            Err(e) => {
                println!("warning: {} could not be packed: {e}", plan.name);
                failed.push(plan.name.clone());
            }
        }
    }
    if !failed.is_empty() {
        println!("warning: {} areas could not be packed: {}", failed.len(), failed.iter().take(20).cloned().collect::<Vec<_>>().join(", "));
    }
    if table.len() > 0 {
        table.write(&args.output.join("items.bin"))?;
        println!("items: {} kinds, {} one-handed weapons with first-person models", table.len(), table.variants.len());
    }
    // The player's first-person arms and sword.
    if let Some(game) = game.as_ref() {
        let path = args.output.join("player.bin");
        match actors::write_player(&path, &root, &db, game, &table.variants) {
            Ok(p) => {
                println!("player: first-person arms and steel sword, {} mesh parts, {} animations", p.parts, p.animations);
                for w in p.warnings.iter().take(5) {
                    println!("warning: {w}");
                }
            }
            Err(e) => {
                let _ = fs::remove_file(&path);
                println!("warning: no first-person arms packed: {e}");
            }
        }
    }

    // The player in third person: each of the race menu's preset characters as a body of its
    // own (dressed as a prisoner, with Skyrim's own walk, run and fighting animations), one small
    // file each; the console loads the one the player chose.
    if let (Some(game), true) = (game.as_ref(), esm_path.is_file()) {
        match schedules::Plugin::read(&esm_path, &[b"NPC_", b"HDPT"]) {
            Ok(p) => {
                let dir = args.output.join("player3p");
                let _ = fs::create_dir_all(&dir);
                let (mut written, mut kept) = (0, 0);
                // Bodies from before round 22 lack the pieces the armour goes on: made again.
                let marker = dir.join("bodies-v2.txt");
                let current = marker.is_file();
                let mut failed = false;
                for preset in schedules::presets(&p, 3) {
                    let path = dir.join(format!("{:08X}.bin", preset.0));
                    if args.resume && current && path.is_file() {
                        kept += 1;
                        continue;
                    }
                    let needs = actors::QuestNeeds { chargen: vec![preset.clone()], chargen_worn: vec![0x0003_C9FE, 0x0003_CA00], chargen_split: true, ..Default::default() };
                    match actors::write_actors(&path, &root, &db, game, &actors::Area::Cell(-1), &needs, &schedules::Townsfolk::default()) {
                        Ok(_) => written += 1,
                        Err(e) => {
                            let _ = fs::remove_file(&path);
                            println!("warning: third-person body {:08X}: {e}", preset.0);
                            failed = true;
                        }
                    }
                }
                if !failed {
                    let _ = fs::write(&marker, "third-person bodies with their pieces (round 22)\n");
                }
                println!("player: {written} third-person bodies written, {kept} already there");
            }
            Err(e) => println!("warning: no third-person bodies: {e}"),
        }
        // What the player can wear, for the third-person body: every armour in items.bin.
        let armour: Vec<u32> = items::read_armour_forms(&args.output.join("items.bin"));
        match actors::write_armour_pieces(&args.output.join("player3p").join("armour"), &root, &db, game, &armour, args.resume) {
            Ok((written, kept, warnings)) => {
                println!("player: armour for the third-person body: {written} written, {kept} already there ({} armours)", armour.len());
                for w in warnings.iter().take(3) {
                    println!("warning: {w}");
                }
            }
            Err(e) => println!("warning: no armour for the third-person body: {e}"),
        }
    }

    match textures::flush_store() {
        Ok((n, bytes)) => println!("textures: {n} in the shared store ({:.1} MB)", bytes as f64 / 1_048_576.0),
        Err(e) => println!("warning: texture store: {e}"),
    }
    let markers: &[patrols::MapMarker] = extras.links.as_ref().map(|l| l.map_markers.as_slice()).unwrap_or(&[]);
    write_manifest(&args.output.join("areas.txt"), &db, &plans, markers)?;
    // The rest of the landscape, coarse, for the horizon.
    match distant::write_distant(&args.output.join("distant.bin"), &root, &db, tamriel, &cache) {
        Ok(n) => println!("distant land: {n} chunks of Tamriel for the horizon"),
        Err(e) => println!("warning: no distant land: {e}"),
    }
    if full {
        match worldmap::write_map(&args.output.join("worldmap.bin"), &db, tamriel, &cache) {
            Ok(m) => println!("world map: {}x{} pixels", m.0, m.1),
            Err(e) => println!("warning: no world map picture: {e}"),
        }
    }

    let sky_path = args.output.join("sky.bin");
    let sky = sky::write_sky(&sky_path, &root, &db)?;
    println!(
        "sky: {} colours, clouds, sun and water",
        if sky.weather_found { "SkyrimClear" } else { "default clear-weather" }
    );
    for e in &sky.missing {
        println!("warning: {e}");
    }

    if args.music {
        match music::write_music(&args.skyrim_data, &args.output) {
            Ok(m) => {
                println!(
                    "music: {} tracks converted, {} already done{}",
                    m.converted,
                    m.reused,
                    if m.title { " (main theme included)" } else { "" }
                );
                for e in m.errors.iter().take(5) {
                    println!("warning: {e}");
                }
            }
            // Music is a nice-to-have: report it and keep the rest of the pack.
            Err(e) => println!("warning: no music packed: {e}"),
        }
        if let Some(g) = game.as_ref() {
            match logo::write_logo(g, &root, &args.output) {
                Ok(()) => println!("title logo: drawn from Skyrim's emblem"),
                Err(e) => println!("warning: no title logo: {e}"),
            }
        }
        match sounds::write_sounds(&args.skyrim_data, &args.output) {
            Ok(s) => {
                println!("sound effects: {} converted, {} already done", s.converted, s.reused);
                if !s.missing.is_empty() {
                    println!("warning: no sound found for: {} (see sfx/sources.txt)", s.missing.join(", "));
                }
                for e in s.errors.iter().take(5) {
                    println!("warning: {e}");
                }
            }
            Err(e) => println!("warning: no sound effects packed: {e}"),
        }
    }
    Ok(())
}

/// Developer check: `wiiu-pack --dialogue-test <db> <skyrim data> <out dir> <NPC editor id>[@cell] ...`
fn dialogue_test(args: &[String]) -> Result<(), String> {
    let db = Connection::open(&args[0]).map_err(|e| e.to_string())?;
    let data = PathBuf::from(&args[1]);
    let out = PathBuf::from(&args[2]);
    let mut people = Vec::new();
    for spec in &args[3..] {
        let (name, cell) = spec.split_once('@').map_or((spec.as_str(), None), |(n, c)| (n, u32::from_str_radix(c, 16).ok()));
        let mut found = None;
        let mut stmt = db.prepare("SELECT form_id FROM records WHERE record_type = 'NPC_'").map_err(|e| e.to_string())?;
        let ids: Vec<i64> = stmt.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
        let mut recs = records::Records::new(&db)?;
        for id in ids {
            if recs.get(id as u32).and_then(|r| r.zstring(b"EDID")).is_some_and(|e| e.eq_ignore_ascii_case(name)) {
                found = Some(id as u32);
                break;
            }
        }
        let id = found.ok_or(format!("no NPC {name}"))?;
        people.push(actors::Person { reference: 0, base: id, traits: id, factions: id, cell, worldspace: Some(0x1A26F), weapon: None });
    }
    let mut shared = dialogue::open(&data)?;
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let s = dialogue::write_dialogue(&out.join("dialogue.bin"), &mut shared, &db, &people)?;
    println!("{} lines, {} topics, voices {} converted {} missing", s.lines, s.topics, s.voices_converted, s.voices_missing);
    for w in s.warnings {
        println!("warning: {w}");
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|a| a.as_str()) == Some("--logo-test") {
        let game = actors::Game::open(Path::new(&args[2])).unwrap();
        println!("{:?}", logo::write_logo(&game, Path::new(&args[3]), Path::new(&args[4])));
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--race-test") {
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &[b"NPC_", b"HDPT", b"RACE", b"TXST", b"ARMO", b"ARMA"]).unwrap();
        for name in &args[3..] {
            let Some((&id, _)) = p.records.iter().find(|(id, _)| p.edid(**id).eq_ignore_ascii_case(name)) else { println!("{name}: none"); continue };
            println!("{name} {id:08X} {}", String::from_utf8_lossy(&p.records[&id].0));
            for (t, v) in &p.records[&id].1 {
                let tag = String::from_utf8_lossy(t);
                let as_id = if v.len() == 4 { let r = u32::from_le_bytes(v[..4].try_into().unwrap()); format!(" -> {:08X} {}", r, p.edid(r)) } else { String::new() };
                let text: String = v.iter().take(80).map(|&c| if (32..127).contains(&c) { c as char } else { '.' }).collect();
                println!("   {tag} [{}]{as_id} {text}", v.len());
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--head-test") {
        // Dev: the head parts and colours of NPCs (by form id) from a records database.
        let db = Connection::open(&args[2]).unwrap();
        for id in &args[3..] {
            let id = u32::from_str_radix(id, 16).unwrap();
            println!("{id:08X}: {:?}", actors::head_test(&db, id));
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--lever-test") {
        // Dev: activate parents (levers, chains -> gates) in a cell, by the cell's editor id.
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &[b"CELL", b"ACTI", b"DOOR", b"STAT"]).unwrap();
        let cell = p.records.iter().find(|(id, r)| &r.0 == b"CELL" && p.edid(**id).eq_ignore_ascii_case(&args[3])).map(|(id, _)| *id).unwrap();
        let name = |id: u32| links.by_edid.iter().find(|(_, v)| **v == id).map(|(k, _)| k.clone()).unwrap_or_default();
        for (child, parent) in &links.activate_parents {
            let Some(c) = links.refs.get(child) else { continue };
            if c.cell != cell { continue }
            let pb = links.refs.get(parent).map(|r| r.base).unwrap_or(0);
            println!("child {child:08X} {} base {} ({:?})  <- parent {parent:08X} {} base {} ({:?}) at {:?}", name(*child), p.edid(c.base), links.base_model.get(&c.base), name(*parent), p.edid(pb), links.base_model.get(&pb), c.pos);
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--enable-test") {
        // Dev: enable parents of references within a box (render x0 z0 x1 z1), grouped.
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let b: Vec<f32> = args[3..7].iter().map(|v| v.parse().unwrap()).collect();
        let name = |id: u32| links.by_edid.iter().find(|(_, v)| **v == id).map(|(k, _)| k.clone()).unwrap_or(format!("{id:08X}"));
        let bname: HashMap<u32, &String> = links.base_edid.iter().map(|(k, v)| (*v, k)).collect();
        let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for (id, r) in &links.refs {
            let (x, z) = (r.pos[0] / 64.0, -r.pos[1] / 64.0);
            if x < b[0] || x > b[2] || z < b[1] || z > b[3] { continue }
            if let Some((p, f)) = links.enable_parents.get(id) {
                let m = links.base_model.get(&r.base).cloned().unwrap_or_else(|| bname.get(&r.base).map(|s| s.to_string()).unwrap_or_default());
                groups.entry(format!("{} {}", name(*p), if f & 1 != 0 { "(opposite)" } else { "" })).or_default().push(format!("{} {m}", name(*id)));
            }
        }
        for (k, v) in groups { println!("== {k}: {}", v.len()); for x in v.iter().take(12) { println!("   {x}"); } }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--record-dump") {
        // Dev: every subrecord of the named records (by editor id), with form ids resolved.
        let kinds: Vec<[u8; 4]> = args[3].split(',').map(|k| k.as_bytes()[..4].try_into().unwrap()).collect();
        let refs: Vec<&[u8; 4]> = kinds.iter().collect();
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &refs).unwrap();
        for name in &args[4..] {
            let Some((&id, _)) = p.records.iter().find(|(id, _)| p.edid(**id).eq_ignore_ascii_case(name)) else { println!("{name}: none"); continue };
            println!("{name} {id:08X} {}", String::from_utf8_lossy(&p.records[&id].0));
            for (t, v) in &p.records[&id].1 {
                let as_id = if v.len() == 4 { let r = u32::from_le_bytes(v[..4].try_into().unwrap()); format!(" -> {:08X} {}", r, p.edid(r)) } else { String::new() };
                let floats: Vec<String> = if v.len() % 4 == 0 && v.len() <= 16 { v.chunks(4).map(|c| format!("{:.3}", f32::from_le_bytes(c.try_into().unwrap()))).collect() } else { vec![] };
                let text: String = v.iter().take(60).map(|&c| if (32..127).contains(&c) { c as char } else { '.' }).collect();
                println!("   {} [{}]{as_id} {:?} {text}", String::from_utf8_lossy(t), v.len(), floats);
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--preset-test") {
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &[b"NPC_", b"HDPT", b"RACE"]).unwrap();
        for name in &args[3..] {
            let Some((&id, _)) = p.records.iter().find(|(id, r)| &r.0 == b"NPC_" && p.edid(**id).eq_ignore_ascii_case(name)) else { println!("{name}: none"); continue };
            let race = p.first(id, b"RNAM").map(|v| u32::from_le_bytes(v[..4].try_into().unwrap())).unwrap_or(0);
            println!("{name} {id:08X} race {} hair colour {:?}", p.edid(race), p.first(id, b"HCLF").map(|v| p.edid(u32::from_le_bytes(v[..4].try_into().unwrap()))));
            for (t, v) in &p.records[&id].1 {
                if t == b"PNAM" && v.len() >= 4 {
                    let hp = u32::from_le_bytes(v[..4].try_into().unwrap());
                    let kind = p.first(hp, b"PNAM").map(|v| v[0]).unwrap_or(255);
                    let model = p.first(hp, b"MODL").map(|v| String::from_utf8_lossy(v).trim_end_matches('\0').to_string());
                    let extra: Vec<String> = p.records.get(&hp).map(|r| r.1.iter().filter(|(t, _)| t == b"HNAM").map(|(_, v)| p.edid(u32::from_le_bytes(v[..4].try_into().unwrap()))).collect()).unwrap_or_default();
                    println!("   part {} type {kind} {:?} extra {:?}", p.edid(hp), model, extra);
                }
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--town-test") {
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &[b"NPC_", b"PACK", b"CELL"]).unwrap();
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let cell = |edid: &str| p.records.iter().find(|(id, r)| &r.0 == b"CELL" && p.edid(**id).eq_ignore_ascii_case(edid)).map(|(id, _)| *id);
        let world = |b: [f32; 4]| [b[0] * 64.0, -b[3] * 64.0, b[2] * 64.0, -b[1] * 64.0];
        let areas = vec![
            schedules::AreaKey { prefix: "".into(), world: Some(60), cell: None, bounds: world([-192.0, -384.0, 896.0, 704.0]) },
            schedules::AreaKey { prefix: "riverwood_".into(), world: Some(60), cell: None, bounds: world([-64.0, 256.0, 768.0, 1088.0]) },
            schedules::AreaKey { prefix: "whiterun_".into(), world: Some(107119), cell: None, bounds: world([-192.0, -1024.0, 1088.0, 768.0]) },
            schedules::AreaKey { prefix: "banneredmare_".into(), world: None, cell: cell("WhiterunBanneredMare"), bounds: [0.0; 4] },
            schedules::AreaKey { prefix: "sleepinggiant_".into(), world: None, cell: cell("RiverwoodSleepingGiantInn"), bounds: [0.0; 4] },
        ];
        let t = schedules::townsfolk(&p, &links, &areas);
        let names: HashMap<u32, &String> = links.base_edid.iter().map(|(k, v)| (*v, k)).collect();
        for a in &areas {
            let Some(town) = t.get(&a.prefix) else { println!("{}: nobody", a.prefix); continue };
            let noon = town.days.values().filter(|d| d.hours[12] != 255 && d.spots[d.hours[12] as usize].2 != schedules::MODE_SLEEP).count();
            let evening = town.days.values().filter(|d| d.hours[21] != 255).count();
            println!("{}: {} with a day here ({} visitors); at noon {}, at 21:00 {}", a.prefix, town.days.len(), town.visitors.len(), noon, evening);
            let mut v: Vec<_> = town.days.iter().collect();
            v.sort_by_key(|(id, _)| **id);
            for (id, d) in v.iter().take(8) {
                let base = links.refs[id].base;
                let hours: String = d.hours.iter().map(|&h| if h == 255 { '.' } else { (b'0' + h) as char }).collect();
                println!("   {:<24} {hours}  spots {:?}", names.get(&base).map(|s| s.as_str()).unwrap_or("?"), d.spots.iter().map(|s| ((s.0[0] / 64.0).round(), (-s.0[1] / 64.0).round(), s.2 as u32)).collect::<Vec<_>>());
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--schedule-test") {
        let p = schedules::Plugin::read(&Path::new(&args[2]).join("Skyrim.esm"), &[b"NPC_", b"PACK", b"LCTN", b"CELL"]).unwrap();
        let by_edid: HashMap<String, u32> = p.records.iter().filter(|(_, r)| &r.0 == b"NPC_").map(|(id, _)| (p.edid(*id).to_ascii_lowercase(), *id)).collect();
        for name in &args[3..] {
            let Some(&id) = by_edid.get(&name.to_ascii_lowercase()) else { println!("{name}: no such NPC"); continue };
            println!("{name} ({id:08X}):");
            for k in schedules::packages(&p, id) {
                let places: Vec<String> = k.places.iter().map(|pl| match pl {
                    schedules::Place::NearReference(r, rad) | schedules::Place::InCell(r, rad) | schedules::Place::Location(r, rad) => format!("{:?} {} r{rad}", pl, p.edid(*r)),
                    other => format!("{other:?}"),
                }).collect();
                println!("  {:<36} [{}] at {:>2}:{:02} for {:>4} min (day {}) -> {}", k.edid, k.template, k.when.hour, k.when.minute.max(0), k.when.duration, k.when.weekday, places.join("; "));
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--cloth-test") {
        for rel in &args[3..] {
            print!("{}", objects::cloth_report(Path::new(&args[2]), rel));
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--pieces-test") {
        for rel in &args[3..] {
            print!("{}", objects::pieces_report(Path::new(&args[2]), rel));
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--ref-grep") {
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let mut v: Vec<_> = links.by_edid.iter().filter(|(k, _)| k.to_ascii_lowercase().contains(&args[3].to_ascii_lowercase())).collect();
        v.sort();
        for (k, id) in v {
            let r = &links.refs[id];
            println!("{k:<40} x {:7.1} z {:7.1} y {:6.1} h {:4.0} link {:08X}", r.pos[0] / 64.0, -r.pos[1] / 64.0, r.pos[2] / 64.0, r.rot[2].to_degrees(), r.link);
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--edid-grep") {
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let mut v: Vec<_> = links.base_edid.iter().filter(|(k, _)| k.to_ascii_lowercase().contains(&args[3].to_ascii_lowercase())).collect();
        v.sort();
        for (k, id) in &v { println!("{id:08X} {} {k}", links.base_type.get(id).map(|t| String::from_utf8_lossy(t).to_string()).unwrap_or_default()); }
        println!("{} matches", v.len());
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--ref-info") {
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let names: HashMap<u32, &String> = links.base_edid.iter().map(|(k, v)| (*v, k)).collect();
        for a in &args[3..] {
            let Some(id) = links.find(a) else { println!("{a}: not found"); continue };
            let r = &links.refs[&id];
            let t = links.base_type.get(&r.base).map(|t| String::from_utf8_lossy(t).to_string()).unwrap_or("?".into());
            println!("{a} {id:08X}: base {:08X} {t} {} model {:?} flags {:#x} pos {:?} rot {:?} scale {} cell {:08X} link {:08X}", r.base, names.get(&r.base).map(|s| s.as_str()).unwrap_or("?"), links.base_model.get(&r.base), r.flags, r.pos, r.rot, r.scale, r.cell, r.link);
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--npc-census") {
        // The people Skyrim places in a box (render units x0 z0 x1 z1): persistent or not.
        let links = patrols::Links::scan(&Path::new(&args[2]).join("Skyrim.esm")).unwrap();
        let b: Vec<f32> = args[3..7].iter().map(|v| v.parse().unwrap()).collect();
        let (mut persistent, mut temporary, mut disabled) = (0, 0, 0);
        let names: HashMap<u32, &String> = links.base_edid.iter().map(|(k, v)| (*v, k)).collect();
        for (id, r) in &links.refs {
            if links.base_type.get(&r.base) != Some(b"NPC_") { continue; }
            let (x, z) = (r.pos[0] / 64.0, -r.pos[1] / 64.0);
            if x < b[0] || x > b[2] || z < b[1] || z > b[3] { continue; }
            if r.flags & 0x400 != 0 { persistent += 1 } else { temporary += 1 }
            if r.flags & 0x800 != 0 { disabled += 1 }
            if args.len() > 7 { println!("{id:08X} {:<28} flags {:#x} at {x:.0} {z:.0} cell {:08X}", names.get(&r.base).map(|s| s.as_str()).unwrap_or("?"), r.flags, r.cell); }
        }
        println!("persistent {persistent}, temporary {temporary}, initially disabled {disabled}");
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--quests-test") {
        let data = Path::new(&args[2]);
        let links = patrols::Links::scan(&data.join("Skyrim.esm")).unwrap();
        let mut talk = dialogue::open(data).ok();
        let db = Connection::open(&args[3]).unwrap();
        let mut recs = records::Records::new(&db).unwrap();
        let c = quests::compile(&links, &mut talk, &mut recs, Path::new(&args[4]));
        println!("{} lines, {} areas, items {:X?}", c.lines, c.areas.len(), c.items);
        for (k, a) in &c.areas {
            println!("  {k}: {} refs, {} new, {} anims, switches {:X?}, named {:X?}", a.actors.references.len(), a.actors.new_people.len(), a.actors.animations.len(), a.switches.markers, a.switches.named);
        }
        for w in &c.warnings {
            println!("warning: {w}");
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--furniture-test") {
        let game = actors::Game::open(Path::new(&args[2])).unwrap();
        for f in &args[3..] {
            let d = game.read(f).unwrap();
            let n = nif::Nif::parse(&d).unwrap();
            println!("{f}: {:?}", n.furniture_markers());
            if let Ok(shapes) = n.shapes() {
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for s in &shapes {
                    for v in s.vertices.iter().map(|v| v.pos) {
                        for k in 0..3 {
                            lo[k] = lo[k].min(v[k]);
                            hi[k] = hi[k].max(v[k]);
                        }
                    }
                }
                println!("  bounds {lo:?} .. {hi:?}");
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--hkx-test") {
        let game = actors::Game::open(Path::new(&args[2])).unwrap();
        let sk = hkx::skeleton(&hkx::Packfile::parse(&game.read(&args[3]).unwrap()).unwrap()).unwrap();
        println!("skeleton: {} bones, first {:?}", sk.bones.len(), &sk.bones[..sk.bones.len().min(6)]);
        for a in &args[4..] {
            match game.read(a).ok_or("missing".to_string()).and_then(|d| hkx::Packfile::parse(&d).and_then(|pf| hkx::animation(&pf))) {
                Ok(an) => {
                    println!("{a}: {:.2}s, {} frames, {} tracks", an.duration, an.frames, an.track_bones.len());
                    let f0 = an.sample(0.0);
                    for (k, q) in f0.iter().enumerate().take(6).skip(4) {
                        let b = an.track_bones.get(k).and_then(|&b| sk.bones.get(b)).map(|s| s.as_str()).unwrap_or("?");
                        println!("   track {k} {b}: t {:?} r {:?}", q.t, q.r);
                    }
                }
                Err(e) => println!("{a}: {e}"),
            }
        }
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--nav-test") {
        let nav = navmesh::NavIndex::scan(Path::new(&args[2])).unwrap();
        let places: Vec<navmesh::Place> = if args[3].starts_with("cell:") {
            vec![navmesh::Place::Cell(u32::from_str_radix(&args[3][5..], 16).unwrap())]
        } else {
            let v: Vec<i32> = args[3].split(',').map(|x| x.parse().unwrap()).collect();
            (v[2]..=v[4]).flat_map(|y| (v[1]..=v[3]).map(move |x| (x, y))).map(|(x, y)| navmesh::Place::Grid { world: v[0] as u32, x: x as i16, y: y as i16 }).collect()
        };
        println!("{:?}", nav.write(Path::new(&args[4]), &places));
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--patrol-test") {
        let links = patrols::Links::scan(Path::new(&args[2])).unwrap();
        let people: Vec<actors::Person> = args[3..]
            .iter()
            .map(|a| u32::from_str_radix(a, 16).unwrap())
            .map(|r| actors::Person { reference: r, base: 0, traits: 0, factions: 0, cell: None, worldspace: None, weapon: None })
            .collect();
        let out = Path::new("/tmp/claude-0/patrols_test.bin");
        println!("{:?}", patrols::write_patrols(out, &links, &people).unwrap());
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--items-test") {
        let db = Connection::open(&args[2]).unwrap();
        if let Ok(s) = dialogue::Strings::load(Path::new(&args[3])) {
            STRINGS.with(|t| *t.borrow_mut() = Some(s));
        }
        let mut recs = records::Records::new(&db).unwrap();
        let mut table = items::ItemTable::default();
        for (form, _) in items::STARTING_KIT {
            println!("{form:08X} -> {:?}", table.add(&mut recs, form, &record_name));
        }
        for f in args[4..].iter().map(|a| u32::from_str_radix(a, 16).unwrap()) {
            if recs.get(f).is_some_and(|r| r.kind == "LVLI") {
                let mut out = Vec::new();
                actors::levelled_items(&mut recs, f, 1, 7, &mut out, 0);
                for (form, n) in out {
                    let name = recs.get(form).map(|r| record_name(&r)).unwrap_or_default();
                    println!("{f:08X} gives {form:08X} x{n} {name}");
                }
                continue;
            }
            println!("{f:08X} -> {:?}", table.add(&mut recs, f, &record_name));
        }
        table.write(Path::new("/tmp/claude-0/items_test.bin")).unwrap();
        return;
    }
    if args.get(1).map(|a| a.as_str()) == Some("--dialogue-test") {
        if let Err(e) = dialogue_test(&args[2..]) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_paths_match_the_converter() {
        assert_eq!(converted_texture_path("Landscape\\Tundra01.dds"), "textures/landscape/tundra01.ktx2");
        assert_eq!(converted_texture_path("textures\\landscape\\Dirt02.dds"), "textures/landscape/dirt02.ktx2");
        assert_eq!(converted_texture_path("Data/Textures/Landscape/Snow01.DDS"), "textures/landscape/snow01.ktx2");
    }

    #[test]
    fn overlays_composite_over_the_base() {
        let base = Layer { texture: 10, quadrant: 0, order: 0, is_base: true, weights: vec![] };
        let grass = Layer { texture: 20, quadrant: 0, order: 0, is_base: false, weights: vec![(0, 1.0), (1, 0.5)] };
        let p = paint_quadrant(&[&base, &grass]);
        let slot = |t| p.textures.iter().position(|&x| x == t).unwrap();
        assert_eq!(p.weights[0][slot(20)], 255); // fully covered by grass
        assert!((p.weights[1][slot(20)] as i32 - 128).abs() <= 1); // half and half
        assert_eq!(p.weights[2][slot(10)], 255); // untouched: base only
        for w in &p.weights {
            assert_eq!(w.iter().map(|&x| x as u32).sum::<u32>(), 255);
        }
    }
}
