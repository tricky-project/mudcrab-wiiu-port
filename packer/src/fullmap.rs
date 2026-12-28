//! The whole of Skyrim as packs: every exterior world cut into tiles that overlap their
//! neighbours (so the console streams the next one in while the player walks), every city
//! worldspace, and every interior a door leads to.
//!
//! A tile has a core of `TILE` x `TILE` cells it owns (doors into the world pick the tile whose
//! core holds their arrival point, the map takes its places from cores) and a margin of `MARGIN`
//! cells on each side shared with its neighbours, so the land never ends where the player can
//! see it.

use crate::{cell_name, interior_arrival, interior_cell, records, record_name, world_bounds, WorldPlan, CELL_UNITS};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

pub const TILE: i32 = 8;
pub const MARGIN: i32 = 3;
/// A world wider or taller than this many cells is tiled; smaller ones are packed whole.
pub const WHOLE_LIMIT: i32 = 24;
/// The console's limit on an area prefix (with the terminating zero).
const PREFIX_MAX: usize = 30;

/// Where tile (0, 0)'s core starts; tiles are numbered from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileGrid {
    pub origin: (i32, i32),
}

impl TileGrid {
    /// A grid with `anchor` in the middle of a tile's core.
    pub fn around(anchor: (i32, i32)) -> Self {
        TileGrid { origin: (anchor.0 - TILE / 2, anchor.1 - TILE / 2) }
    }
    pub fn tile_of(&self, g: (i32, i32)) -> (i32, i32) {
        ((g.0 - self.origin.0).div_euclid(TILE), (g.1 - self.origin.1).div_euclid(TILE))
    }
    /// The core's first and last cell.
    pub fn core(&self, t: (i32, i32)) -> ((i32, i32), (i32, i32)) {
        let x0 = self.origin.0 + t.0 * TILE;
        let y0 = self.origin.1 + t.1 * TILE;
        ((x0, y0), (x0 + TILE - 1, y0 + TILE - 1))
    }
}

