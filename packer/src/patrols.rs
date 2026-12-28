//! Where people walk: Skyrim's patrol routes.
//!
//! Skyrim's guards (and many townsfolk) walk between markers: each placed actor has a linked
//! reference (XLKR) to a marker, and each marker links to the next, sometimes all the way round
//! in a loop. The routes are read straight from `Skyrim.esm`, since the converted database keeps
//! only where things are, not how they link.
//!
//! `<area>patrols.bin`, big-endian, in actors.bin order:
//!   magic "MCWP", version u32 = 1, actor_count u32, point_count u32
//!   per actor: first_point u32, point_count u16, flags u16 (1: the route is a loop)
//!   points: x, y, z f32 (render units, like the actors' positions)

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::actors::Person;
use crate::objects::UNIT_SCALE;

const MAX_POINTS: usize = 32;

/// What the packer knows of a placed reference from Skyrim.esm itself.
#[derive(Clone, Copy, Default)]
pub struct RefInfo {
    /// Creation units.
    pub pos: [f32; 3],
    /// Radians (x, y, z).
    pub rot: [f32; 3],
    pub base: u32,
    /// The plain linked reference (patrols, quest choreography), 0 when none.
    pub link: u32,
    pub flags: u32,
    /// A lock: level (0..100, 255 needs a key), key form id.
    pub lock: Option<(u8, u32)>,
    /// A load door (to another cell).
    pub teleport: bool,
    /// The cell the reference is in (the exterior cell in the open world).
    pub cell: u32,
    /// Its scale (XSCL), 1 when not set.
    pub scale: f32,
}

/// A place Skyrim shows on its map (a reference to the MapMarker static).
pub struct MapMarker {
    pub reference: u32,
    /// Its cell (an exterior cell: the world comes from the database).
    pub cell: u32,
    pub pos: [f32; 3],
    /// Its name: a string-table id when the plugin is localized, else the text itself.
    pub name: Vec<u8>,
    /// Skyrim's marker type (1 city, 2 town, 3 settlement, 4 cave, ...).
    pub kind: u8,
}

