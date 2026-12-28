//! Townsfolk's days: Skyrim's AI packages (PACK) for each NPC, read from Skyrim.esm. Skyrim
//! places its residents in their homes and moves them with these packages — to the market by
//! day, the inn in the evening, home to bed — so without them the streets are empty.
//!
//! For each person this finds the packages that put them somewhere at some hours (sandbox
//! near a marker or in a cell, eat at the inn, sleep at home...) and where that is.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn lei32(d: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

/// The records this needs, by form id: (type, subrecords).
pub struct Plugin {
    pub records: HashMap<u32, ([u8; 4], Vec<([u8; 4], Vec<u8>)>)>,
    /// The worldspace of each exterior cell.
    pub cell_world: HashMap<u32, u32>,
}

fn subrecords(body: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut q = 0usize;
    let mut big: Option<usize> = None;
    while q + 6 <= body.len() {
        let t: [u8; 4] = body[q..q + 4].try_into().unwrap();
        let mut n = u16::from_le_bytes([body[q + 4], body[q + 5]]) as usize;
        if &t == b"XXXX" && q + 10 <= body.len() {
            big = Some(le32(body, q + 6) as usize);
            q += 6 + n;
            continue;
        }
        if let Some(b) = big.take() {
            n = b;
        }
        let end = (q + 6 + n).min(body.len());
        out.push((t, body[q + 6..end].to_vec()));
        q += 6 + n;
    }
    out
}

impl Plugin {
    pub fn read(esm: &Path, kinds: &[&[u8; 4]]) -> Result<Plugin, String> {
        let d = fs::read(esm).map_err(|e| format!("{}: {e}", esm.display()))?;
        let mut records = HashMap::new();
        let mut cell_world = HashMap::new();
        // Groups of type 1 hold a worldspace's cells (label: the WRLD).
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
                let world = if gtype == 1 { label } else { stack.last().unwrap().1 };
                stack.push((o + size, world));
                o += 24;
                continue;
            }
            let flags = le32(&d, o + 8);
            let id = le32(&d, o + 12);
            let end = (o + 24 + size).min(d.len());
            if &typ == b"CELL" && stack.last().unwrap().1 != 0 {
                cell_world.insert(id, stack.last().unwrap().1);
            }
            if kinds.iter().any(|k| **k == typ) {
                let raw = &d[o + 24..end];
                let body: Vec<u8> = if flags & 0x0004_0000 != 0 && raw.len() > 4 {
                    miniz_oxide::inflate::decompress_to_vec_zlib(&raw[4..]).unwrap_or_default()
                } else {
                    raw.to_vec()
                };
                records.insert(id, (typ, subrecords(&body)));
            }
            o = end;
        }
        Ok(Plugin { records, cell_world })
    }

    pub fn first(&self, id: u32, tag: &[u8; 4]) -> Option<&[u8]> {
        self.records.get(&id)?.1.iter().find(|(t, _)| t == tag).map(|(_, v)| v.as_slice())
    }

    pub fn edid(&self, id: u32) -> String {
        self.first(id, b"EDID").map(|v| String::from_utf8_lossy(v).trim_end_matches('\0').to_string()).unwrap_or_else(|| format!("{id:08X}"))
    }

    pub fn kind(&self, id: u32) -> Option<[u8; 4]> {
        self.records.get(&id).map(|r| r.0)
    }
}

/// When a package runs: Skyrim's PSDT (-1 = any).
#[derive(Clone, Copy, Debug)]
pub struct When {
    pub hour: i8,
    pub minute: i8,
    /// Minutes.
    pub duration: i32,
    pub weekday: i8,
}

/// Where a package puts someone: Skyrim's PLDT.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    NearReference(u32, i32),
    InCell(u32, i32),
    NearEditorLocation(i32),
    NearLinkedReference(i32),
    Location(u32, i32),
    Other(i32, u32, i32),
}

#[derive(Clone, Debug)]
pub struct Package {
    pub id: u32,
    pub edid: String,
    pub template: String,
    pub when: When,
    pub places: Vec<Place>,
    /// It has conditions (CTDA): quest-specific, or for a time of year; left out here.
    pub conditional: bool,
}