/// Cells with landscape in a world: id and grid.
fn land_cells(db: &Connection, world: i64) -> Result<Vec<(u32, (i32, i32))>, String> {
    let mut stmt = db
        .prepare("SELECT c.id, c.grid_x, c.grid_y FROM cells c JOIN land l ON l.cell_id = c.id WHERE c.worldspace_id = ?1 AND c.grid_x IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([world], |r| Ok((r.get::<_, i64>(0)? as u32, (r.get::<_, i32>(1)?, r.get::<_, i32>(2)?))))
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// `WhiterunWorld` -> `whiterun`; anything not a letter or digit dropped.
pub fn slug(editor_id: &str) -> String {
    let mut s: String = editor_id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if s.len() > 5 && s.ends_with("world") {
        s.truncate(s.len() - 5);
    }
    if s.is_empty() {
        s.push('x');
    }
    s
}

/// A prefix the console can hold, unique among `used`.
pub fn unique_prefix(base: &str, used: &mut HashSet<String>) -> String {
    let fnv = |s: &str| s.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    let mut p = format!("{base}_");
    if p.len() > PREFIX_MAX {
        p = format!("{}{:06x}_", &base[..PREFIX_MAX - 8], fnv(base) & 0xFF_FFFF);
    }
    let mut n = 2;
    while used.contains(&p) {
        let tail = format!("{n}_");
        let keep = p.len().min(PREFIX_MAX - tail.len()) - 1;
        p = format!("{}{tail}", &p[..keep]);
        n += 1;
    }
    used.insert(p.clone());
    p
}

/// The place most of a tile's core belongs to, as Skyrim names it: its hold, else its biggest
/// named location.
fn tile_name(recs: &mut Option<records::Records>, cells: &[u32], fallback: &str) -> String {
    let Some(recs) = recs.as_mut() else { return fallback.to_string() };
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut holds: HashMap<String, u32> = HashMap::new();
    for &id in cells {
        let Some(mut loc) = recs.get(id).and_then(|c| c.form(b"XLCN")) else { continue };
        let mut first = true;
        // Climb the location's parents (a farm -> Whiterun Hold -> Skyrim).
        for _ in 0..6 {
            let Some(l) = recs.get(loc) else { break };
            let name = record_name(&l);
            if !name.is_empty() {
                if name.contains("Hold") || name == "The Pale" || name == "The Reach" || name == "The Rift" || name == "Haafingar" || name == "Eastmarch" || name == "Falkreath Hold" || name == "Winterhold" {
                    *holds.entry(name.clone()).or_default() += 1;
                    break;
                }
                if first {
                    *counts.entry(name).or_default() += 1;
                    first = false;
                }
            }
            match l.form(b"PNAM") {
                Some(p) if p != loc => loc = p,
                _ => break,
            }
        }
    }
    let best = |m: &HashMap<String, u32>| m.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(k, _)| k.clone());
    best(&holds).or_else(|| best(&counts)).unwrap_or_else(|| fallback.to_string())
}

/// What a door leads to, gathered for the whole game before anything is packed.
#[derive(Default)]
struct Reach {
    worlds: BTreeSet<i64>,
    /// Interior cell -> the exterior world it is (eventually) entered from.
    interiors: BTreeMap<i64, i64>,
}

fn door_destinations(db: &Connection, cond: &str, place: i64) -> Result<Vec<(Option<i64>, i64)>, String> {
    let sql = format!(
        "SELECT d.destination_worldspace_id, d.destination_cell_id FROM door_links d JOIN \"references\" r ON r.id = d.ref_id WHERE {cond}"
    );
    let mut stmt = db.prepare_cached(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([place], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))))
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Every world and interior reachable through doors from `roots`.
fn reach(db: &Connection, roots: &[i64]) -> Result<Reach, String> {
    let has: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'door_links'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let mut out = Reach::default();
    if has == 0 {
        out.worlds.extend(roots.iter().copied());
        return Ok(out);
    }
    enum Place {
        World(i64),
        Cell(i64, i64),
    }
    let mut queue: VecDeque<Place> = roots.iter().map(|&w| Place::World(w)).collect();
    out.worlds.extend(roots.iter().copied());
    while let Some(p) = queue.pop_front() {
        let (dests, outside) = match p {
            Place::World(w) => (door_destinations(db, "r.worldspace_id = ?1 AND r.is_exterior = 1", w)?, w),
            Place::Cell(c, outside) => (door_destinations(db, "r.cell_id = ?1", c)?, outside),
        };
        for (world, cell) in dests {
            match world {
                Some(w) => {
                    if out.worlds.insert(w) {
                        queue.push_back(Place::World(w));
                    }
                }
                None if cell != 0 => {
                    if !out.interiors.contains_key(&cell) {
                        out.interiors.insert(cell, outside);
                        queue.push_back(Place::Cell(cell, outside));
                    }
                }
                None => {}
            }
        }
    }
    Ok(out)
}

