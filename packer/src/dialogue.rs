//! Dialogue: what Skyrim's people say, and what the player can say to them.
//!
//! Skyrim keeps dialogue in `Skyrim.esm` as topics (DIAL) with their responses (INFO) grouped
//! under them; the converter does not keep that grouping, so this reads the plugin itself. The
//! text comes from Skyrim's string tables (in `Skyrim - Interface.bsa`) and the voices from
//! `Skyrim - Voices_en0.bsa` (.fuz: lip data + xWMA), converted to Ogg Vorbis with FFmpeg.
//!
//! Which lines an NPC can say is decided by each response's conditions. They are worked out
//! here for a fresh game (no quests started beyond those Skyrim starts itself, the player a
//! Nord man in steel armour) and for each NPC (identity, voice type, race, sex, class,
//! factions, cell and location). The few conditions that change while playing (the time of
//! day, a random roll, whether a weapon is out, health, combat, whether the NPC has spoken to
//! the player before) are kept and checked on the console.
//!
//! Format (`<area>dialogue.bin`, big-endian):
//!   header (64 bytes): "MCWD", version u32 = 1, then u32 counts: string bytes, lines, infos,
//!     conditions, topics, list entries, actors
//!   strings: UTF-8, each ending in 0 (offset 0 is the empty string)
//!   lines (8 bytes): text u32 (string offset), response number u16, emotion u16
//!   infos (24 bytes): voice form id u32 (file name of its voice files), first line u32,
//!     line count u16, flags u16 (1 goodbye, 2 random, 4 say once), first condition u32,
//!     condition count u16, choice count u16, first choice u32 (list entries: topic indices)
//!   conditions (12 bytes): function u8 (1 random percent, 2 hour, 3 weapon out, 4 in combat,
//!     5 health fraction, 7 has talked to the player, 8 shop open), operator u8 (0 ==, 1 !=, 2 >, 3 >=, 4 <, 5 <=),
//!     flags u8 (1: OR with the next), run on u8 (0 the NPC, 1 the player), value f32, unused u32
//!   topics (12 bytes): prompt u32 (string offset), first info u32 (list entries), info count u32
//!   list entries: u32
//!   actors (8 + CATEGORIES x 8 + 8 bytes): name u32 (string), voice folder u32 (string), per
//!     category: first u32 + count u32 (list entries: info indices), then player topics: first u32 +
//!     count u32 (list entries: topic indices)

use crate::actors::Person;
use crate::bsa::Archive;
use crate::records::Records;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const CATEGORIES: usize = 13;
// Category order in the file.
const GREET_PASS: usize = 0;
const GREET_TALK: usize = 1;
const GOODBYE: usize = 2;
const IDLE: usize = 3;
const HIT: usize = 4;
const ATTACK: usize = 5;
const POWER: usize = 6;
const DEATH: usize = 7;
const FLEE: usize = 8;
const BLEEDOUT: usize = 9;
const ALARM: usize = 10;
const CALM: usize = 11;
const BLOCK: usize = 12;

// Conditions checked while playing.
const RT_RANDOM: u8 = 1;
const RT_HOUR: u8 = 2;
const RT_WEAPON_OUT: u8 = 3;
const RT_IN_COMBAT: u8 = 4;
const RT_HEALTH: u8 = 5;
const RT_TALKED: u8 = 7;
const RT_SERVICES: u8 = 8; // GetOffersServicesNow: shops are open from 8 to 20

const PLAYER_RACE: u32 = 0x13746; // NordRace
const PLAYER: u32 = 0x14; // the player reference
const GAME_HOUR: u32 = 0x38;
const PLAYER_ITEMS: [u32; 3] = [0x13989, 0x13952, 0x13953]; // steel sword, cuirass, gauntlets
const MAX_PER_CATEGORY: usize = 96;
const MAX_TOPICS: usize = 24;

// ---------------------------------------------------------------------------------------
// Skyrim.esm

struct Rec {
    kind: [u8; 4],
    subs: Vec<([u8; 4], Vec<u8>)>,
}

impl Rec {
    fn first(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        self.subs.iter().find(|(t, _)| t == tag).map(|(_, d)| d.as_slice())
    }
    fn form(&self, tag: &[u8; 4]) -> Option<u32> {
        self.first(tag).filter(|d| d.len() >= 4).map(|d| le32(d, 0)).filter(|&v| v != 0)
    }
}

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

struct Plugin {
    recs: HashMap<u32, Rec>,
    /// Topic -> its responses, in the order the plugin lists them.
    infos: HashMap<u32, Vec<u32>>,
    topics: Vec<u32>,
    branches: Vec<u32>,
}

fn read_plugin(path: &Path) -> Result<Plugin, String> {
    let d = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let want: [&[u8; 4]; 5] = [b"DIAL", b"INFO", b"QUST", b"DLBR", b"VTYP"];
    let mut p = Plugin { recs: HashMap::new(), infos: HashMap::new(), topics: Vec::new(), branches: Vec::new() };
    // An explicit stack of (end, topic) for nested groups.
    let mut stack: Vec<(usize, Option<u32>)> = vec![(d.len(), None)];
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
            let topic = if gtype == 7 { Some(label) } else { stack.last().unwrap().1 };
            stack.push((o + size, topic));
            o += 24;
            continue;
        }
        let flags = le32(&d, o + 8);
        let id = le32(&d, o + 12);
        let body_end = (o + 24 + size).min(d.len());
        if want.iter().any(|w| **w == typ) {
            let raw = &d[o + 24..body_end];
            let body: Vec<u8> = if flags & 0x0004_0000 != 0 && raw.len() > 4 {
                miniz_oxide::inflate::decompress_to_vec_zlib(&raw[4..]).map_err(|e| format!("record {id:08X}: {e:?}"))?
            } else {
                raw.to_vec()
            };
            let mut subs = Vec::new();
            let mut q = 0usize;
            let mut big: Option<usize> = None;
            while q + 6 <= body.len() {
                let t: [u8; 4] = body[q..q + 4].try_into().unwrap();
                let mut n = u16::from_le_bytes([body[q + 4], body[q + 5]]) as usize;
                if &t == b"XXXX" {
                    big = Some(le32(&body, q + 6) as usize);
                    q += 6 + n;
                    continue;
                }
                if let Some(b) = big.take() {
                    n = b;
                }
                let end = (q + 6 + n).min(body.len());
                subs.push((t, body[q + 6..end].to_vec()));
                q = end;
            }
            match &typ {
                b"DIAL" => p.topics.push(id),
                b"DLBR" => p.branches.push(id),
                b"INFO" => {
                    if let Some(t) = stack.last().unwrap().1 {
                        p.infos.entry(t).or_default().push(id);
                    }
                }
                _ => {}
            }
            p.recs.insert(id, Rec { kind: typ, subs });
        }
        o = body_end;
    }
    Ok(p)
}

