//! NPCs: who stands where, what they wear and look like, and how they move and fight.
//!
//! For every NPC placed in a packed area this reads Skyrim's records (race, sex, templates and
//! levelled characters, outfit, inventory weapon, levelled items, armour addons, the naked
//! body), loads the meshes from the game's archives with their skinning (`nif`), and adds the
//! character skeleton and Skyrim's own animations (`hkx`), resampled to keyframes. The same
//! format carries the player's first-person arms and sword (`player.bin`, see `write_player`).
//!
//! Format (`actors.bin`, big-endian):
//!   header (64 bytes): "MCWA", version u32 = 4, then u32 counts: skeletons, animations,
//!     textures, parts, actors, part_refs, vertex_bytes, index_bytes, named_animations
//!   skeletons: bone_count u32, named bones 8 x u32 then ragdoll bones 15 x u32 (Weapon, WeaponSword-style sheath bone of
//!     the male skeleton, L MagicNode, Camera1st, Head, Spine2, R Hand, L Hand; 0xFFFFFFFF when
//!     missing), then per bone: parent i32, translation xyz f32, rotation xyzw f32, scale f32
//!     (the reference pose, Creation units, local to the parent), flags u32 (1 left arm,
//!     2 right arm)
//!   animations: skeleton u32, kind u32 (0 loops, 1 plays once), frame_count u32, fps f32,
//!     bone_count u32, partial u32 (1: only the bones in the mask move), bone mask 4 x u32,
//!     then frame_count x bone_count x (rotation 4 x i16 / 32767, translation 3 x f32) — local
//!     transforms
//!   textures: as in objects.bin
//!   parts: texture u32 (0xFFFFFFFF none), alpha_cutoff f32, flags u32 (1 double-sided,
//!     4 weapon in the hand: drawn only while fighting, 8 weapon at the hip: only while
//!     sheathed), bone_count u32, vertex_offset u32 (bytes), vertex_count u32, index_offset u32
//!     (bytes), index_count u32, then per bone: skeleton bone u32, bind 3x4 rows f32
//!   actors (128 bytes): position xyz f32 (render), heading f32, scale f32 (render units per
//!     Creation unit), skeleton u32, first_part_ref u32, part_count u32, animations 16 x u32
//!     (see ANIM_*), flags u32 (1 wanders, 2 fights back, 4 guard, 8 child, 16 essential,
//!     32 female, 64 sits, 128 hidden until a quest shows them, 256 a creature), health f32,
//!     weapon damage f32, reference form id u32, base form id u32, reach f32 (Creation units,
//!     for culling), 3 reserved u32
//!   part refs: u32 part index
//!   named animations (for quests and creatures): skeleton u32, name hash u32 (FNV-1a of the
//!     lowercase name), animation u32
//!   vertices: 32 bytes: position xyz f32 (Creation units, mesh space), normal i8 x 3 + 0,
//!     uv f32 x 2, bone weights u8 x 4 (sum 255), bone indices u8 x 4 (into the part's bones)
//!   indices: u16, each part padded to 32 bytes

use crate::bsa::Archive;
use crate::objects::UNIT_SCALE;
use crate::records::{Record, Records};
use crate::{hkx, nif, textures};
use rusqlite::Connection;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const MAX_BONES: usize = 80; // per draw: the console's skinning shader holds 80 bone matrices
const MAX_ACTORS: usize = 160;
const TEXTURE_SIZE: usize = 512; // NPC textures (faces, hair, clothes): sharper than the 256 they were
const ACBS_FEMALE: u32 = 1;
const USE_TRAITS: u16 = 0x01;
const USE_INVENTORY: u16 = 0x100;
const SLOT_HAIR: u32 = 1 << 1;
const SLOT_HEAD: u32 = 1 << 0;
/// Marks the naked body's models in a Look (not a real slot).
const SKIN_MARK: u32 = 1 << 31;
const INITIALLY_DISABLED_FLAG: u32 = 0x800;

/// The game's archives, for the files the converter does not carry over.
pub struct Game {
    data: std::path::PathBuf,
    archives: Vec<Archive>,
    index: HashMap<String, (usize, usize)>,
}

impl Game {
    pub fn open(data: &Path) -> Result<Game, String> {
        let mut archives = Vec::new();
        let names = ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa", "Skyrim - Animations.bsa"];
        for n in names {
            let p = data.join(n);
            if p.is_file() {
                archives.push(Archive::open(&p)?);
            }
        }
        if archives.is_empty() && !data.join("meshes").is_dir() {
            return Err(format!("no Skyrim mesh archives in {}", data.display()));
        }
        let mut index = HashMap::new();
        // Later archives do not override earlier ones (vanilla files are unique anyway).
        for (a, arc) in archives.iter().enumerate() {
            for (e, entry) in arc.entries.iter().enumerate() {
                index.entry(entry.path.clone()).or_insert((a, e));
            }
        }
        Ok(Game { data: data.to_path_buf(), archives, index })
    }

    /// A loose file in the Data folder wins over the archives, as in the game.
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let key = path.replace('\\', "/").to_ascii_lowercase();
        if let Ok(d) = std::fs::read(self.data.join(&key)) {
            return Some(d);
        }
        let &(a, e) = self.index.get(&key)?;
        self.archives[a].read(&self.archives[a].entries[e]).ok()
    }

    pub fn has(&self, path: &str) -> bool {
        let key = path.replace('\\', "/").to_ascii_lowercase();
        self.index.contains_key(&key) || self.data.join(&key).is_file()
    }
}

fn mesh_path(model: &str) -> String {
    let p = model.trim().replace('\\', "/").to_ascii_lowercase();
    let p = p.trim_start_matches('/');
    if p.starts_with("meshes/") { p.to_string() } else { format!("meshes/{p}") }
}

/// `Actors\Character\Female\FemaleBody_1.dds` -> `textures/actors/character/female/femalebody_1.ktx2`
fn texture_path(root: &Path, raw: &str) -> Option<String> {
    let p = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let p = p.trim_start_matches("data/").trim_start_matches('/');
    let p = if p.starts_with("textures/") { p.to_string() } else { format!("textures/{p}") };
    let stem = p.strip_suffix(".dds").unwrap_or(&p).to_string();
    [format!("{stem}.ktx2"), format!("{stem}.opensky-srgb.ktx2")].into_iter().find(|c| root.join(c).is_file())
}

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// A levelled list's entry, chosen by `seed` (Skyrim rolls; a fixed choice keeps packs stable).
fn pick_levelled(rec: &Record, seed: u32) -> Option<u32> {
    let entries: Vec<u32> = rec.all(b"LVLO").filter(|d| d.len() >= 8).map(|d| u32::from_le_bytes(d[4..8].try_into().unwrap())).filter(|&f| f != 0).collect();
    (!entries.is_empty()).then(|| entries[(hash(seed) as usize) % entries.len()])
}

fn template_flags(npc: &Record) -> u16 {
    npc.first(b"ACBS").filter(|d| d.len() >= 20).map(|d| u16::from_le_bytes([d[18], d[19]])).unwrap_or(0)
}

/// The NPC that provides `flag` (traits or inventory), following templates and levelled lists.
fn source_npc(recs: &mut Records, id: u32, seed: u32, flag: u16) -> Option<u32> {
    let mut cur = id;
    for step in 0..16 {
        let r = recs.get(cur)?;
        match r.kind.as_str() {
            "LVLN" => cur = pick_levelled(&r, seed.wrapping_add(step))?,
            "NPC_" => match r.form(b"TPLT") {
                Some(t) if template_flags(&r) & flag != 0 => cur = t,
                _ => return Some(cur),
            },
            _ => return None,
        }
    }
    None
}

/// Items a levelled list gives (with counts): every entry for "use all" lists, otherwise one
/// entry chosen by `seed` among those for the player's level (Skyrim rolls; a fixed choice
/// keeps packs stable).
pub fn levelled_items(recs: &mut Records, id: u32, count: u32, seed: u32, out: &mut Vec<(u32, u32)>, depth: u32) {
    if depth > 8 {
        return;
    }
    let Some(r) = recs.get(id) else { return };
    if r.kind != "LVLI" {
        out.push((id, count));
        return;
    }
    let flags = r.first(b"LVLF").and_then(|d| d.first().copied()).unwrap_or(0);
    let chance_none = r.first(b"LVLD").and_then(|d| d.first().copied()).unwrap_or(0) as u32;
    if chance_none > 0 && hash(seed ^ id) % 100 < chance_none {
        return;
    }
    // LVLO: level u16, pad, form u32, count u16, pad
    let entries: Vec<(u16, u32, u32)> = r
        .all(b"LVLO")
        .filter(|d| d.len() >= 10)
        .map(|d| (u16::from_le_bytes([d[0], d[1]]), u32::from_le_bytes(d[4..8].try_into().unwrap()), u16::from_le_bytes([d[8], d[9]]).max(1) as u32))
        .filter(|e| e.1 != 0)
        .collect();
    if entries.is_empty() {
        return;
    }
    if flags & 0x04 != 0 {
        for (k, &(_, form, n)) in entries.iter().enumerate() {
            levelled_items(recs, form, n * count, seed.wrapping_add(k as u32 * 7919), out, depth + 1);
        }
        return;
    }
    let level = 10u16;
    let fitting: Vec<&(u16, u32, u32)> = entries.iter().filter(|e| e.0 <= level).collect();
    let pool: Vec<&(u16, u32, u32)> = if fitting.is_empty() { entries.iter().take(1).collect() } else if flags & 0x01 != 0 {
        fitting
    } else {
        // Only the highest level at or under the player's.
        let top = fitting.iter().map(|e| e.0).max().unwrap_or(0);
        fitting.into_iter().filter(|e| e.0 == top).collect()
    };
    let &(_, form, n) = pool[(hash(seed.wrapping_add(id)) as usize) % pool.len()];
    levelled_items(recs, form, n * count, seed.wrapping_mul(31).wrapping_add(1), out, depth + 1);
}

/// Armour pieces an outfit puts on (levelled items resolved).
fn outfit_items(recs: &mut Records, outfit: u32, seed: u32) -> Vec<u32> {
    let Some(o) = recs.get(outfit) else { return Vec::new() };
    let mut found = Vec::new();
    for d in o.all(b"INAM") {
        for c in d.chunks_exact(4) {
            levelled_items(recs, u32::from_le_bytes(c.try_into().unwrap()), 1, seed, &mut found, 0);
        }
    }
    let mut items = Vec::new();
    for (id, _) in found {
        if recs.get(id).is_some_and(|r| r.kind == "ARMO") && !items.contains(&id) {
            items.push(id);
        }
    }
    items
}

/// (model path, body slots) of an armour's addon that fits this race and sex.
fn armour_models(recs: &mut Records, armo: u32, race: u32, female: bool) -> Vec<(String, u32)> {
    let Some(a) = recs.get(armo) else { return Vec::new() };
    let addons: Vec<u32> = a.all(b"MODL").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap())).collect();
    let mut chosen: Vec<(String, u32)> = Vec::new();
    let mut fallback: Vec<(String, u32)> = Vec::new();
    for id in addons {
        let Some(arma) = recs.get(id) else { continue };
        if arma.kind != "ARMA" {
            continue;
        }
        let model = if female { arma.zstring(b"MOD3").or_else(|| arma.zstring(b"MOD2")) } else { arma.zstring(b"MOD2").or_else(|| arma.zstring(b"MOD3")) };
        let Some(model) = model else { continue };
        let slots = arma.first(b"BOD2").or_else(|| arma.first(b"BODT")).filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).unwrap_or(0);
        let mut races: Vec<u32> = arma.form(b"RNAM").into_iter().collect();
        races.extend(arma.all(b"MODL").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap())));
        if races.contains(&race) {
            chosen.push((model, slots));
        } else if races.contains(&0x19) {
            fallback.push((model, slots)); // DefaultRace
        }
    }
    if chosen.is_empty() { fallback } else { chosen }
}