fn world_editor_id(db: &Connection, world: i64) -> String {
    db.query_row("SELECT editor_id FROM worldspaces WHERE id = ?1", [world], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_else(|| format!("world{world:x}"))
}

fn cell_editor_id(db: &Connection, cell: i64) -> String {
    db.query_row("SELECT interior_name FROM cells WHERE id = ?1", [cell], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_else(|| format!("cell{cell:x}"))
}

/// The prefixes the earlier, smaller packs used (the quests and old saves name some of them).
const KNOWN_INTERIORS: [(&str, &str); 16] = [
    ("WhiterunDragonsreach", "dragonsreach_"),
    ("WhiterunBanneredMare", "banneredmare_"),
    ("WhiterunBelethorsGeneralGoods", "belethor_"),
    ("WhiterunWarmaidens", "warmaidens_"),
    ("WhiterunArcadiasCauldron", "arcadia_"),
    ("WhiterunDrunkenHuntsman", "huntsman_"),
    ("WhiterunBreezehome", "breezehome_"),
    ("WhiterunJorrvaskr", "jorrvaskr_"),
    ("WhiterunTempleofKynareth", "kynareth_"),
    ("RiverwoodSleepingGiantInn", "sleepinggiant_"),
    ("RiverwoodRiverwoodTrader", "riverwoodtrader_"),
    ("RiverwoodAlvorsHouse", "alvor_"),
    ("HelgenKeep01", "helgenkeep_"),
    ("BleakFallsBarrow01", "bleakfalls1_"),
    ("BleakFallsBarrow02", "bleakfalls2_"),
    ("BleakFallsSanctum01", "bleakfalls3_"),
];

/// A named tile: the tile holding `at` gets this prefix and name.
pub struct Special {
    pub prefix: &'static str,
    pub name: &'static str,
    pub at: (i32, i32),
}

/// Tiles over one world's land. `specials` name some of them; the rest are `<base>_<x>_<y>_`.
#[allow(clippy::too_many_arguments)]
fn tiles(
    db: &Connection,
    recs: &mut Option<records::Records>,
    world: i64,
    grid: TileGrid,
    base: &str,
    specials: &[Special],
    used: &mut HashSet<String>,
    fallback_name: &str,
) -> Result<Vec<WorldPlan>, String> {
    let cells = land_cells(db, world)?;
    let mut by_tile: BTreeMap<(i32, i32), Vec<u32>> = BTreeMap::new();
    for (id, g) in &cells {
        by_tile.entry(grid.tile_of(*g)).or_default().push(*id);
    }
    // Named tiles first, in the order given (the first is where a new game without the quests
    // begins), then the rest north to south, west to east.
    let mut order: Vec<((i32, i32), Option<&Special>)> = Vec::new();
    for s in specials {
        let t = grid.tile_of(s.at);
        if by_tile.contains_key(&t) && !order.iter().any(|(o, _)| *o == t) {
            order.push((t, Some(s)));
        }
    }
    let mut rest: Vec<(i32, i32)> = by_tile.keys().copied().filter(|t| !order.iter().any(|(o, _)| o == t)).collect();
    rest.sort_by_key(|t| (std::cmp::Reverse(t.1), t.0));
    order.extend(rest.into_iter().map(|t| (t, None)));
    let mut plans = Vec::new();
    for (t, special) in order {
        let (cmin, cmax) = grid.core(t);
        let (prefix, name) = match special {
            Some(s) => {
                used.insert(s.prefix.to_string());
                (s.prefix.to_string(), s.name.to_string())
            }
            None => {
                let tag = |v: i32| if v < 0 { format!("m{}", -v) } else { v.to_string() };
                let p = unique_prefix(&format!("{base}{}_{}", tag(t.0), tag(t.1)), used);
                (p, tile_name(recs, &by_tile[&t], fallback_name))
            }
        };
        plans.push(WorldPlan {
            name,
            prefix,
            music: "explore",
            world,
            land_world: world,
            parent_land: None,
            min: (cmin.0 - MARGIN, cmin.1 - MARGIN),
            max: (cmax.0 + MARGIN, cmax.1 + MARGIN),
            center: ((cmin.0 + cmax.0 + 1) / 2, (cmin.1 + cmax.1 + 1) / 2),
            arrival: None,
            interior: None,
            core: Some((cmin, cmax)),
        });
    }
    Ok(plans)
}

/// Music for an interior from its name: inns get the inn tunes, rooms in towns the town ones,
/// everything else (caves, barrows, forts) the wilderness.
fn interior_music(edid: &str, name: &str, in_town: bool) -> &'static str {
    let e = edid.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    let inn = ["inn", "tavern", "bannered mare", "jorrvaskr", "bee and barb", "winking skeever", "candlehearth", "silver-blood", "frozen hearth", "nightgate", "old hroldan", "braidwood", "moorside", "dead man's drink", "four shields", "windpeak", "vilemyr", "retching netch", "ghorbash"];
    if inn.iter().any(|k| n.contains(k)) || e.contains("inn") {
        "inn"
    } else if in_town {
        "town"
    } else {
        "explore"
    }
}

/// Every pack of the full map, in a fixed order (so a later run with `--resume` numbers the
/// areas the same way).
pub fn plans(db: &Connection, tamriel: i64, whiterun: (i32, i32), helgen: (i32, i32), riverwood: (i32, i32), extra_roots: &[&str]) -> Result<Vec<WorldPlan>, String> {
    let mut recs = records::Records::new(db).ok();
    let mut used: HashSet<String> = HashSet::new();
    let mut roots = vec![tamriel];
    for edid in extra_roots {
        if let Some(w) = crate::world_id(db, edid)? {
            roots.push(w);
        }
    }
    let reached = reach(db, &roots)?;
    println!("full map: {} worlds and {} interiors reachable through doors", reached.worlds.len(), reached.interiors.len());

    // Tamriel: the tile holding Helgen centred on it (the opening never leaves it).
    let grid = TileGrid::around(helgen);
    let specials = [
        Special { prefix: "", name: "Whiterun Hold", at: whiterun },
        Special { prefix: "helgen_", name: "Helgen", at: helgen },
        Special { prefix: "riverwood_", name: "Riverwood", at: riverwood },
    ];
    let mut out = tiles(db, &mut recs, tamriel, grid, "t_", &specials, &mut used, "Skyrim")?;
    let tamriel_tiles = out.len();
    let mut towns: HashSet<i64> = HashSet::new();
    // The other worlds a door leads to: walled cities on Tamriel's landscape, Blackreach, the
    // DLC lands. Big ones are tiled like Tamriel, small ones packed whole.
    for &w in reached.worlds.iter().filter(|&&w| w != tamriel) {
        let Some((min, max)) = world_bounds(db, w)? else { continue };
        let edid = world_editor_id(db, w);
        let parent = recs.as_mut().and_then(|r| r.get(w as u32)).and_then(|r| r.form(b"WNAM")).map(|p| p as i64);
        let name = recs
            .as_mut()
            .and_then(|r| r.get(w as u32))
            .map(|r| record_name(&r))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| edid.clone());
        let base = slug(&edid);
        let wide = max.0 - min.0 + 1 > WHOLE_LIMIT || max.1 - min.1 + 1 > WHOLE_LIMIT;
        if wide && parent.is_none() {
            let g = TileGrid { origin: min };
            let t = tiles(db, &mut recs, w, g, &format!("{base}_"), &[], &mut used, &name)?;
            println!("  {name}: {} tiles", t.len());
            out.extend(t);
            continue;
        }
        let city = parent.is_some();
        if city {
            towns.insert(w);
        }
        let prefix = if edid.eq_ignore_ascii_case("WhiterunWorld") {
            used.insert("whiterun_".into());
            "whiterun_".to_string()
        } else {
            unique_prefix(&base, &mut used)
        };
        let arrival = match crate::city_arrival(db, parent.unwrap_or(tamriel), w)? {
            Some(a) => Some(a),
            None => any_arrival(db, w)?,
        };
        out.push(WorldPlan {
            name,
            prefix,
            music: if city { "town" } else { "explore" },
            world: w,
            land_world: w,
            parent_land: parent,
            min,
            max,
            center: ((min.0 + max.0) / 2, (min.1 + max.1) / 2),
            arrival,
            interior: None,
            core: None,
        });
    }
    let worlds = out.len();
    // Interiors, in form order.
    for (&cell, &outside) in &reached.interiors {
        let edid = cell_editor_id(db, cell);
        let name = cell_name(db, cell).unwrap_or_else(|| edid.clone());
        let prefix = match KNOWN_INTERIORS.iter().find(|(e, _)| e.eq_ignore_ascii_case(&edid)) {
            Some((_, p)) => {
                used.insert(p.to_string());
                p.to_string()
            }
            None => unique_prefix(&format!("i_{}", slug(&edid)), &mut used),
        };
        let in_town = towns.contains(&outside) || door_from_town(db, cell, &towns);
        out.push(WorldPlan {
            music: interior_music(&edid, &name, in_town),
            name,
            prefix,
            world: outside,
            land_world: outside,
            parent_land: None,
            min: (0, 0),
            max: (0, 0),
            center: (0, 0),
            arrival: interior_arrival(db, cell, outside)?,
            interior: Some(cell),
            core: None,
        });
    }
    println!(
        "full map: {tamriel_tiles} tiles of Tamriel, {} other worlds or their tiles, {} interiors",
        worlds - tamriel_tiles,
        out.len() - worlds
    );
    // The known interiors must be there for the quests (Helgen Keep).
    for (edid, prefix) in KNOWN_INTERIORS {
        if !out.iter().any(|p| p.prefix == prefix) {
            if let Some(cell) = interior_cell(db, edid)? {
                println!("note: {edid} has no door leading in; packed anyway");
                out.push(WorldPlan {
                    name: cell_name(db, cell).unwrap_or_else(|| edid.to_string()),
                    prefix: prefix.into(),
                    music: "explore",
                    world: tamriel,
                    land_world: tamriel,
                    parent_land: None,
                    min: (0, 0),
                    max: (0, 0),
                    center: (0, 0),
                    arrival: interior_arrival(db, cell, tamriel)?,
                    interior: Some(cell),
                    core: None,
                });
            }
        }
    }
    Ok(out)
}

