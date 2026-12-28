//! Things to carry, buy and sell: weapons, armour, potions, food, ingredients, books and odds
//! and ends, read from Skyrim's records; and each area's shops (what merchants stock and buy)
//! and what the fallen leave behind.
//!
//! Format (`items.bin`, big-endian, one for all areas):
//!   header (32 bytes): "MCWI", version u32 = 1, string bytes u32, item count u32, keyword
//!     count u32, then 3 reserved u32
//!   strings: UTF-8, each ending in 0
//!   items (40 bytes): form id u32, name u32 (string), kind u8 (1 weapon, 2 armour, 3 potion,
//!     4 food, 5 ingredient, 6 book, 7 misc, 8 gold), restores u8 (0 nothing, 1 health,
//!     2 magicka, 3 stamina), variant u16 (first-person model in player.bin, 0: the steel
//!     sword), value u32, weight f32, power f32 (weapon damage, armour rating), magnitude f32
//!     (points restored), body slots u32 (armour), first keyword u32, keyword count u32
//!   keywords: u32 form ids
//!
//! Format (`<area>shops.bin`, big-endian):
//!   header (16 bytes): "MCWS", version u32 = 1, actor count u32, list entries u32
//!   actors (40 bytes, in actors.bin order): flags u32 (1 sells, 2 buys everything except the
//!     listed kinds), opens u8, closes u8 (hours), 2 unused, gold u32, first buys-keyword u32,
//!     buys-keyword count u32, first stock u32, stock count u32, dropped weapon u32 (item, or
//!     0xFFFFFFFF), dropped gold u32
//!   list: u32 entries (keywords, and stock as item/count pairs)

use crate::actors::{levelled_items, Person};
use crate::records::{Record, Records};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;

pub const GOLD: u32 = 0xF;
const MAX_STOCK: usize = 120;

#[derive(Clone)]
struct ItemOut {
    form: u32,
    name: String,
    kind: u8,
    restores: u8,
    variant: u16,
    value: u32,
    weight: f32,
    power: f32,
    magnitude: f32,
    slots: u32,
    keywords: Vec<u32>,
}

/// Every item any area refers to, numbered for the console.
#[derive(Default)]
pub struct ItemTable {
    items: Vec<ItemOut>,
    index: HashMap<u32, u32>,
    /// First-person weapon models wanted in player.bin: (variant number, model path, item).
    pub variants: Vec<(u16, String, u32)>,
}

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn lef(d: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn keywords(r: &Record) -> Vec<u32> {
    r.first(b"KWDA").map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()).unwrap_or_default()
}