struct Look {
    female: bool,
    race: u32,
    face: Option<u32>,
    /// (mesh path, slots), outfit first, then the parts of the naked body not covered.
    models: Vec<(String, u32)>,
    height: f32,
    /// Body slots the outfit covers.
    covered: u32,
}

fn race_height(race: &Record, female: bool) -> f32 {
    race.first(b"DATA").filter(|d| d.len() >= 24).map(|d| {
        let o = if female { 20 } else { 16 };
        f32::from_le_bytes(d[o..o + 4].try_into().unwrap())
    }).filter(|h| *h > 0.3 && *h < 3.0).unwrap_or(1.0)
}

/// Humanoid races share the character skeleton and animations; creatures are left out.
fn humanoid(race: &Record) -> bool {
    race.all(b"ANAM").any(|d| {
        let s = String::from_utf8_lossy(d).to_ascii_lowercase().replace('\\', "/");
        s.contains("actors/character/")
    })
}

fn weight_variant(game: &Game, path: String, weight: f32) -> String {
    let want = if weight >= 50.0 { "_1.nif" } else { "_0.nif" };
    for suffix in ["_0.nif", "_1.nif"] {
        if let Some(stem) = path.strip_suffix(suffix) {
            let c = format!("{stem}{want}");
            if game.has(&c) {
                return c;
            }
        }
    }
    path
}

fn resolve_look(recs: &mut Records, game: &Game, base: u32, seed: u32, worn: &[u32]) -> Option<Look> {
    let traits_id = source_npc(recs, base, seed, USE_TRAITS)?;
    let traits = recs.get(traits_id)?;
    let female = traits.first(b"ACBS").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap()) & ACBS_FEMALE != 0).unwrap_or(false);
    let race_id = traits.form(b"RNAM")?;
    let race = recs.get(race_id)?;
    if race.kind != "RACE" || !humanoid(&race) {
        return None;
    }
    let weight = traits.f32(b"NAM7").unwrap_or(50.0);
    let height = traits.f32(b"NAM6").filter(|h| *h > 0.3 && *h < 3.0).unwrap_or(1.0) * race_height(&race, female);

    let inv_id = source_npc(recs, base, seed, USE_INVENTORY).unwrap_or(traits_id);
    let inv = recs.get(inv_id)?;
    let mut models: Vec<(String, u32)> = Vec::new();
    let mut covered = 0u32;
    if let Some(outfit) = inv.form(b"DOFT") {
        for armo in outfit_items(recs, outfit, seed) {
            for (m, slots) in armour_models(recs, armo, race_id, female) {
                let path = weight_variant(game, mesh_path(&m), weight);
                if !game.has(&path) {
                    continue; // a missing mesh must not leave the body under it bare
                }
                if slots & covered != 0 && slots & !covered == 0 {
                    continue; // already covered by an earlier item
                }
                covered |= slots;
                models.push((path, slots));
            }
        }
    }
    // Clothes put on them (the race menu's characters wear the prisoner's rags).
    for &armo in worn {
        for (m, slots) in armour_models(recs, armo, race_id, female) {
            let path = weight_variant(game, mesh_path(&m), weight);
            if game.has(&path) && !(slots & covered != 0 && slots & !covered == 0) {
                covered |= slots;
                models.push((path, slots));
            }
        }
    }
    // The naked body (skin) fills whatever the outfit leaves bare; its parts are dropped
    // per body slot where armour covers them (see mesh_parts).
    if let Some(skin) = traits.form(b"WNAM").or_else(|| race.form(b"WNAM")) {
        for (m, slots) in armour_models(recs, skin, race_id, female) {
            if slots & !covered != 0 {
                let path = weight_variant(game, mesh_path(&m), weight);
                if game.has(&path) {
                    models.push((path, slots | SKIN_MARK));
                }
            }
        }
    }
    let face = Some(traits_id);
    Some(Look { female, race: race_id, face, models, height, covered })
}

/// A creature: which folder its skeleton and clips are in, and its meshes.
struct CreatureLook {
    folder: String,
    skeleton: String,
    models: Vec<String>,
    height: f32,
    wanders: bool,
    essential: bool,
    /// Skyrim's aggression (AIDT): 1 and up attack on sight (wolves, but not dogs).
    aggression: u8,
}

/// Creatures this packer knows how to animate (their folder under meshes/actors/).
const CREATURE_FOLDERS: [&str; 8] = ["dragon", "bear", "frostbitespider", "horse", "wolf", "draugr", "skeever", "canine"];

fn resolve_creature(recs: &mut Records, game: &Game, base: u32, seed: u32) -> Option<CreatureLook> {
    let traits_id = source_npc(recs, base, seed, USE_TRAITS)?;
    let traits = recs.get(traits_id)?;
    let race_id = traits.form(b"RNAM")?;
    let race = recs.get(race_id)?;
    if race.kind != "RACE" || humanoid(&race) {
        return None;
    }
    let anam = race.all(b"ANAM").next().map(|d| String::from_utf8_lossy(d).trim_end_matches('\0').to_ascii_lowercase().replace('\\', "/"))?;
    let folder = anam.strip_prefix("actors/")?.split('/').next()?.to_string();
    if !CREATURE_FOLDERS.contains(&folder.as_str()) {
        return None;
    }
    let skeleton = format!("meshes/{}", anam.replace(".nif", ".hkx"));
    let mut models = Vec::new();
    if let Some(skin) = traits.form(b"WNAM").or_else(|| race.form(b"WNAM")) {
        for (m, _) in armour_models(recs, skin, race_id, false) {
            let path = mesh_path(&m);
            if game.has(&path) && !models.contains(&path) {
                models.push(path);
            }
        }
    }
    if models.is_empty() {
        return None;
    }
    let acbs = traits.first(b"ACBS").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).unwrap_or(0);
    let height = traits.f32(b"NAM6").filter(|h| *h > 0.3 && *h < 3.0).unwrap_or(1.0) * race_height(&race, false);
    let aggression = traits.first(b"AIDT").and_then(|d| d.first().copied()).unwrap_or(0);
    Some(CreatureLook { folder: folder.clone(), skeleton, models, height, wanders: folder != "dragon", essential: acbs & (0x2 | 0x800) != 0, aggression })
}

/// A creature's clips for the 16 slots (see ANIM_*): file name, plays once.
fn creature_anims(folder: &str) -> [(&'static str, bool); ANIMS] {
    match folder {
        "dragon" => [
            ("ground_combatidle", false), ("mtforwardground", false), ("mtflight_roar", true), ("ground_injured", false),
            ("ground_combatidle", false), ("mtfastforward_flap", false), ("ground_bite", true), ("ground_tailwhip", true),
            ("mtflight_hitlight", true), ("mtdeathintro", true), ("ground_bleedoutidle", false), ("mtidle_hover", false),
            ("mttakeoffvertical", true), ("mtforward_glide", false), ("mtforwardground", false), ("special_perchtoweridle", false),
        ],
        "bear" => [
            ("mt_idle", false), ("walkforward", false), ("idleshake", true), ("idlerooting", false), ("combatidle", false),
            ("runforward", false), ("attack1", true), ("attackpowerforward", true), ("staggerbacksmall", true), ("death", true),
            ("death", true), ("aggrowarning1", true), ("aggrowarning2", true), ("combatidle", false), ("walkforward", false),
            ("layloop", false),
        ],
        "frostbitespider" => [
            ("mainidle", false), ("forward_walk", false), ("spitidle", false), ("mainidle", false), ("combatidle", false),
            ("forward_run", false), ("attack_bitehigh", true), ("attack_forwardjump", true), ("stagger_small", true),
            ("death", true), ("bleedout_idle", false), ("combatidle", false), ("combatidle", false), ("combatidle", false),
            ("forward_walk", false), ("mainidle", false),
        ],
        "draugr" => [
            ("mtidle", false), ("mtforward", false), ("mtidle", false), ("mtidle", false), ("1hmidle", false),
            ("mtfastforward", false), ("1hmattacka", true), ("1hmattackpowerchop", true), ("mtstaggerlight", true),
            ("special_deathbackward", true), ("bleedout_idle", false), ("mtidle", false), ("1hmequip", true),
            ("1hmidle", false), ("1hmforward", false), ("specialidle_sitidle", false),
        ],
        // Wolves and dogs (Skyrim's "canine" skeleton).
        "canine" => [
            ("mt_idle_wolf", false), ("walkforward_wolf", false), ("wolf_idle_spice", false), ("mt_idle", false),
            ("combatidle", false), ("runforward", false), ("attack1", true), ("attackpowerforward", true),
            ("staggerbacksmall", true), ("death", true), ("death", true), ("aggrowarning1", true), ("aggrowarning2", true),
            ("idlecombat1", false), ("trotforward_wolf", false), ("mt_idle", false),
        ],
        "skeever" => [
            ("mt_idle", false), ("walkforward", false), ("noncombatidle", false), ("mt_idle", false), ("combatidle", false),
            ("runforward", false), ("attack1", true), ("attackpowerforward", true), ("staggerbacksmall", true),
            ("recoil", true), ("recoil", true), ("aggrowarning1", true), ("aggrowarning1", true), ("idlecombat1", false),
            ("walkforward", false), ("mt_idle", false),
        ],
        "horse" => [
            ("idle", false), ("walkforward", false), ("idle_headshake", true), ("idle_pawing", true), ("idle", false),
            ("runforward", false), ("attack1", true), ("idle_rearup", true), ("staggerbacksmall", true), ("recoil", true),
            ("idle", false), ("idle", false), ("idle", false), ("idle", false), ("trotforward", false), ("idle_graze_loop", false),
        ],
        _ => [
            ("idle", false), ("walkforward", false), ("idle", false), ("idle", false), ("combatidle", false), ("runforward", false),
            ("attack1", true), ("attack2", true), ("staggerbacksmall", true), ("death", true), ("death", true), ("idle", false),
            ("idle", false), ("combatidle", false), ("walkforward", false), ("idle", false),
        ],
    }
}

fn creature_radius(folder: &str) -> f32 {
    match folder {
        "dragon" => 1100.0,
        "horse" | "bear" => 220.0,
        "frostbitespider" => 180.0,
        _ => 150.0,
    }
}

/// (health, damage per hit) of a creature kind.
fn creature_strength(folder: &str) -> (f32, f32) {
    match folder {
        "dragon" => (2500.0, 60.0),
        "bear" => (220.0, 22.0),
        "frostbitespider" => (70.0, 9.0),
        "draugr" => (90.0, 11.0),
        "skeever" => (25.0, 4.0),
        "wolf" | "canine" => (60.0, 8.0),
        _ => (150.0, 0.0),
    }
}

/// A texture set's diffuse (TX00), as written in the record.
fn texture_set_diffuse(recs: &mut Records, txst: u32) -> Option<String> {
    recs.get(txst).filter(|r| r.kind == "TXST").and_then(|r| r.zstring(b"TX00"))
}

/// The head of someone without a FaceGen head, as Skyrim assembles it: the race's default head
/// parts for their sex, replaced type by type by the person's own (PNAM), plus each part's extra
/// parts (a hairline under the hair). Returns (mesh, diffuse override, hair-like).
fn head_parts(recs: &mut Records, npc: u32, race: u32, female: bool) -> Vec<(String, Option<String>, bool)> {
    // Part type (0 misc, 1 face, 2 eyes, 3 hair, 4 beard, 5 scar, 6 brows) -> head part.
    let mut chosen: Vec<(u32, u32)> = Vec::new();
    let part_type = |recs: &mut Records, hp: u32| recs.get(hp).and_then(|r| r.form(b"PNAM")).unwrap_or(0);
    if let Some(r) = recs.get(race) {
        let (mut head_data, mut sex_female) = (false, false);
        let mut defaults = Vec::new();
        for (t, d) in &r.subs {
            match t {
                b"NAM0" => head_data = true,
                b"MNAM" if head_data => sex_female = false,
                b"FNAM" if head_data => sex_female = true,
                b"HEAD" if head_data && sex_female == female && d.len() >= 4 => defaults.push(u32::from_le_bytes(d[..4].try_into().unwrap())),
                _ => {}
            }
        }
        for hp in defaults {
            let k = part_type(recs, hp);
            if k == 0 || !chosen.iter().any(|(t, _)| *t == k) {
                chosen.push((k, hp));
            }
        }
    }
    let own: Vec<u32> = recs.get(npc).map(|n| n.all(b"PNAM").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).collect()).unwrap_or_default();
    for hp in own {
        let k = part_type(recs, hp);
        if k != 0 {
            chosen.retain(|(t, _)| *t != k);
        }
        chosen.push((k, hp));
    }
    // A face texture of their own (complexion, age).
    let face_set = recs.get(npc).and_then(|n| n.form(b"FTST"));
    let mut out = Vec::new();
    let mut seen = Vec::new();
    let mut stack: Vec<(u32, u32)> = chosen;
    while let Some((k, hp)) = stack.pop() {
        if seen.contains(&hp) || seen.len() > 32 {
            continue;
        }
        seen.push(hp);
        let Some(r) = recs.get(hp) else { continue };
        for d in r.all(b"HNAM") {
            if d.len() >= 4 {
                stack.push((k, u32::from_le_bytes(d[..4].try_into().unwrap())));
            }
        }
        let Some(model) = r.zstring(b"MODL") else { continue };
        let m = model.replace('\\', "/").to_ascii_lowercase();
        let mesh = if m.starts_with("meshes/") { m } else { format!("meshes/{m}") };
        let set = if k == 1 { face_set.or_else(|| r.form(b"TNAM")) } else { r.form(b"TNAM") };
        let texture = set.and_then(|s| texture_set_diffuse(recs, s));
        out.push((mesh, texture, k == 3 || k == 6));
    }
    out
}