/// Whether any door into `cell` stands in one of the cities.
fn door_from_town(db: &Connection, cell: i64, towns: &HashSet<i64>) -> bool {
    if towns.is_empty() {
        return false;
    }
    let mut stmt = match db.prepare_cached(
        "SELECT r.worldspace_id FROM door_links d JOIN \"references\" r ON r.id = d.ref_id WHERE d.destination_cell_id = ?1 AND d.destination_worldspace_id IS NULL",
    ) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let rows = match stmt.query_map([cell], |r| r.get::<_, Option<i64>>(0)) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let found = rows.filter_map(Result::ok).flatten().any(|w| towns.contains(&w));
    found
}

/// The arrival frame of any door leading into `world`.
fn any_arrival(db: &Connection, world: i64) -> Result<Option<([f32; 3], f32)>, String> {
    db.query_row(
        "SELECT pos_x, pos_y, pos_z, rot_z FROM door_links WHERE destination_worldspace_id = ?1 LIMIT 1",
        [world],
        |r| Ok(([r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32], r.get::<_, f64>(3)? as f32)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// A tile's core in Creation units: min x, min y, max x, max y.
pub fn core_bounds(core: ((i32, i32), (i32, i32))) -> [f32; 4] {
    [core.0 .0 as f32 * CELL_UNITS, core.0 .1 as f32 * CELL_UNITS, (core.1 .0 + 1) as f32 * CELL_UNITS, (core.1 .1 + 1) as f32 * CELL_UNITS]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helgen_sits_in_the_middle_of_its_tile() {
        let g = TileGrid::around((3, -19));
        let t = g.tile_of((3, -19));
        let (a, b) = g.core(t);
        assert!(a.0 + 2 <= 3 && 3 <= b.0 - 2 && a.1 + 2 <= -19 && -19 <= b.1 - 2, "{a:?} {b:?}");
        // Riverwood and Whiterun are tiles of their own.
        assert_ne!(g.tile_of((3, -10)), t);
        assert_ne!(g.tile_of((5, -2)), g.tile_of((3, -10)));
        // Cores tile the plane: every cell in exactly one.
        for x in -20..20 {
            for y in -20..20 {
                let (a, b) = g.core(g.tile_of((x, y)));
                assert!(x >= a.0 && x <= b.0 && y >= a.1 && y <= b.1);
            }
        }
    }

    #[test]
    fn prefixes_fit_the_console_and_stay_unique() {
        let mut used = HashSet::new();
        let a = unique_prefix("i_whiterunjorrvaskrbasementlivingquarters", &mut used);
        let b = unique_prefix("i_whiterunjorrvaskrbasementlivingquarters", &mut used);
        assert!(a.len() <= PREFIX_MAX && b.len() <= PREFIX_MAX, "{a} {b}");
        assert_ne!(a, b);
        assert_eq!(slug("WhiterunWorld"), "whiterun");
        assert_eq!(unique_prefix("solitude", &mut used), "solitude_");
    }

    #[test]
    fn plans_cover_tiles_cities_and_interiors_through_doors() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE worldspaces (id INTEGER PRIMARY KEY, editor_id TEXT);
             CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER, grid_y INTEGER, interior_name TEXT);
             CREATE TABLE land (cell_id INTEGER, heightmap BLOB, vclr BLOB);
             CREATE TABLE \"references\" (id INTEGER PRIMARY KEY, base_form_id INTEGER, worldspace_id INTEGER, cell_id INTEGER, is_exterior INTEGER, pos_x REAL, pos_y REAL, pos_z REAL);
             CREATE TABLE statics (id INTEGER PRIMARY KEY, model_path TEXT);
             CREATE TABLE door_links (ref_id INTEGER, pos_x REAL, pos_y REAL, pos_z REAL, rot_z REAL, destination_worldspace_id INTEGER, destination_cell_id INTEGER, destination_ref_id INTEGER);
             INSERT INTO worldspaces VALUES (60, 'Tamriel'), (61, 'WhiterunWorld'), (62, 'TestUnused');",
        )
        .unwrap();
        let mut id = 1000;
        for x in -10..10 {
            for y in -25..5 {
                db.execute("INSERT INTO cells VALUES (?1, 60, ?2, ?3, NULL)", rusqlite::params![id, x, y]).unwrap();
                db.execute("INSERT INTO land VALUES (?1, x'00', NULL)", [id]).unwrap();
                id += 1;
            }
        }
        for x in 3..6 {
            for y in -3..0 {
                db.execute("INSERT INTO cells VALUES (?1, 61, ?2, ?3, NULL)", rusqlite::params![id, x, y]).unwrap();
                id += 1;
            }
        }
        // Interiors: Helgen Keep off Tamriel, a house off the city, its cellar off the house.
        db.execute_batch(
            "INSERT INTO cells VALUES (1, NULL, NULL, NULL, 'HelgenKeep01'), (2, NULL, NULL, NULL, 'WhiterunBreezehome'), (3, NULL, NULL, NULL, 'BreezehomeCellarTestWithAVeryLongEditorIdIndeed'), (4, NULL, NULL, NULL, 'Unreached');
             INSERT INTO \"references\" VALUES (10, 0, 60, 1000, 1, 0, 0, 0), (11, 0, 60, 1000, 1, 0, 0, 0), (12, 0, 61, 0, 1, 0, 0, 0), (13, 0, NULL, 2, 0, 0, 0, 0), (14, 0, NULL, 1, 0, 0, 0, 0);
             INSERT INTO door_links VALUES (10, 0, 0, 0, 0, NULL, 1, 0), (11, 16384, -4096, 0, 0, 61, 5000, 0), (12, 0, 0, 0, 0, NULL, 2, 0), (13, 0, 0, 0, 0, NULL, 3, 0), (14, 0, -40000, 0, 0, 60, 1001, 0);",
        )
        .unwrap();
        let p = plans(&db, 60, (4, -2), (3, -19), (3, -10), &[]).unwrap();
        assert_eq!(p[0].prefix, "");
        assert!(p.iter().any(|x| x.prefix == "helgen_" && x.core.is_some()));
        assert!(p.iter().any(|x| x.prefix == "riverwood_"));
        let city = p.iter().find(|x| x.world == 61 && x.interior.is_none()).unwrap();
        assert_eq!(city.prefix, "whiterun_");
        let keep = p.iter().find(|x| x.interior == Some(1)).unwrap();
        assert_eq!(keep.prefix, "helgenkeep_");
        let cellar = p.iter().find(|x| x.interior == Some(3)).unwrap();
        assert_eq!(cellar.world, 61, "the cellar is entered from the city");
        assert!(cellar.prefix.len() <= PREFIX_MAX);
        assert!(!p.iter().any(|x| x.interior == Some(4) || x.world == 62));
        let prefixes: HashSet<&str> = p.iter().map(|x| x.prefix.as_str()).collect();
        assert_eq!(prefixes.len(), p.len(), "prefixes are unique");
        // Every land cell of Tamriel in exactly one core.
        for x in -10..10 {
            for y in -25..5 {
                let n = p.iter().filter(|t| t.core.is_some_and(|(a, b)| x >= a.0 && x <= b.0 && y >= a.1 && y <= b.1)).count();
                assert_eq!(n, 1, "cell {x},{y}");
            }
        }
    }
}