fn place(v: &[u8]) -> Option<Place> {
    if v.len() < 12 {
        return None;
    }
    let (t, val, r) = (lei32(v, 0), le32(v, 4), lei32(v, 8));
    Some(match t {
        0 => Place::NearReference(val, r),
        1 => Place::InCell(val, r),
        3 => Place::NearEditorLocation(r),
        6 => Place::NearLinkedReference(r),
        // 2 near the current location, 9 a quest alias's location; with a form id, a Location.
        _ if val != 0 => Place::Location(val, r),
        _ => Place::Other(t, val, r),
    })
}

/// An NPC's packages, following its template when it takes its AI from one (ACBS template
/// flag 0x20 "AI Packages").
pub fn packages(p: &Plugin, npc: u32) -> Vec<Package> {
    let mut id = npc;
    for _ in 0..8 {
        let flags = p.first(id, b"ACBS").filter(|v| v.len() >= 4).map(|v| u16::from_le_bytes([v[18], v[19]]) as u32).unwrap_or(0);
        let tplt = p.first(id, b"TPLT").filter(|v| v.len() >= 4).map(|v| le32(v, 0)).unwrap_or(0);
        if flags & 0x20 != 0 && tplt != 0 && p.kind(tplt) == Some(*b"NPC_") {
            id = tplt;
        } else {
            break;
        }
    }
    let Some(rec) = p.records.get(&id) else { return Vec::new() };
    let mut out = Vec::new();
    for (t, v) in &rec.1 {
        if t != b"PKID" || v.len() < 4 {
            continue;
        }
        let pid = le32(v, 0);
        let Some(pr) = p.records.get(&pid) else { continue };
        if &pr.0 != b"PACK" {
            continue;
        }
        let when = pr.1.iter().find(|(t, _)| t == b"PSDT").filter(|(_, v)| v.len() >= 12).map(|(_, v)| When {
            weekday: v[1] as i8,
            hour: v[3] as i8,
            minute: v[4] as i8,
            duration: lei32(v, 8),
        });
        let template = pr.1.iter().find(|(t, _)| t == b"PKCU").filter(|(_, v)| v.len() >= 8).map(|(_, v)| p.edid(le32(v, 4))).unwrap_or_default();
        let places = pr.1.iter().filter(|(t, _)| t == b"PLDT").filter_map(|(_, v)| place(v)).collect();
        out.push(Package {
            id: pid,
            edid: p.edid(pid),
            template,
            when: when.unwrap_or(When { hour: -1, minute: -1, duration: 0, weekday: -1 }),
            places,
            conditional: pr.1.iter().any(|(t, _)| t == b"CTDA"),
        });
    }
    out
}

// ---------------------------------------------------------------------------------------
// A day in each area.

/// What someone does at a spot: Skyrim's package templates, simplified.
pub const MODE_SANDBOX: u32 = 0;
pub const MODE_SIT: u32 = 1;
pub const MODE_SLEEP: u32 = 2;
pub const MODE_EAT: u32 = 3;
pub const MODE_PATROL: u32 = 4;

/// Someone's day in one area: for each hour the spot they are at (255: elsewhere), and the
/// spots (Creation position, radius, mode).
#[derive(Clone, Debug)]
pub struct AreaDay {
    pub hours: [u8; 24],
    pub spots: Vec<([f32; 3], f32, u32)>,
}

/// An area's townsfolk: the days of everyone who spends time there, and those Skyrim places
/// elsewhere (at home) who come by: (reference, NPC base, Creation position, heading).
#[derive(Default)]
pub struct Townsfolk {
    pub days: HashMap<u32, AreaDay>,
    pub visitors: Vec<(u32, u32, [f32; 3], f32)>,
}

/// A packed area: worldspace and Creation-space bounds (min x, min y, max x, max y), or an
/// interior cell.
pub struct AreaKey {
    pub prefix: String,
    pub world: Option<u32>,
    pub cell: Option<u32>,
    pub bounds: [f32; 4],
}

