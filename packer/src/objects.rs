//! Placed objects: buildings, rocks, trees, shrubs and clutter.
//!
//! Reads every reference in the packed area from the world database, loads each unique model's
//! converted GLB, and writes `objects.bin`: Wii U-ready geometry, BC1/BC3 textures and one
//! transform per placed object.
//!
//! Format (`objects.bin`, all values big-endian):
//!   header (128 bytes): magic "MCWO", version u32 = 5, then u32 counts:
//!     textures, materials, models, submeshes, instances, vertex_bytes, index_bytes,
//!     collision_triangles, collision_capsules, grass_rules, doors, water_triangles, fires,
//!     1 when a LOD table follows, lights
//!   textures:  alpha u32 (0 = BC1, 1 = BC3), width u32, height u32, mip_count u32,
//!              then the blocks of every mip, largest first, tightly packed
//!   materials: texture u32 (0xFFFFFFFF = none), alpha_cutoff f32 (0 = opaque),
//!              colour r, g, b, a u8 (glTF base colour factor), flags u32 (MAT_* below)
//!   models:    first_submesh u32, submesh_count u32, centre x, y, z f32, radius f32,
//!              first_triangle u32, triangle_count u32, first_capsule u32, capsule_count u32
//!   submeshes: material u32, vertex_offset u32 (bytes), index_offset u32 (bytes),
//!              index_count u32, index_type u32 (0 = u16, 1 = u32)
//!   instances: model u32, rows 0..2 of the 3x4 world matrix (12 f32),
//!              bounding sphere centre x, y, z f32, radius f32
//!   collision triangles: 3 corners x, y, z f32 (model space)
//!   collision capsules: a x, y, z f32, b x, y, z f32, radius f32 (model space)
//!   grass rules: terrain layer u32, model u32, density f32 (0..1), min_slope f32, max_slope f32
//!              (degrees), height_range f32 (scale jitter), position_range f32 (render units)
//!   doors:     position x, y, z f32, arrival x, y, z f32 (render space), arrival yaw f32,
//!              target area u32 (0 = open world, 1 = Whiterun city)
//!   water triangles: 3 corners x, y, z f32 (world space): the water sheets of placed streams
//!   fires:     x, y, z f32 (base of the flames, world space), height f32
//!   LOD table: per model, two u32 model indices (simplified versions for distance; NONE = none)
//!   lights:    x, y, z f32, radius f32 (render units), colour r, g, b f32, flags u32 (LIGH DATA)
//!   vertex data: 28-byte vertices: x, y, z f32; nx, ny, nz, 0 i8; r, g, b, a u8; u, v f32
//!   index data (each submesh padded to a 32-byte boundary)
//!
//!   then (optional) "MCWX", byte length u32, version u32 = 1: switches (count, then marker id
//!     u32 + default state u32), instance / light / fire switch lists (count, then index u32,
//!     switch u16, on u16), named references (count, then form id u32, instance u32), doors
//!     that open (count, then instance u32, lock level u32, key form id u32); version 2 adds
//!     moving pieces (count, then main instance u32, piece instance u32, kind u32 (1 hinge,
//!     2 wheel), axle x, y, z f32, radius f32, pivot x, y, z f32 in the main model's space)
//!
//! Positions are render space (Y up, Creation units / UNIT_SCALE).

use crate::textures;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

pub const UNIT_SCALE: f32 = 64.0;
const VERTEX_BYTES: usize = 28;
const NO_TEXTURE: u32 = u32::MAX;
const INITIALLY_DISABLED: u32 = 0x800;
const DELETED: u32 = 0x20;
const MARKER_RECORD_FLAG: u32 = 0x0080_0000;
const PLAYER_REFERENCE: u32 = 0x14;
/// Models at least this big (bounding radius, render units ~0.9 m) get full-size textures.
const BIG_MODEL_RADIUS: f32 = 6.0;

pub struct Settings {
    pub texture_size: usize,
}

/// Which references go in a pack: a stretch of a worldspace (Skyrim-space corners) or one
/// interior cell.
pub enum Scope {
    World { world: i64, min: [f32; 2], max: [f32; 2] },
    Cell(i64),
}

impl Scope {
    /// SQL condition on `r` (the references table) and its parameters.
    pub fn condition(&self) -> (String, Vec<rusqlite::types::Value>) {
        match self {
            Scope::World { world, min, max } => (
                "r.worldspace_id = ?1 AND r.is_exterior = 1 AND r.pos_x BETWEEN ?2 AND ?3 AND r.pos_y BETWEEN ?4 AND ?5".to_string(),
                vec![(*world).into(), (min[0] as f64).into(), (max[0] as f64).into(), (min[1] as f64).into(), (max[1] as f64).into()],
            ),
            Scope::Cell(cell) => ("r.cell_id = ?1".to_string(), vec![(*cell).into()]),
        }
    }
}

/// A light Skyrim places (torches, braziers, candles, window light), render space.
pub struct Light {
    pub position: [f32; 3],
    pub radius: f32,
    pub colour: [f32; 3],
    pub flags: u32,
    pub switch: Option<(u16, bool)>,
}

const LIGHT_NEGATIVE: u32 = 0x4;
const LIGHT_OFF_BY_DEFAULT: u32 = 0x20;

fn load_lights(db: &Connection, scope: &Scope, switches: &Switches) -> Result<Vec<Light>, String> {
    let has: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'lights'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if has == 0 {
        return Ok(Vec::new());
    }
    let (cond, params) = scope.condition();
    let sql = format!(
        "SELECT r.id, r.pos_x, r.pos_y, r.pos_z, COALESCE(r.radius_override, l.radius), l.color_r, l.color_g, l.color_b, \
         l.flags, COALESCE(l.fade, 1.0), r.header_flags, r.enable_parent_id, r.enable_parent_flags \
         FROM \"references\" r JOIN lights l ON l.id = r.base_form_id WHERE {cond}"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows: Vec<_> = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                r.get::<_, i64>(0)? as u32,
                [r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32, r.get::<_, f64>(3)? as f32],
                r.get::<_, f64>(4)? as f32,
                [r.get::<_, i64>(5)?, r.get::<_, i64>(6)?, r.get::<_, i64>(7)?],
                r.get::<_, i64>(8)? as u32,
                r.get::<_, f64>(9)? as f32,
                r.get::<_, i64>(10)? as u32,
                r.get::<_, Option<i64>>(11)?.map(|v| v as u32),
                r.get::<_, Option<i64>>(12)?.unwrap_or(0) as u32,
            ))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let mut resolver = SwitchResolvers::new(db, &switches.markers);
    let mut out = Vec::new();
    for (id, pos, radius, rgb, flags, fade, header, parent, parent_flags) in rows {
        if header & DELETED != 0 || flags & (LIGHT_NEGATIVE | LIGHT_OFF_BY_DEFAULT) != 0 || radius <= 0.0 {
            continue;
        }
        let (packed, switch) = resolver.resolve(id, header, parent, parent_flags);
        if !packed {
            continue;
        }
        let fade = if fade > 0.0 { fade.min(4.0) } else { 1.0 };
        out.push(Light {
            position: shared::coordinates::creation_to_runtime_vector(pos).map(|v| v / UNIT_SCALE),
            radius: radius / UNIT_SCALE,
            colour: rgb.map(|c| (c as f32 / 255.0) * fade),
            flags,
            switch,
        });
    }
    Ok(out)
}

struct Reference {
    id: u32,
    model: String,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: f32,
    /// Shown only while switch `.0` is `.1` (on or off).
    switch: Option<(u16, bool)>,
}

/// References a quest switches on and off (enable parents such as Helgen's "before the
/// attack" marker), and references it needs to find (the carts).
#[derive(Default)]
pub struct Switches {
    pub markers: Vec<u32>,
    pub named: Vec<u32>,
    /// Doors that open in place (not load doors): reference -> (lock level, key form id).
    pub doors: std::sync::Arc<HashMap<u32, (u8, u32)>>,
    /// References the quests need that the converter's tables leave out (the prisoner carts are
    /// activators): (id, model as in the plugin, Creation position, rotation, scale).
    pub extra: Vec<(u32, String, [f32; 3], [f32; 3], f32)>,
    /// References the quests take out of the world altogether (Helgen's tower wall, so the
    /// gap the dragon makes is open from the start).
    pub removed: Vec<u32>,
}

/// Which way references follow the switches: (default state of each switch, resolvers with
/// switch k flipped).
struct SwitchResolvers<'a> {
    base: EnableResolver<'a>,
    flipped: Vec<EnableResolver<'a>>,
    defaults: Vec<bool>,
}

impl<'a> SwitchResolvers<'a> {
    fn new(db: &'a Connection, markers: &[u32]) -> Self {
        let mut probe = EnableResolver::new(db);
        let defaults: Vec<bool> = markers
            .iter()
            .map(|&m| {
                let row: Option<(u32, Option<u32>, u32)> = db
                    .query_row("SELECT header_flags, enable_parent_id, enable_parent_flags FROM \"references\" WHERE id = ?1", [m as i64], |r| {
                        Ok((r.get::<_, i64>(0)? as u32, r.get::<_, Option<i64>>(1)?.map(|v| v as u32), r.get::<_, Option<i64>>(2)?.unwrap_or(0) as u32))
                    })
                    .optional()
                    .ok()
                    .flatten();
                row.and_then(|(f, p, pf)| probe.enabled(m, f, p, pf)).unwrap_or(false)
            })
            .collect();
        let flipped = markers.iter().zip(&defaults).map(|(&m, &d)| EnableResolver::with(db, &[(m, !d)])).collect();
        SwitchResolvers { base: EnableResolver::new(db), flipped, defaults }
    }

    /// Whether a reference is packed, and the switch it follows.
    fn resolve(&mut self, id: u32, flags: u32, parent: Option<u32>, parent_flags: u32) -> (bool, Option<(u16, bool)>) {
        let now = self.base.enabled(id, flags, parent, parent_flags) == Some(true);
        for (k, r) in self.flipped.iter_mut().enumerate() {
            let other = r.enabled(id, flags, parent, parent_flags) == Some(true);
            if other != now {
                // Shown in exactly one of the switch's two states.
                let on_state = if self.defaults[k] { now } else { other };
                return (true, Some((k as u16, on_state)));
            }
        }
        (now, None)
    }
}