// ---------------------------------------------------------------------------------------
// String tables

pub struct Strings {
    plain: HashMap<u32, String>,
    il: HashMap<u32, String>,
    /// Long texts: books, journal entries (.dlstrings).
    dl: HashMap<u32, String>,
}

fn string_table(blob: &[u8], counted: bool) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    if blob.len() < 8 {
        return out;
    }
    let n = le32(blob, 0) as usize;
    let base = 8 + n * 8;
    for i in 0..n {
        if 8 + i * 8 + 8 > blob.len() {
            break;
        }
        let id = le32(blob, 8 + i * 8);
        let at = base + le32(blob, 12 + i * 8) as usize;
        let s = if counted {
            if at + 4 > blob.len() {
                continue;
            }
            let l = le32(blob, at) as usize;
            let end = (at + 4 + l).min(blob.len());
            &blob[at + 4..end]
        } else {
            let end = blob[at.min(blob.len())..].iter().position(|&b| b == 0).map_or(blob.len(), |e| at + e);
            &blob[at.min(blob.len())..end]
        };
        let s = s.strip_suffix(&[0]).unwrap_or(s);
        // Skyrim's English tables are Windows-1252.
        out.insert(id, s.iter().map(|&b| cp1252(b)).collect());
    }
    out
}

fn cp1252(b: u8) -> char {
    match b {
        0x91 | 0x92 => '\'',
        0x93 | 0x94 => '"',
        0x96 | 0x97 => '-',
        0x85 => '.',
        _ => b as char,
    }
}

impl Strings {
    pub fn load(data: &Path) -> Result<Strings, String> {
        let mut found: HashMap<&str, Vec<u8>> = HashMap::new();
        let loose = data.join("strings");
        for (name, file) in [("plain", "skyrim_english.strings"), ("il", "skyrim_english.ilstrings"), ("dl", "skyrim_english.dlstrings")] {
            if let Ok(b) = fs::read(loose.join(file)) {
                found.insert(name, b);
            }
        }
        if found.len() < 3 {
            let arc = Archive::open(&data.join("Skyrim - Interface.bsa"))?;
            for (name, file) in [("plain", "strings/skyrim_english.strings"), ("il", "strings/skyrim_english.ilstrings"), ("dl", "strings/skyrim_english.dlstrings")] {
                if let Some(e) = arc.entries.iter().find(|e| e.path == file) {
                    found.insert(name, arc.read(e)?);
                }
            }
        }
        let plain = found.get("plain").ok_or("Skyrim's English string table was not found")?;
        let il = found.get("il").ok_or("Skyrim's English dialogue string table was not found")?;
        let dl = found.get("dl").map(|d| string_table(d, true)).unwrap_or_default();
        Ok(Strings { plain: string_table(plain, false), il: string_table(il, true), dl })
    }

    /// A localized field: a string id (4 bytes) or, in unlocalized records, the text itself.
    pub fn get(&self, d: Option<&[u8]>, il: bool) -> String {
        let Some(d) = d else { return String::new() };
        if d.len() == 4 {
            let id = le32(d, 0);
            let table = if il { &self.il } else { &self.plain };
            if let Some(s) = table.get(&id) {
                return s.trim().to_string();
            }
            if id == 0 {
                return String::new();
            }
        }
        let end = d.iter().position(|&b| b == 0).unwrap_or(d.len());
        d[..end].iter().map(|&b| cp1252(b)).collect::<String>().trim().to_string()
    }
}

// ---------------------------------------------------------------------------------------
// Conditions

#[derive(Clone, Copy)]
struct Cond {
    op: u8,
    or: bool,
    global: bool,
    value: f32,
    value_form: u32,
    func: u16,
    p1: u32,
    run_on: u32,
    reference: u32,
}

fn conditions(subs: &[([u8; 4], Vec<u8>)], stop_at_next: bool) -> Vec<Cond> {
    let mut out = Vec::new();
    for (t, d) in subs {
        if stop_at_next && t == b"NEXT" {
            break;
        }
        if t == b"CTDA" && d.len() >= 24 {
            out.push(Cond {
                op: d[0] >> 5,
                or: d[0] & 1 != 0,
                global: d[0] & 4 != 0,
                value: f32::from_le_bytes(d[4..8].try_into().unwrap()),
                value_form: le32(d, 4),
                func: u16::from_le_bytes([d[8], d[9]]),
                p1: le32(d, 12),
                run_on: le32(d, 20),
                reference: if d.len() >= 28 { le32(d, 24) } else { 0 },
            });
        }
    }
    out
}

/// Someone being spoken for.
struct Who {
    ids: Vec<u32>,
    reference: u32,
    child: bool,
    interior: bool,
    worldspace: Option<u32>,
    keywords: HashSet<u32>,
    location_keywords: HashSet<u32>,
    voice: u32,
    race: u32,
    female: bool,
    class: u32,
    factions: HashMap<u32, i8>,
    cell: Option<u32>,
    locations: HashSet<u32>,
}

enum Value {
    Known(f32),
    Runtime(u8, u8), // function, run on
    Unknown,
}

struct World<'a, 'b> {
    esm: &'a Plugin,
    db: &'a mut Records<'b>,
    started: HashMap<u32, bool>,
    player_keywords: HashSet<u32>,
    player_race_keywords: HashSet<u32>,
}