impl ItemTable {
    /// The item's number, reading its record the first time.
    pub fn add(&mut self, recs: &mut Records, form: u32, name_of: &dyn Fn(&Record) -> String) -> Option<u32> {
        if let Some(&i) = self.index.get(&form) {
            return Some(i);
        }
        let r = recs.get(form)?;
        let mut it = ItemOut { form, name: name_of(&r), kind: 0, restores: 0, variant: 0, value: 0, weight: 0.0, power: 0.0, magnitude: 0.0, slots: 0, keywords: keywords(&r) };
        let data = r.first(b"DATA").unwrap_or(&[]);
        match r.kind.as_str() {
            "WEAP" => {
                it.kind = 1;
                if data.len() >= 10 {
                    it.value = le32(data, 0);
                    it.weight = lef(data, 4);
                    it.power = u16::from_le_bytes([data[8], data[9]]) as f32;
                }
                let one_handed = r.first(b"DNAM").and_then(|d| d.first().copied()).is_some_and(|k| (1..=4).contains(&k));
                if !one_handed {
                    return None; // only one-handed weapons fit the first-person sword hand
                }
                if form != 0x13989 {
                    // Its first-person model: WNAM points at a static with the 1stPerson mesh.
                    if let Some(m) = r.form(b"WNAM").and_then(|s| recs.get(s)).and_then(|s| s.zstring(b"MODL")) {
                        let v = self.variants.len() as u16 + 1;
                        self.variants.push((v, m, form));
                        it.variant = v;
                    }
                }
            }
            "ARMO" => {
                it.kind = 2;
                if data.len() >= 8 {
                    it.value = le32(data, 0);
                    it.weight = lef(data, 4);
                }
                it.power = r.first(b"DNAM").filter(|d| d.len() >= 4).map(|d| i32::from_le_bytes(d[..4].try_into().unwrap()) as f32 / 100.0).unwrap_or(0.0);
                it.slots = r.first(b"BOD2").or_else(|| r.first(b"BODT")).filter(|d| d.len() >= 4).map(|d| le32(d, 0)).unwrap_or(0);
            }
            "ALCH" => {
                it.weight = if data.len() >= 4 { lef(data, 0) } else { 0.0 };
                let enit = r.first(b"ENIT").unwrap_or(&[]);
                if enit.len() >= 8 {
                    it.value = le32(enit, 0);
                    it.kind = if le32(enit, 4) & 0x2 != 0 { 4 } else { 3 };
                } else {
                    it.kind = 3;
                }
                // The first effect that restores health, magicka or stamina.
                let mut effect: Option<u32> = None;
                for (t, d) in &r.subs {
                    match t {
                        b"EFID" if d.len() >= 4 => effect = Some(le32(d, 0)),
                        b"EFIT" if d.len() >= 12 => {
                            if let Some(e) = effect.take() {
                                if let Some(m) = recs.get(e) {
                                    let md = m.first(b"DATA").unwrap_or(&[]);
                                    if md.len() >= 72 && le32(md, 0) & 0x4 == 0 && le32(md, 64) == 0 {
                                        let av = le32(md, 68);
                                        let restores = match av {
                                            24 => 1,
                                            25 => 2,
                                            26 => 3,
                                            _ => 0,
                                        };
                                        if restores != 0 && it.restores == 0 {
                                            it.restores = restores;
                                            let duration = le32(d, 8).max(1) as f32;
                                            it.magnitude = lef(d, 0) * if le32(d, 8) > 1 { duration } else { 1.0 };
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "INGR" => {
                it.kind = 5;
                if data.len() >= 8 {
                    it.value = le32(data, 0);
                    it.weight = lef(data, 4);
                }
            }
            "BOOK" => {
                it.kind = 6;
                if data.len() >= 16 {
                    it.value = le32(data, 8);
                    it.weight = lef(data, 12);
                }
            }
            "MISC" | "SLGM" => {
                it.kind = if form == GOLD { 8 } else { 7 };
                if data.len() >= 8 {
                    it.value = le32(data, 0);
                    it.weight = lef(data, 4);
                }
            }
            _ => return None,
        }
        if it.name.is_empty() {
            return None; // nothing to show for it
        }
        let i = self.items.len() as u32;
        self.items.push(it);
        self.index.insert(form, i);
        Some(i)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let mut strings = vec![0u8];
        let mut kw: Vec<u32> = Vec::new();
        let mut body = Vec::new();
        for it in &self.items {
            let name = strings.len() as u32;
            strings.extend_from_slice(it.name.as_bytes());
            strings.push(0);
            let first = kw.len() as u32;
            kw.extend_from_slice(&it.keywords);
            body.extend_from_slice(&it.form.to_be_bytes());
            body.extend_from_slice(&name.to_be_bytes());
            body.push(it.kind);
            body.push(it.restores);
            body.extend_from_slice(&it.variant.to_be_bytes());
            body.extend_from_slice(&it.value.to_be_bytes());
            for f in [it.weight, it.power, it.magnitude] {
                body.extend_from_slice(&f.to_be_bytes());
            }
            body.extend_from_slice(&it.slots.to_be_bytes());
            body.extend_from_slice(&first.to_be_bytes());
            body.extend_from_slice(&(it.keywords.len() as u32).to_be_bytes());
        }
        while strings.len() % 4 != 0 {
            strings.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"MCWI");
        for v in [1u32, strings.len() as u32, self.items.len() as u32, kw.len() as u32, 0, 0, 0] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(&strings);
        out.extend_from_slice(&body);
        for k in kw {
            out.extend_from_slice(&k.to_be_bytes());
        }
        std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The forms an items.bin numbers, in order (empty when there is none).
pub fn read_forms(path: &Path) -> Vec<u32> {
    let Ok(d) = std::fs::read(path) else { return Vec::new() };
    if d.len() < 32 || &d[0..4] != b"MCWI" {
        return Vec::new();
    }
    let be = |o: usize| u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
    let strings = be(8) as usize;
    let count = be(12) as usize;
    let body = 32 + strings;
    const ENTRY: usize = 4 + 4 + 1 + 1 + 2 + 4 + 12 + 4 + 4 + 4;
    (0..count).map(|i| body + i * ENTRY).take_while(|&o| o + 4 <= d.len()).map(be).collect()
}

/// The armour an items.bin numbers (kind 2), in order.
pub fn read_armour_forms(path: &Path) -> Vec<u32> {
    let Ok(d) = std::fs::read(path) else { return Vec::new() };
    if d.len() < 32 || &d[0..4] != b"MCWI" {
        return Vec::new();
    }
    let be = |o: usize| u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
    let strings = be(8) as usize;
    let count = be(12) as usize;
    let body = 32 + strings;
    const ENTRY: usize = 4 + 4 + 1 + 1 + 2 + 4 + 12 + 4 + 4 + 4;
    (0..count).map(|i| body + i * ENTRY).take_while(|&o| o + ENTRY <= d.len()).filter(|&o| d[o + 8] == 2).map(be).collect()
}

/// What the player starts with: (item, count), plus gold.
pub const STARTING_KIT: [(u32, u32); 9] = [
    (0x13989, 1), // Steel Sword
    (0x13952, 1), // Steel Armor
    (0x13953, 1), // Steel Gauntlets
    (0x13951, 1), // Steel Boots
    (0x3EADD, 3), // Potion of Minor Healing
    (0x3EAE0, 2), // Potion of Minor Magicka
    (0x3EAE5, 1), // Potion of Minor Stamina
    (0x64B3D, 2), // Sweet Roll
    (GOLD, 100),
];

pub struct ShopStats {
    pub shops: usize,
    pub stocked: usize,
}

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x ^ (x >> 13)
}

/// Shops and loot for one area's people (in actors.bin order).
pub fn write_shops(path: &Path, db: &Connection, people: &[Person], table: &mut ItemTable, name_of: &dyn Fn(&Record) -> String) -> Result<ShopStats, String> {
    let mut recs = Records::new(db)?;
    let mut list: Vec<u32> = Vec::new();
    let mut actors = Vec::new();
    let mut stats = ShopStats { shops: 0, stocked: 0 };
    for p in people {
        let mut rec = [0u32; 10];
        rec[8] = u32::MAX;
        // A merchant: a faction with a vendor chest.
        let factions: Vec<u32> = recs
            .get(p.factions)
            .map(|n| n.all(b"SNAM").filter(|d| d.len() >= 5 && (d[4] as i8) >= 0).map(|d| le32(d, 0)).collect())
            .unwrap_or_default();
        for f in factions {
            let Some(fr) = recs.get(f) else { continue };
            let Some(chest) = fr.form(b"VENC") else { continue };
            let venv = fr.first(b"VENV").unwrap_or(&[]);
            let (opens, closes) = if venv.len() >= 4 { (venv[0] as u32, venv[2] as u32) } else { (0, 24) };
            let invert = venv.len() >= 10 && venv[9] != 0;
            let base: Option<i64> = db
                .query_row("SELECT base_form_id FROM \"references\" WHERE id = ?1", [chest as i64], |r| r.get(0))
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(base) = base else { continue };
            let Some(cont) = recs.get(base as u32) else { continue };
            let mut found = Vec::new();
            for d in cont.all(b"CNTO").filter(|d| d.len() >= 8) {
                let count = i32::from_le_bytes(d[4..8].try_into().unwrap()).max(1) as u32;
                levelled_items(&mut recs, le32(d, 0), count, p.reference ^ 0x5eed, &mut found, 0);
            }
            let mut gold = 0u32;
            let mut stock: Vec<(u32, u32)> = Vec::new();
            for (form, n) in found {
                if form == GOLD {
                    gold += n;
                    continue;
                }
                if let Some(i) = table.add(&mut recs, form, name_of) {
                    if let Some(e) = stock.iter_mut().find(|(k, _)| *k == i) {
                        e.1 += n;
                    } else if stock.len() < MAX_STOCK {
                        stock.push((i, n));
                    }
                }
            }
            let buys: Vec<u32> = fr
                .form(b"VEND")
                .and_then(|l| recs.get(l))
                .map(|l| l.all(b"LNAM").filter(|d| d.len() >= 4).map(|d| le32(d, 0)).collect())
                .unwrap_or_default();
            rec[0] = 1 | if invert { 2 } else { 0 };
            rec[1] = (opens << 24) | (closes << 16);
            rec[2] = if gold > 0 { gold } else { 500 + hash(p.reference) % 500 };
            rec[3] = list.len() as u32;
            rec[4] = buys.len() as u32;
            list.extend_from_slice(&buys);
            rec[5] = list.len() as u32;
            rec[6] = stock.len() as u32;
            for (i, n) in &stock {
                list.push(*i);
                list.push(*n);
            }
            stats.shops += 1;
            stats.stocked += stock.len();
            break;
        }
        // What they leave behind: the weapon they carry, a few coins.
        if let Some(w) = p.weapon {
            if let Some(i) = table.add(&mut recs, w, name_of) {
                rec[8] = i;
            }
        }
        rec[9] = 3 + hash(p.reference.wrapping_add(17)) % 40;
        actors.push(rec);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"MCWS");
    for v in [1u32, actors.len() as u32, list.len() as u32] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    for a in &actors {
        for (k, v) in a.iter().enumerate() {
            if k == 1 {
                // opens, closes, 2 unused
                out.extend_from_slice(&[(v >> 24) as u8, (v >> 16) as u8, 0, 0]);
            } else {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
    }
    for v in &list {
        out.extend_from_slice(&v.to_be_bytes());
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(stats)
}

// ---------------------------------------------------------------------------------------
// Loot: containers to search and things lying about to pick up.

/// Base record kinds the player can pick up from where they lie.
const PICKUP_KINDS: [&str; 7] = ["WEAP", "ARMO", "ALCH", "INGR", "BOOK", "MISC", "SLGM"];

/// Every reference in a pack's scope.
pub fn scope_refs(db: &Connection, cond: &str, params: &[rusqlite::types::Value]) -> Result<Vec<u32>, String> {
    let sql = format!("SELECT r.id FROM \"references\" r WHERE {cond}");
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| Ok(r.get::<_, i64>(0)? as u32)).map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Containers and loose items placed in a pack's scope: (reference, base, kind is a container).
pub fn find_loot(db: &Connection, cond: &str, params: &[rusqlite::types::Value]) -> Result<Vec<(u32, u32, u8)>, String> {
    let mut recs = Records::new(db)?;
    let sql = format!("SELECT r.id, r.base_form_id, r.header_flags FROM \"references\" r WHERE {cond}");
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    let rows: Vec<(u32, u32, u32)> = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, i64>(1)? as u32, r.get::<_, i64>(2)? as u32)))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let mut out = Vec::new();
    for (id, base, flags) in rows {
        if flags & 0x20 != 0 {
            continue; // deleted
        }
        let Some(r) = recs.get(base) else { continue };
        if r.kind == "CONT" {
            out.push((id, base, 0));
        } else if PICKUP_KINDS.contains(&r.kind.as_str()) {
            out.push((id, base, 1));
        } else if (r.kind == "ACTI" || r.kind == "STAT" || r.kind == "MSTT")
            && r.zstring(b"MODL").is_some_and(|m| m.to_ascii_lowercase().contains("spiderweb"))
        {
            out.push((id, base, 2)); // cobwebs: burnt away with fire
        }
    }
    Ok(out)
}

pub struct LootStats {
    pub containers: usize,
    pub items: usize,
}

/// `<prefix>loot.bin`: "MCLT", version u32 = 2, count u32, then per entry: reference u32,
/// kind u32 (0 container, 1 item lying about, 2 a cobweb to burn), gold u32, name (32 bytes, NUL padded), item
/// count u32, then (item u32, count u32) pairs. Version 2 adds the levers and pull chains:
/// count u32, then per lever: reference u32, child count u32, the children (gates) u32.
pub fn write_loot(path: &Path, db: &Connection, loot: &[(u32, u32, u8)], levers: &[(u32, Vec<u32>)], table: &mut ItemTable, name_of: &dyn Fn(&Record) -> String) -> Result<LootStats, String> {
    let mut recs = Records::new(db)?;
    let mut out = Vec::new();
    out.extend_from_slice(b"MCLT");
    out.extend_from_slice(&2u32.to_be_bytes());
    let count_at = out.len();
    out.extend_from_slice(&0u32.to_be_bytes());
    let mut stats = LootStats { containers: 0, items: 0 };
    let mut written = 0u32;
    for &(id, base, kind) in loot {
        let Some(r) = recs.get(base) else { continue };
        if kind == 2 {
            // A cobweb: nothing in it, only there to burn.
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&2u32.to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&[0u8; 32]);
            out.extend_from_slice(&0u32.to_be_bytes());
            written += 1;
            continue;
        }
        let container = kind == 0;
        let mut gold = 0u32;
        let mut items: Vec<(u32, u32)> = Vec::new();
        let mut add = |table: &mut ItemTable, recs: &mut Records, form: u32, n: u32, gold: &mut u32| {
            if form == GOLD {
                *gold += n;
            } else if let Some(i) = table.add(recs, form, name_of) {
                if let Some(e) = items.iter_mut().find(|(k, _)| *k == i) {
                    e.1 += n;
                } else if items.len() < 24 {
                    items.push((i, n));
                }
            }
        };
        if container {
            let mut found = Vec::new();
            for d in r.all(b"CNTO").filter(|d| d.len() >= 8) {
                let count = i32::from_le_bytes(d[4..8].try_into().unwrap()).max(1) as u32;
                levelled_items(&mut recs, le32(d, 0), count, id ^ 0x10075, &mut found, 0);
            }
            for (form, n) in found {
                add(table, &mut recs, form, n, &mut gold);
            }
            // A chest with nothing listed still holds a little: Skyrim's are rarely bare.
            let edid = r.zstring(b"EDID").unwrap_or_default().to_ascii_lowercase();
            if items.is_empty() && gold == 0 && (edid.contains("chest") || edid.contains("strongbox") || edid.contains("satchel")) {
                gold = 5 + hash(id) % 40;
            }
            stats.containers += 1;
        } else {
            add(table, &mut recs, base, 1, &mut gold);
            if items.is_empty() && gold == 0 {
                continue; // nothing the player could carry (keys, two-handed weapons)
            }
            stats.items += 1;
        }
        let mut name = name_of(&r);
        if name.is_empty() {
            name = if container { "Container".into() } else { continue };
        }
        let mut nb = [0u8; 32];
        for (k, b) in name.bytes().take(31).enumerate() {
            nb[k] = b;
        }
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&(!container as u32).to_be_bytes());
        out.extend_from_slice(&gold.to_be_bytes());
        out.extend_from_slice(&nb);
        out.extend_from_slice(&(items.len() as u32).to_be_bytes());
        for (i, n) in &items {
            out.extend_from_slice(&i.to_be_bytes());
            out.extend_from_slice(&n.to_be_bytes());
        }
        written += 1;
    }
    out[count_at..count_at + 4].copy_from_slice(&written.to_be_bytes());
    out.extend_from_slice(&(levers.len() as u32).to_be_bytes());
    for (lever, children) in levers {
        out.extend_from_slice(&lever.to_be_bytes());
        out.extend_from_slice(&(children.len() as u32).to_be_bytes());
        for c in children {
            out.extend_from_slice(&c.to_be_bytes());
        }
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(stats)
}