/// Dev: an NPC's assembled head and colours.
pub fn head_test(db: &Connection, npc: u32) -> String {
    let Ok(mut recs) = Records::new(db) else { return "no records".into() };
    let Some(n) = recs.get(npc) else { return "no such NPC".into() };
    let race = n.form(b"RNAM").unwrap_or(0);
    let female = n.first(b"ACBS").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap()) & ACBS_FEMALE != 0).unwrap_or(false);
    let parts = head_parts(&mut recs, npc, race, female);
    let (skin, hair) = person_colours(&mut recs, &n);
    format!("skin {skin:06X} hair {hair:06X} parts {parts:#?}")
}

/// Skin tone (QNAM) and hair colour (HCLF -> CLFM CNAM, which Skyrim doubles), 0x00RRGGBB.
fn person_colours(recs: &mut Records, npc: &Record) -> (u32, u32) {
    let pack = |c: [f32; 3]| c.iter().fold(0u32, |a, v| (a << 8) | (v.clamp(0.0, 1.0) * 255.0).round() as u32);
    let skin = npc.first(b"QNAM").filter(|d| d.len() >= 12).map(|d| {
        pack([0, 1, 2].map(|k| f32::from_le_bytes(d[k * 4..k * 4 + 4].try_into().unwrap())))
    }).unwrap_or(0);
    let hair = npc.form(b"HCLF").and_then(|c| recs.get(c)).and_then(|c| c.first(b"CNAM").map(|d| d.to_vec())).filter(|d| d.len() >= 3).map(|d| {
        pack([d[0], d[1], d[2]].map(|v| v as f32 / 255.0 * 2.0))
    }).unwrap_or(0x5a4632); // no colour given: a plain brown
    (skin, hair)
}

fn facegen_path(recs: &Records, npc: u32) -> String {
    let (plugin, internal) = recs.origin(npc);
    format!("meshes/actors/character/facegendata/facegeom/{plugin}/{internal:08x}.nif")
}

// ---------------------------------------------------------------------------------------

struct Part {
    texture: Option<String>,
    alpha_cutoff: f32,
    flags: u32,
    bones: Vec<u32>,
    binds: Vec<nif::Mat>,
    vertices: Vec<u8>,
    indices: Vec<u16>,
}

/// Splits a shape into parts of at most MAX_BONES bones each.
fn shape_parts(shape: &nif::Shape, bone_index: &dyn Fn(&str) -> u32, root: &Path) -> Vec<Part> {
    let texture = shape.diffuse.as_deref().and_then(|t| texture_path(root, t));
    let alpha_cutoff = match (shape.alpha_test, shape.alpha_blend) {
        (Some(t), _) => (t as f32 / 255.0).max(0.05),
        (None, true) => 0.3,
        _ => 0.0,
    };
    // Skyrim tints skin (FaceGen faces and skin-tint bodies) with the person's skin tone, and
    // hair with their hair colour: the runtime does it per actor (see ActorOut::skin, ::hair).
    let tint = match shape.shader_type {
        4 | 5 => PART_TINT_SKIN,
        6 => PART_TINT_HAIR,
        _ => 0,
    };
    let flags = shape.double_sided as u32 | tint;
    let mut parts = Vec::new();
    let mut remaining: Vec<[u32; 3]> = shape.triangles.clone();
    while !remaining.is_empty() {
        let mut used: Vec<u8> = Vec::new(); // shape bone indices in this part
        let mut tris = Vec::new();
        let mut rest = Vec::new();
        for t in remaining {
            let mut need: Vec<u8> = Vec::new();
            for &v in &t {
                let vx = &shape.vertices[v as usize];
                for k in 0..4 {
                    if vx.weights[k] > 0.0 && !used.contains(&vx.bones[k]) && !need.contains(&vx.bones[k]) {
                        need.push(vx.bones[k]);
                    }
                }
            }
            if used.len() + need.len() <= MAX_BONES {
                used.extend(need);
                tris.push(t);
            } else {
                rest.push(t);
            }
        }
        if tris.is_empty() {
            break; // a triangle needing more bones than allowed: cannot happen with 4 weights
        }
        remaining = rest;
        // Vertices of this part, remapped.
        let mut remap: HashMap<u32, u16> = HashMap::new();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for t in &tris {
            for &v in t {
                let next = remap.len() as u16;
                let i = *remap.entry(v).or_insert_with(|| {
                    let vx = &shape.vertices[v as usize];
                    for c in vx.pos {
                        vertices.extend_from_slice(&c.to_be_bytes());
                    }
                    for c in vx.normal {
                        vertices.push((c * 127.0).round().clamp(-127.0, 127.0) as i8 as u8);
                    }
                    vertices.push(0);
                    for c in vx.uv {
                        vertices.extend_from_slice(&c.to_be_bytes());
                    }
                    // Weights as bytes summing to 255; indices into this part's bone list.
                    let sum: f32 = vx.weights.iter().map(|w| w.max(0.0)).sum::<f32>().max(1e-6);
                    let mut q = [0u8; 4];
                    let mut total = 0u32;
                    for k in 0..4 {
                        q[k] = ((vx.weights[k].max(0.0) / sum) * 255.0).floor() as u8;
                        total += q[k] as u32;
                    }
                    let big = (0..4).max_by(|&a, &b| vx.weights[a].total_cmp(&vx.weights[b])).unwrap();
                    q[big] = (q[big] as u32 + 255 - total) as u8;
                    vertices.extend_from_slice(&q);
                    for k in 0..4 {
                        let local = if q[k] > 0 { used.iter().position(|&b| b == vx.bones[k]).unwrap_or(0) } else { 0 };
                        vertices.push(local as u8);
                    }
                    next
                });
                indices.push(i);
            }
        }
        let bones = used.iter().map(|&b| bone_index(shape.bones.get(b as usize).map(|s| s.as_str()).unwrap_or(""))).collect();
        let binds = used.iter().map(|&b| shape.binds.get(b as usize).copied().unwrap_or(nif::IDENTITY)).collect();
        parts.push(Part { texture: texture.clone(), alpha_cutoff, flags, bones, binds, vertices, indices });
    }
    parts
}


pub const ANIMS: usize = 16;
// NPC animation slots.
const ANIM_IDLE: usize = 0;
const ANIM_WALK: usize = 1;
const ANIM_VAR_A: usize = 2;
const ANIM_VAR_B: usize = 3;
const ANIM_COMBAT_IDLE: usize = 4;
const ANIM_RUN: usize = 5;
const ANIM_ATTACK: usize = 6;
const ANIM_POWER: usize = 7;
const ANIM_STAGGER: usize = 8;
const ANIM_DEATH: usize = 9;
const ANIM_BLEEDOUT: usize = 10;
const ANIM_COWER: usize = 11;
const ANIM_DRAW: usize = 12;
const ANIM_BLOCK: usize = 13;
const ANIM_COMBAT_WALK: usize = 14;
const ANIM_SIT: usize = 15;
const JOB_JARL: u32 = 0x50920; // JobJarlFaction

pub const FLAG_WANDERS: u32 = 1;
pub const FLAG_FIGHTS: u32 = 2;
pub const FLAG_GUARD: u32 = 4;
pub const FLAG_CHILD: u32 = 8;
pub const FLAG_ESSENTIAL: u32 = 16;
pub const FLAG_FEMALE: u32 = 32;
pub const FLAG_SITS: u32 = 64;
pub const FLAG_HIDDEN: u32 = 128;
pub const FLAG_CREATURE: u32 = 256;
/// One of the race menu's preset characters (the player, as they might look).
pub const FLAG_CHARGEN: u32 = 512;
/// Attacks the player on sight (bandits, wild animals: Skyrim's aggression "aggressive" and up).
pub const FLAG_AGGRESSIVE: u32 = 1024;
/// Factions (by editor ID) that are the player's enemies on sight.
const HOSTILE_FACTIONS: [&str; 16] = [
    "bandit", "forsworn", "necromancer", "vampire", "warlock", "conjurer", "hagraven", "silverhand", "falmer", "draugr",
    "cultist", "outlaw", "riekling", "werewolf", "dragonpriest", "dremora",
];

const PART_WEAPON_DRAWN: u32 = 4;
/// Drawn with the actor's skin tone (overlaid) or hair colour (multiplied).
const PART_TINT_SKIN: u32 = 1 << 16;
const PART_TINT_HAIR: u32 = 1 << 17;
const PART_WEAPON_SHEATHED: u32 = 8;

struct AnimationOut {
    skeleton: u32,
    kind: u32,
    fps: f32,
    frames: Vec<Vec<hkx::Qs>>,
    /// Bones the clip moves, when it moves only some (an arms-only overlay).
    mask: Option<[u32; 4]>,
}

/// FNV-1a of the lowercase name: how named animations are looked up on the console.
pub fn name_hash(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.to_ascii_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn load_animation(game: &Game, path: &str, skeleton: &hkx::Skeleton, fps: f32) -> Result<Vec<Vec<hkx::Qs>>, String> {
    load_animation_masked(game, path, skeleton, fps).map(|(f, _)| f)
}

/// Frames, and the bones it moves when that is not all of them.
fn load_animation_masked(game: &Game, path: &str, skeleton: &hkx::Skeleton, fps: f32) -> Result<(Vec<Vec<hkx::Qs>>, Option<[u32; 4]>), String> {
    let data = game.read(path).ok_or_else(|| format!("{path} is not in the game's archives"))?;
    let pf = hkx::Packfile::parse(&data)?;
    let anim = hkx::animation(&pf)?;
    let count = ((anim.duration * fps).round() as usize).max(1) + 1;
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let t = (i as f32 / fps).min(anim.duration);
        let src_frame = if anim.duration > 0.0 { t / anim.duration * (anim.frames.saturating_sub(1)) as f32 } else { 0.0 };
        let tracks = anim.sample(src_frame);
        let mut pose = skeleton.pose.clone();
        for (k, q) in tracks.into_iter().enumerate() {
            if let Some(&b) = anim.track_bones.get(k) {
                if b < pose.len() {
                    pose[b] = q;
                }
            }
        }
        frames.push(pose);
    }
    let mut mask = [0u32; 4];
    let mut moved = 0;
    for &b in &anim.track_bones {
        if b < skeleton.bones.len() && b < 128 && mask[b / 32] & (1 << (b % 32)) == 0 {
            mask[b / 32] |= 1 << (b % 32);
            moved += 1;
        }
    }
    let partial = moved < skeleton.bones.len().min(128);
    Ok((frames, partial.then_some(mask)))
}