/// Skyrim's initial enable state: a reference is disabled by its own flag unless it has an
/// enable parent, in which case it follows (or, with flag bit 0, opposes) the parent.
pub(crate) struct EnableResolver<'a> {
    db: &'a Connection,
    known: HashMap<u32, Option<bool>>,
}

impl<'a> EnableResolver<'a> {
    pub(crate) fn new(db: &'a Connection) -> Self {
        EnableResolver { db, known: HashMap::new() }
    }

    /// As if the references in `forced` were enabled (true) or disabled (false), the way a
    /// quest's script switches them.
    pub(crate) fn with(db: &'a Connection, forced: &[(u32, bool)]) -> Self {
        EnableResolver { db, known: forced.iter().map(|&(id, on)| (id, Some(on))).collect() }
    }

    pub(crate) fn enabled(&mut self, id: u32, flags: u32, parent: Option<u32>, parent_flags: u32) -> Option<bool> {
        let mut chain = vec![(id, flags, parent, parent_flags)];
        let mut result = None;
        while let Some(&(id, flags, parent, parent_flags)) = chain.last() {
            if let Some(&known) = self.known.get(&id) {
                result = known;
                chain.pop();
                break;
            }
            match parent.filter(|p| *p != 0) {
                None => {
                    result = Some(flags & INITIALLY_DISABLED == 0);
                    self.known.insert(id, result);
                    chain.pop();
                    break;
                }
                Some(PLAYER_REFERENCE) => {
                    result = Some(true);
                    break;
                }
                Some(p) if chain.len() > 64 || chain.iter().any(|c| c.0 == p) => {
                    result = None; // a cycle: Skyrim would never enable it either
                    break;
                }
                Some(p) => {
                    let row = self
                        .db
                        .query_row(
                            "SELECT header_flags, enable_parent_id, enable_parent_flags FROM \"references\" WHERE id = ?1",
                            [p as i64],
                            |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, Option<i64>>(1)?.map(|v| v as u32), r.get::<_, Option<i64>>(2)?.unwrap_or(0) as u32)),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    let _ = (flags, parent_flags);
                    match row {
                        Some((f, pp, pf)) => chain.push((p, f, pp, pf)),
                        None => {
                            result = None;
                            break;
                        }
                    }
                }
            }
        }
        // Unwind: each child follows its parent, inverted when its parent-flag bit 0 is set.
        while let Some((id, _, _, parent_flags)) = chain.pop() {
            result = result.map(|e| e ^ (parent_flags & 1 != 0));
            self.known.insert(id, result);
        }
        result
    }
}

/// `Landscape\Trees\TreeAspen01.nif` -> `meshes/landscape/trees/treeaspen01.glb`, skipping
/// the folders the engine never draws.
fn converted_model_path(raw: &str) -> Option<String> {
    let normalized = raw.replace('\\', "/").to_ascii_lowercase();
    let rel = normalized.strip_prefix("meshes/").unwrap_or(&normalized);
    // `actors/` as a placed object is only ever an editor aid in exterior worlds: dragon perch and
    // landing markers (full black dragon models), creature idle markers. The game never shows them.
    if ["sky/", "markers/", "actors/", "magic/", "interface/"].iter().any(|p| rel.starts_with(p)) || rel.is_empty() || rel.split('/').any(|c| c.is_empty() || c == "..") {
        return None;
    }
    let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
    Some(format!("meshes/{stem}.glb"))
}

fn load_references(db: &Connection, scope: &Scope, switches: &Switches) -> Result<(Vec<Reference>, usize), String> {
    let (cond, params) = scope.condition();
    let sql = format!(
        "SELECT r.id, r.pos_x, r.pos_y, r.pos_z, r.rot_x, r.rot_y, r.rot_z, r.scale, r.header_flags, \
         r.enable_parent_id, r.enable_parent_flags, s.model_path, s.flags \
         FROM \"references\" r JOIN statics s ON s.id = r.base_form_id \
         WHERE {cond} AND s.model_path IS NOT NULL"
    );
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                r.get::<_, i64>(0)? as u32,
                [r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32, r.get::<_, f64>(3)? as f32],
                [r.get::<_, f64>(4)? as f32, r.get::<_, f64>(5)? as f32, r.get::<_, f64>(6)? as f32],
                r.get::<_, f64>(7)? as f32,
                r.get::<_, i64>(8)? as u32,
                r.get::<_, Option<i64>>(9)?.map(|v| v as u32),
                r.get::<_, Option<i64>>(10)?.unwrap_or(0) as u32,
                r.get::<_, String>(11)?,
                r.get::<_, i64>(12)? as u32,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut resolver = SwitchResolvers::new(db, &switches.markers);
    let (mut refs, mut disabled) = (Vec::new(), 0);
    for row in rows {
        let (id, position, rotation, scale, flags, parent, parent_flags, model, base_flags) = row.map_err(|e| e.to_string())?;
        if flags & DELETED != 0 || base_flags & MARKER_RECORD_FLAG != 0 || switches.removed.contains(&id) {
            continue;
        }
        let Some(model) = converted_model_path(&model) else { continue };
        let (packed, switch) = resolver.resolve(id, flags, parent, parent_flags);
        if !packed {
            disabled += 1;
            continue;
        }
        refs.push(Reference { id, model, position, rotation, scale: if scale > 0.0 { scale } else { 1.0 }, switch });
    }
    for (id, raw, position, rotation, scale) in &switches.extra {
        if refs.iter().any(|r| r.id == *id) {
            continue;
        }
        let Some(model) = converted_model_path(raw) else { continue };
        refs.push(Reference { id: *id, model, position: *position, rotation: *rotation, scale: if *scale > 0.0 { *scale } else { 1.0 }, switch: None });
    }
    Ok((refs, disabled))
}

// ---------------------------------------------------------------------------------------
// Transforms

type Mat = [[f32; 4]; 4]; // column-major, like glTF

fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [[0.0; 4]; 4];
    for c in 0..4 {
        for row in 0..4 {
            r[c][row] = (0..4).map(|k| a[k][row] * b[c][k]).sum();
        }
    }
    r
}

fn transform_point(m: &Mat, p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[0][i] * p[0] + m[1][i] * p[1] + m[2][i] * p[2] + m[3][i])
}

fn transform_dir(m: &Mat, d: [f32; 3]) -> [f32; 3] {
    let v = [0, 1, 2].map(|i| m[0][i] * d[0] + m[1][i] * d[1] + m[2][i] * d[2]);
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-8 { v.map(|x| x / len) } else { [0.0, 1.0, 0.0] }
}

fn translation(t: [f32; 3]) -> Mat {
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [t[0], t[1], t[2], 1.0]]
}

fn quat_to_mat(q: [f32; 4], t: [f32; 3], s: f32) -> Mat {
    let [x, y, z, w] = q;
    [
        [(1.0 - 2.0 * (y * y + z * z)) * s, 2.0 * (x * y + z * w) * s, 2.0 * (x * z - y * w) * s, 0.0],
        [2.0 * (x * y - z * w) * s, (1.0 - 2.0 * (x * x + z * z)) * s, 2.0 * (y * z + x * w) * s, 0.0],
        [2.0 * (x * z + y * w) * s, 2.0 * (y * z - x * w) * s, (1.0 - 2.0 * (x * x + y * y)) * s, 0.0],
        [t[0], t[1], t[2], 1.0],
    ]
}

// ---------------------------------------------------------------------------------------
// Models

/// Material flags, shared with the runtime (objects.h).
pub const MAT_DOUBLE_SIDED: u32 = 1;
/// Drawn in the translucent pass (after everything solid), blended.
pub const MAT_BLEND: u32 = 2;
/// Vertex alpha multiplies the texture's alpha: Skyrim's moss, dirt and grass layers on rocks.
pub const MAT_VERTEX_ALPHA: u32 = 4;
/// Skyrim's effect shader: unlit (foam, mist, light rays, embers).
pub const MAT_EFFECT: u32 = 8;
/// With MAT_BLEND: adds light instead of covering (glows, rays, sparks).
pub const MAT_ADDITIVE: u32 = 16;
/// UVs drift over time (flowing water, foam, mist, smoke).
pub const MAT_SCROLL: u32 = 32;
/// Cloth that sways in the wind (banners); the vertices' fourth normal byte says how freely.
pub const MAT_WAVE: u32 = 64;
/// Effect surfaces that fade where they turn edge-on to the eye (Skyrim's falloff).
pub const MAT_FALLOFF: u32 = 128;
/// The texture key's suffix for a greyscale effect texture (Skyrim's palette textures): the
/// packer turns it into white with the grey as alpha.
pub const GREY_SUFFIX: &str = "#grey";
/// The texture key's suffix for a cut-out texture whose mips keep their coverage (grass,
/// leaves): without it, distant blades melt into blobs.
pub const CUT_SUFFIX: &str = "#cut";
const SLSF1_PALETTE_COLOUR: u32 = 1 << 4;
const SLSF1_PALETTE_ALPHA: u32 = 1 << 5;
const SLSF1_FALLOFF: u32 = 1 << 6;
const NONE: u32 = u32::MAX;

#[derive(Clone, PartialEq)]
struct MaterialKey {
    texture: Option<String>,
    alpha_cutoff: f32,
    colour: [u8; 4],
    flags: u32,
}

impl MaterialKey {
    /// Whether the texture needs its alpha channel (BC3 rather than BC1).
    fn needs_alpha(&self) -> bool {
        self.alpha_cutoff > 0.0 || self.flags & MAT_BLEND != 0
    }
}

/// A load door to another packed area. Positions are Skyrim space; the writer converts them.
pub struct Door {
    pub position: [f32; 3],
    pub arrival: [f32; 3],
    pub yaw: f32,
    /// Index of the packed area it leads to (0 = open world, 1 = Whiterun city).
    pub target: u32,
}

/// A grass kind on a terrain texture layer, from Skyrim's LTEX -> GRAS links.
struct GrassRule {
    layer: u32,
    model: String,
    density: f32,
    min_slope: f32,
    max_slope: f32,
    height_range: f32,
    position_range: f32,
}