fn area_of(p: &Plugin, areas: &[AreaKey], cell: u32, pos: [f32; 3]) -> Option<usize> {
    match p.cell_world.get(&cell) {
        Some(&world) => {
            let mut best = None;
            let mut margin = 0.0f32;
            for (i, a) in areas.iter().enumerate() {
                if a.world != Some(world) {
                    continue;
                }
                let b = a.bounds;
                let m = (pos[0] - b[0]).min(b[2] - pos[0]).min(pos[1] - b[1]).min(b[3] - pos[1]);
                if m > margin {
                    margin = m;
                    best = Some(i);
                }
            }
            best
        }
        None => areas.iter().position(|a| a.cell == Some(cell)),
    }
}

fn mode_of(template: &str) -> u32 {
    let t = template.to_ascii_lowercase();
    if t.contains("sleep") {
        MODE_SLEEP
    } else if t.contains("eat") {
        MODE_EAT
    } else if t.starts_with("sit") || t.contains("usechair") {
        MODE_SIT
    } else if t.contains("patrol") || t.contains("travel") || t.contains("carry") {
        MODE_PATROL
    } else {
        MODE_SANDBOX
    }
}

/// Everyone's days, by area prefix.
pub fn townsfolk(p: &Plugin, links: &crate::patrols::Links, areas: &[AreaKey]) -> HashMap<String, Townsfolk> {
    let mut out: HashMap<String, Townsfolk> = HashMap::new();
    for (&id, r) in &links.refs {
        if links.base_type.get(&r.base) != Some(b"NPC_") || r.flags & (0x20 | 0x800) != 0 {
            continue; // deleted, or not there until a quest enables them
        }
        let packs: Vec<Package> = packages(p, r.base).into_iter().filter(|k| !k.conditional && k.when.weekday < 0).collect();
        if !packs.iter().any(|k| !k.places.is_empty()) {
            continue; // no schedule: they stay where Skyrim placed them
        }
        let home_area = area_of(p, areas, r.cell, r.pos);
        // Each hour: the first package (in Skyrim's order) whose window covers its middle.
        let mut spots: Vec<(Option<usize>, [f32; 3], f32, u32)> = Vec::new();
        let mut hours = [usize::MAX; 24];
        let mut previous: Option<usize> = None;
        for (h, slot) in hours.iter_mut().enumerate() {
            let t = h as f32 + 0.5;
            let pick = packs.iter().find(|k| {
                if k.when.hour < 0 {
                    return true;
                }
                let start = k.when.hour as f32 + k.when.minute.max(0) as f32 / 60.0;
                let len = (k.when.duration as f32 / 60.0).clamp(0.0, 24.0);
                let d = (t - start).rem_euclid(24.0);
                len > 0.0 && d < len
            });
            let mode = pick.map(|k| mode_of(&k.template)).unwrap_or(MODE_SANDBOX);
            // Where that is.
            let spot = pick.and_then(|k| k.places.first().copied()).and_then(|pl| match pl {
                Place::NearReference(rid, rad) => links.refs.get(&rid).map(|m| (m.cell, m.pos, rad as f32)),
                Place::InCell(cell, _) => {
                    if r.cell == cell {
                        Some((cell, r.pos, 256.0))
                    } else {
                        // Somewhere in that cell to be: one of its furniture or idle markers.
                        links
                            .refs
                            .values()
                            .filter(|m| m.cell == cell && matches!(links.base_type.get(&m.base), Some(b"FURN") | Some(b"IDLM")))
                            .map(|m| (cell, m.pos, 256.0))
                            .next()
                    }
                }
                Place::NearEditorLocation(rad) => Some((r.cell, r.pos, rad as f32)),
                Place::NearLinkedReference(rad) => links.refs.get(&r.link).map(|m| (m.cell, m.pos, rad as f32)),
                _ => None,
            });
            let spot = match spot {
                Some((cell, pos, rad)) => Some((area_of(p, areas, cell, pos), pos, rad.clamp(64.0, 900.0))),
                // Patrols and travel without a place of their own: about where they last were.
                None if mode == MODE_PATROL || pick.is_none() => previous.map(|i| (spots[i].0, spots[i].1, spots[i].2.max(400.0))),
                None => Some((home_area, r.pos, 256.0)),
            };
            if let Some((area, pos, rad)) = spot {
                let i = spots.iter().position(|s| s.0 == area && s.3 == mode && (s.1[0] - pos[0]).abs() < 1.0 && (s.1[1] - pos[1]).abs() < 1.0).unwrap_or_else(|| {
                    spots.push((area, pos, rad, mode));
                    spots.len() - 1
                });
                *slot = i;
                previous = Some(i);
            }
        }
        // Their day, split by area.
        let mut areas_used: Vec<usize> = spots.iter().filter_map(|s| s.0).collect();
        areas_used.sort();
        areas_used.dedup();
        if areas_used.len() == 1 && Some(areas_used[0]) == home_area && spots.iter().all(|s| (s.1[0] - r.pos[0]).abs() < 1.0 && (s.1[1] - r.pos[1]).abs() < 1.0 && s.3 != MODE_SLEEP) {
            continue; // they never leave the spot Skyrim placed them at
        }
        for a in areas_used {
            let mut day = AreaDay { hours: [255; 24], spots: Vec::new() };
            let mut map: HashMap<usize, u8> = HashMap::new();
            for (h, &i) in hours.iter().enumerate() {
                if i == usize::MAX || spots[i].0 != Some(a) {
                    continue;
                }
                let k = *map.entry(i).or_insert_with(|| {
                    day.spots.push((spots[i].1, spots[i].2, spots[i].3));
                    (day.spots.len() - 1) as u8
                });
                day.hours[h] = k;
            }
            if day.spots.is_empty() {
                continue;
            }
            let t = out.entry(areas[a].prefix.clone()).or_default();
            if home_area != Some(a) {
                let first = day.spots[0].0;
                t.visitors.push((id, r.base, first, r.rot[2]));
            }
            t.days.insert(id, day);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Character creation: Skyrim's race-menu presets.

/// Skyrim's ten playable races, in the race menu's order (and the console's).
pub const RACES: [&str; 10] = ["Argonian", "Breton", "DarkElf", "HighElf", "Imperial", "Khajiit", "Nord", "Orc", "Redguard", "WoodElf"];

/// A preset face: (synthetic reference, preset NPC, race index, female, preset number, head-part
/// meshes as "meshes/..." paths).
pub type Preset = (u32, u32, usize, bool, usize, Vec<String>);

/// The reference id the console finds a preset by.
pub fn preset_reference(race: usize, female: bool, k: usize) -> u32 {
    0xFD00_0000 | ((race as u32) << 8) | ((female as u32) << 4) | k as u32
}

fn head_part_models(p: &Plugin, part: u32, out: &mut Vec<String>, depth: usize) {
    if depth > 4 {
        return;
    }
    if let Some(m) = p.first(part, b"MODL") {
        let m = String::from_utf8_lossy(m).trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase();
        let path = if m.starts_with("meshes/") { m } else { format!("meshes/{m}") };
        if !out.contains(&path) {
            out.push(path);
        }
    }
    if let Some(r) = p.records.get(&part) {
        for (t, v) in &r.1 {
            if t == b"HNAM" && v.len() >= 4 {
                head_part_models(p, le32(v, 0), out, depth + 1);
            }
        }
    }
}

/// The first `per` presets of each race and sex.
pub fn presets(p: &Plugin, per: usize) -> Vec<Preset> {
    let by_edid: HashMap<String, u32> = p.records.iter().filter(|(_, r)| &r.0 == b"NPC_").map(|(id, _)| (p.edid(*id).to_ascii_lowercase(), *id)).collect();
    let mut out = Vec::new();
    for (ri, race) in RACES.iter().enumerate() {
        for female in [false, true] {
            for k in 0..per {
                let name = format!("{race}{}Preset{:02}", if female { "Female" } else { "Male" }, k + 1).to_ascii_lowercase();
                let Some(&id) = by_edid.get(&name) else { continue };
                let mut parts = Vec::new();
                if let Some(r) = p.records.get(&id) {
                    for (t, v) in &r.1 {
                        if t == b"PNAM" && v.len() >= 4 {
                            head_part_models(p, le32(v, 0), &mut parts, 0);
                        }
                    }
                }
                out.push((preset_reference(ri, female, k), id, ri, female, k, parts));
            }
        }
    }
    out
}