impl World<'_, '_> {
    fn quest_started(&mut self, q: u32) -> bool {
        if let Some(&s) = self.started.get(&q) {
            return s;
        }
        let s = self.esm.recs.get(&q).and_then(|r| r.first(b"DNAM")).filter(|d| d.len() >= 2).map(|d| u16::from_le_bytes([d[0], d[1]]) & 1 != 0).unwrap_or(false);
        self.started.insert(q, s);
        s
    }

    fn form_list(&mut self, id: u32) -> Option<Vec<u32>> {
        let r = self.db.get(id)?;
        (r.kind == "FLST").then(|| r.all(b"LNAM").filter(|d| d.len() >= 4).map(|d| le32(d, 0)).collect())
    }

    fn global(&mut self, id: u32) -> Option<f32> {
        let r = self.db.get(id)?;
        (r.kind == "GLOB").then(|| r.f32(b"FLTV")).flatten()
    }

    fn value(&mut self, c: &Cond, who: &Who, in_dialogue: bool) -> Value {
        use Value::*;
        let yes = |b: bool| Known(if b { 1.0 } else { 0.0 });
        // Run on: 0 the speaker, 1 the player (dialogue target), 3 the combat target (the player
        // here), 2 a reference (only GetDead of others is answered: everyone is alive).
        let player = c.run_on == 1 || c.run_on == 3 || (c.run_on == 2 && c.reference == PLAYER);
        if c.run_on == 2 && !player {
            return match c.func {
                46 | 35 => Known(0.0), // GetDead, GetDisabled
                _ => Unknown,
            };
        }
        if c.run_on > 3 && !player {
            return Unknown;
        }
        match c.func {
            77 => Runtime(RT_RANDOM, 0),                       // GetRandomPercent
            18 => Runtime(RT_HOUR, 0),                         // GetCurrentTime
            74 if c.p1 == GAME_HOUR => Runtime(RT_HOUR, 0),    // GetGlobalValue GameHour
            74 => self.global(c.p1).map_or(Unknown, Known),
            263 | 101 => Runtime(RT_WEAPON_OUT, player as u8),  // IsWeaponOut, IsWeaponMagicOut
            289 if !player => Runtime(RT_IN_COMBAT, 0),
            430 if !player => Runtime(RT_HEALTH, 0),           // GetHealthPercentage
            640 if !player && c.p1 == 24 => Runtime(RT_HEALTH, 0), // GetActorValuePercent Health
            50 if !player => Runtime(RT_TALKED, 0),            // GetTalkedToPC
            255 if !player => Runtime(RT_SERVICES, 0),         // GetOffersServicesNow
            72 => yes(if player { c.p1 == 7 } else { who.ids.contains(&c.p1) }), // GetIsID
            136 => yes(if player { c.p1 == PLAYER } else { c.p1 == who.reference }), // GetIsReference
            426 if !player => {
                // GetIsVoiceType: a voice type or a list of them
                let list = self.form_list(c.p1);
                yes(list.map_or(who.voice == c.p1, |l| l.contains(&who.voice)))
            }
            69 => yes(if player { c.p1 == PLAYER_RACE } else { c.p1 == who.race }), // GetIsRace
            70 => yes(if player { c.p1 == 0 } else { (c.p1 == 1) == who.female }), // GetIsSex
            68 if !player => yes(c.p1 == who.class),           // GetIsClass
            71 => yes(!player && who.factions.contains_key(&c.p1)), // GetInFaction
            73 => Known(if player { -1.0 } else { who.factions.get(&c.p1).map_or(-1.0, |&r| r as f32) }),
            560 => yes(if player { self.player_race_keywords.contains(&c.p1) } else { who.keywords.contains(&c.p1) }), // HasKeyword
            67 if !player => yes(Some(c.p1) == who.cell),      // GetInCell
            359 if !player => yes(who.locations.contains(&c.p1)), // GetInCurrentLoc
            444 if !player => match self.form_list(c.p1) {     // GetInCurrentLocFormList
                Some(l) => yes(l.iter().any(|x| who.locations.contains(x))),
                None => Unknown,
            },
            310 if !player => yes(Some(c.p1) == who.worldspace), // GetInWorldspace
            300 if !player => yes(who.interior),               // IsInInterior
            562 if !player => yes(who.location_keywords.contains(&c.p1)), // LocationHasKeyword
            365 => yes(!player && who.child),                  // IsChild
            46 | 35 => Known(0.0),                             // GetDead, GetDisabled
            80 => Known(10.0),                                 // GetLevel
            56 => yes(self.quest_started(c.p1)),               // GetQuestRunning
            58 | 59 | 543 | 84 | 122 | 403 | 312 | 288 | 700 | 47 | 286 => Known(0.0),
            // GetStage, GetStageDone, GetQuestCompleted, GetDeadCount, GetCrime,
            // GetRelationshipRank, GetPCMiscStat, GetFriendHit, IsCommandedActor, GetItemCount,
            // IsSneaking: a fresh game.
            254 => yes(true),                                  // GetIsPlayableRace
            503 => yes(true),                                  // GetAllowWorldInteractions
            249 | 141 => yes(in_dialogue),                     // IsInDialogueWithPlayer, IsTalking
            130 => yes(c.p1 == PLAYER_RACE),                   // GetPCIsRace
            131 => yes(c.p1 == 0),                             // GetPCIsSex
            182 if player => yes(PLAYER_ITEMS.contains(&c.p1)), // GetEquipped
            682 if player => yes(self.player_keywords.contains(&c.p1)), // WornHasKeyword
            _ => Unknown,
        }
    }