fn load_grass_rules(db: &Connection, layer_textures: &[u32]) -> Result<Vec<GrassRule>, String> {
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('grass_types', 'landscape_texture_grasses')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if tables < 2 {
        return Ok(Vec::new());
    }
    let mut stmt = db
        .prepare(
            "SELECT g.model_path, COALESCE(g.density, 0), COALESCE(g.min_slope, 0), COALESCE(g.max_slope, 90), \
             COALESCE(g.height_range, 0), COALESCE(g.position_range, 0) \
             FROM landscape_texture_grasses lg JOIN grass_types g ON g.id = lg.gras_id \
             WHERE lg.ltex_id = ?1 AND g.model_path IS NOT NULL",
        )
        .map_err(|e| e.to_string())?;
    let mut rules = Vec::new();
    for (layer, &ltex) in layer_textures.iter().enumerate() {
        let rows = stmt
            .query_map([ltex as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?, r.get::<_, f64>(4)?, r.get::<_, f64>(5)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows.filter_map(Result::ok) {
            let Some(model) = converted_model_path(&row.0) else { continue };
            rules.push(GrassRule {
                layer: layer as u32,
                model,
                density: (row.1 as f32 / 100.0).clamp(0.0, 1.0),
                min_slope: row.2 as f32,
                max_slope: if row.3 > 0.0 { row.3 as f32 } else { 90.0 },
                height_range: row.4 as f32,
                position_range: row.5 as f32 / UNIT_SCALE,
            });
        }
    }
    Ok(rules)
}

struct Submesh {
    material: MaterialKey,
    vertices: Vec<u8>,
    indices: Vec<u32>,
}

struct Model {
    submeshes: Vec<Submesh>,
    centre: [f32; 3],
    radius: f32,
    collision: Collision,
    /// Water sheets (render units, model space): hidden geometry of streams and creeks, which
    /// Skyrim draws with its water shader.
    water: Vec<[[f32; 3]; 3]>,
    /// Flames (render units, model space): base point and height.
    fires: Vec<([f32; 3], f32)>,
}

/// A model's collision in render units and model space: triangles and capsules.
#[derive(Default)]
struct Collision {
    triangles: Vec<[[f32; 3]; 3]>,
    capsules: Vec<([f32; 3], [f32; 3], f32)>,
}

/// Convex hull of a point set as triangles (brute force; Skyrim hulls have few points).
fn hull_triangles(points: &[[f32; 3]]) -> Vec<[[f32; 3]; 3]> {
    let mut pts: Vec<[f32; 3]> = Vec::new();
    for p in points {
        if !pts.iter().any(|q| (0..3).all(|i| (q[i] - p[i]).abs() < 1e-4)) {
            pts.push(*p);
        }
    }
    pts.truncate(64);
    let n = pts.len();
    if n < 4 {
        return Vec::new();
    }
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let extent = pts.iter().flat_map(|p| p.iter()).fold(0.0f32, |m, v| m.max(v.abs())).max(1.0);
    let eps = extent * 1e-4;
    let mut planes: Vec<([f32; 3], f32)> = Vec::new();
    let mut out = Vec::new();
    for i in 0..n {
        for j in i + 1..n {
            for k in j + 1..n {
                let mut normal = cross(sub(pts[j], pts[i]), sub(pts[k], pts[i]));
                let len = dot(normal, normal).sqrt();
                if len < eps * eps {
                    continue;
                }
                normal = normal.map(|v| v / len);
                let d = dot(normal, pts[i]);
                let (mut above, mut below) = (false, false);
                for p in &pts {
                    let s = dot(normal, *p) - d;
                    above |= s > eps;
                    below |= s < -eps;
                }
                if above && below {
                    continue;
                }
                if above {
                    normal = normal.map(|v| -v);
                }
                let d = dot(normal, pts[i]);
                if planes.iter().any(|(m, e)| dot(*m, normal) > 0.9999 && (e - d).abs() < eps * 10.0) {
                    continue;
                }
                planes.push((normal, d));
                // Fan-triangulate every point on this face, ordered around its centre.
                let mut face: Vec<[f32; 3]> = pts.iter().copied().filter(|p| (dot(normal, *p) - d).abs() <= eps * 10.0).collect();
                let c = face.iter().fold([0.0; 3], |a, p| [a[0] + p[0], a[1] + p[1], a[2] + p[2]]).map(|v| v / face.len() as f32);
                let u = sub(face[0], c);
                let ul = dot(u, u).sqrt().max(1e-9);
                let u = u.map(|x| x / ul);
                let v = cross(normal, u);
                face.sort_by(|a, b| {
                    let (da, db) = (sub(*a, c), sub(*b, c));
                    dot(da, v).atan2(dot(da, u)).total_cmp(&dot(db, v).atan2(dot(db, u)))
                });
                for t in 1..face.len().saturating_sub(1) {
                    out.push([face[0], face[t], face[t + 1]]);
                }
            }
        }
    }
    out
}

/// Skyrim's collision shapes from the GLB's `mudcrabCollision` scene extras. Moving clutter
/// (dynamic bodies) is left out so it never blocks the player.
/// `fix` maps the converter's collision space to the drawn model's (see `load_model`).
fn load_collision(scene: &gltf::Scene, fix: &Mat) -> Collision {
    let mut c = Collision::default();
    let Some(extras) = scene.extras() else { return c };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(extras.get()) else { return c };
    let Some(raw) = value.get("mudcrabCollision").or_else(|| value.get("openSkyrimCollision")) else { return c };
    let Ok(asset) = serde_json::from_value::<shared::collision::CollisionAsset>(raw.clone()) else { return c };
    let mut use_shape = vec![asset.bodies.is_empty(); asset.shapes.len()];
    for body in &asset.bodies {
        if matches!(body.kind, shared::collision::BodyKind::Dynamic) {
            continue;
        }
        for &s in &body.shapes {
            if let Some(u) = use_shape.get_mut(s as usize) {
                *u = true;
            }
        }
    }
    let scale = |p: [f32; 3]| transform_point(fix, p).map(|v| v / UNIT_SCALE);
    let fix_scale = (fix[0][0] * fix[0][0] + fix[0][1] * fix[0][1] + fix[0][2] * fix[0][2]).sqrt();
    for (shape, used) in asset.shapes.iter().zip(use_shape) {
        if !used {
            continue;
        }
        match shape {
            shared::collision::CollisionShape::Mesh { vertices, triangles } => {
                for t in triangles {
                    if t.iter().all(|&i| (i as usize) < vertices.len()) {
                        c.triangles.push(t.map(|i| scale(vertices[i as usize])));
                    }
                }
            }
            shared::collision::CollisionShape::Hull { points } => {
                let pts: Vec<[f32; 3]> = points.iter().map(|p| scale(*p)).collect();
                c.triangles.extend(hull_triangles(&pts));
            }
            shared::collision::CollisionShape::Box { center, half_extents } => {
                let mut corners = Vec::new();
                for sx in [-1.0, 1.0] {
                    for sy in [-1.0, 1.0] {
                        for sz in [-1.0, 1.0] {
                            corners.push(scale([center[0] + sx * half_extents[0], center[1] + sy * half_extents[1], center[2] + sz * half_extents[2]]));
                        }
                    }
                }
                c.triangles.extend(hull_triangles(&corners));
            }
            shared::collision::CollisionShape::Capsule { a, b, radius } => {
                if radius.is_finite() && *radius > 0.0 {
                    c.capsules.push((scale(*a), scale(*b), radius * fix_scale / UNIT_SCALE));
                }
            }
        }
    }
    c.triangles.retain(|t| t.iter().flatten().all(|v| v.is_finite()));
    c
}

struct Shape {
    /// The glTF nodes from the scene root down to the one holding this mesh.
    path: Vec<usize>,
    material: MaterialKey,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    colours: Vec<[u8; 4]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
    /// Cloth only: how free each vertex is to sway (0 where it is held, 127 at the hem).
    wave: Vec<u8>,
}

/// Geometry that is not drawn as an ordinary surface.
#[derive(Default)]
struct Extras {
    /// Non-rendering triangles (glTF units, model space): kept only for water models.
    hidden: Vec<[[f32; 3]; 3]>,
    /// Each node's model-space matrix (glTF units), for the pieces that move (door leaves, wheels).
    node_world: HashMap<usize, Mat>,
    /// The node path being walked.
    walk: Vec<usize>,
    /// Flame cards replaced by animated fire: (bounds min, bounds max), glTF units.
    fires: Vec<([f32; 3], [f32; 3])>,
    /// Add-on nodes (Skyrim hangs a candle's flame and light on them), glTF units.
    addons: Vec<[f32; 3]>,
}

fn material_extras(material: &gltf::Material) -> serde_json::Value {
    material
        .extras()
        .as_ref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
        .and_then(|v| v.get("openSkyrim").cloned())
        .unwrap_or(serde_json::Value::Null)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Flames in Skyrim are animated cards and particles; a still card looks wrong, so they
/// become animated fire on the console.
fn is_flame_texture(texture: &str) -> bool {
    let name = file_name(texture);
    (name.contains("fire") || name.contains("flame")) && !["place", "pit", "wood", "iron", "salts", "stone", "brick", "grate"].iter().any(|w| name.contains(w))
}

/// Effect textures that glow (added to the picture) rather than cover it.
fn is_additive_texture(texture: &str) -> bool {
    let name = file_name(texture);
    ["glow", "light", "ray", "spark", "ember", "flare", "magic", "shine", "beam", "candle"].iter().any(|w| name.contains(w))
}

fn is_flowing_texture(texture: &str) -> bool {
    let name = file_name(texture);
    ["water", "foam", "fall", "river", "mist", "fog", "steam", "smoke", "spray", "splash", "ripple"].iter().any(|w| name.contains(w))
}

/// `nif_root`: this node is the NIF's root node. Skyrim replaces the root's transform with the
/// placed reference's, so whatever rotation or offset the file gives it is never seen in game.
#[allow(clippy::too_many_arguments)]
fn collect_shapes(node: gltf::Node, parent: &Mat, nif_root: bool, blob: &[u8], glb_dir: &Path, root: &Path, out: &mut Vec<Shape>, extras: &mut Extras) {
    let world = if nif_root { *parent } else { mat_mul(parent, &node.transform().matrix()) };
    extras.node_world.insert(node.index(), world);
    extras.walk.push(node.index());
    let is_basis = node.name() == Some(BASIS_NODE);
    if node.name().is_some_and(|n| n.starts_with("AddOnNode")) {
        extras.addons.push(transform_point(&world, [0.0; 3]));
    }
    if let Some(mesh) = node.mesh() {
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|_| Some(blob));
            let Some(positions) = reader.read_positions() else { continue };
            let positions: Vec<[f32; 3]> = positions.map(|p| transform_point(&world, p)).collect();
            let n = positions.len();
            let indices: Vec<u32> = match reader.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..n as u32).collect(),
            };
            if indices.iter().any(|&i| i as usize >= n) {
                continue;
            }
            let material = prim.material();
            let info = material_extras(&material);
            if info.get("nonRenderingExclusion").and_then(|v| v.as_bool()) == Some(true) {
                for t in indices.chunks_exact(3) {
                    extras.hidden.push([positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize]]);
                }
                continue;
            }
            let normals: Vec<[f32; 3]> = match reader.read_normals() {
                Some(it) => it.map(|d| transform_dir(&world, d)).collect(),
                None => vec![[0.0, 1.0, 0.0]; n],
            };
            let colours: Vec<[u8; 4]> = reader.read_colors(0).map_or_else(|| vec![[255; 4]; n], |c| c.into_rgba_u8().collect());
            let mut uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).map_or_else(|| vec![[0.0; 2]; n], |t| t.into_f32().collect());
            if normals.len() != n || colours.len() != n || uvs.len() != n {
                continue;
            }
            // Skyrim's UV scale and offset for the shape (foam and mist tile several times).
            if let Some(t) = info.get("uvTransform") {
                let pair = |k: &str, d: f32| -> [f32; 2] {
                    t.get(k).and_then(|v| v.as_array()).map_or([d, d], |a| {
                        [a.first().and_then(|x| x.as_f64()).unwrap_or(d as f64) as f32, a.get(1).and_then(|x| x.as_f64()).unwrap_or(d as f64) as f32]
                    })
                };
                let (scale, offset) = (pair("scale", 1.0), pair("offset", 0.0));
                for uv in &mut uvs {
                    *uv = [uv[0] * scale[0] + offset[0], uv[1] * scale[1] + offset[1]];
                }
            }
            let pbr = material.pbr_metallic_roughness();
            let texture = pbr.base_color_texture().and_then(|info| match info.texture().source().source() {
                gltf::image::Source::Uri { uri, .. } => {
                    // URIs are relative to the GLB; keep them relative to the converted root.
                    let joined = glb_dir.join(uri);
                    let mut parts: Vec<String> = Vec::new();
                    for c in joined.components() {
                        match c {
                            std::path::Component::ParentDir => {
                                parts.pop();
                            }
                            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
                            _ => {}
                        }
                    }
                    let rel = parts.join("/");
                    root.join(&rel).is_file().then_some(rel)
                }
                _ => None,
            });
            let effect = info.get("shaderFamily").and_then(|v| v.as_str()) == Some("effect");
            let flags1 = info.get("shaderFlags1").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            // A particle system's emitter card (splashes, spray): Skyrim draws particles from
            // it, never the card itself.
            if effect && n <= 4 {
                let (mut ulo, mut uhi) = ([f32::MAX; 2], [f32::MIN; 2]);
                for uv in &uvs {
                    for k in 0..2 {
                        ulo[k] = ulo[k].min(uv[k]);
                        uhi[k] = uhi[k].max(uv[k]);
                    }
                }
                if uhi[0] - ulo[0] < 0.25 && uhi[1] - ulo[1] < 0.25 {
                    continue;
                }
            }
            let vertex_alpha = !effect && flags1 & SLSF1_VERTEX_ALPHA != 0;
            let mode = material.alpha_mode();
            let tex_owned = texture.clone().unwrap_or_default();
            let tex_name = tex_owned.as_str();

            if (effect || mode != gltf::material::AlphaMode::Opaque) && is_flame_texture(tex_name) {
                let mut lo = [f32::MAX; 3];
                let mut hi = [f32::MIN; 3];
                for p in &positions {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                if n > 0 {
                    extras.fires.push((lo, hi));
                }
                continue;
            }

            let mut flags = if material.double_sided() { MAT_DOUBLE_SIDED } else { 0 };
            // A waterfall's body and the like: lit, but its water runs down it.
            if !effect && ["fxwatertile", "fxfluid", "whitewater", "waterfall"].iter().any(|w| tex_name.contains(w)) {
                flags |= MAT_SCROLL;
            }
            let mut texture = texture;
            if effect && flags1 & (SLSF1_PALETTE_COLOUR | SLSF1_PALETTE_ALPHA) != 0 {
                texture = texture.map(|t| format!("{t}{GREY_SUFFIX}"));
            }
            if effect && flags1 & SLSF1_FALLOFF != 0 {
                flags |= MAT_FALLOFF;
            }
            let alpha_cutoff = if effect {
                // Effect shaders blend; additive for glows, ordinary blending otherwise.
                flags |= MAT_EFFECT | MAT_BLEND | MAT_VERTEX_ALPHA;
                if is_additive_texture(tex_name) {
                    flags |= MAT_ADDITIVE;
                }
                if is_flowing_texture(tex_name) {
                    flags |= MAT_SCROLL;
                }
                0.01
            } else {
                match mode {
                    gltf::material::AlphaMode::Opaque => {
                        // An opaque layer whose vertex alpha never reaches 1 is an overlay that Skyrim
                        // fades in with that alpha (dirt, grass and moss on rocks).
                        let max_alpha = colours.iter().map(|c| c[3]).max().unwrap_or(255);
                        let min_alpha = colours.iter().map(|c| c[3]).min().unwrap_or(255);
                        // An overlay fades to nothing at its edges. (All zero: the alpha holds
                        // nothing, as on the cobbles of a bridge's road; never zero: shading kept
                        // in the alpha, as on roofs and wooden walkways, which are solid.)
                        if vertex_alpha && max_alpha < 250 && max_alpha > 8 && min_alpha < 8 {
                            flags |= MAT_BLEND | MAT_VERTEX_ALPHA;
                            0.01
                        } else {
                            0.0
                        }
                    }
                    gltf::material::AlphaMode::Mask => {
                        if vertex_alpha {
                            flags |= MAT_VERTEX_ALPHA;
                        }
                        let cutoff = material.alpha_cutoff().unwrap_or(0.5).max(0.05);
                        let byte = (cutoff * 255.0).round().clamp(8.0, 255.0) as u8;
                        texture = texture.map(|t| format!("{t}{CUT_SUFFIX}{byte:03}"));
                        cutoff
                    }
                    gltf::material::AlphaMode::Blend => {
                        flags |= MAT_BLEND;
                        if vertex_alpha {
                            flags |= MAT_VERTEX_ALPHA;
                        }
                        0.01
                    }
                }
            };
            let f = pbr.base_color_factor();
            let colour = f.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
            out.push(Shape { path: extras.walk.clone(), material: MaterialKey { texture, alpha_cutoff, colour, flags }, positions, normals, colours, uvs, indices, wave: Vec::new() });
        }
    }
    for child in node.children() {
        collect_shapes(child, &world, is_basis, blob, glb_dir, root, out, extras);
    }
    extras.walk.pop();
}