pub struct Links {
    pub map_markers: Vec<MapMarker>,
    pub refs: HashMap<u32, RefInfo>,
    /// Editor IDs of references (quest markers are named), and their record types.
    pub by_edid: HashMap<String, u32>,
    /// Base records by type, for the kinds the quests and doors care about (DOOR, FURN, ACTI...).
    pub base_type: HashMap<u32, [u8; 4]>,
    /// Editor IDs of base records (NPCs).
    pub base_edid: HashMap<String, u32>,
    /// The model (MODL) of each base record kept, as written in the plugin.
    pub base_model: HashMap<u32, String>,
    /// Activate parents (XAPR): (child, parent): using the parent (a lever, a pull chain)
    /// works the child (a gate).
    pub activate_parents: Vec<(u32, u32)>,
    /// Enable parents (XESP): child -> (parent, flags; 1 = the opposite of the parent).
    pub enable_parents: HashMap<u32, (u32, u32)>,
}

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn lef(d: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

impl Links {
    pub fn scan(esm: &Path) -> Result<Links, String> {
        let d = fs::read(esm).map_err(|e| format!("{}: {e}", esm.display()))?;
        let mut refs = HashMap::new();
        let mut by_edid = HashMap::new();
        let mut base_type = HashMap::new();
        let mut base_edid = HashMap::new();
        let mut base_model = HashMap::new();
        let mut activate_parents = Vec::new();
        let mut enable_parents = HashMap::new();
        let mut map_markers = Vec::new();
        // The cell each record belongs to: groups of type 6 (cell children) carry it.
        let mut stack: Vec<(usize, u32)> = vec![(d.len(), 0)];
        let mut o = 0usize;
        while o + 24 <= d.len() {
            while stack.len() > 1 && o >= stack.last().unwrap().0 {
                stack.pop();
            }
            let typ: [u8; 4] = d[o..o + 4].try_into().unwrap();
            let size = le32(&d, o + 4) as usize;
            if &typ == b"GRUP" {
                let label = le32(&d, o + 8);
                let gtype = le32(&d, o + 12);
                let cell = if gtype == 6 || gtype == 8 || gtype == 9 || gtype == 10 { label } else { stack.last().unwrap().1 };
                stack.push((o + size, cell));
                o += 24; // step into the group
                continue;
            }
            let flags = le32(&d, o + 8);
            let id = le32(&d, o + 12);
            let end = (o + 24 + size).min(d.len());
            let wanted_base = matches!(&typ, b"DOOR" | b"FURN" | b"ACTI" | b"NPC_" | b"CONT" | b"KEYM" | b"LVLN" | b"IDLM" | b"STAT" | b"MSTT");
            if &typ == b"REFR" || &typ == b"ACHR" || wanted_base {
                let raw = &d[o + 24..end];
                let body: Vec<u8> = if flags & 0x0004_0000 != 0 && raw.len() > 4 {
                    miniz_oxide::inflate::decompress_to_vec_zlib(&raw[4..]).unwrap_or_default()
                } else {
                    raw.to_vec()
                };
                let mut info = RefInfo { flags, scale: 1.0, ..Default::default() };
                let mut model = None;
                let mut pos = None;
                let mut edid = None;
                let mut q = 0usize;
                let mut big: Option<usize> = None;
                let mut parents: Vec<u32> = Vec::new();
                let mut esp: Option<(u32, u32)> = None;
                let mut marker: Option<(Vec<u8>, u8)> = None;
                while q + 6 <= body.len() {
                    let t = &body[q..q + 4];
                    let mut n = u16::from_le_bytes([body[q + 4], body[q + 5]]) as usize;
                    if t == b"XXXX" && q + 10 <= body.len() {
                        big = Some(le32(&body, q + 6) as usize);
                        q += 6 + n;
                        continue;
                    }
                    if let Some(b) = big.take() {
                        n = b;
                    }
                    let v = &body[q + 6..(q + 6 + n).min(body.len())];
                    match t {
                        b"EDID" => edid = Some(String::from_utf8_lossy(v).trim_end_matches('\0').to_string()),
                        b"NAME" if v.len() >= 4 => info.base = le32(v, 0),
                        b"DATA" if v.len() >= 24 && !wanted_base => {
                            pos = Some([lef(v, 0), lef(v, 4), lef(v, 8)]);
                            info.rot = [lef(v, 12), lef(v, 16), lef(v, 20)];
                        }
                        // The plain link (no keyword) is the one patrols follow.
                        b"XLKR" if v.len() >= 8 && le32(v, 0) == 0 && info.link == 0 => info.link = le32(v, 4),
                        b"XLKR" if v.len() == 4 && info.link == 0 => info.link = le32(v, 0),
                        b"XLOC" if v.len() >= 8 => info.lock = Some((v[0], le32(v, 4))),
                        b"XTEL" => info.teleport = true,
                        b"XAPR" if v.len() >= 4 => parents.push(le32(v, 0)),
                        b"XESP" if v.len() >= 8 => esp = Some((le32(v, 0), le32(v, 4))),
                        b"XSCL" if v.len() >= 4 => info.scale = lef(v, 0),
                        b"XMRK" if !wanted_base => marker = Some((Vec::new(), 0)),
                        b"FULL" if !wanted_base => {
                            if let Some(m) = marker.as_mut() {
                                m.0 = v.to_vec();
                            }
                        }
                        b"TNAM" if !wanted_base && !v.is_empty() => {
                            if let Some(m) = marker.as_mut() {
                                m.1 = v[0];
                            }
                        }
                        b"MODL" if wanted_base => model = Some(String::from_utf8_lossy(v).trim_end_matches('\0').to_string()),
                        _ => {}
                    }
                    q += 6 + n;
                }
                if wanted_base {
                    base_type.insert(id, typ);
                    if let Some(m) = model {
                        base_model.insert(id, m);
                    }
                    if let Some(e) = edid {
                        base_edid.insert(e, id);
                    }
                } else if let Some(p) = pos {
                    info.pos = p;
                    info.cell = stack.last().unwrap().1;
                    if let Some((name, kind)) = marker {
                        if !name.is_empty() {
                            map_markers.push(MapMarker { reference: id, cell: info.cell, pos: p, name, kind });
                        }
                    }
                    refs.insert(id, info);
                    for p in parents {
                        activate_parents.push((id, p));
                    }
                    if let Some(e) = esp {
                        enable_parents.insert(id, e);
                    }
                    if let Some(e) = edid {
                        by_edid.insert(e, id);
                    }
                }
            }
            o = end;
        }
        Ok(Links { map_markers, refs, by_edid, base_type, base_edid, base_model, activate_parents, enable_parents })
    }

    /// A reference by editor ID or hex form id.
    pub fn find(&self, name: &str) -> Option<u32> {
        if let Some(id) = self.by_edid.get(name) {
            return Some(*id);
        }
        u32::from_str_radix(name.trim_start_matches("0x"), 16).ok().filter(|id| self.refs.contains_key(id))
    }

    /// The chain of linked references after `reference` (patrol markers), positions only.
    pub fn chain(&self, reference: u32, max: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut next = self.refs.get(&reference).map_or(0, |r| r.link);
        while next != 0 && out.len() < max && !out.contains(&next) {
            out.push(next);
            next = self.refs.get(&next).map_or(0, |r| r.link);
        }
        out
    }

    /// The markers `reference` walks between, and whether the route goes round in a loop.
    fn route(&self, reference: u32) -> (Vec<[f32; 3]>, bool) {
        let mut out = Vec::new();
        let mut seen = Vec::new();
        let Some(r) = self.refs.get(&reference) else { return (out, false) };
        let mut next = r.link;
        let first = next;
        while next != 0 && out.len() < MAX_POINTS {
            if seen.contains(&next) {
                return (out, next == first);
            }
            let Some(m) = self.refs.get(&next) else { break };
            seen.push(next);
            out.push(m.pos);
            next = m.link;
        }
        (out, false)
    }
}

/// Writes the routes of one area's people. Returns how many people have a route (2+ markers)
/// and how many have a post (one marker).
pub fn write_patrols(path: &Path, links: &Links, people: &[Person]) -> Result<(usize, usize), String> {
    let mut heads = Vec::new();
    let mut points: Vec<[f32; 3]> = Vec::new();
    let (mut routes, mut posts) = (0, 0);
    for p in people {
        let (route, looped) = if p.reference != 0 { links.route(p.reference) } else { (Vec::new(), false) };
        match route.len() {
            0 => {}
            1 => posts += 1,
            _ => routes += 1,
        }
        heads.push((points.len() as u32, route.len() as u16, looped as u16));
        for c in route {
            points.push(shared::coordinates::creation_to_runtime_vector(c).map(|v| v / UNIT_SCALE));
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"MCWP");
    for v in [1u32, heads.len() as u32, points.len() as u32] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for (first, count, flags) in heads {
        out.extend_from_slice(&first.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
    }
    for p in points {
        for v in p {
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((routes, posts))
}