    /// Static result: false, or the runtime conditions still to check (empty: always true).
    fn evaluate(&mut self, conds: &[Cond], who: &Who, in_dialogue: bool) -> Option<Vec<(u8, u8, Cond, bool)>> {
        // Skyrim: consecutive OR'd conditions form one group; groups are AND'ed.
        let mut runtime = Vec::new();
        let mut i = 0;
        while i < conds.len() {
            let mut j = i;
            while j < conds.len() && conds[j].or {
                j += 1;
            }
            let group = &conds[i..=j.min(conds.len() - 1)];
            i = j + 1;
            let mut pass = false;
            let mut keep = Vec::new();
            for c in group {
                let compare_to = if c.global { self.global(c.value_form) } else { Some(c.value) };
                let Some(compare_to) = compare_to else { continue };
                match self.value(c, who, in_dialogue) {
                    Value::Known(v) => {
                        let ok = match c.op {
                            0 => v == compare_to,
                            1 => v != compare_to,
                            2 => v > compare_to,
                            3 => v >= compare_to,
                            4 => v < compare_to,
                            5 => v <= compare_to,
                            _ => false,
                        };
                        if ok {
                            pass = true;
                            break;
                        }
                    }
                    Value::Runtime(f, r) => {
                        let mut c2 = *c;
                        c2.value = compare_to;
                        keep.push((f, r, c2, true));
                    }
                    Value::Unknown => {}
                }
            }
            if pass {
                continue;
            }
            if keep.is_empty() {
                return None;
            }
            let n = keep.len();
            for (k, item) in keep.iter_mut().enumerate() {
                item.3 = k + 1 < n; // OR with the next in the same group
            }
            runtime.extend(keep);
        }
        Some(runtime)
    }
}

// ---------------------------------------------------------------------------------------
// Output

#[derive(Default)]
struct Out {
    strings: Vec<u8>,
    string_of: HashMap<String, u32>,
    lines: Vec<(u32, u16, u16)>,
    infos: Vec<[u32; 8]>, // voice, first line, line count, flags, first cond, cond count, choice count, first choice
    info_of: HashMap<(u32, Vec<(u8, u8, u8, u32, u32)>, Vec<u32>), u32>,
    conds: Vec<(u8, u8, u8, u8, f32)>,
    topics: Vec<(u32, u32, u32)>,
    topic_of: HashMap<(u32, Vec<u32>), u32>,
    list: Vec<u32>,
    actors: Vec<Vec<u32>>,
}

impl Out {
    fn string(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return 0;
        }
        if let Some(&o) = self.string_of.get(s) {
            return o;
        }
        if self.strings.is_empty() {
            self.strings.push(0);
        }
        let o = self.strings.len() as u32;
        self.strings.extend_from_slice(s.as_bytes());
        self.strings.push(0);
        self.string_of.insert(s.to_string(), o);
        o
    }
}

pub struct Stats {
    pub lines: usize,
    pub topics: usize,
    pub voices_converted: usize,
    pub voices_reused: usize,
    pub voices_missing: usize,
    pub warnings: Vec<String>,
}