fn bounds(shapes: &[&Shape]) -> Option<([f32; 3], [f32; 3], usize)> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut count = 0;
    for s in shapes {
        for p in &s.positions {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        count += s.positions.len();
    }
    (count > 0).then_some((lo, hi, count))
}

/// Skyrim trees (and some other models) carry lower-detail copies of themselves beside the full
/// model. Drawing both doubles the cost and flickers, so drop any top-level branch whose shapes
/// sit inside another branch's bounds, use the same textures, and have fewer vertices.
fn drop_covered_branches(branches: Vec<Vec<Shape>>) -> Vec<Shape> {
    let info: Vec<_> = branches
        .iter()
        .map(|b| {
            let refs: Vec<&Shape> = b.iter().collect();
            let tex: Vec<Option<String>> = b.iter().map(|s| s.material.texture.clone()).collect();
            (bounds(&refs), tex)
        })
        .collect();
    let inside = |a: &([f32; 3], [f32; 3], usize), b: &([f32; 3], [f32; 3], usize)| {
        let slack = (0..3).map(|i| b.1[i] - b.0[i]).fold(0.0f32, f32::max) * 0.02 + 1.0;
        (0..3).all(|i| a.0[i] >= b.0[i] - slack && a.1[i] <= b.1[i] + slack)
    };
    let mut keep = vec![true; branches.len()];
    for i in 0..branches.len() {
        let Some(bi) = &info[i].0 else { continue };
        for j in 0..branches.len() {
            if i == j || !keep[j] {
                continue;
            }
            let Some(bj) = &info[j].0 else { continue };
            let same_textures = info[i].1.iter().all(|t| info[j].1.contains(t));
            if same_textures && bi.2 < bj.2 && inside(bi, bj) {
                keep[i] = false;
                break;
            }
        }
    }
    branches.into_iter().zip(keep).filter(|(_, k)| *k).flat_map(|(b, _)| b).collect()
}

fn mat_inverse(m: &Mat) -> Mat {
    // Affine inverse: invert the 3x3 part, then the translation.
    let a = |r: usize, c: usize| m[c][r];
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    if det.abs() < 1e-12 {
        return IDENTITY;
    }
    let inv_det = 1.0 / det;
    let mut r = [[0.0f32; 4]; 4];
    let cof = |r0: usize, c0: usize| {
        let rows: Vec<usize> = (0..3).filter(|&x| x != r0).collect();
        let cols: Vec<usize> = (0..3).filter(|&x| x != c0).collect();
        let v = a(rows[0], cols[0]) * a(rows[1], cols[1]) - a(rows[0], cols[1]) * a(rows[1], cols[0]);
        if (r0 + c0) % 2 == 0 { v } else { -v }
    };
    for row in 0..3 {
        for col in 0..3 {
            r[col][row] = cof(col, row) * inv_det; // adjugate is the transposed cofactor matrix
        }
    }
    for row in 0..3 {
        r[3][row] = -(r[0][row] * m[3][0] + r[1][row] * m[3][1] + r[2][row] * m[3][2]);
    }
    r[3][3] = 1.0;
    r
}

const IDENTITY: Mat = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
const BASIS_NODE: &str = "Creation-to-glTF basis";
const SLSF1_VERTEX_ALPHA: u32 = 1 << 3;
/// A candle flame's height (render units).
const CANDLE_FLAME: f32 = 0.07;

/// Models whose hidden geometry is a water surface.
fn is_water_model(rel: &str) -> bool {
    let name = rel.to_ascii_lowercase();
    ["water", "stream", "creek", "river", "pond", "lake"].iter().any(|w| name.contains(w))
}