pub struct Stats {
    pub actors: usize,
    pub skipped: usize,
    pub parts: usize,
    pub textures: usize,
    pub fighters: usize,
    pub warnings: Vec<String>,
    /// Per packed actor, in file order: what the dialogue packer needs to know about them.
    pub people: Vec<Person>,
}

/// Who an actor is, for their dialogue.
#[derive(Clone)]
pub struct Person {
    pub reference: u32,
    pub base: u32,
    pub traits: u32,
    pub factions: u32,
    pub cell: Option<u32>,
    pub worldspace: Option<u32>,
    /// The weapon they carry (dropped when they fall).
    pub weapon: Option<u32>,
}

/// Which references to look at: a stretch of a worldspace, or one interior cell.
pub enum Area {
    World { world: i64, min: [f32; 2], max: [f32; 2] },
    Cell(i64),
}

struct ActorOut {
    pos: [f32; 3],
    heading: f32,
    scale: f32,
    skeleton: u32,
    first: u32,
    count: u32,
    anims: [u32; ANIMS],
    flags: u32,
    health: f32,
    damage: f32,
    reference: u32,
    base: u32,
    /// How far the body reaches from its feet (Creation units), for culling and picking.
    radius: f32,
    /// Skin tone and hair colour, 0x00RRGGBB (0: none).
    skin: u32,
    hair: u32,
}

/// Everything in an actors.bin.
struct Rig {
    skeletons: Vec<hkx::Skeleton>,
    animations: Vec<AnimationOut>,
    parts: Vec<Part>,
    part_refs: Vec<u32>,
    actors: Vec<ActorOut>,
    /// (skeleton, name hash, animation)
    named: Vec<(u32, u32, u32)>,
    /// Townsfolk's days: (actor, spot per hour or 255, spots: render position, radius, mode).
    days: Vec<(u32, [u8; 24], Vec<([f32; 3], f32, u32)>)>,
}

impl Rig {
    /// Loads `list` (slot, path, fps, plays once) for skeleton `s`; missing ones fall back to
    /// slot `fallback[slot]` (or the idle).
    fn load_set(&mut self, game: &Game, s: usize, list: &[(usize, String, f32, bool)], warnings: &mut Vec<String>) -> [u32; ANIMS] {
        let mut set = [u32::MAX; ANIMS];
        for (slot, path, fps, once) in list {
            if set[*slot] != u32::MAX {
                continue;
            }
            match load_animation(game, path, &self.skeletons[s], *fps) {
                Ok(frames) => {
                    set[*slot] = self.animations.len() as u32;
                    self.animations.push(AnimationOut { skeleton: s as u32, kind: *once as u32, fps: *fps, frames, mask: None });
                }
                Err(e) => warnings.push(e),
            }
        }
        set
    }

    /// A named clip for skeleton `s` (quests and creatures play these by name).
    fn load_named(&mut self, game: &Game, s: usize, name: &str, path: &str, fps: f32, once: bool, warnings: &mut Vec<String>) -> Option<u32> {
        let hash = name_hash(name);
        if let Some(&(_, _, a)) = self.named.iter().find(|(k, h, _)| *k == s as u32 && *h == hash) {
            return Some(a);
        }
        match load_animation_masked(game, path, &self.skeletons[s], fps) {
            Ok((frames, mask)) => {
                let a = self.animations.len() as u32;
                self.animations.push(AnimationOut { skeleton: s as u32, kind: once as u32, fps, frames, mask });
                self.named.push((s as u32, hash, a));
                Some(a)
            }
            Err(e) => {
                warnings.push(e);
                None
            }
        }
    }
}

/// Parts of a skinned mesh. Shapes whose body slots are all in `covered` (worn armour) are
/// left out, and with `no_hair` so are hair and brows (under a helmet).
fn mesh_parts(game: &Game, root: &Path, file: &str, skeleton: &hkx::Skeleton, no_hair: bool, covered: u32, warnings: &mut Vec<String>) -> Vec<Part> {
    mesh_parts_textured(game, root, file, None, skeleton, no_hair, covered, warnings)
}

/// `texture`: a diffuse that replaces the file's own (a head part's texture set).
#[allow(clippy::too_many_arguments)]
fn mesh_parts_textured(game: &Game, root: &Path, file: &str, texture: Option<&str>, skeleton: &hkx::Skeleton, no_hair: bool, covered: u32, warnings: &mut Vec<String>) -> Vec<Part> {
    let pelvis = skeleton.bones.iter().position(|b| b == "NPC Pelvis [Pelv]").unwrap_or(0) as u32;
    let bone_index = |name: &str| skeleton.bones.iter().position(|b| b.eq_ignore_ascii_case(name)).map(|i| i as u32).unwrap_or(pelvis);
    let mut out = Vec::new();
    match game.read(file).ok_or_else(|| format!("{file} missing")).and_then(|d| nif::Nif::parse(&d).and_then(|n| n.shapes())) {
        Ok(shapes) => {
            for shape in shapes.iter().filter(|s| !s.bones.is_empty()) {
                let lower = shape.name.to_ascii_lowercase();
                if no_hair && (lower.contains("hair") || lower.contains("brow")) && !lower.contains("line") {
                    continue;
                }
                if covered != 0 && shape.slots != 0 && shape.slots & !covered == 0 {
                    continue;
                }
                // A head part whose texture is missing would be drawn blank white: leave it out.
                let head_part = file.contains("/character assets/");
                let textured = texture.or(shape.diffuse.as_deref()).and_then(|t| texture_path(root, t)).is_some();
                if head_part && !textured {
                    continue;
                }
                if let Some(t) = texture.filter(|t| texture_path(root, t).is_some()) {
                    let mut shape = shape.clone();
                    shape.diffuse = Some(t.to_string());
                    out.extend(shape_parts(&shape, &bone_index, root));
                    continue;
                }
                out.extend(shape_parts(shape, &bone_index, root));
            }
        }
        Err(e) => warnings.push(e),
    }
    out
}