/// Responses of an INFO: (text, response number, emotion), following "shared info" (DNAM).
fn responses(esm: &Plugin, strings: &Strings, info: u32) -> (u32, Vec<(String, u16, u16)>) {
    let mut id = info;
    for _ in 0..4 {
        let Some(r) = esm.recs.get(&id) else { break };
        let mut out = Vec::new();
        let mut cur: Option<(u16, u16)> = None;
        for (t, d) in &r.subs {
            match t {
                b"TRDT" if d.len() >= 13 => cur = Some((d[12] as u16, le32(d, 0) as u16)),
                b"NAM1" => {
                    if let Some((n, emotion)) = cur.take() {
                        out.push((strings.get(Some(d), true), n, emotion));
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            return (id, out);
        }
        match r.form(b"DNAM") {
            Some(shared) if shared != id => id = shared,
            _ => break,
        }
    }
    (info, Vec::new())
}

fn subtype(r: &Rec) -> [u8; 4] {
    r.first(b"SNAM").filter(|d| d.len() >= 4).map(|d| [d[0], d[1], d[2], d[3]]).unwrap_or([0; 4])
}

fn category_of(sub: &[u8; 4]) -> Option<usize> {
    Some(match sub {
        b"HELO" => GREET_PASS,
        b"GBYE" => GOODBYE,
        b"IDLE" => IDLE,
        b"HIT_" => HIT,
        b"ATCK" => ATTACK,
        b"POAT" => POWER,
        b"DETH" => DEATH,
        b"FLEE" => FLEE,
        b"BLED" => BLEEDOUT,
        b"ASSA" | b"MURD" | b"ASNC" => ALARM,
        b"COTN" | b"LOTN" => CALM,
        b"BLOC" => BLOCK,
        _ => return None,
    })
}

struct Voices {
    archive: Option<Archive>,
    /// (voice folder, form id, response number) -> entry.
    index: HashMap<(String, u32, u16), usize>,
}

impl Voices {
    fn open(data: &Path) -> Voices {
        let Ok(archive) = Archive::open(&data.join("Skyrim - Voices_en0.bsa")) else { return Voices { archive: None, index: HashMap::new() } };
        let mut index = HashMap::new();
        for (i, e) in archive.entries.iter().enumerate() {
            let Some(rest) = e.path.strip_prefix("sound/voice/skyrim.esm/") else { continue };
            let Some((folder, file)) = rest.split_once('/') else { continue };
            let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
            let mut parts = stem.rsplitn(3, '_');
            let (Some(n), Some(id)) = (parts.next(), parts.next()) else { continue };
            let (Ok(n), Ok(id)) = (n.parse::<u16>(), u32::from_str_radix(id, 16)) else { continue };
            index.insert((folder.to_string(), id, n), i);
        }
        Voices { archive: Some(archive), index }
    }
}

fn ffmpeg_works() -> bool {
    Command::new("ffmpeg").arg("-version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Converts the voice files in `jobs` ((folder, form id, response) -> entry) into `out/voice`.
fn convert_voices(voices: &Voices, jobs: Vec<((String, u32, u16), usize)>, out: &Path, stats: &mut Stats) -> Result<(), String> {
    let Some(archive) = &voices.archive else { return Ok(()) };
    let temp = out.join("voice").join(".work");
    fs::create_dir_all(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut todo = Vec::new();
    for ((folder, id, n), entry) in jobs {
        let dir = out.join("voice").join(&folder);
        let target = dir.join(format!("{id:08x}_{n}.ogg"));
        if target.is_file() && fs::metadata(&target).map(|m| m.len() > 0).unwrap_or(false) {
            stats.voices_reused += 1;
            continue;
        }
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        todo.push((entry, target));
    }
    if todo.is_empty() {
        let _ = fs::remove_dir_all(&temp);
        return Ok(());
    }
    if !ffmpeg_works() {
        return Err("ffmpeg was not found, so voices were not converted (install it: winget install Gyan.FFmpeg)".into());
    }
    let total = todo.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 12);
    std::thread::scope(|scope| {
        for w in 0..workers {
            let (todo, temp, done, failed, next) = (&todo, &temp, &done, &failed, &next);
            scope.spawn(move || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= todo.len() {
                    break;
                }
                let (entry, target): &(usize, PathBuf) = &todo[i];
                let e = &archive.entries[*entry];
                let result = archive.read(e).and_then(|bytes| {
                    // .fuz: "FUZE", version, lip size, lip data, then the xWMA sound.
                    let sound = if bytes.starts_with(b"FUZE") && bytes.len() >= 12 {
                        let lip = le32(&bytes, 8) as usize;
                        bytes.get(12 + lip..).unwrap_or(&[]).to_vec()
                    } else {
                        bytes
                    };
                    let input = temp.join(format!("w{w}.{}", if e.path.ends_with(".wav") { "wav" } else { "xwm" }));
                    fs::write(&input, &sound).map_err(|err| err.to_string())?;
                    let o = Command::new("ffmpeg")
                        .args(["-nostdin", "-y", "-loglevel", "error", "-i"])
                        .arg(&input)
                        .args(["-vn", "-ac", "1", "-ar", "22050", "-c:a", "libvorbis", "-q:a", "1"])
                        .arg(target)
                        .output()
                        .map_err(|err| err.to_string())?;
                    if o.status.success() {
                        Ok(())
                    } else {
                        let _ = fs::remove_file(target);
                        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
                    }
                });
                if let Err(err) = result {
                    failed.lock().unwrap().push(format!("{}: {err}", e.path));
                }
                let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if n % 25 == 0 || n == total {
                    print!("\rconverting voices: {n}/{total}        ");
                    use std::io::Write;
                    std::io::stdout().flush().ok();
                }
            });
        }
    });
    println!();
    let failed = failed.into_inner().unwrap();
    stats.voices_converted += total - failed.len();
    stats.warnings.extend(failed.into_iter().take(10));
    let _ = fs::remove_dir_all(&temp);
    Ok(())
}

/// Locations a cell belongs to: its own and their parents.
fn cell_locations(db: &mut Records, cell: Option<u32>) -> HashSet<u32> {
    let mut out = HashSet::new();
    let Some(cell) = cell else { return out };
    let Some(c) = db.get(cell) else { return out };
    let mut loc = c.form(b"XLCN");
    for _ in 0..8 {
        let Some(l) = loc else { break };
        if !out.insert(l) {
            break;
        }
        loc = db.get(l).and_then(|r| r.form(b"PNAM"));
    }
    out
}

pub struct Shared {
    esm: Plugin,
    strings: Strings,
    voices: Voices,
    /// Voice files wanted so far, across areas.
    wanted: HashMap<(String, u32, u16), usize>,
    missing: HashSet<(String, u32, u16)>,
    /// Voice files the quests want, converted by convert_wanted.
    quest_jobs: Vec<((String, u32, u16), usize)>,
}

/// Reads Skyrim.esm, its string tables and the voice archive's index (once for all areas).
pub fn open(data: &Path) -> Result<Shared, String> {
    let esm = read_plugin(&data.join("Skyrim.esm"))?;
    let strings = Strings::load(data)?;
    let voices = Voices::open(data);
    Ok(Shared { esm, strings, voices, wanted: HashMap::new(), missing: HashSet::new(), quest_jobs: Vec::new() })
}

pub fn write_dialogue(path: &Path, shared: &mut Shared, db: &rusqlite::Connection, people: &[Person]) -> Result<Stats, String> {
    let mut stats = Stats { lines: 0, topics: 0, voices_converted: 0, voices_reused: 0, voices_missing: 0, warnings: Vec::new() };
    let mut recs = Records::new(db)?;
    let esm = &shared.esm;
    let strings = &shared.strings;
    let player_keywords: HashSet<u32> = [0x13952u32, 0x13953]
        .iter()
        .filter_map(|&a| recs.get(a))
        .flat_map(|r| r.first(b"KWDA").map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>()).unwrap_or_default())
        .collect();

    // Topics by category, with their quest conditions.
    let mut by_category: Vec<Vec<u32>> = vec![Vec::new(); CATEGORIES];
    for &t in &esm.topics {
        let Some(r) = esm.recs.get(&t) else { continue };
        if let Some(c) = category_of(&subtype(r)) {
            by_category[c].push(t);
            if c == GREET_PASS {
                by_category[GREET_TALK].push(t);
            }
        }
    }
    // Higher-priority quests' dialogue is considered first, as in the game.
    let priority = |t: &u32| -> i32 {
        let q = esm.recs.get(t).and_then(|r| r.form(b"QNAM")).unwrap_or(0);
        esm.recs.get(&q).and_then(|r| r.first(b"DNAM")).filter(|d| d.len() >= 3).map_or(0, |d| d[2] as i32)
    };
    for list in by_category.iter_mut() {
        list.sort_by_key(|t| -priority(t));
    }
    // Player topics: the starting topics of top-level dialogue branches.
    let mut top_level = Vec::new();
    for &b in &esm.branches {
        let Some(r) = esm.recs.get(&b) else { continue };
        let flags = r.first(b"DNAM").filter(|d| d.len() >= 4).map(|d| le32(d, 0)).unwrap_or(0);
        if flags & 1 != 0 {
            if let Some(start) = r.form(b"SNAM") {
                top_level.push(start);
            }
        }
    }

    let mut out = Out::default();
    out.string("");
    let keywords = |r: Option<std::rc::Rc<crate::records::Record>>| -> HashSet<u32> {
        r.and_then(|r| r.first(b"KWDA").map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())).unwrap_or_default()
    };
    let player_race_keywords = keywords(recs.get(PLAYER_RACE));
    let mut world = World { esm, db: &mut recs, started: HashMap::new(), player_keywords, player_race_keywords };
    let mut wanted: Vec<(String, u32, u16)> = Vec::new();

    for person in people {
        let traits = world.db.get(person.traits);
        let fac_rec = world.db.get(person.factions);
        let (voice, race, female, class, name) = match &traits {
            Some(t) => (
                t.form(b"VTCK").unwrap_or(0),
                t.form(b"RNAM").unwrap_or(0),
                t.first(b"ACBS").filter(|d| d.len() >= 4).map(|d| le32(d, 0) & 1 != 0).unwrap_or(false),
                t.form(b"CNAM").unwrap_or(0),
                strings.get(t.first(b"FULL"), false),
            ),
            None => (0, 0, false, 0, String::new()),
        };
        let name = if name.is_empty() {
            world.db.get(person.base).map(|b| strings.get(b.first(b"FULL"), false)).unwrap_or_default()
        } else {
            name
        };
        let factions: HashMap<u32, i8> = fac_rec
            .map(|f| f.all(b"SNAM").filter(|d| d.len() >= 5 && (d[4] as i8) >= 0).map(|d| (le32(d, 0), d[4] as i8)).collect())
            .unwrap_or_default();
        let folder = world.db.get(voice).and_then(|v| v.zstring(b"EDID")).unwrap_or_default().to_ascii_lowercase();
        let cell_rec = person.cell.and_then(|c| world.db.get(c));
        let interior = cell_rec.as_ref().and_then(|c| c.first(b"DATA")).and_then(|d| d.first().copied()).map(|f| f & 1 != 0).unwrap_or(false);
        let mut kw = keywords(traits.clone());
        kw.extend(keywords(world.db.get(race)));
        let child = world.db.get(race).and_then(|r| r.first(b"DATA").filter(|d| d.len() >= 36).map(|d| le32(d, 32) & 4 != 0)).unwrap_or(false);
        let who = Who {
            ids: vec![person.base, person.traits],
            reference: person.reference,
            child,
            interior,
            worldspace: person.worldspace,
            keywords: kw,
            location_keywords: HashSet::new(),
            voice,
            race,
            female,
            class,
            factions,
            cell: person.cell,
            locations: cell_locations(world.db, person.cell),
        };

        let mut who = who;
        for l in who.locations.clone() {
            who.location_keywords.extend(keywords(world.db.get(l)));
        }
        let mut record = vec![out.string(&name), out.string(&folder)];
        let mut add_info = |world: &mut World, out: &mut Out, info: u32, runtime: Vec<(u8, u8, Cond, bool)>, choices: Vec<u32>, wanted: &mut Vec<(String, u32, u16)>| -> Option<u32> {
            let (voice_id, lines) = responses(world.esm, strings, info);
            if lines.is_empty() {
                return None;
            }
            let flags = world.esm.recs.get(&info).and_then(|r| r.first(b"ENAM")).filter(|d| d.len() >= 2).map(|d| u16::from_le_bytes([d[0], d[1]])).unwrap_or(0);
            let flags = (flags & 1) | ((flags >> 1) & 1) << 1 | ((flags >> 2) & 1) << 2;
            let key_conds: Vec<(u8, u8, u8, u32, u32)> = runtime.iter().map(|(f, r, c, or)| (*f, c.op, (*or as u8), *r as u32, c.value.to_bits())).collect();
            let key = (info, key_conds.clone(), choices.clone());
            for (_, n, _) in &lines {
                wanted.push((folder.clone(), voice_id, *n));
            }
            if let Some(&i) = out.info_of.get(&key) {
                return Some(i);
            }
            let first_line = out.lines.len() as u32;
            for (text, n, emotion) in &lines {
                let s = out.string(text);
                out.lines.push((s, *n, *emotion));
            }
            let first_cond = out.conds.len() as u32;
            for (f, r, c, or) in &runtime {
                out.conds.push((*f, c.op, *or as u8, *r, c.value));
            }
            let first_choice = out.list.len() as u32;
            out.list.extend_from_slice(&choices);
            let i = out.infos.len() as u32;
            out.infos.push([voice_id, first_line, lines.len() as u32, flags as u32, first_cond, runtime.len() as u32, choices.len() as u32, first_choice]);
            out.info_of.insert(key, i);
            Some(i)
        };

        // What they say on their own.
        for cat in 0..CATEGORIES {
            let in_dialogue = cat == GREET_TALK || cat == GOODBYE;
            let mut chosen = Vec::new();
            for &t in &by_category[cat] {
                let quest = world.esm.recs.get(&t).and_then(|r| r.form(b"QNAM")).unwrap_or(0);
                if !world.quest_started(quest) {
                    continue;
                }
                let qc = world.esm.recs.get(&quest).map(|q| conditions(&q.subs, true)).unwrap_or_default();
                let Some(mut quest_rt) = world.evaluate(&qc, &who, in_dialogue) else { continue };
                for &info in world.esm.infos.get(&t).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if chosen.len() >= MAX_PER_CATEGORY {
                        break;
                    }
                    let ic = world.esm.recs.get(&info).map(|r| conditions(&r.subs, false)).unwrap_or_default();
                    let Some(mut rt) = world.evaluate(&ic, &who, in_dialogue) else { continue };
                    rt.append(&mut quest_rt.clone());
                    if let Some(i) = add_info(&mut world, &mut out, info, rt, Vec::new(), &mut wanted) {
                        chosen.push(i);
                    }
                }
                quest_rt.clear();
            }
            record.push(out.list.len() as u32);
            record.push(chosen.len() as u32);
            out.list.extend_from_slice(&chosen);
        }

        // What the player can ask them: top-level topics, then each answer's follow-ups.
        let mut topic_for = |world: &mut World, out: &mut Out, t: u32, depth: usize, wanted: &mut Vec<(String, u32, u16)>, seen: &mut HashSet<u32>| -> Option<u32> {
            fn build(world: &mut World, out: &mut Out, who: &Who, t: u32, depth: usize, wanted: &mut Vec<(String, u32, u16)>, seen: &mut HashSet<u32>, add_info: &mut dyn FnMut(&mut World, &mut Out, u32, Vec<(u8, u8, Cond, bool)>, Vec<u32>, &mut Vec<(String, u32, u16)>) -> Option<u32>, strings: &Strings) -> Option<u32> {
                if depth > 3 || !seen.insert(t) {
                    return None;
                }
                let dial = world.esm.recs.get(&t)?;
                if dial.kind != *b"DIAL" {
                    return None;
                }
                let quest = dial.form(b"QNAM").unwrap_or(0);
                if !world.quest_started(quest) {
                    return None;
                }
                let qc = world.esm.recs.get(&quest).map(|q| conditions(&q.subs, true)).unwrap_or_default();
                let quest_rt = world.evaluate(&qc, who, true)?;
                let topic_text = strings.get(dial.first(b"FULL"), false);
                let mut infos = Vec::new();
                let mut prompt = String::new();
                for &info in world.esm.infos.get(&t).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let ir = world.esm.recs.get(&info)?;
                    let ic = conditions(&ir.subs, false);
                    let Some(mut rt) = world.evaluate(&ic, who, true) else { continue };
                    rt.extend(quest_rt.iter().cloned());
                    let follow: Vec<u32> = ir.subs.iter().filter(|(tag, d)| tag == b"TCLT" && d.len() >= 4).map(|(_, d)| le32(d, 0)).collect();
                    if prompt.is_empty() {
                        prompt = strings.get(ir.first(b"RNAM"), false);
                    }
                    let mut choices = Vec::new();
                    for f in follow {
                        if let Some(c) = build(world, out, who, f, depth + 1, wanted, seen, add_info, strings) {
                            choices.push(c);
                        }
                    }
                    if let Some(i) = add_info(world, out, info, rt, choices, wanted) {
                        infos.push(i);
                    }
                }
                seen.remove(&t);
                if infos.is_empty() {
                    return None;
                }
                let prompt = if prompt.is_empty() { topic_text } else { prompt };
                if prompt.is_empty() {
                    return None;
                }
                let key = (t, infos.clone());
                if let Some(&i) = out.topic_of.get(&key) {
                    return Some(i);
                }
                let p = out.string(&prompt);
                let first = out.list.len() as u32;
                out.list.extend_from_slice(&infos);
                let i = out.topics.len() as u32;
                out.topics.push((p, first, infos.len() as u32));
                out.topic_of.insert(key, i);
                Some(i)
            }
            build(world, out, &who, t, depth, wanted, seen, &mut add_info, strings)
        };
        let mut player_topics = Vec::new();
        let mut seen = HashSet::new();
        for &t in &top_level {
            if player_topics.len() >= MAX_TOPICS {
                break;
            }
            if let Some(i) = topic_for(&mut world, &mut out, t, 0, &mut wanted, &mut seen) {
                if !player_topics.contains(&i) {
                    player_topics.push(i);
                }
            }
        }
        record.push(out.list.len() as u32);
        record.push(player_topics.len() as u32);
        out.list.extend_from_slice(&player_topics);
        out.actors.push(record);
    }
    drop(world);

    // Voice files: found in the archive, converted once.
    let mut jobs = Vec::new();
    for key in wanted {
        if shared.wanted.contains_key(&key) || shared.missing.contains(&key) {
            continue;
        }
        match shared.voices.index.get(&key) {
            Some(&e) => {
                shared.wanted.insert(key.clone(), e);
                jobs.push((key, e));
            }
            None => {
                shared.missing.insert(key);
                stats.voices_missing += 1;
            }
        }
    }
    // The voices are shared by every area: at the top of the pack, not in the area's own folder
    // (areas/<name>/dialogue.bin).
    let mut out_dir = path.parent().unwrap_or(Path::new("."));
    if out_dir.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "areas") {
        out_dir = out_dir.parent().and_then(|p| p.parent()).unwrap_or(out_dir);
    }
    if shared.voices.archive.is_none() {
        stats.warnings.push("Skyrim - Voices_en0.bsa was not found: dialogue is packed as subtitles only".into());
    } else if let Err(e) = convert_voices(&shared.voices, jobs, out_dir, &mut stats) {
        stats.warnings.push(e);
    }

    // The file.
    let mut b = Vec::new();
    b.extend_from_slice(b"MCWD");
    for v in [1, out.strings.len(), out.lines.len(), out.infos.len(), out.conds.len(), out.topics.len(), out.list.len(), out.actors.len()] {
        b.extend_from_slice(&(v as u32).to_be_bytes());
    }
    b.resize(64, 0);
    b.extend_from_slice(&out.strings);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    for (t, n, e) in &out.lines {
        b.extend_from_slice(&t.to_be_bytes());
        b.extend_from_slice(&n.to_be_bytes());
        b.extend_from_slice(&e.to_be_bytes());
    }
    for i in &out.infos {
        b.extend_from_slice(&i[0].to_be_bytes());
        b.extend_from_slice(&i[1].to_be_bytes());
        b.extend_from_slice(&(i[2] as u16).to_be_bytes());
        b.extend_from_slice(&(i[3] as u16).to_be_bytes());
        b.extend_from_slice(&i[4].to_be_bytes());
        b.extend_from_slice(&(i[5] as u16).to_be_bytes());
        b.extend_from_slice(&(i[6] as u16).to_be_bytes());
        b.extend_from_slice(&i[7].to_be_bytes());
    }
    for (f, op, or, run_on, v) in &out.conds {
        b.extend_from_slice(&[*f, *op, *or, *run_on]);
        b.extend_from_slice(&v.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
    }
    for (p, first, n) in &out.topics {
        for v in [p, first, n] {
            b.extend_from_slice(&v.to_be_bytes());
        }
    }
    for v in &out.list {
        b.extend_from_slice(&v.to_be_bytes());
    }
    for a in &out.actors {
        for v in a {
            b.extend_from_slice(&v.to_be_bytes());
        }
    }
    fs::write(path, &b).map_err(|e| format!("{}: {e}", path.display()))?;
    stats.lines = out.lines.len();
    stats.topics = out.topics.len();
    Ok(stats)
}