/// A model's shapes before merging: (shapes, extras, collision, node names, file path).
struct Loaded {
    shapes: Vec<Shape>,
    extras: Extras,
    collision: Collision,
    names: Vec<String>,
    path: std::path::PathBuf,
}

fn load_model(root: &Path, rel: &str) -> Result<Model, String> {
    let mut l = load_shapes(root, rel)?;
    hang_cloth(&mut l);
    build_model(&l.path, rel, l.shapes, l.extras, l.collision)
}

/// Skyrim's cloth banners (a "Banner1_Banner" sheet on a rig of cloth bones) are stored in the
/// cloth simulation's rest pose: a sheet slanting out from the wall. In the game the cloth
/// drops straight; here each point is let down from the top edge by its distance from it, and
/// remembers that distance so the shader can sway it.
fn hang_cloth(l: &mut Loaded) {
    for sh in &mut l.shapes {
        let own = sh.path.last().map(|&n| l.names[n].to_ascii_lowercase()).unwrap_or_default();
        let cloth = own.ends_with("_banner") || own.contains("cloth") && own.contains("banner");
        if !cloth || sh.positions.len() < 3 {
            continue;
        }
        let top = sh.positions.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
        let held: Vec<[f32; 3]> = sh.positions.iter().copied().filter(|p| p[1] > top - 2.0).collect();
        // The top edge: the two held points farthest apart.
        let (mut a, mut b, mut far) = (held[0], held[0], 0.0f32);
        for p in &held {
            for q in &held {
                let d = (p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2);
                if d > far {
                    far = d;
                    a = *p;
                    b = *q;
                }
            }
        }
        if far < 1.0 {
            continue;
        }
        let len = far.sqrt();
        let t = [(b[0] - a[0]) / len, (b[1] - a[1]) / len, (b[2] - a[2]) / len];
        // The hanging sheet faces across the top edge, level.
        let hl = (t[0] * t[0] + t[2] * t[2]).sqrt().max(1e-6);
        let face = [t[2] / hl, 0.0, -t[0] / hl];
        let mut drops = Vec::with_capacity(sh.positions.len());
        for p in &sh.positions {
            let s = (p[0] - a[0]) * t[0] + (p[1] - a[1]) * t[1] + (p[2] - a[2]) * t[2];
            let foot = [a[0] + t[0] * s, a[1] + t[1] * s, a[2] + t[2] * s];
            let off = [p[0] - foot[0], p[1] - foot[1], p[2] - foot[2]];
            drops.push(((off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt(), foot));
        }
        let longest = drops.iter().map(|d| d.0).fold(0.0f32, f32::max).max(1e-3);
        sh.wave = drops.iter().map(|d| ((d.0 / longest) * 127.0).round() as u8).collect();
        for (i, (d, foot)) in drops.into_iter().enumerate() {
            sh.positions[i] = [foot[0], foot[1] - d, foot[2]];
            let n = sh.normals[i];
            let side = if n[0] * face[0] + n[2] * face[2] < 0.0 { -1.0 } else { 1.0 };
            sh.normals[i] = face.map(|v| v * side);
        }
        sh.material.flags |= MAT_WAVE;
    }
}

/// A part of a model that moves on its own: a door or gate leaf on its hinge, a cart wheel on
/// its axle (Skyrim animates these; the converter keeps them as named nodes).
struct PieceInfo {
    kind: u32,
    /// Render units, in the whole model's space: where the hinge or axle is.
    pivot: [f32; 3],
    /// The wheel's axle (model space).
    axis: [f32; 3],
    radius: f32,
    model: Model,
}

const PIECE_HINGE: u32 = 1;
const PIECE_WHEEL: u32 = 2;

fn moving_kind(name: &str) -> Option<u32> {
    let l = name.to_ascii_lowercase();
    if l.contains(':') {
        return None; // a mesh under a node, not the node itself
    }
    if l.starts_with("door") {
        Some(PIECE_HINGE)
    } else if l.starts_with("wheel") {
        Some(PIECE_WHEEL)
    } else {
        None
    }
}

/// The model split into its still part and its moving pieces; None when nothing in it moves.
fn load_pieces(root: &Path, rel: &str) -> Result<Option<(Model, Vec<PieceInfo>)>, String> {
    let l = load_shapes(root, rel)?;
    let mut groups: Vec<(usize, u32, Vec<Shape>)> = Vec::new();
    let mut rest = Vec::new();
    for sh in l.shapes {
        // Skip the basis node and the NIF's own root: a moving node is below them.
        let skip = if sh.path.first().map(|&n| l.names[n] == BASIS_NODE).unwrap_or(false) { 2 } else { 1 };
        match sh.path.iter().skip(skip).find_map(|&n| moving_kind(&l.names[n]).map(|k| (n, k))) {
            Some((n, k)) => match groups.iter_mut().find(|g| g.0 == n) {
                Some(g) => g.2.push(sh),
                None => groups.push((n, k, vec![sh])),
            },
            None => rest.push(sh),
        }
    }
    if groups.is_empty() {
        return Ok(None);
    }
    let node_world = l.extras.node_world.clone();
    let extras = Extras { hidden: l.extras.hidden, fires: l.extras.fires, addons: l.extras.addons, ..Default::default() };
    let main = build_model(&l.path, rel, rest, extras, l.collision)?;
    let mut pieces = Vec::new();
    for (node, kind, mut shapes) in groups {
        let Some(w) = node_world.get(&node) else { continue };
        let pivot = transform_point(w, [0.0; 3]);
        let a = transform_dir(w, [1.0, 0.0, 0.0]);
        let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-6);
        let axis = a.map(|v| v / len);
        let mut radius: f32 = 0.0;
        for sh in &mut shapes {
            for p in &mut sh.positions {
                for k in 0..3 {
                    p[k] -= pivot[k];
                }
                // Distance from the axle (wheels roll on it).
                let along = p[0] * axis[0] + p[1] * axis[1] + p[2] * axis[2];
                let off = [p[0] - axis[0] * along, p[1] - axis[1] * along, p[2] - axis[2] * along];
                radius = radius.max((off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt());
            }
        }
        let model = build_model(&l.path, rel, shapes, Extras::default(), Collision::default())?;
        pieces.push(PieceInfo { kind, pivot: pivot.map(|v| v / UNIT_SCALE), axis, radius: radius / UNIT_SCALE, model });
    }
    Ok(Some((main, pieces)))
}

fn load_shapes(root: &Path, rel: &str) -> Result<Loaded, String> {
    let path = root.join(rel);
    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let gltf = gltf::Gltf::from_slice_without_validation(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let blob = gltf.blob.clone().unwrap_or_default();
    let doc = &gltf.document;
    let scene = doc.default_scene().or_else(|| doc.scenes().next()).ok_or_else(|| format!("{} has no scene", path.display()))?;
    let glb_dir = Path::new(rel).parent().unwrap_or(Path::new(""));

    // Split at the first node with several children (under Mudcrab's basis root).
    let mut branches: Vec<Vec<Shape>> = Vec::new();
    let mut extras = Extras::default();
    // The converter's collision includes the NIF root's transform, which the game ignores.
    let mut collision_fix = IDENTITY;
    for top in scene.nodes() {
        let top_m = top.transform().matrix();
        let children: Vec<_> = top.children().collect();
        let is_basis = top.name() == Some(BASIS_NODE);
        if is_basis {
            if let Some(nif) = children.first() {
                let root_m = nif.transform().matrix();
                collision_fix = mat_mul(&mat_mul(&top_m, &mat_inverse(&root_m)), &mat_inverse(&top_m));
            }
        }
        if top.mesh().is_none() && children.len() > 1 {
            for child in children {
                let mut shapes = Vec::new();
                collect_shapes(child, &top_m, is_basis, &blob, glb_dir, root, &mut shapes, &mut extras);
                branches.push(shapes);
            }
        } else {
            let mut shapes = Vec::new();
            collect_shapes(top, &IDENTITY, false, &blob, glb_dir, root, &mut shapes, &mut extras);
            branches.push(shapes);
        }
    }
    let shapes = drop_covered_branches(branches);
    let collision = load_collision(&scene, &collision_fix);
    let names = doc.nodes().map(|n| n.name().unwrap_or("").to_string()).collect();
    Ok(Loaded { shapes, extras, collision, names, path })
}

fn build_model(path: &Path, rel: &str, shapes: Vec<Shape>, extras: Extras, collision: Collision) -> Result<Model, String> {
    // Merge shapes by material, convert to render space and pack vertices.
    let mut submeshes: Vec<Submesh> = Vec::new();
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let grow = |p: [f32; 3], lo: &mut [f32; 3], hi: &mut [f32; 3]| {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    };
    for shape in &shapes {
        let target = match submeshes.iter().position(|s| s.material == shape.material) {
            Some(i) => i,
            None => {
                submeshes.push(Submesh { material: shape.material.clone(), vertices: Vec::new(), indices: Vec::new() });
                submeshes.len() - 1
            }
        };
        let sub = &mut submeshes[target];
        let base = (sub.vertices.len() / VERTEX_BYTES) as u32;
        for i in 0..shape.positions.len() {
            let p = shape.positions[i].map(|v| v / UNIT_SCALE);
            grow(p, &mut lo, &mut hi);
            for v in p {
                sub.vertices.extend_from_slice(&v.to_be_bytes());
            }
            for v in shape.normals[i] {
                sub.vertices.push((v * 127.0).round().clamp(-127.0, 127.0) as i8 as u8);
            }
            sub.vertices.push(shape.wave.get(i).copied().unwrap_or(0));
            sub.vertices.extend_from_slice(&shape.colours[i]);
            for v in shape.uvs[i] {
                sub.vertices.extend_from_slice(&v.to_be_bytes());
            }
        }
        sub.indices.extend(shape.indices.iter().map(|&i| i + base));
    }
    let water: Vec<[[f32; 3]; 3]> = if is_water_model(rel) {
        extras
            .hidden
            .iter()
            .map(|t| t.map(|p| p.map(|v| v / UNIT_SCALE)))
            .filter(|t| {
                // Only the flat-ish sheets: the surface, not walls of the hidden volume.
                let e1 = [t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]];
                let e2 = [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]];
                let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                len > 1e-9 && n[1].abs() / len > 0.6
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut fires: Vec<([f32; 3], f32)> = extras
        .fires
        .iter()
        .map(|(a, b)| {
            let (a, b) = (a.map(|v| v / UNIT_SCALE), b.map(|v| v / UNIT_SCALE));
            ([(a[0] + b[0]) * 0.5, a[1], (a[2] + b[2]) * 0.5], (b[1] - a[1]).max(0.2))
        })
        .collect();
    // Candles: a small flame (and its light) where Skyrim hangs one on each add-on node.
    let lower = rel.to_ascii_lowercase();
    if ["candle", "chandelier", "lantern"].iter().any(|w| lower.contains(w)) {
        for p in &extras.addons {
            fires.push((p.map(|v| v / UNIT_SCALE), CANDLE_FLAME));
        }
    }
    for t in &water {
        for p in t {
            grow(*p, &mut lo, &mut hi);
        }
    }
    for (p, h) in &fires {
        grow(*p, &mut lo, &mut hi);
        grow([p[0], p[1] + h, p[2]], &mut lo, &mut hi);
    }
    if submeshes.is_empty() && water.is_empty() && fires.is_empty() {
        return Err(format!("{} has no drawable geometry", path.display()));
    }
    let centre = [0, 1, 2].map(|i| (lo[i] + hi[i]) * 0.5);
    let radius = (0..3).map(|i| (hi[i] - lo[i]) * 0.5).map(|h| h * h).sum::<f32>().sqrt();
    Ok(Model { submeshes, centre, radius, collision, water, fires })
}

fn model_triangles(m: &Model) -> usize {
    m.submeshes.iter().map(|s| s.indices.len() / 3).sum()
}

/// A simplified copy of a submesh for distant drawing: vertices snapped to a grid of `cell`
/// render units are merged and the triangles that collapse are dropped. Cut-out and blended
/// surfaces (leaves, grass, overlays) are kept whole, as merging them leaves holes.
fn simplify_submesh(s: &Submesh, cell: f32) -> Submesh {
    if s.material.alpha_cutoff > 0.0 || s.material.flags & MAT_BLEND != 0 {
        return Submesh { material: s.material.clone(), vertices: s.vertices.clone(), indices: s.indices.clone() };
    }
    let count = s.vertices.len() / VERTEX_BYTES;
    let pos = |i: usize| -> [f32; 3] {
        let b = &s.vertices[i * VERTEX_BYTES..];
        [0, 1, 2].map(|k| f32::from_be_bytes(b[k * 4..k * 4 + 4].try_into().unwrap()))
    };
    let mut cluster_of = vec![0u32; count];
    let mut clusters: HashMap<[i32; 3], u32> = HashMap::new();
    let mut sums: Vec<([f64; 3], u32, usize)> = Vec::new(); // position sum, count, first vertex
    for i in 0..count {
        let p = pos(i);
        let key = p.map(|v| (v / cell).floor() as i32);
        let c = *clusters.entry(key).or_insert_with(|| {
            sums.push(([0.0; 3], 0, i));
            (sums.len() - 1) as u32
        });
        cluster_of[i] = c;
        let e = &mut sums[c as usize];
        for k in 0..3 {
            e.0[k] += p[k] as f64;
        }
        e.1 += 1;
    }
    let mut vertices = Vec::with_capacity(sums.len() * VERTEX_BYTES);
    for (sum, n, first) in &sums {
        let mut v = s.vertices[first * VERTEX_BYTES..(first + 1) * VERTEX_BYTES].to_vec();
        for k in 0..3 {
            v[k * 4..k * 4 + 4].copy_from_slice(&((sum[k] / *n as f64) as f32).to_be_bytes());
        }
        vertices.extend_from_slice(&v);
    }
    let mut seen = std::collections::HashSet::new();
    let mut indices = Vec::new();
    for t in s.indices.chunks_exact(3) {
        let c = [cluster_of[t[0] as usize], cluster_of[t[1] as usize], cluster_of[t[2] as usize]];
        if c[0] == c[1] || c[1] == c[2] || c[0] == c[2] {
            continue;
        }
        let mut key = c;
        key.sort_unstable();
        if seen.insert((key, c[0] < c[1])) {
            indices.extend_from_slice(&c);
        }
    }
    let simplified = Submesh { material: s.material.clone(), vertices, indices };
    // Thin parts (the boards of a roof or a walkway, planks of a floor) collapse to nothing when
    // their faces merge: if the simplified copy lost much of the surface, the original it is.
    if submesh_area(&simplified) < submesh_area(s) * 0.9 {
        return Submesh { material: s.material.clone(), vertices: s.vertices.clone(), indices: s.indices.clone() };
    }
    simplified
}

/// The total area of a submesh's triangles (render units squared).
fn submesh_area(s: &Submesh) -> f32 {
    let pos = |i: u32| -> [f32; 3] {
        let b = &s.vertices[i as usize * VERTEX_BYTES..];
        [0, 1, 2].map(|k| f32::from_be_bytes(b[k * 4..k * 4 + 4].try_into().unwrap()))
    };
    let mut area = 0.0;
    for t in s.indices.chunks_exact(3) {
        let (a, b, c) = (pos(t[0] as u32), pos(t[1] as u32), pos(t[2] as u32));
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        area += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() * 0.5;
    }
    area
}

/// Up to two simplified versions of a heavy model, for drawing it at a distance.
fn make_lods(m: &Model) -> [Option<Model>; 2] {
    let tris = model_triangles(m);
    if tris < 600 || m.radius < 2.0 {
        return [None, None];
    }
    let mut out = [None, None];
    let mut previous = tris;
    for (level, divisions) in [(0usize, 40.0f32), (1, 18.0)] {
        let cell = m.radius / divisions;
        let submeshes: Vec<Submesh> = m
            .submeshes
            .iter()
            // Faded overlay layers (moss, dirt on rocks) are not worth drawing at a distance.
            .filter(|s| s.material.flags & (MAT_BLEND | MAT_EFFECT) != MAT_BLEND)
            .map(|s| simplify_submesh(s, cell))
            .filter(|s| !s.indices.is_empty())
            .collect();
        let lod = Model { submeshes, centre: m.centre, radius: m.radius, collision: Collision::default(), water: Vec::new(), fires: Vec::new() };
        let lt = model_triangles(&lod);
        // Only worth it when it saves a good share of the work.
        if lt > 0 && (lt as f32) < previous as f32 * 0.6 {
            previous = lt;
            out[level] = Some(lod);
        }
    }
    out
}

/// Index bytes for one submesh, padded so the next one starts on a 32-byte boundary.
fn index_chunk_bytes(s: &Submesh) -> usize {
    let size = if s.vertices.len() / VERTEX_BYTES > 65535 { 4 } else { 2 };
    (s.indices.len() * size).div_ceil(32) * 32
}

// ---------------------------------------------------------------------------------------

pub struct Stats {
    pub instances: usize,
    pub disabled: usize,
    pub models: usize,
    pub textures: usize,
    pub missing_models: Vec<String>,
    pub texture_errors: Vec<String>,
    pub vertex_mb: f64,
    pub texture_mb: f64,
    pub collision_triangles: usize,
    pub collision_capsules: usize,
    pub grass_models: usize,
    pub grass_layers: usize,
    pub water_triangles: usize,
    pub fires: usize,
    pub lod_models: usize,
    pub lights: usize,
}

/// Flame size (render units) for a reference whose model is a fire effect with no geometry of its
/// own (Skyrim's particle systems), from its name.
fn particle_fire_height(rel: &str) -> Option<f32> {
    let name = file_name(rel);
    let fx = rel.starts_with("meshes/mps/") || rel.starts_with("meshes/effects/") || name.starts_with("fx");
    if !fx || !(name.contains("fire") || name.contains("flame") || name.contains("torch") || name.contains("candle")) {
        return None;
    }
    if ["impact", "bolt", "ball", "projectile", "dragon", "smoke", "spark", "trail", "wave", "storm", "wall", "spray", "oil", "frost", "shock"].iter().any(|w| name.contains(w)) {
        return None;
    }
    Some(if name.contains("candle") {
        0.25
    } else if name.contains("torch") || name.contains("sm") {
        0.6
    } else if name.contains("lg") || name.contains("large") || name.contains("big") {
        1.4
    } else {
        0.9
    })
}

/// `min`/`max` are the packed area's Skyrim-space corners.
#[allow(clippy::too_many_arguments)]
pub fn write_objects(
    out_path: &Path,
    root: &Path,
    db: &Connection,
    scope: &Scope,
    settings: &Settings,
    layer_textures: &[u32],
    doors: &[Door],
    switches: &Switches,
) -> Result<Stats, String> {
    let (refs, disabled) = load_references(db, scope, switches)?;
    let lights = load_lights(db, scope, switches)?;

    // Unique models, in first-use order.
    let mut model_index: HashMap<String, Option<u32>> = HashMap::new();
    let mut models: Vec<Model> = Vec::new();
    let mut missing_models = Vec::new();
    // Quest objects and doors that move in parts (gate leaves, cart wheels): the still part and
    // the pieces as models of their own.
    #[allow(clippy::type_complexity)]
    let mut piece_models: HashMap<String, Option<(u32, Vec<(u32, [f32; 3], [f32; 3], f32, u32)>)>> = HashMap::new();
    for r in &refs {
        if !(switches.named.contains(&r.id) || switches.doors.contains_key(&r.id)) || piece_models.contains_key(&r.model) {
            continue;
        }
        let entry = match load_pieces(root, &r.model) {
            Ok(Some((main, pieces))) => {
                let main_index = models.len() as u32;
                models.push(main);
                let mut list = Vec::new();
                for p in pieces {
                    list.push((p.kind, p.pivot, p.axis, p.radius, models.len() as u32));
                    models.push(p.model);
                }
                Some((main_index, list))
            }
            _ => None,
        };
        piece_models.insert(r.model.clone(), entry);
    }
    for r in &refs {
        if model_index.contains_key(&r.model) {
            continue;
        }
        if (switches.named.contains(&r.id) || switches.doors.contains_key(&r.id)) && matches!(piece_models.get(&r.model), Some(Some(_))) {
            continue; // drawn as its pieces
        }
        match load_model(root, &r.model) {
            Ok(m) => {
                model_index.insert(r.model.clone(), Some(models.len() as u32));
                models.push(m);
            }
            Err(e) => {
                if particle_fire_height(&r.model).is_none() {
                    missing_models.push(e);
                }
                model_index.insert(r.model.clone(), None);
            }
        }
        print!("\rloading models: {}", models.len());
        std::io::stdout().flush().ok();
    }
    println!();

    let placed_models = models.len();
    // Grass models join the model list but are never placed: the console scatters them.
    let rules = load_grass_rules(db, layer_textures)?;
    let mut grass: Vec<(GrassRule, u32)> = Vec::new();
    for rule in rules {
        let index = match model_index.get(&rule.model) {
            Some(Some(i)) => *i,
            Some(None) => continue,
            None => match load_model(root, &rule.model) {
                Ok(m) => {
                    model_index.insert(rule.model.clone(), Some(models.len() as u32));
                    models.push(m);
                    (models.len() - 1) as u32
                }
                Err(e) => {
                    missing_models.push(e);
                    model_index.insert(rule.model.clone(), None);
                    continue;
                }
            },
        };
        if rule.density > 0.0 {
            grass.push((rule, index));
        }
    }
    let grass_models = grass.iter().map(|g| g.1).collect::<std::collections::HashSet<_>>().len();
    let grass_layers = grass.iter().map(|g| g.0.layer).collect::<std::collections::HashSet<_>>().len();

    // Simplified versions of heavy models for distance, appended after everything else.
    let mut lod_table: Vec<[u32; 2]> = vec![[NONE, NONE]; models.len()];
    let mut lod_models = 0;
    for i in 0..placed_models {
        let [a, b] = make_lods(&models[i]);
        for (level, lod) in [a, b].into_iter().enumerate() {
            if let Some(lod) = lod {
                lod_table[i][level] = models.len() as u32;
                models.push(lod);
                lod_table.push([NONE, NONE]);
                lod_models += 1;
            }
        }
    }

    // Materials and textures.
    let mut materials: Vec<MaterialKey> = Vec::new();
    let mut texture_index: HashMap<(String, bool), u32> = HashMap::new();
    let mut texture_list: Vec<(String, bool)> = Vec::new();
    // Textures on big models (walls, cliffs, buildings) get the full size; small clutter half.
    let mut texture_big: Vec<bool> = Vec::new();
    let mut submesh_material: Vec<Vec<u32>> = Vec::new();
    for m in &models {
        let mut ids = Vec::new();
        for s in &m.submeshes {
            let id = match materials.iter().position(|x| *x == s.material) {
                Some(i) => i,
                None => {
                    materials.push(s.material.clone());
                    materials.len() - 1
                }
            };
            ids.push(id as u32);
            if let Some(t) = &s.material.texture {
                let key = (t.clone(), s.material.needs_alpha());
                let big = m.radius >= BIG_MODEL_RADIUS;
                match texture_index.get(&key) {
                    Some(&i) => texture_big[i as usize] |= big,
                    None => {
                        texture_index.insert(key.clone(), texture_list.len() as u32);
                        texture_list.push(key);
                        texture_big.push(big);
                    }
                }
            }
        }
        submesh_material.push(ids);
    }

    let mut out = BufWriter::new(File::create(out_path).map_err(|e| format!("{}: {e}", out_path.display()))?);
    let w = |out: &mut BufWriter<File>, bytes: &[u8]| out.write_all(bytes).map_err(|e| e.to_string());

    // Placed objects, with world matrices and bounding spheres.
    let mut instances: Vec<(u32, Mat, [f32; 3], f32)> = Vec::new();
    let mut water: Vec<[[f32; 3]; 3]> = Vec::new();
    let mut fires: Vec<([f32; 3], f32)> = Vec::new();
    let mut instance_switches: Vec<(u32, u16, bool)> = Vec::new();
    let mut fire_switches: Vec<(u32, u16, bool)> = Vec::new();
    let mut named: Vec<(u32, u32)> = Vec::new();
    let mut opening: Vec<(u32, u8, u32)> = Vec::new();
    // (main instance, piece instance, kind, axis, radius, pivot)
    let mut pieces_out: Vec<(u32, u32, u32, [f32; 3], f32, [f32; 3])> = Vec::new();
    let mut placed_count = vec![0usize; models.len()];
    for r in &refs {
        let q = shared::coordinates::creation_euler_to_runtime_quaternion(r.rotation);
        let t = shared::coordinates::creation_to_runtime_vector(r.position).map(|v| v / UNIT_SCALE);
        let m = quat_to_mat(q, t, r.scale);
        let moving = if switches.named.contains(&r.id) || switches.doors.contains_key(&r.id) { piece_models.get(&r.model).cloned().flatten() } else { None };
        if let Some((main, list)) = moving {
            // The still part is the reference itself (quests and doors find it); the pieces follow.
            let main_inst = instances.len() as u32;
            let md = &models[main as usize];
            placed_count[main as usize] += 1;
            if switches.named.contains(&r.id) {
                named.push((r.id, main_inst));
            }
            if let Some(&(lock, key)) = switches.doors.get(&r.id) {
                opening.push((main_inst, lock, key));
            }
            instances.push((main, m, transform_point(&m, md.centre), md.radius * r.scale));
            for (kind, pivot, axis, radius, model) in list {
                let pm = mat_mul(&m, &translation(pivot));
                let pmd = &models[model as usize];
                placed_count[model as usize] += 1;
                pieces_out.push((main_inst, instances.len() as u32, kind, axis, radius, pivot));
                instances.push((model, pm, transform_point(&pm, pmd.centre), pmd.radius * r.scale));
            }
            continue;
        }
        let Some(Some(model)) = model_index.get(&r.model) else {
            if let Some(h) = particle_fire_height(&r.model) {
                if let Some((k, on)) = r.switch {
                    fire_switches.push((fires.len() as u32, k, on));
                }
                fires.push((t, h * r.scale));
            }
            continue;
        };
        let md = &models[*model as usize];
        if r.switch.is_none() {
            for tri in &md.water {
                water.push(tri.map(|p| transform_point(&m, p)));
            }
        }
        for (p, h) in &md.fires {
            if let Some((k, on)) = r.switch {
                fire_switches.push((fires.len() as u32, k, on));
            }
            fires.push((transform_point(&m, *p), h * r.scale));
        }
        if md.submeshes.is_empty() {
            continue; // only fire or water: nothing to draw as a model
        }
        placed_count[*model as usize] += 1;
        if let Some((k, on)) = r.switch {
            instance_switches.push((instances.len() as u32, k, on));
        }
        if switches.named.contains(&r.id) {
            named.push((r.id, instances.len() as u32));
        }
        if let Some(&(lock, key)) = switches.doors.get(&r.id) {
            opening.push((instances.len() as u32, lock, key));
        }
        instances.push((*model, m, transform_point(&m, md.centre), md.radius * r.scale));
    }

    let submesh_count: usize = models.iter().map(|m| m.submeshes.len()).sum();
    let vertex_bytes: usize = models.iter().flat_map(|m| &m.submeshes).map(|s| s.vertices.len()).sum();
    let index_bytes: usize = models
        .iter()
        .flat_map(|m| &m.submeshes)
        .map(|s| index_chunk_bytes(s))
        .sum();

    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(b"MCWO");
    let triangle_count: usize = models.iter().map(|m| m.collision.triangles.len()).sum();
    let capsule_count: usize = models.iter().map(|m| m.collision.capsules.len()).sum();
    for v in [5, texture_list.len(), materials.len(), models.len(), submesh_count, instances.len(), vertex_bytes, index_bytes, triangle_count, capsule_count, grass.len(), doors.len(), water.len(), fires.len(), 1, lights.len()] {
        header.extend_from_slice(&(v as u32).to_be_bytes());
    }
    header.resize(128, 0);
    w(&mut out, &header)?;

    // Textures.
    let mut texture_errors = Vec::new();
    let mut texture_bytes = 0usize;
    for (n, (rel, alpha)) in texture_list.iter().enumerate() {
        let size = if texture_big[n] { settings.texture_size } else { (settings.texture_size / 2).max(16) };
        let (file, prep) = textures::split_key(rel);
        let tex = textures::load_object_texture_prepared(&root.join(file), size, *alpha, prep).unwrap_or_else(|e| {
            texture_errors.push(e);
            let (w, h) = (4, 4);
            let fmt = if *alpha { texpresso::Format::Bc3 } else { texpresso::Format::Bc1 };
            let mut b = vec![0u8; fmt.compressed_size(w, h)];
            fmt.compress(&[128u8, 128, 128, 255].repeat(16), w, h, texpresso::Params::default(), &mut b);
            textures::ObjectTexture { alpha: *alpha, width: w, height: h, levels: vec![b] }
        });
        for (level, data) in tex.levels.iter().enumerate() {
            debug_assert_eq!(data.len(), textures::object_level_bytes(tex.alpha, tex.width, tex.height, level));
            texture_bytes += data.len();
        }
        textures::write_texture_entry(&mut out, &tex).map_err(|e| e.to_string())?;
        print!("\rpacking object textures: {}/{}", n + 1, texture_list.len());
        std::io::stdout().flush().ok();
    }
    if !texture_list.is_empty() {
        println!();
    }

    // Materials.
    for m in &materials {
        let tex = m.texture.as_ref().map_or(NO_TEXTURE, |t| texture_index[&(t.clone(), m.needs_alpha())]);
        w(&mut out, &tex.to_be_bytes())?;
        w(&mut out, &m.alpha_cutoff.to_be_bytes())?;
        w(&mut out, &m.colour)?;
        w(&mut out, &m.flags.to_be_bytes())?;
    }

    // Models and submeshes.
    let (mut first, mut first_tri, mut first_cap) = (0u32, 0u32, 0u32);
    for m in &models {
        w(&mut out, &first.to_be_bytes())?;
        w(&mut out, &(m.submeshes.len() as u32).to_be_bytes())?;
        for v in m.centre {
            w(&mut out, &v.to_be_bytes())?;
        }
        w(&mut out, &m.radius.to_be_bytes())?;
        for v in [first_tri, m.collision.triangles.len() as u32, first_cap, m.collision.capsules.len() as u32] {
            w(&mut out, &v.to_be_bytes())?;
        }
        first += m.submeshes.len() as u32;
        first_tri += m.collision.triangles.len() as u32;
        first_cap += m.collision.capsules.len() as u32;
    }
    let (mut voff, mut ioff) = (0u32, 0u32);
    for (mi, m) in models.iter().enumerate() {
        for (si, s) in m.submeshes.iter().enumerate() {
            let wide = s.vertices.len() / VERTEX_BYTES > 65535;
            for v in [submesh_material[mi][si], voff, ioff, s.indices.len() as u32, wide as u32] {
                w(&mut out, &v.to_be_bytes())?;
            }
            voff += s.vertices.len() as u32;
            ioff += index_chunk_bytes(s) as u32;
        }
    }

    // Instances: rows of the 3x4 world matrix.
    for (model, m, c, r) in &instances {
        w(&mut out, &model.to_be_bytes())?;
        for row in 0..3 {
            for col in 0..4 {
                w(&mut out, &m[col][row].to_be_bytes())?;
            }
        }
        for v in c {
            w(&mut out, &v.to_be_bytes())?;
        }
        w(&mut out, &r.to_be_bytes())?;
    }

    // Collision: triangles (9 f32), then capsules (a, b, radius: 7 f32), model space.
    for t in models.iter().flat_map(|m| &m.collision.triangles) {
        for v in t.iter().flatten() {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    for (a, b, r) in models.iter().flat_map(|m| &m.collision.capsules) {
        for v in a.iter().chain(b.iter()).chain(std::iter::once(r)) {
            w(&mut out, &v.to_be_bytes())?;
        }
    }

    // Grass rules: layer, model, density 0..1, slope range (degrees), height range, jitter.
    for (rule, model) in &grass {
        w(&mut out, &rule.layer.to_be_bytes())?;
        w(&mut out, &model.to_be_bytes())?;
        for v in [rule.density, rule.min_slope, rule.max_slope, rule.height_range, rule.position_range] {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    // Doors: position, arrival (render space), arrival heading, target area.
    for d in doors {
        let at = shared::coordinates::creation_to_runtime_vector(d.position).map(|v| v / UNIT_SCALE);
        let to = shared::coordinates::creation_to_runtime_vector(d.arrival).map(|v| v / UNIT_SCALE);
        for v in at.iter().chain(to.iter()) {
            w(&mut out, &v.to_be_bytes())?;
        }
        w(&mut out, &d.yaw.to_be_bytes())?;
        w(&mut out, &d.target.to_be_bytes())?;
    }
    for t in &water {
        for v in t.iter().flatten() {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    for (p, h) in &fires {
        for v in p.iter().chain(std::iter::once(h)) {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    for l in &lod_table {
        for v in l {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    for l in &lights {
        for v in l.position.iter().chain(std::iter::once(&l.radius)).chain(l.colour.iter()) {
            w(&mut out, &v.to_be_bytes())?;
        }
        w(&mut out, &l.flags.to_be_bytes())?;
    }

    // Geometry.
    for s in models.iter().flat_map(|m| &m.submeshes) {
        w(&mut out, &s.vertices)?;
    }
    for s in models.iter().flat_map(|m| &m.submeshes) {
        let mut chunk = Vec::with_capacity(index_chunk_bytes(s));
        if s.vertices.len() / VERTEX_BYTES > 65535 {
            for i in &s.indices {
                chunk.extend_from_slice(&i.to_be_bytes());
            }
        } else {
            for i in &s.indices {
                chunk.extend_from_slice(&(*i as u16).to_be_bytes());
            }
        }
        chunk.resize(index_chunk_bytes(s), 0); // every submesh's indices start 32-byte aligned
        w(&mut out, &chunk)?;
    }
    // Switches and named references (quests): "MCWX", version 2, then the lists.
    w(&mut out, b"MCWX")?;
    let mut x = Vec::new();
    x.extend_from_slice(&2u32.to_be_bytes());
    let defaults: Vec<bool> = {
        let r = SwitchResolvers::new(db, &switches.markers);
        r.defaults.clone()
    };
    x.extend_from_slice(&(switches.markers.len() as u32).to_be_bytes());
    for (m, d) in switches.markers.iter().zip(&defaults) {
        x.extend_from_slice(&m.to_be_bytes());
        x.extend_from_slice(&(*d as u32).to_be_bytes());
    }
    let light_switches: Vec<(u32, u16, bool)> = lights.iter().enumerate().filter_map(|(i, l)| l.switch.map(|(k, on)| (i as u32, k, on))).collect();
    for list in [&instance_switches, &light_switches, &fire_switches] {
        x.extend_from_slice(&(list.len() as u32).to_be_bytes());
        for (i, k, on) in list.iter() {
            x.extend_from_slice(&i.to_be_bytes());
            x.extend_from_slice(&k.to_be_bytes());
            x.extend_from_slice(&(*on as u16).to_be_bytes());
        }
    }
    x.extend_from_slice(&(named.len() as u32).to_be_bytes());
    for (id, inst) in &named {
        x.extend_from_slice(&id.to_be_bytes());
        x.extend_from_slice(&inst.to_be_bytes());
    }
    // Doors that swing open: instance, lock level (0 none, 1..100, 255 key only), key.
    x.extend_from_slice(&(opening.len() as u32).to_be_bytes());
    for (inst, lock, key) in &opening {
        x.extend_from_slice(&inst.to_be_bytes());
        x.extend_from_slice(&(*lock as u32).to_be_bytes());
        x.extend_from_slice(&key.to_be_bytes());
    }
    // Pieces that move with their reference (gate leaves, cart wheels).
    x.extend_from_slice(&(pieces_out.len() as u32).to_be_bytes());
    for (main, piece, kind, axis, radius, pivot) in &pieces_out {
        for v in [*main, *piece, *kind] {
            x.extend_from_slice(&v.to_be_bytes());
        }
        for v in axis.iter().chain(std::iter::once(radius)).chain(pivot.iter()) {
            x.extend_from_slice(&v.to_be_bytes());
        }
    }
    w(&mut out, &(x.len() as u32).to_be_bytes())?;
    w(&mut out, &x)?;
    out.flush().map_err(|e| e.to_string())?;

    // A plain-text list of what went into the pack, for tracking down odd-looking objects.
    let mut names = vec![String::new(); models.len()];
    for (name, idx) in &model_index {
        if let Some(i) = idx {
            names[*i as usize] = name.clone();
        }
    }
    let mut report = String::from("model\tplaced\ttriangles\tradius\tlod triangles\tpath\n");
    for (i, m) in models.iter().enumerate() {
        if names[i].is_empty() {
            continue; // LOD copies
        }
        let lods: Vec<String> = lod_table[i].iter().filter(|&&l| l != NONE).map(|&l| model_triangles(&models[l as usize]).to_string()).collect();
        report.push_str(&format!("{i}\t{}\t{}\t{:.1}\t{}\t{}\n", placed_count[i], model_triangles(m), m.radius, lods.join("/"), names[i]));
    }
    let report_path = out_path.with_extension("txt");
    fs::write(&report_path, report).map_err(|e| format!("{}: {e}", report_path.display()))?;

    Ok(Stats {
        instances: instances.len(),
        disabled,
        models: models.len(),
        textures: texture_list.len(),
        missing_models,
        texture_errors,
        vertex_mb: (vertex_bytes + index_bytes) as f64 / 1_048_576.0,
        texture_mb: texture_bytes as f64 / 1_048_576.0,
        collision_triangles: triangle_count,
        collision_capsules: capsule_count,
        grass_models,
        grass_layers,
        water_triangles: water.len(),
        fires: fires.len(),
        lod_models,
        lights: lights.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_hull_has_twelve_outward_triangles() {
        let mut corners = Vec::new();
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for z in [-1.0, 1.0] {
                    corners.push([x, y, z]);
                }
            }
        }
        let tris = hull_triangles(&corners);
        assert_eq!(tris.len(), 12);
    }

    #[test]
    fn model_paths_match_the_engine() {
        assert_eq!(converted_model_path("Landscape\\Trees\\TreeAspen01.nif").as_deref(), Some("meshes/landscape/trees/treeaspen01.glb"));
        assert_eq!(converted_model_path("meshes\\Architecture\\Whiterun\\WRWall01.NIF").as_deref(), Some("meshes/architecture/whiterun/wrwall01.glb"));
        assert_eq!(converted_model_path("Markers\\XMarker.nif"), None);
        assert_eq!(converted_model_path("Markers\\DragonMarker.nif"), None);
        assert_eq!(converted_model_path("Actors\\Dragon\\DragonMarker.nif"), None);
    }

    #[test]
    fn creation_axes_map_to_render_axes() {
        // A 90-degree heading (east) must turn the model's north (+Y Creation, -Z render) to east.
        let q = shared::coordinates::creation_euler_to_runtime_quaternion([0.0, 0.0, std::f32::consts::FRAC_PI_2]);
        let m = quat_to_mat(q, [0.0; 3], 1.0);
        let north = shared::coordinates::creation_to_runtime_vector([0.0, 1.0, 0.0]);
        let turned = transform_dir(&m, north);
        let east = shared::coordinates::creation_to_runtime_vector([1.0, 0.0, 0.0]);
        for i in 0..3 {
            assert!((turned[i] - east[i]).abs() < 1e-5, "{turned:?} vs {east:?}");
        }
    }
}

/// For `--pieces-test`: how a model splits into moving pieces.
pub fn pieces_report(root: &Path, rel: &str) -> String {
    match load_pieces(root, rel) {
        Ok(Some((main, pieces))) => {
            let mut s = format!("{rel}: still part {} triangles, radius {:.2}\n", model_triangles(&main), main.radius);
            for p in &pieces {
                s += &format!("  {} pivot {:.2?} axle {:.2?} radius {:.2} ({} triangles, centre {:.2?})\n", if p.kind == PIECE_HINGE { "hinge" } else { "wheel" }, p.pivot, p.axis, p.radius, model_triangles(&p.model), p.model.centre);
            }
            s
        }
        Ok(None) => format!("{rel}: nothing moves\n"),
        Err(e) => format!("{rel}: {e}\n"),
    }
}

/// For `--cloth-test`: a model's bounds after cloth is let down.
pub fn cloth_report(root: &Path, rel: &str) -> String {
    let Ok(mut l) = load_shapes(root, rel) else { return format!("{rel}: unreadable\n") };
    let before = bounds(&l.shapes.iter().collect::<Vec<_>>());
    hang_cloth(&mut l);
    let after = bounds(&l.shapes.iter().collect::<Vec<_>>());
    let waves: usize = l.shapes.iter().filter(|s| !s.wave.is_empty()).count();
    format!("{rel}: cloth shapes {waves}\n  before {:?}\n  after  {:?}\n", before.map(|b| (b.0.map(|v| v.round()), b.1.map(|v| v.round()))), after.map(|b| (b.0.map(|v| v.round()), b.1.map(|v| v.round()))))
}