/// A rigid model (a weapon) as skinned parts bound to one bone. `blade_flags` and
/// `sheath_flags` mark the blade and the scabbard (shapes named "Scb"); `blade_bone` holds the
/// blade, `sheath_bone` the scabbard (None leaves the scabbard out).
fn weapon_parts(game: &Game, root: &Path, file: &str, blade_bone: u32, blade_flags: u32, sheath_bone: Option<u32>, warnings: &mut Vec<String>) -> Vec<Part> {
    let shapes = match game.read(file).ok_or_else(|| format!("{file} missing")).and_then(|d| nif::Nif::parse(&d).and_then(|n| n.shapes())) {
        Ok(s) => s,
        Err(e) => {
            warnings.push(e);
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for mut shape in shapes {
        let lower = shape.name.to_ascii_lowercase();
        if lower.contains("blood") || shape.diffuse.is_none() {
            continue;
        }
        let sheath = lower == "scb" || lower.starts_with("scb");
        let (bone, flags) = match (sheath, sheath_bone) {
            (true, Some(b)) => (b, 0),
            (true, None) => continue,
            (false, _) => (blade_bone, blade_flags),
        };
        shape.bones = vec!["weapon".into()];
        shape.binds = vec![shape.world];
        for v in shape.vertices.iter_mut() {
            v.weights = [1.0, 0.0, 0.0, 0.0];
            v.bones = [0; 4];
        }
        for mut p in shape_parts(&shape, &|_| bone, root) {
            p.flags |= flags;
            out.push(p);
        }
    }
    out
}

fn named_bones(sk: &hkx::Skeleton) -> [u32; 8] {
    let find = |n: &str| sk.bones.iter().position(|b| b.eq_ignore_ascii_case(n)).map_or(u32::MAX, |i| i as u32);
    [
        find("Weapon"),
        find("WeaponSword"),
        find("NPC L MagicNode [LMag]"),
        find("Camera1st [Cam1]"),
        find("NPC Head [Head]"),
        find("NPC Spine2 [Spn2]"),
        find("NPC R Hand [RHnd]"),
        find("NPC L Hand [LHnd]"),
    ]
}

/// The bones a body falls by when killed (Skyrim's ragdoll, simplified): pelvis, spine, head,
/// and each arm and leg in three. 0xFFFFFFFF when missing (creatures).
pub const RAGDOLL_BONES: [&str; 15] = [
    "NPC Pelvis [Pelv]", "NPC Spine2 [Spn2]", "NPC Head [Head]",
    "NPC L UpperArm [LUar]", "NPC L Forearm [LLar]", "NPC L Hand [LHnd]",
    "NPC R UpperArm [RUar]", "NPC R Forearm [RLar]", "NPC R Hand [RHnd]",
    "NPC L Thigh [LThg]", "NPC L Calf [LClf]", "NPC L Foot [Lft ]",
    "NPC R Thigh [RThg]", "NPC R Calf [RClf]", "NPC R Foot [Rft ]",
];

fn ragdoll_bones(sk: &hkx::Skeleton) -> [u32; 15] {
    RAGDOLL_BONES.map(|n| sk.bones.iter().position(|b| b.eq_ignore_ascii_case(n)).map_or(u32::MAX, |i| i as u32))
}

/// Left- and right-arm bones: everything below each clavicle.
fn arm_flags(sk: &hkx::Skeleton) -> Vec<u32> {
    let mut flags = vec![0u32; sk.bones.len()];
    for i in 0..sk.bones.len() {
        let n = &sk.bones[i];
        let mut f = if n == "NPC L Clavicle [LClv]" { 1 } else if n == "NPC R Clavicle [RClv]" { 2 } else { 0 };
        let p = sk.parents[i];
        if f == 0 && p >= 0 && (p as usize) < i {
            f = flags[p as usize];
        }
        flags[i] = f;
    }
    flags
}

fn write_rig(out_path: &Path, root: &Path, rig: &Rig, warnings: &mut Vec<String>) -> Result<usize, String> {
    // Textures used by the parts.
    let mut texture_list: Vec<(String, bool)> = Vec::new();
    let mut texture_of: HashMap<(String, bool), u32> = HashMap::new();
    for p in &rig.parts {
        if let Some(t) = &p.texture {
            let key = (t.clone(), p.alpha_cutoff > 0.0);
            if !texture_of.contains_key(&key) {
                texture_of.insert(key.clone(), texture_list.len() as u32);
                texture_list.push(key);
            }
        }
    }
    let mut out = BufWriter::new(File::create(out_path).map_err(|e| format!("{}: {e}", out_path.display()))?);
    let w = |out: &mut BufWriter<File>, b: &[u8]| out.write_all(b).map_err(|e| e.to_string());
    let vertex_bytes: usize = rig.parts.iter().map(|p| p.vertices.len()).sum();
    let index_chunk = |p: &Part| (p.indices.len() * 2).div_ceil(32) * 32;
    let index_bytes: usize = rig.parts.iter().map(index_chunk).sum();
    let mut header = Vec::with_capacity(64);
    header.extend_from_slice(b"MCWA");
    for v in [4, rig.skeletons.len(), rig.animations.len(), texture_list.len(), rig.parts.len(), rig.actors.len(), rig.part_refs.len(), vertex_bytes, index_bytes, rig.named.len()] {
        header.extend_from_slice(&(v as u32).to_be_bytes());
    }
    header.resize(64, 0);
    w(&mut out, &header)?;

    for sk in &rig.skeletons {
        w(&mut out, &(sk.bones.len() as u32).to_be_bytes())?;
        for v in named_bones(sk).iter().chain(ragdoll_bones(sk).iter()) {
            w(&mut out, &v.to_be_bytes())?;
        }
        let arms = arm_flags(sk);
        for (i, q) in sk.pose.iter().enumerate() {
            w(&mut out, &(sk.parents[i] as i32).to_be_bytes())?;
            for v in q.t.iter().chain(q.r.iter()).chain(std::iter::once(&q.s)) {
                w(&mut out, &v.to_be_bytes())?;
            }
            w(&mut out, &arms[i].to_be_bytes())?;
        }
    }
    for a in &rig.animations {
        let bones = a.frames.first().map_or(0, |f| f.len());
        for v in [a.skeleton, a.kind, a.frames.len() as u32] {
            w(&mut out, &v.to_be_bytes())?;
        }
        w(&mut out, &a.fps.to_be_bytes())?;
        w(&mut out, &(bones as u32).to_be_bytes())?;
        w(&mut out, &(a.mask.is_some() as u32).to_be_bytes())?;
        for v in a.mask.unwrap_or([u32::MAX; 4]) {
            w(&mut out, &v.to_be_bytes())?;
        }
        for f in &a.frames {
            for q in f {
                for c in q.r {
                    w(&mut out, &((c.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_be_bytes())?;
                }
                for c in q.t {
                    w(&mut out, &c.to_be_bytes())?;
                }
            }
        }
    }
    for (rel, alpha) in &texture_list {
        let tex = textures::load_object_texture(&root.join(rel), TEXTURE_SIZE, *alpha).unwrap_or_else(|e| {
            warnings.push(e);
            let fmt = if *alpha { texpresso::Format::Bc3 } else { texpresso::Format::Bc1 };
            let mut b = vec![0u8; fmt.compressed_size(4, 4)];
            fmt.compress(&[150u8, 130, 115, 255].repeat(16), 4, 4, texpresso::Params::default(), &mut b);
            textures::ObjectTexture { alpha: *alpha, width: 4, height: 4, levels: vec![b] }
        });
        textures::write_texture_entry(&mut out, &tex).map_err(|e| e.to_string())?;
    }
    let (mut voff, mut ioff) = (0u32, 0u32);
    for p in &rig.parts {
        let tex = p.texture.as_ref().map_or(u32::MAX, |t| texture_of[&(t.clone(), p.alpha_cutoff > 0.0)]);
        w(&mut out, &tex.to_be_bytes())?;
        w(&mut out, &p.alpha_cutoff.to_be_bytes())?;
        for v in [p.flags, p.bones.len() as u32, voff, (p.vertices.len() / 32) as u32, ioff, p.indices.len() as u32] {
            w(&mut out, &v.to_be_bytes())?;
        }
        for (b, m) in p.bones.iter().zip(&p.binds) {
            w(&mut out, &b.to_be_bytes())?;
            for row in m.iter().take(3) {
                for v in row {
                    w(&mut out, &v.to_be_bytes())?;
                }
            }
        }
        voff += p.vertices.len() as u32;
        ioff += index_chunk(p) as u32;
    }
    for a in &rig.actors {
        let mut rec = Vec::with_capacity(128);
        for v in a.pos.iter().chain([a.heading, a.scale].iter()) {
            rec.extend_from_slice(&v.to_be_bytes());
        }
        for v in [a.skeleton, a.first, a.count].iter().chain(a.anims.iter()).chain([a.flags].iter()) {
            rec.extend_from_slice(&v.to_be_bytes());
        }
        rec.extend_from_slice(&a.health.to_be_bytes());
        rec.extend_from_slice(&a.damage.to_be_bytes());
        rec.extend_from_slice(&a.reference.to_be_bytes());
        rec.extend_from_slice(&a.base.to_be_bytes());
        rec.extend_from_slice(&a.radius.to_be_bytes());
        rec.extend_from_slice(&a.skin.to_be_bytes());
        rec.extend_from_slice(&a.hair.to_be_bytes());
        rec.resize(128, 0);
        w(&mut out, &rec)?;
    }
    for r in &rig.part_refs {
        w(&mut out, &r.to_be_bytes())?;
    }
    for (sk, hash, anim) in &rig.named {
        for v in [*sk, *hash, *anim] {
            w(&mut out, &v.to_be_bytes())?;
        }
    }
    for p in &rig.parts {
        w(&mut out, &p.vertices)?;
    }
    for p in &rig.parts {
        let mut chunk = Vec::with_capacity(index_chunk(p));
        for i in &p.indices {
            chunk.extend_from_slice(&i.to_be_bytes());
        }
        chunk.resize(index_chunk(p), 0);
        w(&mut out, &chunk)?;
    }
    // Townsfolk's days (optional): "MCWS", count, then per person: actor u32, 24 hour bytes
    // (spot, 255 elsewhere), spot count u32, spots (x, y, z, radius f32, mode u32).
    if !rig.days.is_empty() {
        w(&mut out, b"MCWS")?;
        w(&mut out, &(rig.days.len() as u32).to_be_bytes())?;
        for (actor, hours, spots) in &rig.days {
            w(&mut out, &actor.to_be_bytes())?;
            w(&mut out, hours)?;
            w(&mut out, &(spots.len() as u32).to_be_bytes())?;
            for (p, r, m) in spots {
                for v in p.iter().chain(std::iter::once(r)) {
                    w(&mut out, &v.to_be_bytes())?;
                }
                w(&mut out, &m.to_be_bytes())?;
            }
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(texture_list.len())
}

fn load_skeletons(game: &Game, files: &[&str]) -> Result<Vec<hkx::Skeleton>, String> {
    let mut out = Vec::new();
    for path in files {
        let data = game.read(path).ok_or_else(|| format!("{path} is not in the game's archives"))?;
        let pf = hkx::Packfile::parse(&data)?;
        out.push(hkx::skeleton(&pf)?);
    }
    Ok(out)
}

const SKELETON_MALE: &str = "meshes/actors/character/character assets/skeleton.hkx";
const SKELETON_FEMALE: &str = "meshes/actors/character/character assets female/skeleton_female.hkx";

/// A one-handed weapon an NPC carries (inventory or levelled list): (model, sheath bone name,
/// damage).
fn carried_weapon(recs: &mut Records, npc: &Record, seed: u32) -> Option<(String, &'static str, f32, u32)> {
    for d in npc.all(b"CNTO") {
        if d.len() < 4 {
            continue;
        }
        let mut id = u32::from_le_bytes(d[..4].try_into().unwrap());
        for step in 0..8 {
            let Some(r) = recs.get(id) else { break };
            match r.kind.as_str() {
                "LVLI" => match pick_levelled(&r, seed.wrapping_add(id).wrapping_add(step)) {
                    Some(n) => id = n,
                    None => break,
                },
                "WEAP" => {
                    let kind = r.first(b"DNAM").and_then(|d| d.first().copied()).unwrap_or(0);
                    let sheath = match kind {
                        1 => "WeaponSword",
                        2 => "WeaponDagger",
                        3 => "WeaponAxe",
                        4 => "WeaponMace",
                        _ => break,
                    };
                    let damage = r.first(b"DATA").filter(|d| d.len() >= 10).map(|d| u16::from_le_bytes([d[8], d[9]]) as f32).unwrap_or(7.0);
                    if let Some(m) = r.zstring(b"MODL") {
                        return Some((mesh_path(&m), sheath, damage.max(4.0), id));
                    }
                    break;
                }
                _ => break,
            }
        }
    }
    None
}

/// Where the Jarl sits: the nearest throne in the area (its furniture marker when the mesh has
/// one), as a Creation-unit position and heading.
fn throne_seat(db: &Connection, recs: &mut Records, game: &Game, area: &Area, near: [f32; 3]) -> Option<([f32; 3], f32)> {
    let (cond, params): (&str, Vec<rusqlite::types::Value>) = match area {
        Area::World { world, min, max } => (
            "r.worldspace_id = ?1 AND r.pos_x BETWEEN ?2 AND ?3 AND r.pos_y BETWEEN ?4 AND ?5",
            vec![(*world).into(), (min[0] as f64).into(), (max[0] as f64).into(), (min[1] as f64).into(), (max[1] as f64).into()],
        ),
        Area::Cell(c) => ("r.cell_id = ?1", vec![(*c).into()]),
    };
    let sql = format!(
        "SELECT r.pos_x, r.pos_y, r.pos_z, r.rot_z, r.base_form_id FROM \"references\" r JOIN records b ON b.form_id = r.base_form_id \
         AND b.record_type = 'FURN' WHERE {cond}"
    );
    let mut stmt = db.prepare(&sql).ok()?;
    let rows: Vec<([f32; 3], f32, u32)> = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok(([r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32, r.get::<_, f64>(2)? as f32], r.get::<_, f64>(3)? as f32, r.get::<_, i64>(4)? as u32))
        })
        .ok()?
        .filter_map(Result::ok)
        .collect();
    let mut best: Option<([f32; 3], f32, u32, f32)> = None;
    for (p, rot, base) in rows {
        let throne = recs.get(base).and_then(|r| r.zstring(b"EDID")).is_some_and(|e| {
            let e = e.to_ascii_lowercase();
            e.contains("throne") || e.contains("jarlchair")
        });
        if !throne {
            continue;
        }
        let d = ((p[0] - near[0]).powi(2) + (p[1] - near[1]).powi(2)).sqrt();
        if d < 4000.0 && best.map_or(true, |b| d < b.3) {
            best = Some((p, rot, base, d));
        }
    }
    let (p, rot, base, _) = best?;
    // The sitting spot and facing from the throne's furniture marker.
    let marker = recs
        .get(base)
        .and_then(|r| r.zstring(b"MODL"))
        .and_then(|m| game.read(&mesh_path(&m)))
        .and_then(|d| nif::Nif::parse(&d).ok().map(|n| n.furniture_markers()))
        .and_then(|m| m.into_iter().next());
    let (off, h) = marker.unwrap_or(([0.0; 3], 0.0));
    // Skyrim's rotations are clockwise about z (Creation units: x east, y north).
    let (c, s) = (rot.cos(), rot.sin());
    let pos = [p[0] + off[0] * c + off[1] * s, p[1] - off[0] * s + off[1] * c, p[2] + off[2]];
    Some((pos, rot + h))
}

fn npc_factions(recs: &mut Records, npc: &Record) -> Vec<u32> {
    npc.all(b"SNAM")
        .filter(|d| d.len() >= 5 && (d[4] as i8) >= 0)
        .map(|d| u32::from_le_bytes(d[..4].try_into().unwrap()))
        .collect::<Vec<_>>()
        .into_iter()
        .filter(|f| recs.get(*f).is_some())
        .collect()
}

/// What a quest needs of an area's people beyond what Skyrim places there.
#[derive(Default)]
pub struct QuestNeeds {
    /// References packed even though they start disabled (shown by the quest).
    pub references: std::collections::HashSet<u32>,
    /// Named clips: (skeleton kind: "human" or a creature folder such as "dragon", name, path
    /// under meshes/actors/<kind>/animations/ or a full path, fps, plays once).
    pub animations: Vec<(String, String, String, f32, bool)>,
    /// People a quest adds: (reference id, NPC base, Creation position, heading), hidden until shown.
    pub new_people: Vec<(u32, u32, [f32; 3], f32)>,
    /// The race menu's preset characters (see schedules::presets), dressed in `chargen_worn`.
    pub chargen: Vec<crate::schedules::Preset>,
    pub chargen_worn: Vec<u32>,
    /// The player's third-person body (round 22): besides the preset in its clothes, the
    /// naked body's pieces (reference 0xFE000000 | body slots) and the head with its hair
    /// (0xFC000001) and without (0xFC000002, under a helmet), hidden, for the runtime to put
    /// together around the armour the player wears (see write_armour_pieces).
    pub chargen_split: bool,
}

/// The head's meshes: (file, hide hair, slots to hide, texture). Its FaceGen head if it has
/// one, otherwise built from the race's and the person's head parts.
fn head_files(recs: &mut Records, game: &Game, base: u32, id: u32, look: &Look, hide_hair: bool, covered: u32) -> Vec<(String, bool, u32, Option<String>)> {
    let mut files: Vec<(String, bool, u32, Option<String>)> = Vec::new();
    let face = look.face.map(|f| facegen_path(recs, f)).filter(|p| game.has(p));
    match face {
        Some(f) => files.push((f, hide_hair, covered, None)),
        None => {
            // No FaceGen head (the race menu's presets, people made from templates): build
            // the head the way Skyrim does, from the race's head parts and the person's own
            // (face, eyes, mouth, hair, brows, beard), each with its texture set.
            let traits_id = source_npc(recs, base, id, USE_TRAITS).unwrap_or(base);
            let parts = head_parts(recs, traits_id, look.race, look.female);
            let mut any = false;
            for (mesh, texture, hair) in parts {
                if game.has(&mesh) {
                    files.push((mesh, hair && hide_hair, if hair { covered } else { 0 }, texture));
                    any = true;
                }
            }
            if !any {
                let race = recs.get(look.race).and_then(|r| r.zstring(b"EDID")).unwrap_or_default().to_ascii_lowercase();
                let kind = if race.contains("khajiit") { "khajiit" } else if race.contains("argonian") { "argonian" } else { "" };
                let head = format!("meshes/actors/character/character assets/{}head{kind}.nif", if look.female { "female" } else { "male" });
                if game.has(&head) {
                    files.push((head, hide_hair, covered, None));
                }
            }
        }
    }
    files
}

pub fn write_actors(out_path: &Path, root: &Path, db: &Connection, game: &Game, area: &Area, needs: &QuestNeeds, town: &crate::schedules::Townsfolk) -> Result<Stats, String> {
    let mut recs = Records::new(db)?;
    let mut warnings = Vec::new();

    // Placed NPCs.
    let select = "SELECT r.id, r.base_form_id, r.pos_x, r.pos_y, r.pos_z, r.rot_z, r.scale, r.header_flags, r.enable_parent_id, \
                  r.enable_parent_flags, r.cell_id FROM \"references\" r JOIN records b ON b.form_id = r.base_form_id \
                  AND b.record_type IN ('NPC_', 'LVLN') ";
    let (sql, params): (String, Vec<rusqlite::types::Value>) = match area {
        Area::World { world, min, max } => (
            format!("{select} WHERE r.worldspace_id = ?1 AND r.pos_x BETWEEN ?2 AND ?3 AND r.pos_y BETWEEN ?4 AND ?5"),
            vec![(*world).into(), (min[0] as f64).into(), (max[0] as f64).into(), (min[1] as f64).into(), (max[1] as f64).into()],
        ),
        Area::Cell(cell) => (format!("{select} WHERE r.cell_id = ?1"), vec![(*cell).into()]),
    };
    let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(u32, u32, [f32; 3], f32, f32, u32, Option<u32>, u32, Option<u32>)> = stmt
        .query_map(rusqlite::params_from_iter(params), |r| {
            Ok((
                r.get::<_, i64>(0)? as u32,
                r.get::<_, i64>(1)? as u32,
                [r.get::<_, f64>(2)? as f32, r.get::<_, f64>(3)? as f32, r.get::<_, f64>(4)? as f32],
                r.get::<_, f64>(5)? as f32,
                r.get::<_, f64>(6)? as f32,
                r.get::<_, i64>(7)? as u32,
                r.get::<_, Option<i64>>(8)?.map(|v| v as u32),
                r.get::<_, Option<i64>>(9)?.unwrap_or(0) as u32,
                r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
            ))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let mut rows = rows;
    // People the quests bring (Tullius, Ulfric, the headsman...): they start hidden.
    for &(id, base, pos, rot) in &needs.new_people {
        rows.push((id, base, pos, rot, 1.0, INITIALLY_DISABLED_FLAG, None, 0, None));
    }
    // The race menu's presets: hidden until the menu shows one.
    let chargen_at = needs.new_people.first().map(|p| p.2).unwrap_or([0.0; 3]);
    for c in &needs.chargen {
        rows.push((c.0, c.1, chargen_at, 0.0, 1.0, INITIALLY_DISABLED_FLAG, None, 0, None));
    }
    // Townsfolk who live elsewhere but spend part of their day here (the market, the inn).
    for &(id, base, pos, rot) in &town.visitors {
        if !rows.iter().any(|r| r.0 == id) {
            rows.push((id, base, pos, rot, 1.0, 0, None, 0, None));
        }
    }
    let mut resolver = crate::objects::EnableResolver::new(db);

    let mut rig = Rig { skeletons: load_skeletons(game, &[SKELETON_MALE, SKELETON_FEMALE])?, animations: Vec::new(), parts: Vec::new(), part_refs: Vec::new(), actors: Vec::new(), named: Vec::new(), days: Vec::new() };
    let mut anim_sets = vec![[u32::MAX; ANIMS]; 2];
    // Creatures: their skeleton (by folder: "bear", "dragon"...), loaded when first met.
    let mut creature_skeletons: HashMap<String, Option<usize>> = HashMap::new();
    for (s, sex) in ["male", "female"].iter().enumerate() {
        let a = |n: &str| format!("meshes/actors/character/animations/{n}.hkx");
        let x = |n: &str| format!("meshes/actors/character/animations/{sex}/{n}.hkx");
        let list = [
            (ANIM_IDLE, x("mt_idle"), 15.0, false),
            (ANIM_WALK, x("mt_walkforward"), 30.0, false),
            (ANIM_VAR_A, x("mt_idlelookinga"), 15.0, false),
            (ANIM_VAR_B, a("mt_idle_a_arms_crossedloop"), 15.0, false),
            (ANIM_COMBAT_IDLE, a("1hm_idle"), 15.0, false),
            (ANIM_RUN, x("mt_runforward"), 30.0, false),
            (ANIM_RUN, a("1hm_runforward"), 30.0, false),
            (ANIM_ATTACK, a("1hm_attackright"), 30.0, true),
            (ANIM_POWER, a("1hm_attackpower"), 30.0, true),
            (ANIM_STAGGER, a("1hm_staggerbackmedium"), 30.0, true),
            (ANIM_DEATH, a("deathanimationa"), 30.0, true),
            (ANIM_BLEEDOUT, a("bleedout_idle"), 15.0, false),
            (ANIM_COWER, a("idlecoweridle"), 15.0, false),
            (ANIM_DRAW, a("1hm_equip"), 30.0, true),
            (ANIM_BLOCK, a("1hm_blockidle"), 15.0, false),
            (ANIM_COMBAT_WALK, a("1hm_walkforward"), 30.0, false),
            (ANIM_SIT, a("special_jarlchairidlewr"), 15.0, false),
            (ANIM_SIT, x("chair_idlebasevar1"), 15.0, false),
        ];
        anim_sets[s] = rig.load_set(game, s, &list, &mut warnings);
        let set = &mut anim_sets[s];
        if set[ANIM_IDLE] == u32::MAX || set[ANIM_WALK] == u32::MAX {
            return Err("Skyrim's idle and walk animations could not be read".into());
        }
        let fallback = [ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_WALK, ANIM_IDLE, ANIM_ATTACK, ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_IDLE, ANIM_COMBAT_IDLE, ANIM_WALK, ANIM_IDLE];
        for slot in 0..ANIMS {
            if set[slot] == u32::MAX {
                set[slot] = set[fallback[slot]];
            }
            if set[slot] == u32::MAX {
                set[slot] = set[ANIM_IDLE];
            }
        }
    }

    let mut part_cache: HashMap<(String, bool, usize), Vec<u32>> = HashMap::new();
    let mut weapon_cache: HashMap<(String, usize), Vec<u32>> = HashMap::new();
    let mut people = Vec::new();
    let mut skipped = 0;
    let mut fighters = 0;
    for (id, base, pos, rot_z, scale, flags, parent, parent_flags, cell) in rows {
        if rig.actors.len() >= MAX_ACTORS {
            break;
        }
        if flags & 0x20 != 0 {
            continue;
        }
        // "Starts dead" (0x200): corpses laid out as scenery (the skeletons in Helgen Keep's
        // cells). Packed as people they stood up and fought; they are left out.
        if flags & 0x200 != 0 {
            continue;
        }
        let quest_shown = needs.references.contains(&id) || needs.chargen.iter().any(|c| c.0 == id);
        if resolver.enabled(id, flags, parent, parent_flags) != Some(true) && !quest_shown {
            continue;
        }
        let hidden = quest_shown && resolver.enabled(id, flags, parent, parent_flags) != Some(true);
        if let Some(c) = resolve_creature(&mut recs, game, base, id) {
            // A creature: its own skeleton and clips.
            let sk = match creature_skeletons.get(&c.folder) {
                Some(s) => *s,
                None => {
                    let loaded = load_skeletons(game, &[c.skeleton.as_str()]).ok().map(|mut v| {
                        rig.skeletons.push(v.remove(0));
                        rig.skeletons.len() - 1
                    });
                    if let Some(si) = loaded {
                        let list: Vec<(usize, String, f32, bool)> = creature_anims(&c.folder)
                            .iter()
                            .enumerate()
                            .map(|(slot, (n, once))| (slot, format!("meshes/actors/{}/animations/{n}.hkx", c.folder), 30.0, *once))
                            .collect();
                        let mut set = rig.load_set(game, si, &list, &mut warnings);
                        for slot in 0..ANIMS {
                            if set[slot] == u32::MAX {
                                set[slot] = set[ANIM_IDLE];
                            }
                        }
                        while anim_sets.len() <= si {
                            anim_sets.push([u32::MAX; ANIMS]);
                        }
                        anim_sets[si] = set;
                    } else {
                        warnings.push(format!("{}: no skeleton", c.skeleton));
                    }
                    creature_skeletons.insert(c.folder.clone(), loaded);
                    loaded
                }
            };
            let Some(sk) = sk.filter(|&s| anim_sets[s][ANIM_IDLE] != u32::MAX) else {
                skipped += 1;
                continue;
            };
            let first = rig.part_refs.len() as u32;
            for file in &c.models {
                let key = (format!("{file}|0"), false, sk);
                if !part_cache.contains_key(&key) {
                    let parts = mesh_parts(game, root, file, &rig.skeletons[sk], false, 0, &mut warnings);
                    let list = (rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32).collect();
                    rig.parts.extend(parts);
                    part_cache.insert(key.clone(), list);
                }
                rig.part_refs.extend_from_slice(&part_cache[&key]);
            }
            if rig.part_refs.len() as u32 == first {
                skipped += 1;
                continue;
            }
            let (health, damage) = creature_strength(&c.folder);
            let mut actor_flags = FLAG_CREATURE | if damage > 0.0 { FLAG_FIGHTS } else { 0 } | if c.wanders { FLAG_WANDERS } else { 0 };
            if hidden {
                actor_flags |= FLAG_HIDDEN;
            }
            if c.essential {
                actor_flags |= FLAG_ESSENTIAL;
            }
            if c.aggression >= 1 || matches!(c.folder.as_str(), "bear" | "frostbitespider" | "draugr" | "skeever") {
                actor_flags |= FLAG_AGGRESSIVE;
            }
            // Which creature (bits 12..15), for its sounds: 1 dragon, 2 bear, 3 spider, 4 wolf, 5 horse.
            let kind = match c.folder.as_str() {
                "dragon" => 1,
                "bear" => 2,
                "frostbitespider" => 3,
                "wolf" | "canine" => 4,
                "horse" => 5,
                "draugr" => 6,
                "skeever" => 7,
                _ => 0,
            };
            actor_flags |= kind << 12;
            if damage > 0.0 {
                fighters += 1;
            }
            let at = shared::coordinates::creation_to_runtime_vector(pos).map(|v| v / UNIT_SCALE);
            let sc = (if scale > 0.0 { scale } else { 1.0 }) * c.height / UNIT_SCALE;
            let count = rig.part_refs.len() as u32 - first;
            rig.actors.push(ActorOut { pos: at, heading: rot_z, scale: sc, skeleton: sk as u32, first, count, anims: anim_sets[sk], flags: actor_flags, health, damage, reference: id, base, radius: creature_radius(&c.folder), skin: 0, hair: 0 });
            let worldspace = match area {
                Area::World { world, .. } => Some(*world as u32),
                Area::Cell(_) => None,
            };
            people.push(Person { reference: id, base, traits: base, factions: base, cell, worldspace, weapon: None });
            continue;
        }
        let preset = needs.chargen.iter().find(|c| c.0 == id);
        let Some(look) = resolve_look(&mut recs, game, base, id, if preset.is_some() { &needs.chargen_worn } else { &[] }) else {
            skipped += 1;
            continue;
        };
        let sk = look.female as usize;
        let hide_hair = look.covered & SLOT_HAIR != 0;
        // (file, hide hair, slots to hide): the naked body hides what armour covers; a full
        // helmet hides the face.
        let mut files: Vec<(String, bool, u32, Option<String>)> =
            look.models.iter().map(|(p, s)| (p.clone(), false, if s & SKIN_MARK != 0 { look.covered } else { 0 }, None)).collect();
        // The face is always there: a helmet covers the hair, but a face left out showed an
        // empty helmet (people "without eyes"); a closed helmet hides the face anyway.
        let _ = SLOT_HEAD;
        files.extend(head_files(&mut recs, game, base, id, &look, hide_hair, look.covered));
        let _ = preset;
        let first = rig.part_refs.len() as u32;
        for (file, no_hair, cover, texture) in files {
            let key = (format!("{file}|{cover:x}|{}", texture.as_deref().unwrap_or("")), no_hair, sk);
            if !part_cache.contains_key(&key) {
                let parts = mesh_parts_textured(game, root, &file, texture.as_deref(), &rig.skeletons[sk], no_hair, cover, &mut warnings);
                let list = (rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32).collect();
                rig.parts.extend(parts);
                part_cache.insert(key.clone(), list);
            }
            rig.part_refs.extend_from_slice(&part_cache[&key]);
        }
        if rig.part_refs.len() as u32 == first {
            skipped += 1;
            continue;
        }

        // Who they are: sex, child, essential, guard; their weapon if they carry one.
        let traits_id = source_npc(&mut recs, base, id, USE_TRAITS).unwrap_or(base);
        let factions_id = source_npc(&mut recs, base, id, 0x04).unwrap_or(traits_id);
        let inv_id = source_npc(&mut recs, base, id, USE_INVENTORY).unwrap_or(traits_id);
        let traits = recs.get(traits_id);
        let (skin, hair) = traits.as_ref().map(|t| person_colours(&mut recs, t)).unwrap_or((0, 0));
        let acbs = traits.as_ref().and_then(|t| t.first(b"ACBS").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap()))).unwrap_or(0);
        let race = recs.get(look.race);
        let child = race.as_ref().and_then(|r| r.first(b"DATA").filter(|d| d.len() >= 36).map(|d| u32::from_le_bytes(d[32..36].try_into().unwrap()) & 0x4 != 0)).unwrap_or(false);
        let factions = recs.get(factions_id).map(|n| npc_factions(&mut recs, &n)).unwrap_or_default();
        let guard = factions.iter().any(|f| recs.get(*f).and_then(|r| r.zstring(b"EDID")).map(|e| e.to_ascii_lowercase().contains("guard")).unwrap_or(false));
        let mut actor_flags = if preset.is_some() { FLAG_CHARGEN | FLAG_HIDDEN } else { FLAG_WANDERS };
        if hidden {
            actor_flags |= FLAG_HIDDEN;
        }
        if look.female {
            actor_flags |= FLAG_FEMALE;
        }
        if child {
            actor_flags |= FLAG_CHILD;
        }
        if acbs & (0x2 | 0x800) != 0 {
            actor_flags |= FLAG_ESSENTIAL;
        }
        if guard {
            actor_flags |= FLAG_GUARD;
        }
        // Aggression (AIDT's first byte): 1 aggressive, 2 very, 3 frenzied.
        let aggression = traits.as_ref().and_then(|t| t.first(b"AIDT").and_then(|d| d.first().copied())).unwrap_or(0);
        // Skyrim's "aggressive" only attacks enemies: soldiers and townsfolk can be aggressive
        // and still never draw on the player. Bandits, Forsworn, necromancers and the like are
        // the player's enemies by their factions; "very aggressive" and up attack anyone.
        let hostile_faction = factions.iter().any(|f| {
            recs.get(*f)
                .and_then(|r| r.zstring(b"EDID"))
                .map(|e| {
                    let e = e.to_ascii_lowercase();
                    HOSTILE_FACTIONS.iter().any(|k| e.contains(k))
                })
                .unwrap_or(false)
        });
        if ((aggression >= 1 && hostile_faction) || aggression >= 2) && !guard && !child {
            actor_flags |= FLAG_AGGRESSIVE;
        }
        let mut damage = 0.0;
        let weapon = recs.get(inv_id).and_then(|n| carried_weapon(&mut recs, &n, id)).or_else(|| guard.then(|| ("meshes/weapons/steel/steelsword.nif".to_string(), "WeaponSword", 8.0, 0x13989)));
        let weapon_form = weapon.as_ref().map(|w| w.3);
        if let (Some((model, sheath, dmg, _)), false) = (weapon, child) {
            let key = (format!("{model}|{sheath}"), sk);
            if !weapon_cache.contains_key(&key) {
                let skel = &rig.skeletons[sk];
                let find = |n: &str| skel.bones.iter().position(|b| b.eq_ignore_ascii_case(n)).map(|i| i as u32);
                let mut parts = Vec::new();
                if let (Some(hand), Some(hip)) = (find("Weapon"), find(sheath)) {
                    parts.extend(weapon_parts(game, root, &model, hand, PART_WEAPON_DRAWN, None, &mut warnings));
                    parts.extend(weapon_parts(game, root, &model, hip, PART_WEAPON_SHEATHED, Some(hip), &mut warnings));
                }
                let list = (rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32).collect();
                rig.parts.extend(parts);
                weapon_cache.insert(key.clone(), list);
            }
            if !weapon_cache[&key].is_empty() {
                rig.part_refs.extend_from_slice(&weapon_cache[&key]);
                actor_flags |= FLAG_FIGHTS;
                damage = dmg;
                fighters += 1;
            }
        }
        let health = if child { 50.0 } else if guard { 220.0 } else if actor_flags & FLAG_FIGHTS != 0 { 150.0 } else { 70.0 };
        let count = rig.part_refs.len() as u32 - first;
        // Some people keep their place: the Jarl on his throne, his steward and housecarl at his
        // side, merchants at their counters.
        let has_faction = |recs: &mut Records, words: &[&str]| {
            factions.iter().any(|f| {
                recs.get(*f).and_then(|r| r.zstring(b"EDID")).is_some_and(|e| {
                    let e = e.to_ascii_lowercase();
                    words.iter().any(|w| e.contains(w))
                })
            })
        };
        let jarl = factions.contains(&JOB_JARL);
        if jarl || has_faction(&mut recs, &["steward", "housecarl"]) || factions.iter().any(|f| recs.get(*f).is_some_and(|r| r.form(b"VENC").is_some())) {
            actor_flags &= !FLAG_WANDERS;
        }
        let mut pos = pos;
        let mut rot_z = rot_z;
        if jarl {
            if let Some((p, h)) = throne_seat(db, &mut recs, game, area, pos) {
                pos = p;
                rot_z = h;
                actor_flags |= FLAG_SITS;
            }
        }
        let at = shared::coordinates::creation_to_runtime_vector(pos).map(|v| v / UNIT_SCALE);
        let s = (if scale > 0.0 { scale } else { 1.0 }) * look.height / UNIT_SCALE;
        let mut anims = anim_sets[sk];
        if actor_flags & FLAG_SITS != 0 {
            anims[ANIM_IDLE] = anims[ANIM_SIT];
            anims[ANIM_VAR_A] = anims[ANIM_SIT];
            anims[ANIM_VAR_B] = anims[ANIM_SIT];
        }
        rig.actors.push(ActorOut { pos: at, heading: rot_z, scale: s, skeleton: sk as u32, first, count, anims, flags: actor_flags, health, damage, reference: id, base, radius: 135.0, skin, hair });
        if needs.chargen_split && preset.is_some() {
            // The player's body in pieces (see QuestNeeds::chargen_split): each part of the
            // naked body by its slots, and the head with and without its hair.
            if let Some(naked) = resolve_look(&mut recs, game, base, id, &[]) {
                let mut pieces: Vec<(u32, Vec<(String, bool, u32, Option<String>)>)> = Vec::new();
                for (p, slots) in naked.models.iter().filter(|(_, s)| s & SKIN_MARK != 0) {
                    pieces.push((0xFE00_0000 | (slots & 0x00FF_FFFF), vec![(p.clone(), false, 0, None)]));
                }
                pieces.push((0xFC00_0001, head_files(&mut recs, game, base, id, &naked, false, 0)));
                pieces.push((0xFC00_0002, head_files(&mut recs, game, base, id, &naked, true, SLOT_HAIR)));
                for (reference, files) in pieces {
                    let first = rig.part_refs.len() as u32;
                    for (file, no_hair, cover, texture) in files {
                        let key = (format!("{file}|{cover:x}|{}", texture.as_deref().unwrap_or("")), no_hair, sk);
                        if !part_cache.contains_key(&key) {
                            let parts = mesh_parts_textured(game, root, &file, texture.as_deref(), &rig.skeletons[sk], no_hair, cover, &mut warnings);
                            let list = (rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32).collect();
                            rig.parts.extend(parts);
                            part_cache.insert(key.clone(), list);
                        }
                        rig.part_refs.extend_from_slice(&part_cache[&key]);
                    }
                    let count = rig.part_refs.len() as u32 - first;
                    if count > 0 {
                        rig.actors.push(ActorOut { pos: at, heading: rot_z, scale: s, skeleton: sk as u32, first, count, anims, flags: FLAG_CHARGEN | FLAG_HIDDEN | (actor_flags & FLAG_FEMALE), health, damage, reference, base, radius: 135.0, skin, hair });
                    }
                }
            }
        }
        let worldspace = match area {
            Area::World { world, .. } => Some(*world as u32),
            Area::Cell(_) => None,
        };
        people.push(Person { reference: id, base, traits: traits_id, factions: factions_id, cell, worldspace, weapon: weapon_form });
    }
    // Clips the quests play by name.
    for (kind, name, path, fps, once) in &needs.animations {
        let full = |folder: &str| if path.starts_with("meshes/") { path.clone() } else { format!("meshes/actors/{folder}/animations/{path}.hkx") };
        if kind == "human" {
            for s in 0..2 {
                // Gendered clips live under male/ or female/; the rest are shared.
                let sex = if s == 0 { "male" } else { "female" };
                let gendered = format!("meshes/actors/character/animations/{sex}/{path}.hkx");
                let p = if !path.starts_with("meshes/") && game.has(&gendered) { gendered } else { full("character") };
                rig.load_named(game, s, name, &p, *fps, *once, &mut warnings);
            }
        } else if let Some(Some(si)) = creature_skeletons.get(kind.as_str()) {
            let si = *si;
            rig.load_named(game, si, name, &full(kind), *fps, *once, &mut warnings);
        }
    }
    // Their days, for the console to bring them in and out by the hour.
    for (i, a) in rig.actors.iter().enumerate() {
        if let Some(d) = town.days.get(&a.reference) {
            let spots = d.spots.iter().map(|(p, r, m)| (shared::coordinates::creation_to_runtime_vector(*p).map(|v| v / UNIT_SCALE), r / UNIT_SCALE, *m)).collect();
            rig.days.push((i as u32, d.hours, spots));
        }
    }
    let textures = write_rig(out_path, root, &rig, &mut warnings)?;
    Ok(Stats { actors: rig.actors.len(), skipped, parts: rig.parts.len(), textures, fighters, warnings, people })
}

/// Armour on the player's third-person body (round 22). One file per distinct set of meshes
/// (by sex and race kind), `<dir>/<name>.bin`, an actors.bin holding one actor with the
/// armour's parts and no clips (the runtime poses it as the body it is worn on); and
/// `<dir>/index.txt`, one line per armour and kind: "<form hex> <kind> <name>.bin", kind =
/// sex * 3 + race kind (0 the men and mer, 1 Khajiit, 2 Argonian). Returns (written, kept).
pub fn write_armour_pieces(dir: &Path, root: &Path, db: &Connection, game: &Game, forms: &[u32], resume: bool) -> Result<(usize, usize, Vec<String>), String> {
    let mut recs = Records::new(db)?;
    let skeletons = load_skeletons(game, &[SKELETON_MALE, SKELETON_FEMALE])?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    const RACES: [u32; 3] = [0x13746, 0x13745, 0x13740]; // NordRace, KhajiitRace, ArgonianRace
    let mut warnings = Vec::new();
    let mut names: HashMap<String, Option<String>> = HashMap::new();
    let mut index = String::new();
    let (mut written, mut kept) = (0, 0);
    for &form in forms {
        for female in [false, true] {
            for (g, &race) in RACES.iter().enumerate() {
                let paths: Vec<String> = armour_models(&mut recs, form, race, female)
                    .into_iter()
                    .map(|(m, _)| weight_variant(game, mesh_path(&m), 50.0))
                    .filter(|p| game.has(p))
                    .collect();
                if paths.is_empty() {
                    continue;
                }
                let key = format!("{}|{}", female as u8, paths.join(";"));
                if !names.contains_key(&key) {
                    // FNV-1a: the same meshes give the same name from one run to the next.
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for b in key.bytes() {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                    let name = format!("{h:016x}.bin");
                    let path = dir.join(&name);
                    let ok = if resume && path.is_file() {
                        kept += 1;
                        true
                    } else {
                        let sk = female as usize;
                        let mut rig = Rig { skeletons: skeletons.clone(), animations: Vec::new(), parts: Vec::new(), part_refs: Vec::new(), actors: Vec::new(), named: Vec::new(), days: Vec::new() };
                        for p in &paths {
                            let parts = mesh_parts(game, root, p, &rig.skeletons[sk], false, 0, &mut warnings);
                            rig.parts.extend(parts);
                        }
                        let count = rig.parts.len() as u32;
                        if count == 0 {
                            false
                        } else {
                            rig.part_refs = (0..count).collect();
                            let flags = if female { FLAG_FEMALE } else { 0 };
                            rig.actors.push(ActorOut { pos: [0.0; 3], heading: 0.0, scale: 1.0, skeleton: sk as u32, first: 0, count, anims: [0; ANIMS], flags, health: 1.0, damage: 0.0, reference: form, base: form, radius: 135.0, skin: 0, hair: 0 });
                            match write_rig(&path, root, &rig, &mut warnings) {
                                Ok(_) => {
                                    written += 1;
                                    true
                                }
                                Err(e) => {
                                    warnings.push(format!("armour {form:08X}: {e}"));
                                    let _ = std::fs::remove_file(&path);
                                    false
                                }
                            }
                        }
                    };
                    names.insert(key.clone(), ok.then_some(name));
                }
                if let Some(Some(name)) = names.get(&key) {
                    index.push_str(&format!("{form:08X} {} {name}\n", (female as usize) * 3 + g));
                }
            }
        }
    }
    let ip = dir.join("index.txt");
    std::fs::write(&ip, index).map_err(|e| format!("{}: {e}", ip.display()))?;
    Ok((written, kept, warnings))
}

// ---------------------------------------------------------------------------------------
// The player in first person: arms in steel armour, a steel sword in the right hand.

pub const PLAYER_ANIMS: [(&str, f32, bool); 16] = [
    ("1hm_idle", 30.0, false),
    ("1hm_walkforward", 30.0, false),
    ("1hm_runforward", 30.0, false),
    ("1hm_attackright", 30.0, true),
    ("1hm_attackleft", 30.0, true),
    ("1hm_attackpower", 30.0, true),
    ("1hm_blockidle", 30.0, false),
    ("1hm_blockhit", 30.0, true),
    ("1hm_equip", 30.0, true),
    ("mlh_idle", 30.0, false),
    ("mlh_preaimedcon", 30.0, true),
    ("mlh_aimedconcentration", 30.0, false),
    ("mlh_release", 30.0, true),
    ("1hm_staggerbackmedium", 30.0, true),
    ("mt_sprintforward", 30.0, false),
    ("mlh_equip", 30.0, true),
];

const PLAYER_RACE: u32 = 0x13746; // NordRace
const PLAYER_ARMOUR: [u32; 2] = [0x13952, 0x13953]; // ArmorSteelCuirassA, ArmorSteelGauntletsA
const FIRST_PERSON_SKELETON: &str = "meshes/actors/character/_1stperson/characterassets/skeletonfirst.hkx";

/// First-person model paths (MOD4) of an armour's addon for the player's race.
fn first_person_models(recs: &mut Records, armo: u32) -> Vec<(String, u32)> {
    let Some(a) = recs.get(armo) else { return Vec::new() };
    let mut out = Vec::new();
    for d in a.all(b"MODL").filter(|d| d.len() == 4) {
        let id = u32::from_le_bytes(d.try_into().unwrap());
        let Some(arma) = recs.get(id) else { continue };
        if arma.kind != "ARMA" {
            continue;
        }
        let mut races: Vec<u32> = arma.form(b"RNAM").into_iter().collect();
        races.extend(arma.all(b"MODL").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap())));
        if !races.contains(&PLAYER_RACE) && !races.contains(&0x19) {
            continue;
        }
        let slots = arma.first(b"BOD2").or_else(|| arma.first(b"BODT")).filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).unwrap_or(0);
        if let Some(m) = arma.zstring(b"MOD4") {
            out.push((mesh_path(&m), slots));
            break;
        }
    }
    out
}

pub struct PlayerStats {
    pub parts: usize,
    pub animations: usize,
    pub warnings: Vec<String>,
}

pub fn write_player(out_path: &Path, root: &Path, db: &Connection, game: &Game, variants: &[(u16, String, u32)]) -> Result<PlayerStats, String> {
    let mut recs = Records::new(db)?;
    let mut warnings = Vec::new();
    let mut rig = Rig { skeletons: load_skeletons(game, &[FIRST_PERSON_SKELETON])?, animations: Vec::new(), parts: Vec::new(), part_refs: Vec::new(), actors: Vec::new(), named: Vec::new(), days: Vec::new() };
    let list: Vec<(usize, String, f32, bool)> = PLAYER_ANIMS
        .iter()
        .enumerate()
        .map(|(i, (n, fps, once))| (i, format!("meshes/actors/character/_1stperson/animations/{n}.hkx"), *fps, *once))
        .collect();
    let mut set = rig.load_set(game, 0, &list, &mut warnings);
    if set[0] == u32::MAX {
        return Err("Skyrim's first-person animations could not be read".into());
    }
    for v in set.iter_mut() {
        if *v == u32::MAX {
            *v = 0;
        }
    }
    // Steel armour's first-person arms, then the bare skin wherever the armour leaves gaps.
    let mut models = Vec::new();
    let mut covered = 0u32;
    for armo in PLAYER_ARMOUR {
        for (m, slots) in first_person_models(&mut recs, armo) {
            covered |= slots;
            models.push(m);
        }
    }
    if let Some(skin) = recs.get(PLAYER_RACE).and_then(|r| r.form(b"WNAM")) {
        for (m, slots) in first_person_models(&mut recs, skin) {
            if slots & covered == 0 {
                models.push(m);
            }
        }
    }
    for m in &models {
        let parts = mesh_parts(game, root, m, &rig.skeletons[0], false, 0, &mut warnings);
        rig.part_refs.extend(rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32);
        rig.parts.extend(parts);
    }
    if rig.parts.is_empty() {
        return Err(format!("no first-person arm meshes could be read ({})", models.join(", ")));
    }
    let hand = rig.skeletons[0].bones.iter().position(|b| b.eq_ignore_ascii_case("Weapon")).ok_or("the first-person skeleton has no Weapon bone")? as u32;
    let sword = weapon_parts(game, root, "meshes/weapons/steel/1stpersonsteelsword.nif", hand, PART_WEAPON_DRAWN, None, &mut warnings);
    rig.part_refs.extend(rig.parts.len() as u32..(rig.parts.len() + sword.len()) as u32);
    rig.parts.extend(sword);
    // Other one-handed weapons the player may buy or pick up: variant n in part flags bits 8-15.
    for (v, model, _) in variants.iter().filter(|(v, _, _)| *v < 256) {
        let parts = weapon_parts(game, root, &mesh_path(model), hand, PART_WEAPON_DRAWN | ((*v as u32) << 8), None, &mut warnings);
        rig.part_refs.extend(rig.parts.len() as u32..(rig.parts.len() + parts.len()) as u32);
        rig.parts.extend(parts);
    }
    let count = rig.part_refs.len() as u32;
    rig.actors.push(ActorOut { pos: [0.0; 3], heading: 0.0, scale: 1.0 / UNIT_SCALE, skeleton: 0, first: 0, count, anims: set, flags: FLAG_FIGHTS, health: 100.0, damage: 10.0, reference: 0x14, base: 0x7, radius: 135.0, skin: 0, hair: 0 });
    write_rig(out_path, root, &rig, &mut warnings)?;
    Ok(PlayerStats { parts: rig.parts.len(), animations: rig.animations.len(), warnings })
}

#[cfg(test)]
mod sample_tests {
    use super::*;

    /// Run with MUDCRAB_SAMPLES=<folder with hkx/ and nif/ samples> cargo test -- --nocapture
    #[test]
    fn decodes_real_skyrim_samples() {
        let Ok(dir) = std::env::var("MUDCRAB_SAMPLES") else { return };
        let dir = Path::new(&dir);
        let sk = std::fs::read(dir.join("hkx/skeleton.hkx")).unwrap();
        let s = hkx::skeleton(&hkx::Packfile::parse(&sk).unwrap()).unwrap();
        println!("skeleton {} bones, bone 5 {} parent {} pose {:?}", s.bones.len(), s.bones[5], s.parents[5], s.pose[8]);
        let wk = std::fs::read(dir.join("hkx/mt_walkforward.hkx")).unwrap();
        let a = hkx::animation(&hkx::Packfile::parse(&wk).unwrap()).unwrap();
        let f = a.sample(6.0);
        println!("walk frames {} dur {} bone4 {:?} bone8 {:?}", a.frames, a.duration, f[4], f[8]);
        for name in ["nif/femalebody_1.nif", "nif/iron_irontorsom_1.nif", "nif/head_00002ecf.nif"] {
            let d = std::fs::read(dir.join(name)).unwrap();
            let n = nif::Nif::parse(&d).unwrap();
            for sh in n.shapes().unwrap() {
                let v = &sh.vertices[0];
                println!("{name} {} verts {} tris {} bones {} v0 {:?} w {:?} b {:?} tex {:?} alpha {:?}", sh.name, sh.vertices.len(), sh.triangles.len(), sh.bones.len(), v.pos, v.weights, v.bones, sh.diffuse, sh.alpha_test);
            }
        }
    }
}