// ---------------------------------------------------------------------------------------
// For the quests (quests.rs): finding Skyrim's lines by their text, their voices, and the
// quests' own names and objectives.

fn normalise(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        let c = match c {
            '\u{2019}' | '\u{2018}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2026}' => '.',
            c => c,
        };
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.extend(c.to_lowercase());
    }
    out
}

impl Shared {
    /// A quest's form id by editor ID.
    pub fn quest(&self, edid: &str) -> Option<u32> {
        self.esm.recs.iter().find(|(_, r)| &r.kind == b"QUST" && r.first(b"EDID").map(|e| String::from_utf8_lossy(e).trim_end_matches('\0') == edid).unwrap_or(false)).map(|(id, _)| *id)
    }

    /// A quest's journal entries: (stage, text) for each stage with a log entry (CNAM, in the
    /// .dlstrings table).
    pub fn quest_logs(&self, quest: u32) -> Vec<(i32, String)> {
        let Some(r) = self.esm.recs.get(&quest) else { return Vec::new() };
        let mut out = Vec::new();
        let mut stage: Option<i32> = None;
        for (t, d) in &r.subs {
            match t {
                b"INDX" if d.len() >= 2 => stage = Some(u16::from_le_bytes([d[0], d[1]]) as i32),
                b"QOBJ" => stage = None, // the objectives come after the stages
                b"CNAM" if stage.is_some() && d.len() == 4 => {
                    let text = self.strings.dl.get(&le32(d, 0)).map(|s| s.trim().to_string()).unwrap_or_default();
                    if !text.is_empty() {
                        out.push((stage.unwrap(), text));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// A quest's name (FULL) and an objective's text (QOBJ index -> NNAM).
    pub fn quest_text(&self, quest: u32, objective: Option<i32>) -> Option<String> {
        let r = self.esm.recs.get(&quest)?;
        match objective {
            None => Some(self.strings.get(r.first(b"FULL"), false)).filter(|s| !s.is_empty()),
            Some(want) => {
                let mut current: Option<i32> = None;
                for (t, d) in &r.subs {
                    match t {
                        b"QOBJ" if d.len() >= 2 => current = Some(i16::from_le_bytes([d[0], d[1]]) as i32),
                        b"NNAM" if current == Some(want) => return Some(self.strings.get(Some(d), false)).filter(|s| !s.is_empty()),
                        _ => {}
                    }
                }
                None
            }
        }
    }

    /// The INFO of `quests` whose text starts with `text` (whitespace and case aside), and its
    /// topic. Earlier quests in the list win.
    pub fn find_line(&self, quests: &[u32], text: &str) -> Option<(u32, u32)> {
        let want = normalise(text);
        for &q in quests {
            for &t in &self.esm.topics {
                let Some(r) = self.esm.recs.get(&t) else { continue };
                if r.form(b"QNAM") != Some(q) {
                    continue;
                }
                for &i in self.esm.infos.get(&t).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let (_, lines) = responses(&self.esm, &self.strings, i);
                    let all = normalise(&lines.iter().map(|(s, _, _)| s.as_str()).collect::<Vec<_>>().join(" "));
                    if !all.is_empty() && (all.starts_with(&want) || (want.len() > 12 && all.contains(&want))) {
                        return Some((i, t));
                    }
                }
            }
        }
        None
    }

    /// The responses of an INFO: (text, response number), and the INFO whose voice files they
    /// are (shared infos point elsewhere).
    pub fn line(&self, info: u32) -> (u32, Vec<(String, u16)>) {
        let (id, lines) = responses(&self.esm, &self.strings, info);
        (id, lines.into_iter().map(|(s, n, _)| (s, n)).collect())
    }

    /// The INFOs of a topic, in order.
    pub fn topic_infos(&self, topic: u32) -> Vec<u32> {
        self.esm.infos.get(&topic).cloned().unwrap_or_default()
    }

    /// The race an INFO is for (its GetIsRace condition on the player), if any.
    pub fn info_race(&self, info: u32) -> Option<u32> {
        let r = self.esm.recs.get(&info)?;
        conditions(&r.subs, false).iter().find(|c| (c.func == 69 || c.func == 130) && c.op == 0 && c.value != 0.0).map(|c| c.p1)
    }

    /// Voice folders that have this INFO's first response voiced.
    pub fn voice_folders(&self, info: u32) -> Vec<String> {
        let mut out: Vec<String> = self.voices.index.keys().filter(|(_, id, n)| *id == info && *n == 1).map(|(f, _, _)| f.clone()).collect();
        out.sort();
        out
    }

    /// Queues voice files (folder, info, response) for convert_quest_voices.
    pub fn want_voice(&mut self, folder: &str, info: u32, n: u16) -> bool {
        let key = (folder.to_string(), info, n);
        if self.wanted.contains_key(&key) {
            return true;
        }
        match self.voices.index.get(&key) {
            Some(&e) => {
                self.wanted.insert(key.clone(), e);
                self.quest_jobs.push((key, e));
                true
            }
            None => false,
        }
    }

    /// Converts every voice file wanted so far (areas' dialogue and the quests') into out/voice.
    pub fn convert_wanted(&mut self, out: &Path) -> Result<Stats, String> {
        let mut stats = Stats { lines: 0, topics: 0, voices_converted: 0, voices_reused: 0, voices_missing: 0, warnings: Vec::new() };
        let jobs = std::mem::take(&mut self.quest_jobs);
        if self.voices.archive.is_some() {
            convert_voices(&self.voices, jobs, out, &mut stats)?;
        }
        Ok(stats)
    }
}
